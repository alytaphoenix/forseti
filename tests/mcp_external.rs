use std::sync::Arc;

use forseti::{
    broker::Broker,
    dispatch::RunServices,
    external::ExternalRuntime,
    model::{
        AgentDefinition, AgentMode, CommandTool, DefaultEffect, EndDefinition, NodeKind, Point,
        PortId, ReviewRequirements, RunId, StartDefinition, Workflow, WorkflowPolicy,
        WorkflowToolDefinition,
    },
    run::Runner,
    sdk::ForsetiClient,
    store::{CallStatus, Store},
};

fn tool() -> CommandTool {
    CommandTool {
        name: "echo".into(),
        description: "Echo JSON".into(),
        parameters: serde_json::json!({
            "type":"object",
            "properties":{"value":{"type":"string"}},
            "required":["value"],
            "additionalProperties":false
        }),
        program: "/bin/cat".into(),
        args: Vec::new(),
        working_dir: None,
        timeout_secs: 10,
    }
}

fn external_workflow() -> Workflow {
    let mut workflow = Workflow::default();
    workflow.policy = WorkflowPolicy {
        default_effect: DefaultEffect::Allow,
        ..WorkflowPolicy::default()
    };
    let chat = workflow.add_node(
        NodeKind::Chat {
            text: "hello".into(),
        },
        Point::default(),
        None,
    );
    let tool_node = workflow.add_node(NodeKind::Tool(tool()), Point { x: 0.0, y: 100.0 }, None);
    let agent = workflow.add_node(
        NodeKind::Agent(AgentDefinition {
            agent_id: "researcher".into(),
            mode: AgentMode::External,
            system_prompt: "work".into(),
            reviews: ReviewRequirements::default(),
            ..AgentDefinition::default()
        }),
        Point { x: 200.0, y: 0.0 },
        None,
    );
    let output = workflow.add_node(NodeKind::TextOutput, Point { x: 400.0, y: 0.0 }, None);
    workflow
        .connect(chat, PortId::Out, agent, PortId::In)
        .unwrap();
    workflow
        .connect(tool_node, PortId::Tools, agent, PortId::Tools)
        .unwrap();
    workflow
        .connect(agent, PortId::Out, output, PortId::In)
        .unwrap();
    workflow
}

fn orchestrator_workflow() -> Workflow {
    let mut workflow = Workflow::default();
    workflow.policy = WorkflowPolicy {
        default_effect: DefaultEffect::Allow,
        ..WorkflowPolicy::default()
    };
    let chat = workflow.add_node(
        NodeKind::Chat {
            text: "hello coordinator".into(),
        },
        Point::default(),
        None,
    );
    let tool_node = workflow.add_node(NodeKind::Tool(tool()), Point { x: 0.0, y: 100.0 }, None);
    let coordinator = workflow.add_node(
        NodeKind::Agent(AgentDefinition {
            agent_id: "orchestrator".into(),
            mode: AgentMode::Orchestrator,
            system_prompt: "coordinate".into(),
            reviews: ReviewRequirements::default(),
            ..AgentDefinition::default()
        }),
        Point { x: 200.0, y: 0.0 },
        None,
    );
    let worker = workflow.add_node(
        NodeKind::Agent(AgentDefinition {
            agent_id: "researcher".into(),
            mode: AgentMode::External,
            system_prompt: "research".into(),
            reviews: ReviewRequirements::default(),
            ..AgentDefinition::default()
        }),
        Point { x: 200.0, y: 160.0 },
        None,
    );
    let output = workflow.add_node(NodeKind::TextOutput, Point { x: 400.0, y: 0.0 }, None);
    workflow
        .connect(chat, PortId::Out, coordinator, PortId::In)
        .unwrap();
    workflow
        .connect(coordinator, PortId::Out, output, PortId::In)
        .unwrap();
    workflow
        .connect(tool_node, PortId::Tools, worker, PortId::Tools)
        .unwrap();
    workflow
}

fn contract_review_workflow(
    reviewer: forseti::model::ReviewerKind,
    plan: forseti::model::ReviewMode,
    diff: forseti::model::ReviewMode,
) -> Workflow {
    let mut workflow = external_workflow();
    let chat = workflow
        .nodes
        .values()
        .find_map(|node| matches!(node.kind, NodeKind::Chat { .. }).then_some(node.id))
        .unwrap();
    let agent = workflow
        .nodes
        .values()
        .find_map(|node| match &node.kind {
            NodeKind::Agent(agent) if agent.agent_id == "researcher" => Some(node.id),
            _ => None,
        })
        .unwrap();
    workflow.edges.retain(|edge| {
        !(edge.from == chat && edge.to == agent && edge.to_port == PortId::In)
    });
    let contract = workflow.add_node(
        NodeKind::Contract(forseti::model::ContractDefinition {
            sections: vec![
                forseti::model::ContractSection::Input,
                forseti::model::ContractSection::Static("Follow the contract.".into()),
            ],
            reviews: ReviewRequirements {
                plan,
                diff,
                reviewer,
                reviewer_agent_id: Some("reviewer".into()),
            },
        }),
        Point { x: 100.0, y: -100.0 },
        None,
    );
    workflow.connect(chat, PortId::Out, contract, PortId::In).unwrap();
    workflow.connect(contract, PortId::Out, agent, PortId::In).unwrap();
    workflow.add_node(
        NodeKind::Agent(AgentDefinition {
            agent_id: "reviewer".into(),
            mode: AgentMode::External,
            system_prompt: "review".into(),
            ..AgentDefinition::default()
        }),
        Point { x: 200.0, y: -100.0 },
        None,
    );
    workflow
}

async fn spawn_client(store: &Store, run_id: RunId, agent_id: &str) -> ForsetiClient {
    ForsetiClient::spawn(mcp_env_command(store.path(), run_id, agent_id))
        .await
        .unwrap()
}

fn git(dir: &std::path::Path, args: &[&str]) {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn init_git(dir: &std::path::Path) {
    git(dir, &["init"]);
    git(dir, &["config", "user.email", "review@example.com"]);
    git(dir, &["config", "user.name", "Review Test"]);
    std::fs::write(dir.join(".gitignore"), "runtime.redb\n").unwrap();
    std::fs::write(dir.join("file.txt"), "before\n").unwrap();
    git(dir, &["add", ".gitignore", "file.txt"]);
    git(dir, &["commit", "-m", "before"]);
    std::fs::write(dir.join("file.txt"), "after\n").unwrap();
}

fn mcp_env_command(
    database: &std::path::Path,
    run_id: RunId,
    agent_id: &str,
) -> tokio::process::Command {
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_forseti-mcp"));
    command.env("FORSETI_DATABASE", database);
    command.env("FORSETI_RUN_ID", run_id.0.to_string());
    command.env("FORSETI_AGENT_ID", agent_id);
    command
}

async fn start_runtime(
    workflow: Workflow,
    dir: &std::path::Path,
) -> (Arc<Store>, RunId, ExternalRuntime) {
    let store = Store::open(dir.join("runtime.redb")).unwrap();
    let runner = Runner::new(workflow.clone(), dir.to_path_buf()).unwrap();
    let record = store
        .create_run(None, dir.to_path_buf(), workflow, Some(runner))
        .unwrap();
    let broker = Arc::new(Broker::new(store.clone()));
    let runtime = ExternalRuntime::new(
        store.clone(),
        RunServices {
            run_id: record.id,
            dispatcher: broker,
        },
    );
    let _ = runtime.pump(record.id).await.unwrap();
    (store, record.id, runtime)
}

#[tokio::test]
async fn contract_review_agent_plan_review_chain_unfreezes_tools() {
    let dir = tempfile::tempdir().unwrap();
    let workflow = contract_review_workflow(
        forseti::model::ReviewerKind::Agent,
        forseti::model::ReviewMode::Required,
        forseti::model::ReviewMode::Off,
    );
    let (store, run_id, _runtime) = start_runtime(workflow, dir.path()).await;
    let mut target = spawn_client(&store, run_id, "researcher").await;
    let mut reviewer = spawn_client(&store, run_id, "reviewer").await;
    let tasks = target.current_tasks().await.unwrap();
    let task_id = tasks.structured_content.unwrap()["tasks"][0]["task_id"]
        .as_str()
        .unwrap()
        .parse::<uuid::Uuid>()
        .unwrap();
    let plan = target
        .submit_plan(task_id, "line one\nline two")
        .await
        .unwrap();
    assert_ne!(plan.is_error, Some(true), "{plan:?}");
    let review_id = plan.structured_content.unwrap()["review_id"]
        .as_str()
        .unwrap()
        .parse::<uuid::Uuid>()
        .unwrap();
    let requests = reviewer.current_tasks().await.unwrap();
    let requests = requests.structured_content.unwrap();
    assert_eq!(requests["review_requests"].as_array().unwrap().len(), 1);
    assert_eq!(requests["review_requests"][0]["artifact_text"], "line one\nline two");
    assert_eq!(requests["review_requests"][0]["version"], 1);

    let denied = target
        .call_tool(
            "forseti_resolve_review",
            serde_json::json!({"review_id": review_id, "approved": true}),
        )
        .await
        .unwrap();
    assert_eq!(denied.is_error, Some(true), "{denied:?}");
    let approved = reviewer
        .call_tool(
            "forseti_resolve_review",
            serde_json::json!({"review_id": review_id, "approved": true}),
        )
        .await
        .unwrap();
    assert_ne!(approved.is_error, Some(true), "{approved:?}");
    assert_eq!(
        store.load_task(forseti::model::TaskId(task_id)).unwrap().stage,
        forseti::task::TaskStage::Active
    );
    let review = store
        .load_review(forseti::review::ReviewId(review_id))
        .unwrap();
    assert_eq!(review.status, forseti::review::ReviewStatus::Approved);
    assert!(review.agent_review.unwrap().approved);
    let allowed = target
        .call_tool(
            "echo",
            serde_json::json!({"task_id": task_id, "arguments": {"value": "after review"}}),
        )
        .await
        .unwrap();
    assert_ne!(allowed.is_error, Some(true), "{allowed:?}");
    let requests = reviewer.current_tasks().await.unwrap();
    assert_eq!(
        requests.structured_content.unwrap()["review_requests"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
    target.close().await.unwrap();
    reviewer.close().await.unwrap();
}

#[tokio::test]
async fn contract_review_agent_then_human_diff_review_waits_for_human() {
    let dir = tempfile::tempdir().unwrap();
    init_git(dir.path());
    let workflow = contract_review_workflow(
        forseti::model::ReviewerKind::AgentThenHuman,
        forseti::model::ReviewMode::Off,
        forseti::model::ReviewMode::Required,
    );
    let (store, run_id, runtime) = start_runtime(workflow, dir.path()).await;
    let mut target = spawn_client(&store, run_id, "researcher").await;
    let mut reviewer = spawn_client(&store, run_id, "reviewer").await;
    let tasks = target.current_tasks().await.unwrap();
    let task_id = tasks.structured_content.unwrap()["tasks"][0]["task_id"]
        .as_str()
        .unwrap()
        .parse::<uuid::Uuid>()
        .unwrap();
    let diff = target.submit_diff(task_id).await.unwrap();
    assert_ne!(diff.is_error, Some(true), "{diff:?}");
    let review_id = diff.structured_content.unwrap()["review_id"]
        .as_str()
        .unwrap()
        .parse::<uuid::Uuid>()
        .unwrap();
    let approved = reviewer
        .call_tool(
            "forseti_resolve_review",
            serde_json::json!({"review_id": review_id, "approved": true, "note": "looks good"}),
        )
        .await
        .unwrap();
    assert_ne!(approved.is_error, Some(true), "{approved:?}");
    let review = store
        .load_review(forseti::review::ReviewId(review_id))
        .unwrap();
    assert_eq!(review.status, forseti::review::ReviewStatus::Pending);
    assert!(review.agent_review.unwrap().approved);
    assert_eq!(
        store.load_task(forseti::model::TaskId(task_id)).unwrap().stage,
        forseti::task::TaskStage::WaitingDiffReview
    );
    let duplicate = reviewer
        .call_tool(
            "forseti_resolve_review",
            serde_json::json!({"review_id": review_id, "approved": true}),
        )
        .await
        .unwrap();
    assert_eq!(duplicate.is_error, Some(true), "{duplicate:?}");
    runtime
        .resolve_review(
            run_id,
            forseti::model::TaskId(task_id),
            forseti::review::ReviewId(review_id),
            true,
            "",
        )
        .await
        .unwrap();
    assert_eq!(
        store
            .load_review(forseti::review::ReviewId(review_id))
            .unwrap()
            .status,
        forseti::review::ReviewStatus::Approved
    );
    let completed = target.complete(task_id, "final result").await.unwrap();
    assert_ne!(completed.is_error, Some(true), "{completed:?}");
    assert_eq!(
        store.load_task(forseti::model::TaskId(task_id)).unwrap().stage,
        forseti::task::TaskStage::Succeeded
    );
    target.close().await.unwrap();
    reviewer.close().await.unwrap();
}

#[tokio::test]
async fn contract_review_agent_changes_requested_revises_and_unresolved_thread_blocks() {
    let dir = tempfile::tempdir().unwrap();
    let workflow = contract_review_workflow(
        forseti::model::ReviewerKind::Agent,
        forseti::model::ReviewMode::Required,
        forseti::model::ReviewMode::Off,
    );
    let (store, run_id, _runtime) = start_runtime(workflow, dir.path()).await;
    let mut target = spawn_client(&store, run_id, "researcher").await;
    let mut reviewer = spawn_client(&store, run_id, "reviewer").await;
    let tasks = target.current_tasks().await.unwrap();
    let task_id = tasks.structured_content.unwrap()["tasks"][0]["task_id"]
        .as_str()
        .unwrap()
        .parse::<uuid::Uuid>()
        .unwrap();
    let plan = target.submit_plan(task_id, "line one\nline two").await.unwrap();
    let review_id = plan.structured_content.unwrap()["review_id"]
        .as_str()
        .unwrap()
        .parse::<uuid::Uuid>()
        .unwrap();
    let opened = forseti::review::open_thread(
        &store,
        forseti::review::ReviewId(review_id),
        forseti::review::ReviewAnchor::PlanLine { line: 2 },
        "why line two?",
    )
    .unwrap();
    let blocked = reviewer
        .call_tool(
            "forseti_resolve_review",
            serde_json::json!({"review_id": review_id, "approved": true}),
        )
        .await
        .unwrap();
    assert_eq!(blocked.is_error, Some(true), "{blocked:?}");
    forseti::review::resolve_thread(
        &store,
        forseti::review::ReviewId(review_id),
        opened.threads[0].id,
    )
    .unwrap();
    let changes = reviewer
        .call_tool(
            "forseti_resolve_review",
            serde_json::json!({"review_id": review_id, "approved": false, "note": "revise"}),
        )
        .await
        .unwrap();
    assert_ne!(changes.is_error, Some(true), "{changes:?}");
    assert_eq!(
        store.load_task(forseti::model::TaskId(task_id)).unwrap().stage,
        forseti::task::TaskStage::Active
    );
    let second = target.submit_plan(task_id, "line one\nline two revised").await.unwrap();
    let second_id = second.structured_content.unwrap()["review_id"]
        .as_str()
        .unwrap()
        .parse::<uuid::Uuid>()
        .unwrap();
    let second_record = store
        .load_review(forseti::review::ReviewId(second_id))
        .unwrap();
    for thread in &second_record.threads {
        if thread.status != forseti::review::ThreadStatus::Resolved {
            forseti::review::resolve_thread(
                &store,
                forseti::review::ReviewId(second_id),
                thread.id,
            )
            .unwrap();
        }
    }
    let requests = reviewer.current_tasks().await.unwrap();
    let requests = requests.structured_content.unwrap();
    assert_eq!(requests["review_requests"].as_array().unwrap().len(), 1);
    assert_eq!(requests["review_requests"][0]["review_id"], second_id.to_string());
    assert_eq!(requests["review_requests"][0]["version"], 2);
    let approved = reviewer
        .call_tool(
            "forseti_resolve_review",
            serde_json::json!({"review_id": second_id, "approved": true}),
        )
        .await
        .unwrap();
    assert_ne!(approved.is_error, Some(true), "{approved:?}");
    assert_eq!(
        store
            .load_review(forseti::review::ReviewId(second_id))
            .unwrap()
            .status,
        forseti::review::ReviewStatus::Approved
    );
    target.close().await.unwrap();
    reviewer.close().await.unwrap();
}

#[tokio::test]
async fn contract_review_human_review_ignores_retained_agent_assignment() {
    let dir = tempfile::tempdir().unwrap();
    let workflow = contract_review_workflow(
        forseti::model::ReviewerKind::Human,
        forseti::model::ReviewMode::Required,
        forseti::model::ReviewMode::Off,
    );
    let (store, run_id, _runtime) = start_runtime(workflow, dir.path()).await;
    let mut target = spawn_client(&store, run_id, "researcher").await;
    let mut reviewer = spawn_client(&store, run_id, "reviewer").await;
    let tasks = target.current_tasks().await.unwrap();
    let task_id = tasks.structured_content.unwrap()["tasks"][0]["task_id"]
        .as_str()
        .unwrap()
        .parse::<uuid::Uuid>()
        .unwrap();
    let plan = target.submit_plan(task_id, "line one").await.unwrap();
    let review_id = plan.structured_content.unwrap()["review_id"]
        .as_str()
        .unwrap()
        .parse::<uuid::Uuid>()
        .unwrap();
    let requests = reviewer.current_tasks().await.unwrap();
    assert_eq!(
        requests.structured_content.unwrap()["review_requests"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
    forseti::review::resolve(
        &store,
        forseti::model::TaskId(task_id),
        forseti::review::ReviewId(review_id),
        true,
        "",
    )
    .unwrap();
    assert_eq!(
        store
            .load_review(forseti::review::ReviewId(review_id))
            .unwrap()
            .status,
        forseti::review::ReviewStatus::Approved
    );
    target.close().await.unwrap();
    reviewer.close().await.unwrap();
}

#[tokio::test]
async fn external_agent_tool_call_completes_graph() {
    let dir = tempfile::tempdir().unwrap();
    let (store, run_id, runtime) = start_runtime(external_workflow(), dir.path()).await;
    let database = store.path().to_path_buf();
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_forseti-mcp"));
    command.args([
        "--database",
        database.to_string_lossy().as_ref(),
        "--run-id",
        &run_id.0.to_string(),
        "--agent-id",
        "researcher",
    ]);
    let mut client = ForsetiClient::spawn(command).await.unwrap();
    let tools = client.list_tools().await.unwrap();
    assert!(tools.tools.iter().any(|tool| tool.name == "echo"));
    assert!(
        tools
            .tools
            .iter()
            .any(|tool| tool.name == "forseti_current_tasks")
    );
    let response = client.current_tasks().await.unwrap();
    let body = response.structured_content.unwrap();
    let task = body["tasks"].as_array().unwrap().first().unwrap().clone();
    assert_eq!(task["agent_id"], "researcher");
    let task_id = task["task_id"]
        .as_str()
        .unwrap()
        .parse::<uuid::Uuid>()
        .unwrap();
    let result = client
        .call_tool(
            "echo",
            serde_json::json!({
                "task_id": task_id,
                "arguments": {"value": "hello"}
            }),
        )
        .await
        .unwrap();
    assert_ne!(result.is_error, Some(true), "{result:?}");
    let output = result
        .content
        .iter()
        .filter_map(|content| content.as_text().map(|text| text.text.as_str()))
        .collect::<String>();
    assert!(output.contains("hello"));
    let complete = client
        .complete(task_id, "external agent completed")
        .await
        .unwrap();
    assert_ne!(complete.is_error, Some(true));
    client.close().await.unwrap();
    let run = store.load_run(run_id).unwrap();
    assert_eq!(run.lifecycle, forseti::store::RunLifecycle::Completed);
    let output = run
        .workflow
        .nodes
        .values()
        .find(|node| matches!(node.kind, NodeKind::TextOutput))
        .unwrap();
    let runner = run.external_runner.unwrap();
    let received = runner.node_run(output.id).unwrap().received[0]
        .value
        .clone();
    assert!(
        matches!(received.as_ref(), forseti::model::Value::Text(text) if text == "external agent completed")
    );
    let calls = store.list_calls(run_id).unwrap();
    assert_eq!(calls[0].status, CallStatus::Succeeded);
    runtime.recover(run_id).unwrap();
}

#[tokio::test]
async fn orchestrator_discovers_workers_and_controls_delegation_end_to_end() {
    let dir = tempfile::tempdir().unwrap();
    let (store, run_id, _runtime) = start_runtime(orchestrator_workflow(), dir.path()).await;
    let database = store.path().to_path_buf();
    let exact_text = "researcher completed the task";
    let flow = async {
        let mut coordinator =
            ForsetiClient::spawn(mcp_env_command(&database, run_id, "orchestrator"))
                .await
                .unwrap();
        let tools = coordinator.list_tools().await.unwrap();
        assert!(
            tools
                .tools
                .iter()
                .any(|tool| tool.name == "forseti_orchestrator_workers"),
            "coordinator must see the worker discovery tool"
        );
        let discovery = coordinator
            .call_tool("forseti_orchestrator_workers", serde_json::json!({}))
            .await
            .unwrap();
        assert_ne!(discovery.is_error, Some(true), "{discovery:?}");
        assert_eq!(
            discovery
                .structured_content
                .expect("worker discovery payload"),
            serde_json::json!({
                "workers": [{
                    "agent_id": "researcher",
                    "instructions": "research",
                    "tools": ["echo"]
                }]
            })
        );

        let current = coordinator.current_tasks().await.unwrap();
        let coordinator_task = current.structured_content.expect("coordinator tasks")["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|task| task["agent_id"] == "orchestrator" && task["stage"] == "active")
            .cloned()
            .expect("active coordinator task");
        let coordinator_task_id = coordinator_task["task_id"]
            .as_str()
            .unwrap()
            .parse::<uuid::Uuid>()
            .unwrap();

        let self_delegate = coordinator
            .delegate(
                Some(coordinator_task_id),
                serde_json::json!({
                    "title": "self",
                    "instructions": "must fail",
                    "agent_ids": ["orchestrator"],
                    "flow": "parallel"
                }),
            )
            .await
            .unwrap();
        assert_eq!(self_delegate.is_error, Some(true), "{self_delegate:?}");
        let self_error = self_delegate
            .content
            .iter()
            .filter_map(|content| content.as_text().map(|text| text.text.as_str()))
            .collect::<String>();
        assert!(
            self_error.contains("orchestrator cannot be a delegation worker"),
            "{self_error}"
        );

        let delegated = coordinator
            .delegate(
                Some(coordinator_task_id),
                serde_json::json!({
                    "title": "research",
                    "instructions": "Find the answer",
                    "agent_ids": ["researcher"],
                    "flow": "parallel"
                }),
            )
            .await
            .unwrap();
        assert_ne!(delegated.is_error, Some(true), "{delegated:?}");
        let group_id = delegated.structured_content.expect("delegation result")["group_id"]
            .as_str()
            .unwrap()
            .parse::<uuid::Uuid>()
            .unwrap();

        let mut worker = ForsetiClient::spawn(mcp_env_command(&database, run_id, "researcher"))
            .await
            .unwrap();
        let worker_tools = worker.list_tools().await.unwrap();
        assert!(
            !worker_tools
                .tools
                .iter()
                .any(|tool| tool.name == "forseti_orchestrator_workers"),
            "workers must not see coordinator discovery"
        );
        assert!(worker_tools.tools.iter().any(|tool| tool.name == "echo"));
        let forbidden = worker
            .call_tool(
                "forseti_delegate",
                serde_json::json!({
                    "parent_task_id": coordinator_task_id,
                    "title": "worker delegation",
                    "instructions": "must fail",
                    "agent_ids": ["researcher"],
                    "flow": "parallel"
                }),
            )
            .await
            .unwrap();
        assert_eq!(forbidden.is_error, Some(true));
        let forbidden_text = forbidden
            .content
            .iter()
            .filter_map(|content| content.as_text().map(|text| text.text.as_str()))
            .collect::<String>();
        assert_eq!(
            forbidden_text,
            "only the orchestrator may control delegation"
        );

        let worker_tasks = worker.current_tasks().await.unwrap();
        let worker_task = worker_tasks.structured_content.expect("worker tasks")["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|task| task["agent_id"] == "researcher" && task["stage"] == "active")
            .cloned()
            .expect("active worker task");
        let worker_task_id = worker_task["task_id"]
            .as_str()
            .unwrap()
            .parse::<uuid::Uuid>()
            .unwrap();
        let completed = worker.complete(worker_task_id, exact_text).await.unwrap();
        assert_ne!(completed.is_error, Some(true), "{completed:?}");
        worker.close().await.unwrap();

        let collected = coordinator
            .collect_tasks(coordinator_task_id, group_id, true)
            .await
            .unwrap();
        assert_ne!(collected.is_error, Some(true), "{collected:?}");
        let collection = collected.structured_content.expect("collection result");
        assert_eq!(
            collection["members"][0]["result"]["Ok"],
            serde_json::json!(exact_text)
        );
        let collected_text = collection["members"][0]["result"]["Ok"].as_str().unwrap();
        let finished = coordinator
            .complete(coordinator_task_id, collected_text)
            .await
            .unwrap();
        assert_ne!(finished.is_error, Some(true), "{finished:?}");
        coordinator.close().await.unwrap();
    };
    tokio::time::timeout(std::time::Duration::from_secs(20), flow)
        .await
        .expect("orchestrator MCP flow timed out");
    let run = store.load_run(run_id).unwrap();
    assert_eq!(run.lifecycle, forseti::store::RunLifecycle::Completed);
    let output = run
        .workflow
        .nodes
        .values()
        .find(|node| matches!(node.kind, NodeKind::TextOutput))
        .unwrap();
    let runner = run.external_runner.as_ref().unwrap();
    let received = runner.node_run(output.id).unwrap().received[0]
        .value
        .clone();
    assert!(matches!(received.as_ref(), forseti::model::Value::Text(text) if text == exact_text));
}

#[tokio::test]
async fn current_tasks_pumps_due_delegation_and_wrong_calls_are_tool_errors() {
    let dir = tempfile::tempdir().unwrap();
    let (store, run_id, runtime) = start_runtime(external_workflow(), dir.path()).await;
    runtime
        .delegate(
            run_id,
            None,
            forseti::external::DelegateSpec {
                title: "scheduled".into(),
                instructions: "run later".into(),
                agent_ids: vec!["researcher".into()],
                flow: forseti::model::GroupFlow::Sequential,
                start: forseti::model::StartPolicy::ScheduledAt(0),
                reviews: ReviewRequirements::default(),
            },
        )
        .await
        .unwrap();
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_forseti-mcp"));
    command.args([
        "--database",
        store.path().to_string_lossy().as_ref(),
        "--run-id",
        &run_id.0.to_string(),
        "--agent-id",
        "researcher",
    ]);
    let mut client = ForsetiClient::spawn(command).await.unwrap();
    let response = client.current_tasks().await.unwrap();
    let tasks = response.structured_content.unwrap()["tasks"]
        .as_array()
        .unwrap()
        .clone();
    assert!(
        tasks
            .iter()
            .any(|task| task["title"] == "scheduled" && task["stage"] == "active"),
        "current_tasks did not pump the due group: {tasks:?}"
    );
    let wrong_task = client
        .call_tool(
            "echo",
            serde_json::json!({
                "task_id": uuid::Uuid::new_v4(),
                "arguments": {"value": "wrong"}
            }),
        )
        .await
        .unwrap();
    assert_eq!(wrong_task.is_error, Some(true), "{wrong_task:?}");
    let task_id = tasks.iter().find(|task| task["stage"] == "active").unwrap()["task_id"]
        .as_str()
        .unwrap()
        .parse::<uuid::Uuid>()
        .unwrap();
    let unknown = client
        .call_tool(
            "not_connected",
            serde_json::json!({"task_id": task_id, "arguments": {}}),
        )
        .await
        .unwrap();
    assert_eq!(unknown.is_error, Some(true), "{unknown:?}");
    client.close().await.unwrap();
}

#[tokio::test]
async fn denied_policy_never_spawns_process() {
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("spawned");
    let mut workflow = external_workflow();
    workflow.policy = WorkflowPolicy::default();
    if let Some(NodeKind::Tool(tool)) = workflow
        .nodes
        .values_mut()
        .find(|node| matches!(node.kind, NodeKind::Tool(_)))
        .map(|node| &mut node.kind)
    {
        tool.program = "/bin/sh".into();
        tool.args = vec![
            "-c".into(),
            format!("printf spawned > {}", marker.display()),
        ];
    }
    let (store, run_id, _runtime) = start_runtime(workflow, dir.path()).await;
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_forseti-mcp"));
    command.args([
        "--database",
        store.path().to_string_lossy().as_ref(),
        "--run-id",
        &run_id.0.to_string(),
        "--agent-id",
        "researcher",
    ]);
    let mut client = ForsetiClient::spawn(command).await.unwrap();
    let response = client.current_tasks().await.unwrap();
    let task = response.structured_content.unwrap()["tasks"][0].clone();
    let task_id = task["task_id"]
        .as_str()
        .unwrap()
        .parse::<uuid::Uuid>()
        .unwrap();
    let result = client
        .call_tool(
            "echo",
            serde_json::json!({
                "task_id": task_id,
                "arguments": {"value": "denied"}
            }),
        )
        .await
        .unwrap();
    assert_eq!(result.is_error, Some(true));
    assert!(!marker.exists(), "denied policy spawned a process");
    client.close().await.unwrap();
}

#[tokio::test]
async fn plan_review_freeze_and_feedback_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let mut workflow = external_workflow();
    if let Some(node) = workflow
        .nodes
        .values_mut()
        .find(|node| matches!(node.kind, NodeKind::Agent(_)))
    {
        if let NodeKind::Agent(agent) = &mut node.kind {
            agent.reviews.plan = forseti::model::ReviewMode::Required;
        }
    }
    let (store, run_id, _runtime) = start_runtime(workflow, dir.path()).await;
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_forseti-mcp"));
    command.args([
        "--database",
        store.path().to_string_lossy().as_ref(),
        "--run-id",
        &run_id.0.to_string(),
        "--agent-id",
        "researcher",
    ]);
    let mut client = ForsetiClient::spawn(command).await.unwrap();
    let response = client.current_tasks().await.unwrap();
    let task = response.structured_content.unwrap()["tasks"][0].clone();
    let task_id = task["task_id"]
        .as_str()
        .unwrap()
        .parse::<uuid::Uuid>()
        .unwrap();
    let frozen = client
        .call_tool(
            "echo",
            serde_json::json!({
                "task_id": task_id,
                "arguments": {"value": "too early"}
            }),
        )
        .await
        .unwrap();
    assert_eq!(frozen.is_error, Some(true));
    let plan = client
        .submit_plan(task_id, "line one\nline two")
        .await
        .unwrap();
    assert_ne!(plan.is_error, Some(true), "{plan:?}");
    let review_id = plan.structured_content.unwrap()["review_id"]
        .as_str()
        .unwrap()
        .parse::<uuid::Uuid>()
        .unwrap();
    forseti::review::add_comment(
        &store,
        forseti::review::ReviewId(review_id),
        forseti::review::ReviewAnchor::PlanLine { line: 2 },
        "expand line two",
    )
    .unwrap();
    forseti::review::resolve(
        &store,
        forseti::model::TaskId(task_id),
        forseti::review::ReviewId(review_id),
        false,
        "revise",
    )
    .unwrap();
    let feedback = client.current_tasks().await.unwrap();
    let feedback = feedback.structured_content.unwrap();
    assert!(
        feedback["tasks"][0]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|message| message["body"]
                .as_str()
                .is_some_and(|body| body.contains("expand line two")))
    );
    let plan2 = client
        .submit_plan(task_id, "line one\nline two expanded")
        .await
        .unwrap();
    let review2 = plan2.structured_content.unwrap()["review_id"]
        .as_str()
        .unwrap()
        .parse::<uuid::Uuid>()
        .unwrap();
    // carried threads must be acknowledged on the new version before approval
    let review2_record = store
        .load_review(forseti::review::ReviewId(review2))
        .unwrap();
    for thread in &review2_record.threads {
        forseti::review::resolve_thread(&store, forseti::review::ReviewId(review2), thread.id)
            .unwrap();
    }
    forseti::review::resolve(
        &store,
        forseti::model::TaskId(task_id),
        forseti::review::ReviewId(review2),
        true,
        "",
    )
    .unwrap();
    let allowed = client
        .call_tool(
            "echo",
            serde_json::json!({
                "task_id": task_id,
                "arguments": {"value": "approved"}
            }),
        )
        .await
        .unwrap();
    assert_ne!(allowed.is_error, Some(true), "{allowed:?}");
    client.close().await.unwrap();
}

#[tokio::test]
async fn approval_never_spawns_before_decision() {
    let dir = tempfile::tempdir().unwrap();
    let mut workflow = external_workflow();
    workflow.policy = WorkflowPolicy {
        default_effect: DefaultEffect::Deny,
        rules: vec![forseti::model::PolicyRule {
            id: "approve-echo".into(),
            agent_ids: vec!["researcher".into()],
            tool_names: vec!["echo".into()],
            argument_schema: serde_json::json!({"type":"object"}),
            effect: forseti::model::RuleEffect::RequireApproval,
        }],
        ..WorkflowPolicy::default()
    };
    let (store, run_id, runtime) = start_runtime(workflow, dir.path()).await;
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_forseti-mcp"));
    command.args([
        "--database",
        store.path().to_string_lossy().as_ref(),
        "--run-id",
        &run_id.0.to_string(),
        "--agent-id",
        "researcher",
    ]);
    let mut client = ForsetiClient::spawn(command).await.unwrap();
    let response = client.current_tasks().await.unwrap();
    let task = response.structured_content.unwrap()["tasks"][0].clone();
    let task_id = task["task_id"]
        .as_str()
        .unwrap()
        .parse::<uuid::Uuid>()
        .unwrap();
    forseti::task::send_user_message(
        &store,
        run_id,
        forseti::model::TaskId(task_id),
        "interactive follow-up",
    )
    .unwrap();
    let with_chat = client.current_tasks().await.unwrap();
    assert!(
        with_chat.structured_content.unwrap()["tasks"][0]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|message| message["body"] == "interactive follow-up")
    );
    let approver = {
        let store = store.clone();
        tokio::spawn(async move {
            for _ in 0..40 {
                let approvals = store.list_approvals(run_id).unwrap();
                if let Some(approval) = approvals.first() {
                    assert_eq!(approval.status, forseti::store::ApprovalStatus::Pending);
                    let calls = store.list_calls(run_id).unwrap();
                    assert_eq!(calls[0].status, CallStatus::PendingApproval);
                    assert!(calls[0].result.is_none());
                    store.resolve_approval(run_id, approval.id, true).unwrap();
                    return;
                }
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            panic!("approval was never requested");
        })
    };
    let result = client
        .call_tool(
            "echo",
            serde_json::json!({
                "task_id": task_id,
                "arguments": {"value": "approved"}
            }),
        )
        .await
        .unwrap();
    approver.await.unwrap();
    assert_ne!(result.is_error, Some(true));
    client.complete(task_id, "approved").await.unwrap();
    client.close().await.unwrap();
    assert_eq!(
        store.list_calls(run_id).unwrap()[0].status,
        CallStatus::Succeeded
    );
    let _ = runtime;
}

#[tokio::test]
async fn workflow_tool_listing_and_call_returns_end_output() {
    let dir = tempfile::tempdir().unwrap();
    let child_path = dir.path().join("child.forseti.json");
    let mut child = Workflow::default();
    let input = child.add_node(
        NodeKind::Start(StartDefinition::default()),
        Point::default(),
        None,
    );
    let output = child.add_node(
        NodeKind::End(EndDefinition::default()),
        Point { x: 200.0, y: 0.0 },
        None,
    );
    child
        .connect(input, PortId::Out, output, PortId::In)
        .unwrap();
    forseti::files::save_workflow(&child_path, &child).unwrap();

    let mut workflow = Workflow::default();
    workflow.policy = WorkflowPolicy {
        default_effect: DefaultEffect::Allow,
        ..WorkflowPolicy::default()
    };
    let chat = workflow.add_node(
        NodeKind::Chat {
            text: "hello".into(),
        },
        Point::default(),
        None,
    );
    let tool_node = workflow.add_node(
        NodeKind::WorkflowTool(WorkflowToolDefinition {
            name: "summarize".into(),
            description: "Summarize text through a callable workflow".into(),
            path: child_path.clone(),
        }),
        Point { x: 0.0, y: 100.0 },
        None,
    );
    let agent = workflow.add_node(
        NodeKind::Agent(AgentDefinition {
            agent_id: "researcher".into(),
            mode: AgentMode::External,
            system_prompt: "work".into(),
            reviews: ReviewRequirements::default(),
            ..AgentDefinition::default()
        }),
        Point { x: 200.0, y: 0.0 },
        None,
    );
    let output_node = workflow.add_node(NodeKind::TextOutput, Point { x: 400.0, y: 0.0 }, None);
    workflow
        .connect(chat, PortId::Out, agent, PortId::In)
        .unwrap();
    workflow
        .connect(tool_node, PortId::Tools, agent, PortId::Tools)
        .unwrap();
    workflow
        .connect(agent, PortId::Out, output_node, PortId::In)
        .unwrap();
    let (store, run_id, _runtime) = start_runtime(workflow, dir.path()).await;

    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_forseti-mcp"));
    command.args([
        "--database",
        store.path().to_string_lossy().as_ref(),
        "--run-id",
        &run_id.0.to_string(),
        "--agent-id",
        "researcher",
    ]);
    let mut client = ForsetiClient::spawn(command).await.unwrap();
    let tools = client.list_tools().await.unwrap();
    let summarize = tools
        .tools
        .iter()
        .find(|tool| tool.name == "summarize")
        .expect("workflow tool listed");
    let schema = serde_json::to_value(&summarize.input_schema).expect("schema value");
    // Every typed Start input has an optional argument; no argument is required.
    assert_eq!(schema["required"], serde_json::json!([]));
    assert_eq!(schema["additionalProperties"], serde_json::json!(false));
    for argument in ["input", "file", "image"] {
        assert_eq!(
            schema["properties"][argument]["type"], "string",
            "{argument} is a string argument: {schema}"
        );
    }
    assert!(
        schema["properties"]["data"].is_object(),
        "the JSON input is advertised: {schema}"
    );
    assert_eq!(
        schema["properties"]["data"].get("type"),
        None,
        "data accepts any JSON value: {schema}"
    );
    assert_eq!(
        schema["properties"]
            .as_object()
            .expect("argument map")
            .len(),
        4,
        "only input, file, image and data are advertised: {schema}"
    );

    let response = client.current_tasks().await.unwrap();
    let body = response.structured_content.unwrap();
    let task_id = body["tasks"].as_array().unwrap()[0]["task_id"]
        .as_str()
        .unwrap()
        .parse::<uuid::Uuid>()
        .unwrap();
    let result = client
        .call_tool(
            "summarize",
            serde_json::json!({
                "task_id": task_id,
                "arguments": {"input": "keep this"}
            }),
        )
        .await
        .unwrap();
    assert_ne!(result.is_error, Some(true), "{result:?}");
    let output_text = result
        .content
        .iter()
        .filter_map(|content| content.as_text().map(|text| text.text.as_str()))
        .collect::<String>();
    assert_eq!(output_text, "keep this");

    let children = store
        .list_runs()
        .unwrap()
        .into_iter()
        .filter(|run| run.parent.is_some())
        .collect::<Vec<_>>();
    assert_eq!(children.len(), 1);
    assert_eq!(
        children[0].lifecycle,
        forseti::store::RunLifecycle::Completed
    );
    assert_eq!(children[0].parent.expect("parent link").run_id, run_id);

    let complete = client.complete(task_id, "done").await.unwrap();
    assert_ne!(complete.is_error, Some(true));
    client.close().await.unwrap();
    assert_eq!(
        store.load_run(run_id).unwrap().lifecycle,
        forseti::store::RunLifecycle::Completed
    );
}

#[tokio::test]
async fn review_thread_reply_and_consultation_handoff() {
    let dir = tempfile::tempdir().unwrap();
    // researcher works under plan review; consultant is a second external
    // agent in the same run so it can connect and receive consultations
    let mut workflow = Workflow::default();
    workflow.policy = WorkflowPolicy {
        default_effect: DefaultEffect::Allow,
        ..WorkflowPolicy::default()
    };
    let chat = workflow.add_node(
        NodeKind::Chat {
            text: "hello".into(),
        },
        Point::default(),
        None,
    );
    let tool_node = workflow.add_node(NodeKind::Tool(tool()), Point { x: 0.0, y: 100.0 }, None);
    let researcher = workflow.add_node(
        NodeKind::Agent(AgentDefinition {
            agent_id: "researcher".into(),
            mode: AgentMode::External,
            system_prompt: "work".into(),
            reviews: ReviewRequirements {
                plan: forseti::model::ReviewMode::Required,
                diff: forseti::model::ReviewMode::Off,
                ..forseti::model::ReviewRequirements::default()
            },
            ..AgentDefinition::default()
        }),
        Point { x: 200.0, y: 0.0 },
        None,
    );
    let consultant = workflow.add_node(
        NodeKind::Agent(AgentDefinition {
            agent_id: "consultant".into(),
            mode: AgentMode::External,
            system_prompt: "advise".into(),
            ..AgentDefinition::default()
        }),
        Point { x: 300.0, y: 0.0 },
        None,
    );
    let output = workflow.add_node(NodeKind::TextOutput, Point { x: 400.0, y: 0.0 }, None);
    workflow
        .connect(chat, PortId::Out, researcher, PortId::In)
        .unwrap();
    workflow
        .connect(tool_node, PortId::Tools, researcher, PortId::Tools)
        .unwrap();
    workflow
        .connect(researcher, PortId::Out, consultant, PortId::In)
        .unwrap();
    workflow
        .connect(consultant, PortId::Out, output, PortId::In)
        .unwrap();
    let (store, run_id, _runtime) = start_runtime(workflow, dir.path()).await;
    let database = store.path().to_string_lossy().to_string();
    let run = run_id.0.to_string();

    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_forseti-mcp"));
    command.args([
        "--database",
        &database,
        "--run-id",
        &run,
        "--agent-id",
        "researcher",
    ]);
    let mut researcher = ForsetiClient::spawn(command).await.unwrap();
    let tasks = researcher.current_tasks().await.unwrap();
    let task_id = tasks.structured_content.unwrap()["tasks"][0]["task_id"]
        .as_str()
        .unwrap()
        .parse::<uuid::Uuid>()
        .unwrap();
    let plan = researcher
        .submit_plan(task_id, "line one\nline two")
        .await
        .unwrap();
    let review_id = plan.structured_content.unwrap()["review_id"]
        .as_str()
        .unwrap()
        .parse::<uuid::Uuid>()
        .unwrap();

    // the human opens a thread anchored to plan line 2
    let opened = forseti::review::open_thread(
        &store,
        forseti::review::ReviewId(review_id),
        forseti::review::ReviewAnchor::PlanLine { line: 2 },
        "expand line two",
    )
    .unwrap();
    let thread_id = opened.threads[0].id;

    // the agent sees the thread in its current_tasks review state
    let seen = researcher.current_tasks().await.unwrap();
    let body = seen.structured_content.unwrap();
    let threads = body["tasks"][0]["plan"]["threads"].as_array().unwrap();
    assert_eq!(threads.len(), 1);
    assert_eq!(threads[0]["status"], "open");
    assert_eq!(threads[0]["anchor_text"], "line two");

    // the agent replies through the new control tool
    let reply = researcher
        .call_tool(
            "forseti_reply_thread",
            serde_json::json!({
                "review_id": review_id,
                "thread_id": thread_id,
                "body": "expanded in v2"
            }),
        )
        .await
        .unwrap();
    assert_ne!(reply.is_error, Some(true), "{reply:?}");
    let after = store
        .load_review(forseti::review::ReviewId(review_id))
        .unwrap();
    assert_eq!(
        after.threads[0].status,
        forseti::review::ThreadStatus::Answered
    );

    // a different agent cannot reply while the thread is addressed to researcher
    let mut command2 = tokio::process::Command::new(env!("CARGO_BIN_EXE_forseti-mcp"));
    command2.args([
        "--database",
        &database,
        "--run-id",
        &run,
        "--agent-id",
        "consultant",
    ]);
    let mut consultant = ForsetiClient::spawn(command2).await.unwrap();
    let denied = consultant
        .call_tool(
            "forseti_reply_thread",
            serde_json::json!({
                "review_id": review_id,
                "thread_id": thread_id,
                "body": "not mine"
            }),
        )
        .await;
    assert!(
        denied.is_err(),
        "guard denies agents the thread is not addressed to: {denied:?}"
    );

    // reassignment hands the thread off with its full history
    forseti::review::reassign_thread(
        &store,
        forseti::review::ReviewId(review_id),
        thread_id,
        "consultant",
    )
    .unwrap();
    let consult = consultant.current_tasks().await.unwrap();
    let consult_body = consult.structured_content.unwrap();
    let consultations = consult_body["review_threads"].as_array().unwrap();
    assert_eq!(consultations.len(), 1);
    assert_eq!(
        consultations[0]["thread"]["thread_id"].as_str(),
        Some(thread_id.to_string().as_str())
    );
    assert_eq!(
        consultations[0]["thread"]["messages"]
            .as_array()
            .unwrap()
            .len(),
        2,
        "handoff carries the full thread history"
    );

    // the consultant can now reply, and the researcher can no longer
    let accepted = consultant
        .call_tool(
            "forseti_reply_thread",
            serde_json::json!({
                "review_id": review_id,
                "thread_id": thread_id,
                "body": "consultant reply"
            }),
        )
        .await
        .unwrap();
    assert_ne!(accepted.is_error, Some(true), "{accepted:?}");
    let revoked = researcher
        .call_tool(
            "forseti_reply_thread",
            serde_json::json!({
                "review_id": review_id,
                "thread_id": thread_id,
                "body": "too late"
            }),
        )
        .await;
    assert!(
        revoked.is_err(),
        "reassignment revokes the previous agent: {revoked:?}"
    );

    researcher.close().await.unwrap();
    consultant.close().await.unwrap();
}
