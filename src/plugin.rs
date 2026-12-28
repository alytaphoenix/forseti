use std::{fs, path::PathBuf};

use serde::Deserialize;
use serde_json::{Value, json};

use crate::{files, model::RunId};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpSession {
    pub database: PathBuf,
    pub run_id: RunId,
    pub agent_id: String,
}

impl McpSession {
    pub fn resolve(
        database: Option<PathBuf>,
        run_id: Option<String>,
        agent_id: Option<String>,
    ) -> Result<Self, String> {
        Self::resolve_with_env(database, run_id, agent_id, &|key| std::env::var(key).ok())
    }

    fn resolve_with_env<F>(
        database: Option<PathBuf>,
        run_id: Option<String>,
        agent_id: Option<String>,
        env: &F,
    ) -> Result<Self, String>
    where
        F: Fn(&str) -> Option<String>,
    {
        let database = match database {
            Some(path) => path,
            None => PathBuf::from(
                env("FORSETI_DATABASE").ok_or_else(|| missing("--database", "FORSETI_DATABASE"))?,
            ),
        };
        if database.as_os_str().is_empty() {
            return Err("database path must not be empty".into());
        }
        let run_id = match run_id {
            Some(value) => value,
            None => env("FORSETI_RUN_ID").ok_or_else(|| missing("--run-id", "FORSETI_RUN_ID"))?,
        };
        let run_id = uuid::Uuid::parse_str(&run_id)
            .map(RunId)
            .map_err(|error| format!("invalid run id: {error}"))?;
        let agent_id = match agent_id {
            Some(value) => value,
            None => {
                env("FORSETI_AGENT_ID").ok_or_else(|| missing("--agent-id", "FORSETI_AGENT_ID"))?
            }
        };
        if agent_id.trim().is_empty() {
            return Err("agent id must not be empty".into());
        }
        Ok(Self {
            database,
            run_id,
            agent_id,
        })
    }

    pub fn command_args(&self) -> Vec<String> {
        vec![
            "--database".into(),
            self.database.to_string_lossy().into_owned(),
            "--run-id".into(),
            self.run_id.0.to_string(),
            "--agent-id".into(),
            self.agent_id.clone(),
        ]
    }
}

fn missing(flag: &str, variable: &str) -> String {
    format!("missing {flag} (or {variable})")
}

#[derive(Debug, Default, Deserialize)]
struct HerdrPluginContext {
    #[serde(default)]
    workspace_cwd: Option<PathBuf>,
    #[serde(default)]
    focused_pane_cwd: Option<PathBuf>,
    #[serde(default)]
    focused_pane_agent: Option<String>,
}

pub fn write_herdr_mcp_config() -> Result<PathBuf, String> {
    let context = std::env::var("HERDR_PLUGIN_CONTEXT_JSON").ok();
    write_herdr_mcp_config_with_env(context.as_deref(), &|key| std::env::var(key).ok())
}

fn write_herdr_mcp_config_with_env<F>(
    context_json: Option<&str>,
    env: &F,
) -> Result<PathBuf, String>
where
    F: Fn(&str) -> Option<String>,
{
    let context_json =
        context_json.ok_or_else(|| "HERDR_PLUGIN_CONTEXT_JSON is required".to_string())?;
    let context: HerdrPluginContext = serde_json::from_str(context_json)
        .map_err(|error| format!("invalid HERDR_PLUGIN_CONTEXT_JSON: {error}"))?;
    let cwd = context
        .workspace_cwd
        .filter(|path| !path.as_os_str().is_empty())
        .or_else(|| {
            context
                .focused_pane_cwd
                .filter(|path| !path.as_os_str().is_empty())
        })
        .ok_or_else(|| {
            "HERDR_PLUGIN_CONTEXT_JSON must include workspace_cwd or focused_pane_cwd".to_string()
        })?;
    let agent_id = env("FORSETI_AGENT_ID")
        .filter(|value| !value.trim().is_empty())
        .or(context.focused_pane_agent);
    let session = McpSession::resolve_with_env(None, None, agent_id, env)?;
    let config_path = cwd.join(".mcp.json");
    let mut document: Value = match fs::read(&config_path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map_err(|error| format!("{}: invalid JSON: {error}", config_path.display()))?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            json!({ "mcpServers": {} })
        }
        Err(error) => return Err(format!("{}: {error}", config_path.display())),
    };
    let Some(root) = document.as_object_mut() else {
        return Err(format!("{}: expected a JSON object", config_path.display()));
    };
    if !root.contains_key("mcpServers") {
        root.insert("mcpServers".into(), json!({}));
    }
    if !root.get("mcpServers").is_some_and(Value::is_object) {
        return Err(format!(
            "{}: mcpServers must be an object",
            config_path.display()
        ));
    }
    let servers = root
        .get_mut("mcpServers")
        .and_then(Value::as_object_mut)
        .expect("mcpServers is an object");
    servers.insert(
        format!("forseti-{}", session.agent_id),
        json!({
            "command": "forseti-mcp",
            "args": session.command_args(),
        }),
    );
    let mut bytes = serde_json::to_vec_pretty(&document).map_err(|error| error.to_string())?;
    bytes.push(b'\n');
    files::write_atomic(&config_path, &bytes)
        .map_err(|error| format!("{}: {error}", config_path.display()))?;
    Ok(config_path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    const RUN_ID: &str = "00000000-0000-0000-0000-000000000001";
    const DATABASE: &str = "/tmp/forseti.redb";

    fn env_of<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |key| {
            pairs
                .iter()
                .find(|(name, _)| *name == key)
                .map(|(_, value)| (*value).to_owned())
        }
    }

    fn write_context(cwd: &Path, agent: Option<&str>, focused_cwd: Option<&Path>) -> String {
        let mut context = json!({
            "workspace_cwd": cwd.to_string_lossy(),
        });
        if let Some(agent) = agent {
            context["focused_pane_agent"] = json!(agent);
        }
        if let Some(focused_cwd) = focused_cwd {
            context["focused_pane_cwd"] = json!(focused_cwd.to_string_lossy());
        }
        context.to_string()
    }

    #[test]
    fn session_resolves_explicit_values_before_environment() {
        let env = env_of(&[
            ("FORSETI_DATABASE", "/env/forseti.redb"),
            ("FORSETI_RUN_ID", "00000000-0000-0000-0000-000000000002"),
            ("FORSETI_AGENT_ID", "env-agent"),
        ]);
        let explicit_run_id = "00000000-0000-0000-0000-000000000003";
        let session = McpSession::resolve_with_env(
            Some(PathBuf::from("/explicit/forseti.redb")),
            Some(explicit_run_id.into()),
            Some("explicit-agent".into()),
            &env,
        )
        .expect("explicit session");
        assert_eq!(session.database, PathBuf::from("/explicit/forseti.redb"));
        assert_eq!(session.run_id.0.to_string(), explicit_run_id);
        assert_eq!(session.agent_id, "explicit-agent");
        assert_eq!(
            session.command_args(),
            vec![
                "--database",
                "/explicit/forseti.redb",
                "--run-id",
                explicit_run_id,
                "--agent-id",
                "explicit-agent",
            ]
        );
    }

    #[test]
    fn session_uses_environment_and_reports_invalid_or_missing_values() {
        let env = env_of(&[
            ("FORSETI_DATABASE", DATABASE),
            ("FORSETI_RUN_ID", RUN_ID),
            ("FORSETI_AGENT_ID", "env-agent"),
        ]);
        let session = McpSession::resolve_with_env(None, None, None, &env).expect("env session");
        assert_eq!(session.database, PathBuf::from(DATABASE));
        assert_eq!(session.run_id.0.to_string(), RUN_ID);
        assert_eq!(session.agent_id, "env-agent");

        let empty = env_of(&[]);
        let missing_database =
            McpSession::resolve_with_env(None, Some(RUN_ID.into()), Some("agent".into()), &empty)
                .expect_err("missing database");
        assert_eq!(missing_database, "missing --database (or FORSETI_DATABASE)");
        let missing_run = McpSession::resolve_with_env(
            Some(PathBuf::from(DATABASE)),
            None,
            Some("agent".into()),
            &empty,
        )
        .expect_err("missing run");
        assert_eq!(missing_run, "missing --run-id (or FORSETI_RUN_ID)");
        let missing_agent = McpSession::resolve_with_env(
            Some(PathBuf::from(DATABASE)),
            Some(RUN_ID.into()),
            None,
            &empty,
        )
        .expect_err("missing agent");
        assert_eq!(missing_agent, "missing --agent-id (or FORSETI_AGENT_ID)");

        let empty_database = McpSession::resolve_with_env(
            Some(PathBuf::new()),
            Some(RUN_ID.into()),
            Some("agent".into()),
            &empty,
        )
        .expect_err("empty database");
        assert_eq!(empty_database, "database path must not be empty");
        let invalid_run = McpSession::resolve_with_env(
            Some(PathBuf::from(DATABASE)),
            Some("not-a-uuid".into()),
            Some("agent".into()),
            &empty,
        )
        .expect_err("invalid run");
        assert!(invalid_run.starts_with("invalid run id: "));
        let empty_agent = McpSession::resolve_with_env(
            Some(PathBuf::from(DATABASE)),
            Some(RUN_ID.into()),
            Some("  ".into()),
            &empty,
        )
        .expect_err("empty agent");
        assert_eq!(empty_agent, "agent id must not be empty");
    }

    #[test]
    fn herdr_creates_first_time_config_with_context_agent_fallback() {
        let dir = tempfile::tempdir().expect("tempdir");
        let env = env_of(&[("FORSETI_DATABASE", DATABASE), ("FORSETI_RUN_ID", RUN_ID)]);
        let context = write_context(dir.path(), Some("researcher"), None);
        let path = write_herdr_mcp_config_with_env(Some(&context), &env).expect("write config");
        assert_eq!(path, dir.path().join(".mcp.json"));
        let value: Value =
            serde_json::from_slice(&fs::read(&path).expect("read config")).expect("json");
        assert_eq!(
            value["mcpServers"]["forseti-researcher"],
            json!({
                "command": "forseti-mcp",
                "args": ["--database", DATABASE, "--run-id", RUN_ID, "--agent-id", "researcher"],
            })
        );
    }

    #[test]
    fn herdr_prefers_workspace_cwd_and_uses_focused_pane_cwd_fallback() {
        let workspace = tempfile::tempdir().expect("workspace");
        let pane = tempfile::tempdir().expect("pane");
        let env = env_of(&[("FORSETI_DATABASE", DATABASE), ("FORSETI_RUN_ID", RUN_ID)]);
        let context = write_context(workspace.path(), Some("researcher"), Some(pane.path()));
        let path = write_herdr_mcp_config_with_env(Some(&context), &env).expect("workspace config");
        assert_eq!(path, workspace.path().join(".mcp.json"));
        assert!(!pane.path().join(".mcp.json").exists());

        let focused = json!({
            "focused_pane_cwd": pane.path().to_string_lossy(),
            "focused_pane_agent": "reviewer",
        })
        .to_string();
        let path = write_herdr_mcp_config_with_env(Some(&focused), &env).expect("focused config");
        assert_eq!(path, pane.path().join(".mcp.json"));
    }

    #[test]
    fn herdr_preserves_unrelated_fields_and_replaces_only_same_agent_entry() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join(".mcp.json");
        let original = json!({
            "extra": {"kept": true},
            "mcpServers": {
                "other": {"command": "other", "args": ["x"], "env": {"A": "B"}},
                "forseti-researcher": {"command": "old", "args": ["stale"]},
                "forseti-reviewer": {"command": "keep", "args": []}
            }
        });
        fs::write(&path, serde_json::to_vec(&original).expect("encode")).expect("seed config");
        let env = env_of(&[("FORSETI_DATABASE", DATABASE), ("FORSETI_RUN_ID", RUN_ID)]);
        let context = write_context(dir.path(), Some("researcher"), None);
        let written = write_herdr_mcp_config_with_env(Some(&context), &env).expect("write config");
        assert_eq!(written, path);
        let value: Value =
            serde_json::from_slice(&fs::read(&path).expect("read config")).expect("json");
        assert_eq!(value["extra"], json!({"kept": true}));
        assert_eq!(
            value["mcpServers"]["other"],
            json!({"command": "other", "args": ["x"], "env": {"A": "B"}})
        );
        assert_eq!(
            value["mcpServers"]["forseti-reviewer"],
            json!({"command": "keep", "args": []})
        );
        assert_eq!(
            value["mcpServers"]["forseti-researcher"],
            json!({
                "command": "forseti-mcp",
                "args": ["--database", DATABASE, "--run-id", RUN_ID, "--agent-id", "researcher"],
            })
        );
        assert_eq!(value["mcpServers"].as_object().expect("servers").len(), 3);
    }

    #[test]
    fn herdr_rejects_malformed_and_non_object_config_without_mutation() {
        let env = env_of(&[("FORSETI_DATABASE", DATABASE), ("FORSETI_RUN_ID", RUN_ID)]);
        for content in ["{not json", r#"{"mcpServers":[]}"#, "[]"] {
            let dir = tempfile::tempdir().expect("tempdir");
            let path = dir.path().join(".mcp.json");
            fs::write(&path, content).expect("seed config");
            let before = fs::read(&path).expect("read before");
            let context = write_context(dir.path(), Some("researcher"), None);
            let error = write_herdr_mcp_config_with_env(Some(&context), &env)
                .expect_err("invalid config must fail");
            assert!(!error.is_empty());
            assert_eq!(fs::read(&path).expect("read after"), before);
        }
    }

    #[test]
    fn herdr_requires_context_and_cwd() {
        let env = env_of(&[
            ("FORSETI_DATABASE", DATABASE),
            ("FORSETI_RUN_ID", RUN_ID),
            ("FORSETI_AGENT_ID", "orchestrator"),
        ]);
        assert!(
            write_herdr_mcp_config_with_env(None, &env)
                .expect_err("missing context")
                .contains("HERDR_PLUGIN_CONTEXT_JSON")
        );
        assert!(
            write_herdr_mcp_config_with_env(Some("{}"), &env)
                .expect_err("missing cwd")
                .contains("workspace_cwd or focused_pane_cwd")
        );
    }
}
