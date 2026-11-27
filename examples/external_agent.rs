use std::path::PathBuf;

use forseti::sdk::ForsetiClient;
use serde_json::{Value, json};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut database = None;
    let mut run_id = None;
    let mut agent_id = None;
    let mut tool = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--database" => database = args.next().map(PathBuf::from),
            "--run-id" => run_id = args.next(),
            "--agent-id" => agent_id = args.next(),
            "--tool" => tool = args.next(),
            other => return Err(format!("unknown argument {other}").into()),
        }
    }
    let database = database.ok_or("missing --database")?;
    let run_id = run_id.ok_or("missing --run-id")?;
    let agent_id = agent_id.ok_or("missing --agent-id")?;
    let tool = tool.ok_or("missing --tool")?;
    let mcp = std::env::var("FORSETI_MCP").unwrap_or_else(|_| "target/debug/forseti-mcp".into());
    let mut command = tokio::process::Command::new(mcp);
    command.args([
        "--database",
        database.to_string_lossy().as_ref(),
        "--run-id",
        &run_id,
        "--agent-id",
        &agent_id,
    ]);
    let mut client = ForsetiClient::spawn(command).await?;
    let tasks = client.current_tasks().await?;
    let body = tasks
        .structured_content
        .ok_or("current_tasks returned no structure")?;
    let task = body
        .get("tasks")
        .and_then(Value::as_array)
        .and_then(|tasks| tasks.first())
        .ok_or("no active task")?
        .clone();
    println!("task: {}", serde_json::to_string_pretty(&task)?);
    let task_id = task
        .get("task_id")
        .and_then(Value::as_str)
        .ok_or("task id missing")?
        .parse::<uuid::Uuid>()?;
    let result = client
        .call_tool(
            &tool,
            json!({"task_id": task_id, "arguments": {"value": "external agent completed"}}),
        )
        .await?;
    println!(
        "tool: {}",
        result
            .content
            .iter()
            .filter_map(|block| block.as_text().map(|text| text.text.as_str()))
            .collect::<String>()
    );
    let completion = client.complete(task_id, "external agent completed").await?;
    if completion.is_error == Some(true) {
        return Err(format!("completion failed: {completion:?}").into());
    }
    client.close().await?;
    Ok(())
}
