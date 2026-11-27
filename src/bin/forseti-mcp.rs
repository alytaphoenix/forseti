use std::{path::PathBuf, process::ExitCode};

use forseti::{external::ExternalRuntime, mcp::BrokerMcp, model::RunId, store::Store};
use rmcp::{ServiceExt, transport::io::stdio};

const USAGE: &str = "Usage: forseti-mcp --database <PATH> --run-id <UUID> --agent-id <ID>";

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("forseti-mcp: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let mut database = None;
    let mut run_id = None;
    let mut agent_id = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--help" | "-h" => {
                println!("{USAGE}");
                return Ok(());
            }
            "--database" => database = Some(PathBuf::from(next(&mut args, "--database")?)),
            "--run-id" => run_id = Some(next(&mut args, "--run-id")?),
            "--agent-id" => agent_id = Some(next(&mut args, "--agent-id")?),
            other => return Err(format!("unknown argument {other}\n{USAGE}")),
        }
    }
    let database = database.ok_or_else(|| format!("missing --database\n{USAGE}"))?;
    let run_id = run_id.ok_or_else(|| format!("missing --run-id\n{USAGE}"))?;
    let agent_id = agent_id.ok_or_else(|| format!("missing --agent-id\n{USAGE}"))?;
    let run_id = uuid::Uuid::parse_str(&run_id)
        .map(RunId)
        .map_err(|error| format!("invalid run id: {error}"))?;
    if agent_id.trim().is_empty() {
        return Err("agent id must not be empty".into());
    }
    let store = Store::open(&database).map_err(|error| error.to_string())?;
    let server = BrokerMcp::new(store.clone(), run_id, agent_id)?;
    let run = store.load_run(run_id).map_err(|error| error.to_string())?;
    let runtime = ExternalRuntime::new(
        store.clone(),
        forseti::dispatch::RunServices {
            run_id,
            dispatcher: server.broker.clone(),
        },
    );
    runtime.recover(run_id).map_err(|error| error.to_string())?;
    runtime
        .pump(run_id)
        .await
        .map_err(|error| error.to_string())?;
    let _ = run;
    let service = server
        .serve(stdio())
        .await
        .map_err(|error| error.to_string())?;
    service.waiting().await.map_err(|error| error.to_string())?;
    Ok(())
}

fn next(args: &mut impl Iterator<Item = String>, flag: &str) -> Result<String, String> {
    args.next()
        .ok_or_else(|| format!("missing value for {flag}\n{USAGE}"))
}
