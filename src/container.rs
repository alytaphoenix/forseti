use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::{Duration, Instant},
};

use crate::{model::ContainerDefinition, tool};

const CONTAINER_USER: &str = "1000:1000";
const CONTAINER_WORKSPACE: &str = "/workspace";

pub fn validate(definition: &ContainerDefinition) -> Result<(), String> {
    if definition.image.trim().is_empty() {
        return Err("container image must not be empty".into());
    }
    if definition.image.trim().starts_with('-') {
        return Err("container image must not start with '-'".into());
    }
    if definition.command.trim().is_empty() {
        return Err("container command must not be empty".into());
    }
    if definition.workspace.as_os_str().is_empty() {
        return Err("container workspace must not be empty".into());
    }
    Ok(())
}

/// Run one container in a unique Lima instance with no host mounts other than
/// the explicitly configured workspace. The instance is always removed.
pub async fn execute(
    definition: &ContainerDefinition,
    stdin: Vec<u8>,
    run_working_dir: &Path,
) -> Result<tool::ProcessOutput, String> {
    validate(definition)?;
    let workspace = secure_workspace(definition, run_working_dir)?;
    let instance = format!("forseti-sandbox-{}", uuid::Uuid::new_v4().simple());
    let _guard = LimaInstanceGuard::new(instance.clone());
    let start = tool::run_process(
        "limactl",
        &start_args(&instance, &workspace)?,
        run_working_dir,
        300,
        Vec::new(),
    )
    .await?;
    if !start.status.success() {
        return Err(format!(
            "could not start Lima instance: {}; {}",
            tool::exit_description(&start.status),
            String::from_utf8_lossy(&start.stderr).trim()
        ));
    }
    tool::run_process(
        "limactl",
        &run_args(definition, &instance),
        run_working_dir,
        definition.timeout_secs,
        stdin,
    )
    .await
}

fn secure_workspace(
    definition: &ContainerDefinition,
    run_working_dir: &Path,
) -> Result<PathBuf, String> {
    let candidate = if definition.workspace.is_absolute() {
        definition.workspace.clone()
    } else {
        run_working_dir.join(&definition.workspace)
    };
    let workspace = candidate.canonicalize().map_err(|error| {
        format!(
            "container workspace does not exist: {}: {error}",
            candidate.display()
        )
    })?;
    if !workspace.is_dir() {
        return Err(format!(
            "container workspace is not a directory: {}",
            workspace.display()
        ));
    }
    if workspace.parent().is_none() {
        return Err("container workspace must not be a filesystem root".into());
    }
    if let Some(home) = std::env::home_dir().and_then(|path| path.canonicalize().ok()) {
        if workspace == home || home.starts_with(&workspace) {
            return Err(
                "container workspace must not expose the home directory or its parent".into(),
            );
        }
    }
    Ok(workspace)
}

fn start_args(instance: &str, workspace: &Path) -> Result<Vec<String>, String> {
    let workspace = workspace
        .to_str()
        .ok_or_else(|| "container workspace path must be UTF-8".to_owned())?;
    Ok(vec![
        "start".into(),
        "--name".into(),
        instance.into(),
        "--containerd=user".into(),
        "--mount-only".into(),
        format!("{workspace}:w"),
        "--set".into(),
        ".mounts[0].mountPoint=\"/workspace\"".into(),
        "--cpus=2".into(),
        "--memory=2".into(),
        "--disk=20".into(),
        "--tty=false".into(),
        "-y".into(),
    ])
}

fn run_args(definition: &ContainerDefinition, instance: &str) -> Vec<String> {
    let mut args = vec![
        "shell".into(),
        instance.into(),
        "nerdctl".into(),
        "run".into(),
        "--rm".into(),
        "-i".into(),
        "--network=none".into(),
        "--read-only".into(),
        "--cap-drop".into(),
        "ALL".into(),
        "--security-opt".into(),
        "no-new-privileges".into(),
        "--user".into(),
        CONTAINER_USER.into(),
        "--tmpfs".into(),
        "/tmp:rw,noexec,nosuid,size=64m".into(),
        "--memory".into(),
        "512m".into(),
        "--cpus".into(),
        "1".into(),
        "--pids-limit".into(),
        "128".into(),
        "--ulimit".into(),
        "nofile=1024:1024".into(),
        "--volume".into(),
        format!("{CONTAINER_WORKSPACE}:{CONTAINER_WORKSPACE}"),
        "--workdir".into(),
        CONTAINER_WORKSPACE.into(),
        "--".into(),
        definition.image.clone(),
        definition.command.clone(),
    ];
    args.extend(definition.args.iter().cloned());
    args
}

struct LimaInstanceGuard {
    instance: String,
}

impl LimaInstanceGuard {
    fn new(instance: String) -> Self {
        Self { instance }
    }

    fn cleanup(&self) {
        cleanup_with_timeout(Path::new("limactl"), &self.instance, Duration::from_secs(5));
    }
}

fn cleanup_with_timeout(program: &Path, instance: &str, timeout: Duration) {
    let mut child = match std::process::Command::new(program)
        .arg("delete")
        .arg("--force")
        .arg(instance)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(child) => child,
        Err(_) => return,
    };
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) | Err(_) => return,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(50));
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return;
            }
        }
    }
}

impl Drop for LimaInstanceGuard {
    fn drop(&mut self) {
        self.cleanup();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn definition(workspace: &Path) -> ContainerDefinition {
        ContainerDefinition {
            image: "example/image:latest".into(),
            command: "/bin/sh".into(),
            args: vec!["-c".into(), "echo ok".into()],
            workspace: workspace.to_path_buf(),
            timeout_secs: 30,
        }
    }

    #[test]
    fn container_arguments_are_isolated_and_workspace_only() {
        let root = tempfile::TempDir::new().expect("tempdir");
        let definition = definition(root.path());
        let start = start_args("forseti-test", root.path()).expect("start args");
        assert!(start.contains(&"--mount-only".into()));
        assert!(start.contains(&format!("{}:w", root.path().display())));
        assert!(start.contains(&"--containerd=user".into()));
        assert!(!start.contains(&"--mount-none".into()));

        let run = run_args(&definition, "forseti-test");
        for expected in [
            "--network=none",
            "--read-only",
            "--cap-drop",
            "ALL",
            "--security-opt",
            "no-new-privileges",
            "--user",
            CONTAINER_USER,
            "--memory",
            "512m",
            "--cpus",
            "1",
            "--pids-limit",
            "128",
        ] {
            assert!(run.iter().any(|arg| arg == expected), "missing {expected}");
        }
        assert!(run.contains(&"/workspace:/workspace".into()));
        let image = run
            .iter()
            .position(|arg| arg == "example/image:latest")
            .expect("image argument");
        assert_eq!(run[image - 1], "--");
        assert!(!run.iter().any(|arg| arg.contains("docker.sock")));
        assert!(
            !run.iter()
                .any(|arg| arg.contains(root.path().to_string_lossy().as_ref()))
        );
    }

    #[test]
    fn container_validation_and_workspace_checks_fail_closed() {
        let root = tempfile::TempDir::new().expect("tempdir");
        let mut definition = definition(root.path());
        definition.image.clear();
        assert_eq!(
            validate(&definition),
            Err("container image must not be empty".into())
        );
        definition.image = " --privileged".into();
        assert_eq!(
            validate(&definition),
            Err("container image must not start with '-'".into())
        );
        definition.image = "example/image:latest".into();
        definition.command.clear();
        assert_eq!(
            validate(&definition),
            Err("container command must not be empty".into())
        );
        definition.command = "/bin/sh".into();
        definition.workspace.clear();
        assert_eq!(
            validate(&definition),
            Err("container workspace must not be empty".into())
        );

        definition.workspace = PathBuf::from("/");
        assert!(secure_workspace(&definition, root.path()).is_err());
        if let Some(home) = std::env::home_dir() {
            definition.workspace = home;
            assert!(secure_workspace(&definition, root.path()).is_err());
        }
    }

    #[cfg(unix)]
    #[test]
    fn lima_cleanup_kills_a_stuck_fake_limactl() {
        let root = tempfile::TempDir::new().expect("tempdir");
        let fake = root.path().join("limactl");
        std::fs::write(&fake, "#!/bin/sh\nexec /bin/sleep 30\n").expect("fake limactl");
        std::fs::set_permissions(&fake, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .expect("chmod");
        let started = Instant::now();
        cleanup_with_timeout(&fake, "forseti-test", Duration::from_millis(100));
        assert!(started.elapsed() < Duration::from_secs(2));
    }
}
