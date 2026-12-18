use std::{
    fs::{self, File},
    io::Write,
    path::Path,
};

use crate::model::{Workflow, WorkflowError};

#[derive(Debug, thiserror::Error)]
pub enum FileError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("workflow validation failed: {0}")]
    Workflow(#[from] WorkflowError),
}

pub fn load_workflow(path: &Path) -> Result<Workflow, FileError> {
    let bytes = fs::read(path)?;
    let mut raw: serde_json::Value = serde_json::from_slice(&bytes)?;
    let version = raw
        .get("format_version")
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(|| {
            FileError::Workflow(WorkflowError::Invalid("missing format_version".into()))
        })? as u32;
    match version {
        1 => {
            raw["format_version"] = serde_json::json!(crate::model::WORKFLOW_FORMAT_VERSION);
            if let Some(object) = raw.as_object_mut() {
                object.remove("policy");
            }
            let mut workflow: Workflow = serde_json::from_value(raw)?;
            workflow.policy = crate::model::WorkflowPolicy::legacy_allow();
            workflow.validate()?;
            Ok(workflow)
        }
        2 => {
            raw["format_version"] = serde_json::json!(crate::model::WORKFLOW_FORMAT_VERSION);
            let workflow: Workflow = serde_json::from_value(raw)?;
            workflow.validate()?;
            Ok(workflow)
        }
        // v3 boundary blocks (In From Agent / Out To Agent) decode into the Start
        // and End parts that replaced them; v3 had no sections to backfill.
        3 => {
            raw["format_version"] = serde_json::json!(crate::model::WORKFLOW_FORMAT_VERSION);
            let workflow: Workflow = serde_json::from_value(raw)?;
            workflow.validate()?;
            Ok(workflow)
        }
        crate::model::WORKFLOW_FORMAT_VERSION => {
            let workflow: Workflow = serde_json::from_value(raw)?;
            workflow.validate()?;
            Ok(workflow)
        }
        other => Err(FileError::Workflow(WorkflowError::Invalid(format!(
            "unsupported workflow format version {other}"
        )))),
    }
}

pub fn with_workflow_extension(path: std::path::PathBuf) -> std::path::PathBuf {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "workflow".into());
    if name.ends_with(".forseti.json") {
        return path;
    }
    let stem = name.strip_suffix(".json").unwrap_or(&name);
    path.with_file_name(format!("{stem}.forseti.json"))
}

pub fn save_workflow(path: &Path, workflow: &Workflow) -> Result<(), FileError> {
    workflow.validate()?;
    write_atomic(path, serde_json::to_vec_pretty(workflow)?.as_slice())?;
    Ok(())
}

pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), std::io::Error> {
    let directory = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(directory)?;
    let stem = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "forseti".to_owned());
    let temporary = directory.join(format!(".{stem}.{}.tmp", unique_temp_suffix()));
    let mut file = File::create(&temporary)?;
    file.write_all(bytes)?;
    file.flush()?;
    file.sync_all()?;
    drop(file);
    fs::rename(&temporary, path)
}

fn unique_temp_suffix() -> String {
    use std::{
        collections::hash_map::DefaultHasher,
        hash::{Hash, Hasher},
        sync::atomic::{AtomicU64, Ordering},
    };
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let mut hasher = DefaultHasher::new();
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .hash(&mut hasher);
    COUNTER.fetch_add(1, Ordering::Relaxed).hash(&mut hasher);
    std::process::id().hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{AgentDefinition, NodeKind, Point, PortId, WorkflowToolDefinition};
    use tempfile::TempDir;

    #[test]
    fn every_node_variant_positions_viewport_and_edges_round_trip() {
        let root = TempDir::new().expect("tempdir");
        let path = root.path().join("workflow.forseti.json");
        let mut workflow = Workflow::default();
        workflow.name = "every kind".into();
        workflow.viewport = crate::model::Viewport {
            x: -12.5,
            y: 3.25,
            zoom: 1.5,
        };
        let chat = workflow.add_node(
            NodeKind::Chat {
                text: "hello".into(),
            },
            Point { x: 1.0, y: 2.0 },
            None,
        );
        let image = workflow.add_node(
            NodeKind::Image {
                path: "/tmp/image.png".into(),
            },
            Point { x: 3.0, y: 4.0 },
            None,
        );
        let scope = workflow.add_node(
            NodeKind::Scope {
                root: "/tmp".into(),
                max_file_bytes: 10,
                max_total_bytes: 100,
            },
            Point::default(),
            None,
        );
        let media = workflow.add_node(
            NodeKind::Media {
                path: "/tmp/file.bin".into(),
            },
            Point::default(),
            None,
        );
        let agent = workflow.add_node(
            NodeKind::Agent(crate::model::AgentDefinition {
                base_url: "http://localhost".into(),
                api_key_env: "CUSTOM_KEY".into(),
                efficient_model: "small".into(),
                capable_model: "large".into(),
                system_prompt: "think".into(),
                ..crate::model::AgentDefinition::default()
            }),
            Point::default(),
            None,
        );
        let tool = workflow.add_node(
            NodeKind::Tool(crate::model::CommandTool {
                name: "echo".into(),
                description: "Echo".into(),
                parameters: serde_json::json!({"type":"object"}),
                program: "/bin/echo".into(),
                args: vec!["one".into()],
                working_dir: Some("/tmp".into()),
                timeout_secs: 7,
            }),
            Point::default(),
            None,
        );
        let logic = workflow.add_node(
            NodeKind::Logic {
                operation: crate::model::LogicOperation::Xor,
            },
            Point::default(),
            None,
        );
        let conditional = workflow.add_node(
            NodeKind::Conditional {
                predicate: crate::model::Predicate::Matches("^h".into()),
            },
            Point::default(),
            None,
        );
        let gate = workflow.add_node(
            NodeKind::HumanGate {
                instructions: "check".into(),
                parameters: vec![
                    crate::model::HumanGateParameter {
                        name: "risk".into(),
                        prompt: "Risk level".into(),
                        required: true,
                    },
                    crate::model::HumanGateParameter {
                        name: "note".into(),
                        prompt: "Notes".into(),
                        required: false,
                    },
                ],
            },
            Point::default(),
            None,
        );
        let code_stage = workflow.add_node(
            NodeKind::CodeStage(crate::model::CodeStageDefinition {
                program: "/bin/sh".into(),
                args: vec!["-c".into(), "cat".into()],
                working_dir: Some("/tmp".into()),
                timeout_secs: 12,
            }),
            Point::default(),
            None,
        );
        let file_read = workflow.add_node(
            NodeKind::FileRead {
                path: "/tmp/forseti-stage-input.txt".into(),
                max_bytes: 4_096,
            },
            Point::default(),
            None,
        );
        let file_check = workflow.add_node(
            NodeKind::FileCheck {
                path: "/tmp/forseti-stage-input.txt".into(),
                max_bytes: 2_048,
                predicate: crate::model::FilePredicate::Matches("^done".into()),
            },
            Point::default(),
            None,
        );
        let http_request = workflow.add_node(
            NodeKind::HttpRequest(crate::model::HttpRequestDefinition {
                url: "https://example.test/hooks/forseti".into(),
                method: crate::model::HttpMethod::Post,
                headers: vec![crate::model::HttpHeader {
                    name: "X-Forseti".into(),
                    value: "1".into(),
                }],
                body: "{\"run\":true}".into(),
                timeout_secs: 45,
            }),
            Point::default(),
            None,
        );
        let json_extract = workflow.add_node(
            NodeKind::JsonExtract {
                pointer: "/a/b/0".into(),
            },
            Point::default(),
            None,
        );
        let file_write = workflow.add_node(
            NodeKind::FileWrite {
                path: "/tmp/forseti-stage-output.txt".into(),
            },
            Point::default(),
            None,
        );
        let environment = workflow.add_node(
            NodeKind::Env {
                name: "PATH".into(),
            },
            Point::default(),
            None,
        );
        let pull_request = workflow.add_node(
            NodeKind::GithubPr(crate::model::GithubPrDefinition {
                action: crate::model::GithubPrAction::Comment,
                gh_path: "/usr/local/bin/gh".into(),
                repo: "owner/repo".into(),
                reference: "17".into(),
                title: "Title".into(),
                base: "main".into(),
                head: "feature".into(),
                draft: true,
                body: "comment".into(),
                working_dir: Some("/tmp".into()),
                timeout_secs: 60,
            }),
            Point::default(),
            None,
        );
        let jira_issue = workflow.add_node(
            NodeKind::JiraIssue(crate::model::JiraIssueDefinition {
                action: crate::model::JiraAction::Comment,
                base_url: "https://forseti.atlassian.net".into(),
                email: "ops@example.test".into(),
                token_env: "JIRA_TOKEN".into(),
                project: "PROJ".into(),
                issue_key: "PROJ-1".into(),
                issue_type: "Task".into(),
                summary: "Summary".into(),
                description: "comment".into(),
                timeout_secs: 15,
            }),
            Point::default(),
            None,
        );
        let text_output = workflow.add_node(NodeKind::TextOutput, Point::default(), None);
        let code_output = workflow.add_node(
            NodeKind::CodeOutput {
                language: "rust".into(),
            },
            Point::default(),
            None,
        );
        let image_output = workflow.add_node(NodeKind::ImageOutput, Point::default(), None);
        let media_output = workflow.add_node(NodeKind::MediaOutput, Point::default(), None);

        workflow
            .connect(chat, PortId::Out, conditional, PortId::In)
            .expect("conditional");
        workflow
            .connect(image, PortId::Out, image_output, PortId::In)
            .expect("image");
        workflow
            .connect(scope, PortId::Out, text_output, PortId::In)
            .expect("scope");
        workflow
            .connect(media, PortId::Out, media_output, PortId::In)
            .expect("media");
        workflow
            .connect(tool, PortId::Tools, agent, PortId::Tools)
            .expect("tools");
        workflow
            .connect(agent, PortId::Out, code_output, PortId::In)
            .expect("code");
        workflow
            .connect(conditional, PortId::Decision, logic, PortId::In)
            .expect("logic");
        workflow
            .connect(conditional, PortId::True, gate, PortId::In)
            .expect("gate");
        workflow
            .connect(gate, PortId::Decision, text_output, PortId::In)
            .expect("gate decision");
        workflow
            .connect(gate, PortId::Response, code_stage, PortId::In)
            .expect("gate response");
        workflow
            .connect(code_stage, PortId::True, json_extract, PortId::In)
            .expect("stage true");
        workflow
            .connect(code_stage, PortId::Decision, logic, PortId::In)
            .expect("stage decision");
        workflow
            .connect(code_stage, PortId::False, text_output, PortId::In)
            .expect("stage false");
        workflow
            .connect(json_extract, PortId::Out, file_write, PortId::In)
            .expect("json extract");
        workflow
            .connect(file_read, PortId::Out, conditional, PortId::In)
            .expect("file read");
        workflow
            .connect(file_check, PortId::Out, file_write, PortId::In)
            .expect("file check");
        workflow
            .connect(environment, PortId::Out, http_request, PortId::In)
            .expect("environment");
        workflow
            .connect(http_request, PortId::Out, pull_request, PortId::In)
            .expect("http request");
        workflow
            .connect(pull_request, PortId::Out, code_output, PortId::In)
            .expect("pull request");
        workflow
            .connect(jira_issue, PortId::False, text_output, PortId::In)
            .expect("jira issue");
        save_workflow(&path, &workflow).expect("save");
        let saved = fs::read_to_string(&path).expect("read");
        assert!(saved.contains("\"api_key_env\": \"CUSTOM_KEY\""));
        for kind in [
            "code_stage",
            "file_read",
            "file_check",
            "http_request",
            "json_extract",
            "file_write",
            "env",
            "github_pr",
            "jira_issue",
        ] {
            assert!(saved.contains(&format!("\"kind\": \"{kind}\"")), "{kind}");
        }
        assert!(saved.contains("\"required\": true"));
        assert_eq!(load_workflow(&path).expect("load"), workflow);
    }

    #[test]
    fn malformed_workflow_and_unsupported_version_are_rejected() {
        let root = TempDir::new().expect("tempdir");
        let path = root.path().join("bad.forseti.json");
        fs::write(&path, "{").expect("write");
        assert!(load_workflow(&path).is_err());
        fs::write(&path, serde_json::to_vec(&serde_json::json!({"format_version":5,"name":"bad","nodes":{},"edges":[],"next_node_id":1,"viewport":{"x":0,"y":0,"zoom":1}})).expect("json")).expect("write");
        assert!(
            load_workflow(&path)
                .unwrap_err()
                .to_string()
                .contains("format")
        );
    }

    #[test]
    fn start_end_round_trip_and_legacy_migrations() {
        let root = TempDir::new().expect("tempdir");
        let path = root.path().join("callable.forseti.json");
        let mut workflow = Workflow::default();
        workflow.name = "callable".into();
        let input = workflow.add_node(
            NodeKind::Start(crate::model::StartDefinition::default()),
            Point { x: 0.0, y: 0.0 },
            None,
        );
        let tool = workflow.add_node(
            NodeKind::WorkflowTool(WorkflowToolDefinition {
                name: "nested".into(),
                description: "nested callable".into(),
                path: "nested.forseti.json".into(),
            }),
            Point { x: 160.0, y: 0.0 },
            None,
        );
        let agent = workflow.add_node(
            NodeKind::Agent(AgentDefinition::default()),
            Point { x: 320.0, y: 0.0 },
            None,
        );
        let output = workflow.add_node(
            NodeKind::End(crate::model::EndDefinition::default()),
            Point { x: 480.0, y: 0.0 },
            None,
        );
        workflow
            .connect(tool, PortId::Tools, agent, PortId::Tools)
            .expect("connect tool");
        workflow
            .connect(input, PortId::Out, output, PortId::In)
            .expect("connect boundary");
        save_workflow(&path, &workflow).expect("save");
        let saved = fs::read_to_string(&path).expect("read");
        assert!(saved.contains("\"kind\": \"start\""));
        assert!(saved.contains("\"kind\": \"end\""));
        assert!(saved.contains("\"workflow_tool\""));
        assert_eq!(load_workflow(&path).expect("load"), workflow);

        let mut legacy: serde_json::Value = serde_json::from_str(&saved).expect("value");
        legacy["format_version"] = serde_json::json!(2);
        fs::write(&path, serde_json::to_vec_pretty(&legacy).expect("legacy")).expect("write");
        let migrated = load_workflow(&path).expect("migrate v2");
        assert_eq!(
            migrated.format_version,
            crate::model::WORKFLOW_FORMAT_VERSION
        );
        assert_eq!(migrated, workflow);

        // A v3 file names the boundary blocks Start and End replaced, and gives
        // them no settings at all.
        let mut legacy: serde_json::Value = serde_json::from_str(&saved).expect("value");
        legacy["format_version"] = serde_json::json!(3);
        for node in legacy["nodes"].as_object_mut().expect("nodes").values_mut() {
            let Some(object) = node.as_object_mut() else {
                continue;
            };
            match object.get("kind").and_then(serde_json::Value::as_str) {
                Some("start") => object["kind"] = serde_json::json!("agent_input"),
                Some("end") => object["kind"] = serde_json::json!("agent_output"),
                _ => continue,
            }
            object.remove("settings");
        }
        fs::write(&path, serde_json::to_vec_pretty(&legacy).expect("v3")).expect("write");
        let migrated = load_workflow(&path).expect("migrate v3");
        assert_eq!(
            migrated.format_version,
            crate::model::WORKFLOW_FORMAT_VERSION
        );
        assert_eq!(
            migrated, workflow,
            "legacy boundary blocks load as the Start and End parts they became"
        );
    }
}
