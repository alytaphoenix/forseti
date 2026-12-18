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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandResult {
    pub content: String,
    pub is_error: bool,
    pub duration: Duration,
}

pub fn validate_tool(tool: &CommandTool) -> Result<(), String> {
    let name_pattern = regex::Regex::new(r"^[A-Za-z0-9_-]{1,64}$").expect("tool name pattern");
    if !name_pattern.is_match(&tool.name) {
        return Err("tool name must match ^[A-Za-z0-9_-]{1,64}$".into());
    }
    if tool.description.trim().is_empty() {
        return Err("tool description must not be empty".into());
    }
    if tool.program.trim().is_empty() {
        return Err("tool program must not be empty".into());
    }
    if tool.timeout_secs == 0 || tool.timeout_secs > 300 {
        return Err("tool timeout must be between 1 and 300 seconds".into());
    }
    if !tool.parameters.is_object() {
        return Err("tool parameter schema must be a JSON object".into());
    }
    jsonschema::validator_for(&tool.parameters)
        .map_err(|error| format!("invalid JSON Schema: {error}"))?;
    if let Some(working_dir) = &tool.working_dir {
        if working_dir.as_os_str().is_empty() {
            return Err("tool working directory must not be empty".into());
        }
        if !working_dir.is_dir() {
            return Err(format!(
                "tool working directory does not exist: {}",
                working_dir.display()
            ));
        }
    }
    Ok(())
}

pub fn validate_arguments(tool: &CommandTool, arguments: &Value) -> Result<(), String> {
    if !arguments.is_object() {
        return Err("tool arguments must be a JSON object".into());
    }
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
    let mut stdin = child.stdin.take();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();

    let write_task = tokio::spawn(async move {
        if let Some(mut stdin) = stdin.take() {
            let _ = stdin.write_all(&stdin_data).await;
            let _ = stdin.shutdown().await;
        }
    });
    let (output_tx, mut output_rx) = tokio::sync::mpsc::unbounded_channel();
    if let Some(stdout) = stdout {
        let sender = output_tx.clone();
        tokio::spawn(async move {
            let _ = sender.send(StreamOutput::Stdout(read_capped(stdout).await));
        });
    }
    if let Some(stderr) = stderr {
        let sender = output_tx.clone();
        tokio::spawn(async move {
            let _ = sender.send(StreamOutput::Stderr(read_capped(stderr).await));
        });
    }
    drop(output_tx);

    let mut child_wait = std::pin::pin!(child.wait());
    let mut timeout = std::pin::pin!(tokio::time::sleep(Duration::from_secs(timeout_secs)));
    let mut status = None;
    let mut timed_out = false;
    let mut overflow_detected = false;
    let mut stdout_result: Option<CapturedOutput> = None;
    let mut stderr_result: Option<CapturedOutput> = None;

    loop {
        tokio::select! {
            result = &mut child_wait, if status.is_none() => {
                status = Some(result);
            }
            message = output_rx.recv() => {
                match message {
                    Some(StreamOutput::Stdout(output)) => {
                        overflow_detected |= output.overflow;
                        if output.overflow {
                            signal_kill(pid);
                        }
                        stdout_result = Some(output);
                    }
                    Some(StreamOutput::Stderr(output)) => {
                        overflow_detected |= output.overflow;
                        if output.overflow {
                            signal_kill(pid);
                        }
                        stderr_result = Some(output);
                    }
                    None => {
                        stdout_result.get_or_insert_with(|| CapturedOutput { data: Vec::new(), overflow: false });
                        stderr_result.get_or_insert_with(|| CapturedOutput { data: Vec::new(), overflow: false });
                    }
                }
            }
            _ = &mut timeout, if !timed_out => {
                timed_out = true;
                signal_kill(pid);
            }
        }
        let outputs_done = stdout_result.is_some() && stderr_result.is_some();
        if (status.is_some() || timed_out) && outputs_done {
            break;
        }
    }

    let _ = write_task.await;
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

#[derive(Debug)]
struct CapturedOutput {
    data: Vec<u8>,
    overflow: bool,
}

enum StreamOutput {
    Stdout(CapturedOutput),
    Stderr(CapturedOutput),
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
                };
            }
            Ok(read) => {
                let room = OUTPUT_CAP_BYTES.saturating_sub(data.len());
                data.extend_from_slice(&buffer[..room.min(read)]);
                if read > room {
                    return CapturedOutput {
                        data,
                        overflow: true,
                    };
                }
            }
            Err(_) => {
                return CapturedOutput {
                    data,
                    overflow: false,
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
}
