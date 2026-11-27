use std::{path::PathBuf, time::Duration};

use forseti::sdk::ForsetiClient;
use serde_json::Value;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut database = None;
    let mut run_id = None;
    let mut agent_id = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--database" => database = args.next().map(PathBuf::from),
            "--run-id" => run_id = args.next(),
            "--agent-id" => agent_id = args.next(),
            other => return Err(format!("unknown argument {other}").into()),
        }
    }
    let database = database.ok_or("missing --database")?;
    let run_id = run_id.ok_or("missing --run-id")?;
    let agent_id = agent_id.ok_or("missing --agent-id")?;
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
    let mut task = first_task(&client).await?;
    let task_id = task
        .get("task_id")
        .and_then(Value::as_str)
        .ok_or("task id missing")?
        .parse::<uuid::Uuid>()?;
    let mut plan_version = 1;
    client
        .submit_plan(
            task_id,
            "# Plan\n1. Inspect the repository.\n2. Implement the change.",
        )
        .await?;
    loop {
        task = wait_for_review(&client, "plan").await?;
        match review_status(&task, "plan").as_deref() {
            Some("approved") => break,
            Some("changes_requested") => {
                plan_version += 1;
                client
                    .submit_plan(
                        task_id,
                        &format!("# Plan v{plan_version}\n1. Address reviewer feedback.\n2. Verify the result."),
                    )
                    .await?;
            }
            Some("pending") => {
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
            _ => return Err("plan review disappeared".into()),
        }
    }
    client.submit_diff(task_id).await?;
    loop {
        task = wait_for_review(&client, "diff").await?;
        match review_status(&task, "diff").as_deref() {
            Some("approved") => break,
            Some("changes_requested") => {
                client.submit_diff(task_id).await?;
            }
            _ => tokio::time::sleep(Duration::from_millis(250)).await,
        }
    }
    let result = client
        .complete(task_id, "reviewed change completed")
        .await?;
    if result.is_error == Some(true) {
        return Err(format!("completion failed: {result:?}").into());
    }
    client.close().await?;
    Ok(())
}

async fn first_task(client: &ForsetiClient) -> Result<Value, Box<dyn std::error::Error>> {
    let response = client.current_tasks().await?;
    response
        .structured_content
        .and_then(|body| body.get("tasks").and_then(Value::as_array).cloned())
        .and_then(|tasks| tasks.first().cloned())
        .ok_or_else(|| "no active task".into())
}

async fn wait_for_review(
    client: &ForsetiClient,
    kind: &str,
) -> Result<Value, Box<dyn std::error::Error>> {
    loop {
        if let Ok(task) = first_task(client).await {
            if task.get(kind).is_some_and(|review| !review.is_null()) {
                return Ok(task);
            }
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

fn review_status(task: &Value, kind: &str) -> Option<String> {
    task.get(kind)?.get("status")?.as_str().map(str::to_owned)
}
