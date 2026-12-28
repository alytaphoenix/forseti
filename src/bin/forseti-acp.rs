use std::{path::PathBuf, process::ExitCode};

use agent_client_protocol::Stdio;
use forseti::{files, model::NodeKind, store::Store};

const USAGE: &str = "Usage: forseti-acp --workflow <PATH> [--agent-id <ID>] [--database <PATH>]\n\nExposes an embedded Agent node of a Forseti workflow as an ACP agent over stdio.\nBy default selects the first embedded agent and uses Forseti's default redb database.";

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("forseti-acp: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let mut workflow_path: Option<PathBuf> = None;
    let mut agent_id: Option<String> = None;
    let mut database: Option<PathBuf> = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--help" | "-h" => {
                println!("{USAGE}");
                return Ok(());
            }
            "--workflow" => workflow_path = Some(PathBuf::from(next(&mut args, "--workflow")?)),
            "--agent-id" => agent_id = Some(next(&mut args, "--agent-id")?),
            "--database" => database = Some(PathBuf::from(next(&mut args, "--database")?)),
            other => return Err(format!("unknown argument {other}\n{USAGE}")),
        }
    }
    let workflow_path = workflow_path.ok_or_else(|| format!("missing --workflow\n{USAGE}"))?;
    let workflow = files::load_workflow(&workflow_path).map_err(|error| error.to_string())?;
    workflow
        .validate()
        .map_err(|error| format!("invalid workflow: {error}"))?;

    let database_path = match database {
        Some(path) => path,
        None => directories::ProjectDirs::from("", "", "Forseti")
            .map(|dirs| dirs.data_dir().join("forseti.redb"))
            .unwrap_or_else(|| PathBuf::from("forseti.redb")),
    };
    if let Some(parent) = database_path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("could not create database directory: {error}"))?;
    }
    let store = Store::open(&database_path).map_err(|error| error.to_string())?;
    let target = select_agent_node(&workflow, agent_id.as_deref())?;
    eprintln!(
        "forseti-acp: serving agent node {} from {} over stdio",
        target.0,
        workflow_path.display()
    );
    forseti::acp::serve_acp_agent(store, workflow, Some(workflow_path), target, Stdio::new()).await
}

fn select_agent_node(
    workflow: &forseti::model::Workflow,
    agent_id: Option<&str>,
) -> Result<forseti::model::NodeId, String> {
    let mut candidates: Vec<_> = workflow
        .nodes
        .values()
        .filter(|node| {
            matches!(
                &node.kind,
                NodeKind::Agent(agent) if agent.mode == forseti::model::AgentMode::Embedded
            )
        })
        .collect();
    candidates.sort_by_key(|node| node.id);
    if let Some(selector) = agent_id.map(str::trim).filter(|value| !value.is_empty()) {
        return candidates
            .into_iter()
            .find(|node| {
                node.title == selector
                    || matches!(&node.kind, NodeKind::Agent(agent) if agent.agent_id == selector)
                    || node.id.0.to_string() == selector
            })
            .map(|node| node.id)
            .ok_or_else(|| format!("no embedded agent matches '{selector}'"));
    }
    candidates
        .first()
        .map(|node| node.id)
        .ok_or_else(|| "workflow has no embedded agent node".to_owned())
}

fn next(args: &mut impl Iterator<Item = String>, flag: &str) -> Result<String, String> {
    args.next()
        .ok_or_else(|| format!("missing value for {flag}\n{USAGE}"))
}
