use std::{
    path::Path,
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;

use crate::model::{AgentTool, CommandTool};

pub const OUTPUT_CAP_BYTES: usize = 65_536;
pub const MAX_TOOL_ARGUMENT_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandResult {
    pub content: String,
    pub is_error: bool,
    pub duration: Duration,
}

pub fn validate_tool(tool: &CommandTool) -> Result<(), String> {
    validate_tool_with_field(tool).map_err(|(_, message)| message)
}

pub fn validate_tool_with_field(tool: &CommandTool) -> Result<(), (&'static str, String)> {
    let name_pattern = regex::Regex::new(r"^[A-Za-z0-9_-]{1,64}$").expect("tool name pattern");
    if !name_pattern.is_match(&tool.name) {
        return Err((
            "name",
            "tool name must match ^[A-Za-z0-9_-]{1,64}$".into(),
        ));
    }
    if tool.description.trim().is_empty() {
        return Err(("description", "tool description must not be empty".into()));
    }
    if tool.program.trim().is_empty() {
        return Err(("program", "tool program must not be empty".into()));
    }
    if tool.timeout_secs == 0 || tool.timeout_secs > 300 {
        return Err((
            "timeout",
            "tool timeout must be between 1 and 300 seconds".into(),
        ));
    }
    if !tool.parameters.is_object() {
        return Err((
            "schema",
            "tool parameter schema must be a JSON object".into(),
        ));
    }
    jsonschema::validator_for(&tool.parameters)
        .map_err(|error| ("schema", format!("invalid JSON Schema: {error}")))?;
    if let Some(working_dir) = &tool.working_dir {
        if working_dir.as_os_str().is_empty() {
            return Err(("working_dir", "tool working directory must not be empty".into()));
        }
        if !working_dir.is_dir() {
            return Err((
                "working_dir",
                format!(
                    "tool working directory does not exist: {}",
                    working_dir.display()
                ),
            ));
        }
    }
    Ok(())
}

fn validate_argument_size(arguments: &Value) -> Result<(), String> {
    let serialized = serde_json::to_vec(arguments)
        .map_err(|error| format!("could not serialize tool arguments: {error}"))?;
    if serialized.len() > MAX_TOOL_ARGUMENT_BYTES {
        return Err(format!(
            "invalid tool arguments: serialized arguments exceed {MAX_TOOL_ARGUMENT_BYTES} bytes"
        ));
    }
    Ok(())
}

pub fn validate_arguments(tool: &CommandTool, arguments: &Value) -> Result<(), String> {
    if !arguments.is_object() {
        return Err("tool arguments must be a JSON object".into());
    }
    validate_argument_size(arguments)?;
    let validator = jsonschema::validator_for(&tool.parameters)
        .map_err(|error| format!("invalid JSON Schema: {error}"))?;
    validator
        .validate(arguments)
        .map_err(|error| format!("invalid tool arguments: {error}"))
}

pub fn validate_agent_tool(tool: &AgentTool) -> Result<(), String> {
    match tool {
        AgentTool::Command(command) => validate_tool(command),
        AgentTool::Workflow(definition) => {
            let name_pattern =
                regex::Regex::new(r"^[A-Za-z0-9_-]{1,64}$").expect("tool name pattern");
            if !name_pattern.is_match(&definition.name) {
                return Err("tool name must match ^[A-Za-z0-9_-]{1,64}$".into());
            }
            if definition.description.trim().is_empty() {
                return Err("tool description must not be empty".into());
            }
            if definition.path.as_os_str().is_empty() {
                return Err("workflow tool requires a workflow file path".into());
            }
            Ok(())
        }
    }
}

pub fn validate_agent_tool_arguments(tool: &AgentTool, arguments: &Value) -> Result<(), String> {
    if !arguments.is_object() {
        return Err("tool arguments must be a JSON object".into());
    }
    validate_argument_size(arguments)?;
    let validator = jsonschema::validator_for(tool.parameters())
        .map_err(|error| format!("invalid JSON Schema: {error}"))?;
    validator
        .validate(arguments)
        .map_err(|error| format!("invalid tool arguments: {error}"))
}

pub async fn execute_command(
    tool: &CommandTool,
    arguments: &Value,
    run_working_dir: &Path,
) -> CommandResult {
    let started = Instant::now();
    if let Err(diagnostic) = validate_tool(tool) {
        return error_result(started, diagnostic);
    }
    if let Err(error) = validate_arguments(tool, arguments) {
        return error_result(started, error);
    }

    let stdin_data = match serde_json::to_vec(arguments) {
        Ok(data) => data,
        Err(error) => {
            return error_result(
                started,
                format!("could not serialize tool arguments: {error}"),
            );
        }
    };
    match run_process(
        &tool.program,
        &tool.args,
        tool.working_dir.as_deref().unwrap_or(run_working_dir),
        tool.timeout_secs,
        stdin_data,
    )
    .await
    {
        Ok(output) if output.status.success() => CommandResult {
            content: String::from_utf8_lossy(&output.stdout).into_owned(),
            is_error: false,
            duration: started.elapsed(),
        },
        Ok(output) => error_result(
            started,
            format!(
                "{}; bounded stderr: {}",
                exit_description(&output.status),
                String::from_utf8_lossy(&output.stderr)
            ),
        ),
        Err(message) => error_result(started, message),
    }
}

/// Captured bytes of a bounded child process, including its exit status so
/// callers can distinguish failure from a successful run with output.
pub struct ProcessOutput {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub status: std::process::ExitStatus,
}

/// Run `program` with `args`, feeding `stdin` and capturing both streams up to
/// `OUTPUT_CAP_BYTES` each. A non-zero exit is reported through
/// `ProcessOutput::status`; only spawn, wait, timeout, and overflow conditions
/// return `Err`.
pub async fn run_process(
    program: &str,
    args: &[String],
    working_dir: &Path,
    timeout_secs: u64,
    stdin_data: Vec<u8>,
) -> Result<ProcessOutput, String> {
    let mut command = Command::new(program);
    #[cfg(unix)]
    command.process_group(0);
    command
        .args(args)
        .current_dir(working_dir)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => return Err(format!("could not start {program}: {error}")),
    };

    let pid = child.id();
    let mut cleanup = ProcessCleanup { pid, armed: true };
    let mut stdin = child.stdin.take();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();

    let mut write_task = tokio::spawn(async move {
        if let Some(mut stdin) = stdin.take() {
            let _ = stdin.write_all(&stdin_data).await;
            let _ = stdin.shutdown().await;
        }
    });
    let mut stdout_task = tokio::spawn(async move {
        let mut output = match stdout {
            Some(reader) => read_capped(reader).await,
            None => CapturedOutput::default(),
        };
        if let Some(error) = output.error.take() {
            output.error = Some(format!("stdout read failed: {error}"));
        }
        output
    });
    let mut stderr_task = tokio::spawn(async move {
        let mut output = match stderr {
            Some(reader) => read_capped(reader).await,
            None => CapturedOutput::default(),
        };
        if let Some(error) = output.error.take() {
            output.error = Some(format!("stderr read failed: {error}"));
        }
        output
    });

    let mut child_wait = Box::pin(child.wait());
    let mut timeout = std::pin::pin!(tokio::time::sleep(Duration::from_secs(timeout_secs)));
    let mut status = None;
    let mut timed_out = false;
    let mut overflow_detected = false;
    let mut read_error = None;
    let mut stdout_result: Option<CapturedOutput> = None;
    let mut stderr_result: Option<CapturedOutput> = None;
    let mut stopping = false;

    while !stopping {
        tokio::select! {
            result = &mut stdout_task, if stdout_result.is_none() => {
                let output = reader_task_result(result, "stdout");
                overflow_detected |= output.overflow;
                if let Some(error) = output.error.as_ref() {
                    read_error.get_or_insert_with(|| error.clone());
                }
                stdout_result = Some(output);
                if overflow_detected || read_error.is_some() {
                    stopping = true;
                    signal_kill(pid);
                }
            }
            result = &mut stderr_task, if stderr_result.is_none() => {
                let output = reader_task_result(result, "stderr");
                overflow_detected |= output.overflow;
                if let Some(error) = output.error.as_ref() {
                    read_error.get_or_insert_with(|| error.clone());
                }
                stderr_result = Some(output);
                if overflow_detected || read_error.is_some() {
                    stopping = true;
                    signal_kill(pid);
                }
            }
            result = &mut child_wait, if status.is_none() => {
                status = Some(result);
                cleanup.armed = false;
                signal_kill(pid);
                stopping = true;
            }
            _ = &mut timeout, if !timed_out => {
                timed_out = true;
                stopping = true;
                signal_kill(pid);
            }
        }
    }

    drop(child_wait);
    if status.is_none() {
        match tokio::time::timeout(Duration::from_millis(250), child.wait()).await {
            Ok(result) => status = Some(result),
            Err(_) => {
                let _ = child.kill().await;
                status = Some(child.wait().await);
            }
        }
    }
    cleanup.armed = false;

    if stdout_result.is_none() {
        stdout_result = Some(finish_reader(&mut stdout_task, "stdout").await);
    }
    if stderr_result.is_none() {
        stderr_result = Some(finish_reader(&mut stderr_task, "stderr").await);
    }
    for output in [&mut stdout_result, &mut stderr_result]
        .into_iter()
        .flatten()
    {
        overflow_detected |= output.overflow;
        if let Some(error) = output.error.as_ref() {
            read_error.get_or_insert_with(|| error.clone());
        }
    }
    if overflow_detected {
        signal_kill(pid);
    }
    if tokio::time::timeout(Duration::from_millis(250), &mut write_task)
        .await
        .is_err()
    {
        write_task.abort();
        let _ = write_task.await;
    }

    let stdout_bytes = stdout_result.map(|output| output.data).unwrap_or_default();
    let stderr_bytes = stderr_result.map(|output| output.data).unwrap_or_default();

    if timed_out {
        return Err(format!(
            "command timed out after {timeout_secs} seconds; bounded stderr: {}",
            String::from_utf8_lossy(&stderr_bytes)
        ));
    }
    if overflow_detected {
        return Err(format!(
            "command output exceeded {OUTPUT_CAP_BYTES} bytes per stream; stdout: {}",
            String::from_utf8_lossy(&stdout_bytes)
        ));
    }
    if let Some(error) = read_error {
        return Err(error);
    }
    match status {
        Some(Ok(status)) => Ok(ProcessOutput {
            stdout: stdout_bytes,
            stderr: stderr_bytes,
            status,
        }),
        Some(Err(error)) => Err(format!("could not wait for command: {error}")),
        None => Err("command execution ended without an exit status".to_owned()),
    }
}

/// `command exited with <code|signal>` for a process that ended unsuccessfully.
pub fn exit_description(status: &std::process::ExitStatus) -> String {
    format!(
        "command exited with {}",
        status
            .code()
            .map(|code| code.to_string())
            .unwrap_or_else(|| "signal".into())
    )
}

#[derive(Debug, Default)]
struct CapturedOutput {
    data: Vec<u8>,
    overflow: bool,
    error: Option<String>,
}

fn reader_task_result(
    result: Result<CapturedOutput, tokio::task::JoinError>,
    stream: &str,
) -> CapturedOutput {
    match result {
        Ok(output) => output,
        Err(error) => CapturedOutput {
            error: Some(format!("{stream} read task failed: {error}")),
            ..CapturedOutput::default()
        },
    }
}

async fn finish_reader(
    task: &mut tokio::task::JoinHandle<CapturedOutput>,
    stream: &str,
) -> CapturedOutput {
    match tokio::time::timeout(Duration::from_millis(250), &mut *task).await {
        Ok(result) => reader_task_result(result, stream),
        Err(_) => {
            task.abort();
            let _ = task.await;
            CapturedOutput::default()
        }
    }
}

struct ProcessCleanup {
    pid: Option<u32>,
    armed: bool,
}

impl Drop for ProcessCleanup {
    fn drop(&mut self) {
        if self.armed {
            signal_kill(self.pid);
        }
    }
}

async fn read_capped(mut reader: impl AsyncReadExt + Unpin) -> CapturedOutput {
    let mut data = Vec::new();
    let mut buffer = [0_u8; 8192];
    loop {
        match reader.read(&mut buffer).await {
            Ok(0) => {
                return CapturedOutput {
                    data,
                    overflow: false,
                    error: None,
                };
            }
            Ok(read) => {
                let room = OUTPUT_CAP_BYTES.saturating_sub(data.len());
                data.extend_from_slice(&buffer[..room.min(read)]);
                if read > room {
                    return CapturedOutput {
                        data,
                        overflow: true,
                        error: None,
                    };
                }
            }
            Err(error) => {
                return CapturedOutput {
                    data,
                    overflow: false,
                    error: Some(error.to_string()),
                };
            }
        }
    }
}

fn error_result(started: Instant, content: String) -> CommandResult {
    CommandResult {
        content,
        is_error: true,
        duration: started.elapsed(),
    }
}

#[cfg(unix)]
fn signal_kill(pid: Option<u32>) {
    unsafe extern "C" {
        fn kill(pid: i32, signal: i32) -> i32;
    }
    if let Some(pid) = pid {
        unsafe {
            kill(-(pid as i32), 9);
            kill(pid as i32, 9);
        }
    }
}

#[cfg(not(unix))]
fn signal_kill(_pid: Option<u32>) {}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn tool(program: &str, args: Vec<String>) -> CommandTool {
        CommandTool {
            name: "test_tool".into(),
            description: "Test".into(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": { "value": { "type": "string" } },
                "required": ["value"],
                "additionalProperties": false
            }),
            program: program.into(),
            args,
            working_dir: None,
            timeout_secs: 2,
        }
    }

    #[tokio::test]
    async fn stdin_args_working_directory_and_stdout_are_returned() {
        let root = TempDir::new().expect("tempdir");
        let script = root.path().join("inspect.sh");
        std::fs::write(
            &script,
            r#"#!/bin/sh
printf 'stdin='
cat
printf ' cwd='
pwd
printf ' arg=%s' "$1"
exit 0
"#,
        )
        .expect("script");
        std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .expect("chmod");
        let mut tool = tool(
            "/bin/sh",
            vec![script.to_string_lossy().into_owned(), "fixed".into()],
        );
        tool.working_dir = Some(root.path().to_path_buf());
        let result = execute_command(
            &tool,
            &serde_json::json!({ "value": "payload" }),
            std::path::Path::new("/"),
        )
        .await;
        assert!(!result.is_error, "{}", result.content);
        assert!(
            result.content.contains("stdin={\"value\":\"payload\"}"),
            "{}",
            result.content
        );
        assert!(
            result
                .content
                .contains(root.path().to_string_lossy().as_ref()),
            "{}",
            result.content
        );
        assert!(result.content.ends_with("arg=fixed"), "{}", result.content);
    }

    #[tokio::test]
    async fn nonzero_exit_becomes_an_error_result() {
        let result = execute_command(
            &tool("/usr/bin/false", Vec::new()),
            &serde_json::json!({ "value": "x" }),
            Path::new("/"),
        )
        .await;
        assert!(result.is_error);
        assert!(result.content.contains("exited with 1"));
    }

    #[tokio::test]
    async fn invalid_schema_arguments_do_not_spawn_a_process() {
        let root = TempDir::new().expect("tempdir");
        let marker = root.path().join("spawned");
        let script = root.path().join("mark.sh");
        std::fs::write(&script, format!("#!/bin/sh\ntouch {}\n", marker.display()))
            .expect("script");
        std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .expect("chmod");
        let result = execute_command(
            &tool("/bin/sh", vec![script.to_string_lossy().into_owned()]),
            &serde_json::json!({}),
            Path::new("/"),
        )
        .await;
        assert!(result.is_error);
        assert!(result.content.contains("invalid tool arguments"));
        assert!(!marker.exists());
    }

    #[tokio::test]
    async fn timeout_kills_reaps_child_and_reports_it() {
        let result = execute_command(
            &tool("/bin/sleep", vec!["10".into()]),
            &serde_json::json!({ "value": "x" }),
            Path::new("/"),
        )
        .await;
        assert!(result.is_error);
        assert!(result.content.contains("timed out"));
    }

    #[tokio::test]
    async fn dropping_execution_future_kills_child() {
        let root = TempDir::new().expect("tempdir");
        let pid_file = root.path().join("child.pid");
        let script = "echo $$ > \"$1\"; sleep 10";
        let mut tool = tool(
            "/bin/sh",
            vec![
                "-c".into(),
                script.into(),
                "sh".into(),
                pid_file.to_string_lossy().into_owned(),
            ],
        );
        tool.parameters = serde_json::json!({ "type": "object" });
        let handle = tokio::spawn(async move {
            execute_command(&tool, &serde_json::json!({}), Path::new("/")).await
        });
        let mut pid = None;
        for _ in 0..80 {
            if let Ok(contents) = std::fs::read_to_string(&pid_file) {
                if let Ok(parsed) = contents.trim().parse::<i32>() {
                    pid = Some(parsed);
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let pid = pid.expect("child pid");
        handle.abort();
        let _ = handle.await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(!process_exists(pid), "child {pid} survived cancellation");
    }

    #[cfg(unix)]
    fn process_exists(pid: i32) -> bool {
        unsafe extern "C" {
            fn kill(pid: i32, signal: i32) -> i32;
        }
        unsafe { kill(pid, 0) == 0 }
    }

    #[cfg(not(unix))]
    fn process_exists(_pid: i32) -> bool {
        false
    }

    #[tokio::test]
    async fn oversized_output_is_bounded_and_reported() {
        let result = execute_command(
            &tool("/usr/bin/yes", vec!["x".into()]),
            &serde_json::json!({ "value": "x" }),
            Path::new("/"),
        )
        .await;
        assert!(result.is_error, "{result:?}");
        assert!(result.content.contains("exceeded"), "{result:?}");
        assert!(result.content.len() <= OUTPUT_CAP_BYTES + 256);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn timeout_kills_background_grandchild_and_reaps_tree() {
        let root = TempDir::new().expect("tempdir");
        let script = root.path().join("tree.sh");
        let child_pid_file = root.path().join("child.pid");
        let grandchild_pid_file = root.path().join("grandchild.pid");
        std::fs::write(
            &script,
            "#!/bin/sh\necho $$ > \"$1\"\n/bin/sleep 30 &\necho $! > \"$2\"\nwait\n",
        )
        .expect("script");
        let args = vec![
            script.to_string_lossy().into_owned(),
            child_pid_file.to_string_lossy().into_owned(),
            grandchild_pid_file.to_string_lossy().into_owned(),
        ];
        let started = Instant::now();
        let result = tokio::time::timeout(
            Duration::from_secs(4),
            run_process("/bin/sh", &args, root.path(), 1, Vec::new()),
        )
        .await
        .expect("process tree timeout deadline");
        assert!(result.is_err());
        assert!(result.err().expect("timeout error").contains("timed out"));
        assert!(started.elapsed() < Duration::from_secs(3));

        let child_pid = std::fs::read_to_string(child_pid_file)
            .expect("child pid")
            .trim()
            .parse::<i32>()
            .expect("child pid number");
        let grandchild_pid = std::fs::read_to_string(grandchild_pid_file)
            .expect("grandchild pid")
            .trim()
            .parse::<i32>()
            .expect("grandchild pid number");
        for _ in 0..80 {
            if !process_exists(child_pid) && !process_exists(grandchild_pid) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(!process_exists(child_pid), "child {child_pid} survived");
        assert!(
            !process_exists(grandchild_pid),
            "grandchild {grandchild_pid} survived"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn oversized_stderr_is_bounded_and_reported() {
        let args = vec!["-c".into(), "/usr/bin/yes x >&2".into()];
        let result = tokio::time::timeout(
            Duration::from_secs(3),
            run_process("/bin/sh", &args, Path::new("/"), 2, Vec::new()),
        )
        .await
        .expect("stderr overflow deadline");
        assert!(result.is_err());
        assert!(result.err().expect("overflow error").contains("exceeded"));
    }

    #[tokio::test]
    async fn stream_read_errors_are_not_successful_eof() {
        struct FailingReader;
        impl tokio::io::AsyncRead for FailingReader {
            fn poll_read(
                self: std::pin::Pin<&mut Self>,
                _context: &mut std::task::Context<'_>,
                _buffer: &mut tokio::io::ReadBuf<'_>,
            ) -> std::task::Poll<std::io::Result<()>> {
                std::task::Poll::Ready(Err(std::io::Error::other("injected read failure")))
            }
        }

        let output = read_capped(FailingReader).await;
        assert!(output.error.is_some());
        assert!(!output.overflow);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn oversized_tool_arguments_fail_before_spawning() {
        let root = TempDir::new().expect("tempdir");
        let marker = root.path().join("spawned");
        let mut command = tool(
            "/bin/sh",
            vec!["-c".into(), format!("touch '{}'", marker.display())],
        );
        command.parameters = serde_json::json!({"type": "object"});
        let arguments = serde_json::json!({
            "blob": "x".repeat(MAX_TOOL_ARGUMENT_BYTES + 32)
        });
        let error = validate_arguments(&command, &arguments).expect_err("oversize arguments");
        assert_eq!(
            error,
            format!(
                "invalid tool arguments: serialized arguments exceed {MAX_TOOL_ARGUMENT_BYTES} bytes"
            )
        );
        let result = execute_command(&command, &arguments, root.path()).await;
        assert!(result.is_error);
        assert_eq!(result.content, error);
        assert!(
            !marker.exists(),
            "oversized arguments must not spawn a process"
        );
    }
}
