use std::{collections::BTreeMap, path::Path, sync::Arc, time::Duration};

use forseti::{
    broker::Broker,
    dispatch::{RunServices, ToolDispatcher, ToolInvocation},
    external::{ExternalError, ExternalRuntime, PumpResult},
    files,
    model::{
        AgentDefinition, AgentMode, AgentTool, CodeStageDefinition, DefaultEffect, EndDefinition,
        GroupFlow, HumanGateParameter, NodeId, NodeKind, Point, PortId, Predicate,
        ReviewRequirements, RunId, StartDefinition, StartInput, StartInputKind, StartPolicy,
        StartSource, Workflow, WorkflowPolicy, WorkflowToolDefinition,
    },
    run::Runner,
    store::{CallStatus, RunLifecycle, Store, StoreError},
    task::{GroupRecord, TaskRecord, TaskStage},
};

fn child_workflow() -> Workflow {
    let mut workflow = Workflow::default();
    let input = workflow.add_node(
        NodeKind::Start(StartDefinition::default()),
        Point::default(),
        None,
    );
    let conditional = workflow.add_node(
        NodeKind::Conditional {
            predicate: Predicate::Contains("keep".into()),
        },
        Point { x: 160.0, y: 0.0 },
        None,
    );
    let output = workflow.add_node(
        NodeKind::End(EndDefinition::default()),
        Point { x: 320.0, y: 0.0 },
        None,
    );
    workflow
        .connect(input, PortId::Out, conditional, PortId::In)
        .unwrap();
    workflow
        .connect(conditional, PortId::True, output, PortId::In)
        .unwrap();
    workflow
}

fn gated_child_workflow() -> (Workflow, NodeId) {
    let mut workflow = Workflow::default();
    let input = workflow.add_node(
        NodeKind::Start(StartDefinition::default()),
        Point::default(),
        None,
    );
    let gate = workflow.add_node(
        NodeKind::HumanGate {
            instructions: "release the result".into(),
            parameters: Vec::new(),
        },
        Point { x: 160.0, y: 0.0 },
        None,
    );
    let output = workflow.add_node(
        NodeKind::End(EndDefinition::default()),
        Point { x: 320.0, y: 0.0 },
        None,
    );
    workflow
        .connect(input, PortId::Out, gate, PortId::In)
        .unwrap();
    workflow
        .connect(gate, PortId::Approved, output, PortId::In)
        .unwrap();
    (workflow, gate)
}

/// Exit status picks the branch: both routes reach the single End, so the caller
/// sees exactly the payload of the branch that ran.
const ROUTER_SCRIPT: &str =
    r#"input=$(cat); case "$input" in *pass*) printf approved;; *) printf rejected; exit 1;; esac"#;

fn router_child_workflow() -> Workflow {
    let mut workflow = Workflow::default();
    let input = workflow.add_node(
        NodeKind::Start(StartDefinition::default()),
        Point::default(),
        None,
    );
    let router = workflow.add_node(
        NodeKind::CodeStage(CodeStageDefinition {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), ROUTER_SCRIPT.into()],
            ..CodeStageDefinition::default()
        }),
        Point { x: 160.0, y: 0.0 },
        None,
    );
    let output = workflow.add_node(
        NodeKind::End(EndDefinition::default()),
        Point { x: 320.0, y: 0.0 },
        None,
    );
    workflow
        .connect(input, PortId::Out, router, PortId::In)
        .unwrap();
    workflow
        .connect(router, PortId::True, output, PortId::In)
        .unwrap();
    workflow
        .connect(router, PortId::False, output, PortId::In)
        .unwrap();
    workflow
}

#[tokio::test]
async fn workflow_tool_child_routes_on_code_stage_exit_status() {
    for (input, expected) in [("pass this", "approved"), ("fail this", "rejected")] {
        let dir = tempfile::tempdir().unwrap();
        let child_path = dir.path().join("router.forseti.json");
        files::save_workflow(&child_path, &router_child_workflow()).unwrap();
        let (store, run_id) =
            start_parent(parent_workflow(&child_path, true), None, dir.path()).await;
        let task = active_task(&store, run_id).await;

        let dispatch_store = store.clone();
        let call = invocation(
            run_id,
            &task,
            workflow_tool(&child_path),
            serde_json::json!({"input": input}),
        );
        let result = tokio::time::timeout(Duration::from_secs(20), async move {
            Broker::new(dispatch_store).dispatch(call).await
        })
        .await
        .expect("workflow tool call settles");
        assert!(
            !result.is_error,
            "a nonzero child exit must not be a tool error: {input}: {}",
            result.content
        );
        assert_eq!(result.content, expected);

        let children = child_runs(&store, run_id);
        assert_eq!(children.len(), 1);
        assert_eq!(children[0].lifecycle, RunLifecycle::Completed);
    }
}

fn answered_gate_child_workflow() -> (Workflow, NodeId) {
    let mut workflow = Workflow::default();
    let input = workflow.add_node(
        NodeKind::Start(StartDefinition::default()),
        Point::default(),
        None,
    );
    let gate = workflow.add_node(
        NodeKind::HumanGate {
            instructions: "release the result".into(),
            parameters: vec![
                HumanGateParameter {
                    name: "risk".into(),
                    prompt: "Risk level".into(),
                    required: true,
                },
                HumanGateParameter {
                    name: "note".into(),
                    prompt: "Notes".into(),
                    required: false,
                },
            ],
        },
        Point { x: 160.0, y: 0.0 },
        None,
    );
    let output = workflow.add_node(
        NodeKind::End(EndDefinition::default()),
        Point { x: 320.0, y: 0.0 },
        None,
    );
    workflow
        .connect(input, PortId::Out, gate, PortId::In)
        .unwrap();
    workflow
        .connect(gate, PortId::Response, output, PortId::In)
        .unwrap();
    (workflow, gate)
}

#[tokio::test]
async fn durable_child_gate_forwards_answers_through_the_external_runtime() {
    let dir = tempfile::tempdir().unwrap();
    let child_path = dir.path().join("answered.forseti.json");
    let (child, gate) = answered_gate_child_workflow();
    files::save_workflow(&child_path, &child).unwrap();
    let (store, run_id) = start_parent(parent_workflow(&child_path, true), None, dir.path()).await;
    let task = active_task(&store, run_id).await;

    let dispatch_store = store.clone();
    let call = invocation(
        run_id,
        &task,
        workflow_tool(&child_path),
        serde_json::json!({"input": "keep this"}),
    );
    let spawned = tokio::spawn(async move { Broker::new(dispatch_store).dispatch(call).await });

    let child_run = wait_for_child_gate(&store, run_id).await;
    let child_id = child_run.id;
    let runtime = ExternalRuntime::new(
        store.clone(),
        RunServices {
            run_id: child_id,
            dispatcher: Arc::new(Broker::new(store.clone())),
        },
    );
    let blank = runtime
        .resolve_human(
            child_id,
            gate,
            true,
            BTreeMap::from([("risk".to_owned(), "   ".to_owned())]),
        )
        .await;
    assert!(
        matches!(blank, Err(ExternalError::Store(StoreError::Conflict))),
        "a blank required answer must not resolve the gate: {blank:?}"
    );
    assert!(wait_for_child_gate(&store, run_id).await.id == child_id);

    let resolved = runtime
        .resolve_human(
            child_id,
            gate,
            true,
            BTreeMap::from([
                ("risk".to_owned(), "high".to_owned()),
                ("ignored".to_owned(), "discarded".to_owned()),
            ]),
        )
        .await
        .expect("gate resolves");
    assert_eq!(resolved, PumpResult::Finished(RunLifecycle::Completed));

    let result = tokio::time::timeout(Duration::from_secs(10), spawned)
        .await
        .expect("dispatch settles")
        .expect("dispatch task");
    assert!(!result.is_error, "{}", result.content);
    assert_eq!(result.content, r#"{"note":"","risk":"high"}"#);
    assert_eq!(
        store.load_run(child_id).unwrap().lifecycle,
        RunLifecycle::Completed
    );
}

fn workflow_tool(path: &Path) -> WorkflowToolDefinition {
    WorkflowToolDefinition {
        name: "summarize".into(),
        description: "Summarize text through a callable workflow".into(),
        path: path.to_path_buf(),
    }
}

fn parent_workflow(tool_path: &Path, allow: bool) -> Workflow {
    let mut workflow = Workflow::default();
    workflow.policy = if allow {
        WorkflowPolicy {
            default_effect: DefaultEffect::Allow,
            ..WorkflowPolicy::default()
        }
    } else {
        WorkflowPolicy::default()
    };
    let chat = workflow.add_node(
        NodeKind::Chat {
            text: "hello".into(),
        },
        Point::default(),
        None,
    );
    let tool_node = workflow.add_node(
        NodeKind::WorkflowTool(workflow_tool(tool_path)),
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

async fn start_parent(
    workflow: Workflow,
    source_path: Option<&Path>,
    dir: &Path,
) -> (Arc<Store>, RunId) {
    let store = Store::open(dir.join("runtime.redb")).unwrap();
    let runner = Runner::new(workflow.clone(), dir.to_path_buf()).unwrap();
    let record = store
        .create_run(
            source_path.map(|path| path.to_path_buf()),
            dir.to_path_buf(),
            workflow,
            Some(runner),
        )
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
    (store, record.id)
}

async fn active_task(store: &Store, run_id: RunId) -> TaskRecord {
    store
        .list_tasks(run_id)
        .unwrap()
        .into_iter()
        .find(|task| task.agent_id == "researcher" && task.stage == TaskStage::Active)
        .expect("active external task")
}

fn invocation(
    run_id: RunId,
    task: &TaskRecord,
    tool: WorkflowToolDefinition,
    arguments: serde_json::Value,
) -> ToolInvocation {
    ToolInvocation {
        run_id,
        task_id: Some(task.id),
        node_id: task.node_id,
        agent_id: "researcher".into(),
        tool: AgentTool::Workflow(tool),
        arguments,
    }
}

fn child_runs(store: &Store, parent: RunId) -> Vec<forseti::store::RunRecord> {
    store
        .list_runs()
        .unwrap()
        .into_iter()
        .filter(|run| run.parent.is_some_and(|link| link.run_id == parent))
        .collect()
}

async fn wait_for_child_gate(store: &Store, parent: RunId) -> forseti::store::RunRecord {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(child) = child_runs(store, parent)
                .into_iter()
                .find(|run| run.lifecycle == RunLifecycle::Active)
            {
                if child
                    .external_runner
                    .as_ref()
                    .is_some_and(|runner| runner.pending_human().is_some())
                {
                    return child;
                }
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("child run reaches its human gate")
}

#[tokio::test]
async fn workflow_tool_call_returns_child_end_output() {
    let dir = tempfile::tempdir().unwrap();
    let child_path = dir.path().join("child.forseti.json");
    files::save_workflow(&child_path, &child_workflow()).unwrap();
    let (store, run_id) = start_parent(parent_workflow(&child_path, true), None, dir.path()).await;
    let task = active_task(&store, run_id).await;

    let broker = Broker::new(store.clone());
    let result = tokio::time::timeout(
        Duration::from_secs(10),
        broker.dispatch(invocation(
            run_id,
            &task,
            workflow_tool(&child_path),
            serde_json::json!({"input": "keep this"}),
        )),
    )
    .await
    .expect("workflow tool call settles");
    assert!(!result.is_error, "{}", result.content);
    assert_eq!(result.content, "keep this");

    let children = child_runs(&store, run_id);
    assert_eq!(children.len(), 1);
    assert_eq!(children[0].lifecycle, RunLifecycle::Completed);
    let parent_link = children[0].parent.expect("child parent link");
    assert_eq!(parent_link.run_id, run_id);
    assert_eq!(parent_link.task_id, Some(task.id));

    let calls = store.list_calls(run_id).unwrap();
    let call = calls
        .iter()
        .find(|call| call.tool.name() == "summarize")
        .expect("workflow tool call recorded");
    assert_eq!(call.status, CallStatus::Succeeded);
}

#[tokio::test]
async fn workflow_tool_human_gate_blocks_until_resolved() {
    let dir = tempfile::tempdir().unwrap();
    let child_path = dir.path().join("gated.forseti.json");
    let (child, gate) = gated_child_workflow();
    files::save_workflow(&child_path, &child).unwrap();
    let (store, run_id) = start_parent(parent_workflow(&child_path, true), None, dir.path()).await;
    let task = active_task(&store, run_id).await;

    let dispatch_store = store.clone();
    let call = invocation(
        run_id,
        &task,
        workflow_tool(&child_path),
        serde_json::json!({"input": "keep this"}),
    );
    let spawned = tokio::spawn(async move { Broker::new(dispatch_store).dispatch(call).await });

    let child_run = wait_for_child_gate(&store, run_id).await;
    let child_id = child_run.id;
    let runtime = ExternalRuntime::new(
        store.clone(),
        RunServices {
            run_id: child_id,
            dispatcher: Arc::new(Broker::new(store.clone())),
        },
    );
    runtime
        .resolve_human(child_id, gate, true, BTreeMap::new())
        .await
        .unwrap();

    let result = tokio::time::timeout(Duration::from_secs(10), spawned)
        .await
        .expect("dispatch settles")
        .expect("dispatch task");
    assert!(!result.is_error, "{}", result.content);
    assert_eq!(result.content, "keep this");
    assert_eq!(
        store.load_run(child_id).unwrap().lifecycle,
        RunLifecycle::Completed
    );
}

#[tokio::test]
async fn workflow_tool_default_deny_rejects_before_child() {
    let dir = tempfile::tempdir().unwrap();
    let child_path = dir.path().join("child.forseti.json");
    files::save_workflow(&child_path, &child_workflow()).unwrap();
    let (store, run_id) = start_parent(parent_workflow(&child_path, false), None, dir.path()).await;
    let task = active_task(&store, run_id).await;

    let broker = Broker::new(store.clone());
    let result = tokio::time::timeout(
        Duration::from_secs(10),
        broker.dispatch(invocation(
            run_id,
            &task,
            workflow_tool(&child_path),
            serde_json::json!({"input": "keep this"}),
        )),
    )
    .await
    .expect("denied call settles fast");
    assert!(result.is_error, "{}", result.content);
    assert!(
        result.content.contains("policy denied"),
        "{}",
        result.content
    );
    assert_eq!(child_runs(&store, run_id).len(), 0);
}

#[tokio::test]
async fn workflow_tool_missing_file_is_a_call_error() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("missing.forseti.json");
    let (store, run_id) = start_parent(parent_workflow(&missing, true), None, dir.path()).await;
    let task = active_task(&store, run_id).await;
    let broker = Broker::new(store.clone());

    let result = tokio::time::timeout(
        Duration::from_secs(10),
        broker.dispatch(invocation(
            run_id,
            &task,
            workflow_tool(&missing),
            serde_json::json!({"input": "keep this"}),
        )),
    )
    .await
    .expect("missing file call settles");
    assert!(result.is_error);
    assert!(result.content.contains("summarize"), "{}", result.content);
    assert_eq!(child_runs(&store, run_id).len(), 0);
}

#[tokio::test]
async fn workflow_tool_invalid_boundary_is_a_call_error() {
    let dir = tempfile::tempdir().unwrap();
    let broken_path = dir.path().join("broken.forseti.json");
    let mut broken: serde_json::Value =
        serde_json::to_value(child_workflow()).expect("child value");
    let nodes = broken["nodes"].as_object_mut().expect("node map");
    nodes.retain(|_, node| {
        node.get("kind")
            .and_then(|kind| kind.get("kind"))
            .and_then(|kind| kind.as_str())
            != Some("start")
    });
    broken["edges"] = serde_json::json!([]);
    std::fs::write(
        &broken_path,
        serde_json::to_vec_pretty(&broken).expect("broken json"),
    )
    .expect("write");
    let (store, run_id) = start_parent(parent_workflow(&broken_path, true), None, dir.path()).await;
    let task = active_task(&store, run_id).await;
    let broker = Broker::new(store.clone());

    let result = tokio::time::timeout(
        Duration::from_secs(10),
        broker.dispatch(invocation(
            run_id,
            &task,
            workflow_tool(&broken_path),
            serde_json::json!({"input": "keep this"}),
        )),
    )
    .await
    .expect("broken workflow call settles");
    assert!(result.is_error);
    assert!(result.content.contains("exactly one"), "{}", result.content);
    assert_eq!(child_runs(&store, run_id).len(), 0);
}

#[tokio::test]
async fn workflow_tool_invalid_arguments_reject_without_child() {
    let dir = tempfile::tempdir().unwrap();
    let child_path = dir.path().join("child.forseti.json");
    files::save_workflow(&child_path, &child_workflow()).unwrap();
    let (store, run_id) = start_parent(parent_workflow(&child_path, true), None, dir.path()).await;
    let task = active_task(&store, run_id).await;

    let broker = Broker::new(store.clone());
    let result = tokio::time::timeout(
        Duration::from_secs(10),
        broker.dispatch(invocation(
            run_id,
            &task,
            workflow_tool(&child_path),
            serde_json::json!({"nope": 1}),
        )),
    )
    .await
    .expect("invalid arguments call settles");
    assert!(result.is_error, "{}", result.content);
    assert!(
        result.content.contains("invalid tool arguments"),
        "{}",
        result.content
    );
    assert_eq!(child_runs(&store, run_id).len(), 0);
}

#[tokio::test]
async fn workflow_tool_recursion_is_rejected_without_child() {
    let dir = tempfile::tempdir().unwrap();
    let child_path = dir.path().join("child.forseti.json");
    files::save_workflow(&child_path, &child_workflow()).unwrap();
    let (store, run_id) = start_parent(
        parent_workflow(&child_path, true),
        Some(&child_path),
        dir.path(),
    )
    .await;
    let task = active_task(&store, run_id).await;
    let broker = Broker::new(store.clone());

    let result = tokio::time::timeout(
        Duration::from_secs(10),
        broker.dispatch(invocation(
            run_id,
            &task,
            workflow_tool(&child_path),
            serde_json::json!({"input": "keep this"}),
        )),
    )
    .await
    .expect("recursive call settles");
    assert!(result.is_error, "{}", result.content);
    assert!(
        result.content.contains("ancestor workflow"),
        "{}",
        result.content
    );
    assert_eq!(child_runs(&store, run_id).len(), 0);

    let bridge_path = dir.path().join("bridge.forseti.json");
    let bridge_workflow = parent_workflow(&child_path, true);
    files::save_workflow(&bridge_path, &bridge_workflow).unwrap();
    let bridge_runner = Runner::new(bridge_workflow.clone(), dir.path().to_path_buf()).unwrap();
    let bridge = store
        .create_workflow_run(
            forseti::store::WorkflowCallParent {
                run_id,
                task_id: Some(task.id),
                call_id: uuid::Uuid::new_v4(),
            },
            bridge_path,
            dir.path().to_path_buf(),
            bridge_workflow,
            bridge_runner,
        )
        .unwrap();
    let group = GroupRecord::new(
        bridge.id,
        None,
        None,
        "manual".into(),
        GroupFlow::Sequential,
        StartPolicy::Immediate,
    );
    store.insert_group(&group).unwrap();
    let mut bridge_task = TaskRecord::new(
        group.id,
        bridge.id,
        None,
        None,
        0,
        "researcher".into(),
        "bridge task".into(),
        "invoke the callable workflow again".into(),
        Vec::new(),
        vec![AgentTool::Workflow(workflow_tool(&child_path))],
        ReviewRequirements::default(),
    );
    bridge_task.stage = TaskStage::Active;
    store.insert_task(&bridge_task).unwrap();
    let result = tokio::time::timeout(
        Duration::from_secs(10),
        broker.dispatch(invocation(
            bridge.id,
            &bridge_task,
            workflow_tool(&child_path),
            serde_json::json!({"input": "keep this"}),
        )),
    )
    .await
    .expect("indirect recursive call settles");
    assert!(result.is_error, "{}", result.content);
    assert!(
        result.content.contains("ancestor workflow"),
        "{}",
        result.content
    );
}

#[tokio::test]
async fn cancelling_parent_cancels_child_at_gate() {
    let dir = tempfile::tempdir().unwrap();
    let child_path = dir.path().join("gated.forseti.json");
    let (child, _gate) = gated_child_workflow();
    files::save_workflow(&child_path, &child).unwrap();
    let (store, run_id) = start_parent(parent_workflow(&child_path, true), None, dir.path()).await;
    let task = active_task(&store, run_id).await;

    let dispatch_store = store.clone();
    let call = invocation(
        run_id,
        &task,
        workflow_tool(&child_path),
        serde_json::json!({"input": "keep this"}),
    );
    let spawned = tokio::spawn(async move { Broker::new(dispatch_store).dispatch(call).await });

    let child_run = wait_for_child_gate(&store, run_id).await;
    let child_id = child_run.id;
    let runtime = ExternalRuntime::new(
        store.clone(),
        RunServices {
            run_id,
            dispatcher: Arc::new(Broker::new(store.clone())),
        },
    );
    runtime.cancel(run_id).await.unwrap();

    let result = tokio::time::timeout(Duration::from_secs(10), spawned)
        .await
        .expect("dispatch settles")
        .expect("dispatch task");
    assert!(result.is_error, "{}", result.content);
    assert!(
        result.content.contains("workflow cancelled"),
        "{}",
        result.content
    );
    let child = store.load_run(child_id).unwrap();
    assert_eq!(child.lifecycle, RunLifecycle::Cancelled);
}

#[tokio::test]
async fn workflow_tool_failed_child_is_a_call_error() {
    let dir = tempfile::tempdir().unwrap();
    let child_path = dir.path().join("child.forseti.json");
    let mut child = Workflow::default();
    let input = child.add_node(
        NodeKind::Start(StartDefinition::default()),
        Point::default(),
        None,
    );
    let failing = child.add_node(
        NodeKind::Media {
            path: dir.path().join("missing-media.bin"),
        },
        Point { x: 160.0, y: 0.0 },
        None,
    );
    let output = child.add_node(
        NodeKind::End(EndDefinition::default()),
        Point { x: 320.0, y: 0.0 },
        None,
    );
    let sink = child.add_node(NodeKind::MediaOutput, Point { x: 320.0, y: 160.0 }, None);
    child
        .connect(input, PortId::Out, output, PortId::In)
        .unwrap();
    child
        .connect(failing, PortId::Out, sink, PortId::In)
        .unwrap();
    files::save_workflow(&child_path, &child).unwrap();
    let (store, run_id) = start_parent(parent_workflow(&child_path, true), None, dir.path()).await;
    let task = active_task(&store, run_id).await;

    let broker = Broker::new(store.clone());
    let result = tokio::time::timeout(
        Duration::from_secs(10),
        broker.dispatch(invocation(
            run_id,
            &task,
            workflow_tool(&child_path),
            serde_json::json!({"input": "keep this"}),
        )),
    )
    .await
    .expect("failed child call settles");
    assert!(result.is_error, "{}", result.content);
    assert!(!result.content.contains("keep this"), "{}", result.content);
    let children = child_runs(&store, run_id);
    assert_eq!(children.len(), 1);
    assert_eq!(children[0].lifecycle, RunLifecycle::Failed);
}

/// Start hands each declared input to its own port: the gate passes every value
/// into a Code Stage, whose standard input shows what crossed the boundary.
const TYPED_STAGE_SCRIPT: &str = r#"input=$(cat)
printf '%s\n' "$input" | while IFS= read -r line; do
  case "$line" in
    *.txt) printf 'doc='; cat "$line"; printf '\n';;
    *.png) printf 'shot=%s\n' "$line";;
    *) printf '%s\n' "$line";;
  esac
done"#;

fn typed_child_workflow() -> (Workflow, NodeId) {
    let mut workflow = Workflow::default();
    let start = workflow.add_node(
        NodeKind::Start(StartDefinition {
            source: StartSource::ExternalAgent,
            inputs: vec![
                StartInput {
                    kind: StartInputKind::Text,
                    name: "note".into(),
                    required: false,
                },
                StartInput {
                    kind: StartInputKind::File,
                    name: "doc".into(),
                    required: true,
                },
                StartInput {
                    kind: StartInputKind::Image,
                    name: "shot".into(),
                    required: true,
                },
                StartInput {
                    kind: StartInputKind::Json,
                    name: "meta".into(),
                    required: true,
                },
            ],
        }),
        Point::default(),
        None,
    );
    let gate = workflow.add_node(
        NodeKind::HumanGate {
            instructions: "release the typed inputs".into(),
            parameters: Vec::new(),
        },
        Point { x: 160.0, y: 0.0 },
        None,
    );
    let stage = workflow.add_node(
        NodeKind::CodeStage(CodeStageDefinition {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), TYPED_STAGE_SCRIPT.into()],
            ..CodeStageDefinition::default()
        }),
        Point { x: 320.0, y: 0.0 },
        None,
    );
    let output = workflow.add_node(
        NodeKind::End(EndDefinition::default()),
        Point { x: 480.0, y: 0.0 },
        None,
    );
    for port in [PortId::Out, PortId::File, PortId::Image, PortId::Data] {
        workflow.connect(start, port, gate, PortId::In).unwrap();
    }
    workflow
        .connect(gate, PortId::Approved, stage, PortId::In)
        .unwrap();
    workflow
        .connect(stage, PortId::Out, output, PortId::In)
        .unwrap();
    (workflow, gate)
}

#[tokio::test]
async fn workflow_tool_passes_typed_start_values() {
    let dir = tempfile::tempdir().unwrap();
    let doc = dir.path().join("doc.txt");
    std::fs::write(&doc, b"DOC-BODY-42").unwrap();
    let shot = dir.path().join("shot.png");
    image::RgbaImage::from_pixel(1, 1, image::Rgba([0, 200, 0, 255]))
        .save(&shot)
        .unwrap();

    let child_path = dir.path().join("typed.forseti.json");
    let (child, gate) = typed_child_workflow();
    files::save_workflow(&child_path, &child).unwrap();
    let (store, run_id) = start_parent(parent_workflow(&child_path, true), None, dir.path()).await;
    let task = active_task(&store, run_id).await;

    let data = serde_json::json!({"risk": "high", "attempts": 2});
    let call = invocation(
        run_id,
        &task,
        workflow_tool(&child_path),
        serde_json::json!({
            "input": "note body",
            "file": doc.display().to_string(),
            "image": shot.display().to_string(),
            "data": data,
        }),
    );
    let dispatch_store = store.clone();
    let spawned = tokio::spawn(async move { Broker::new(dispatch_store).dispatch(call).await });

    let child_run = wait_for_child_gate(&store, run_id).await;
    let child_id = child_run.id;
    let runtime = ExternalRuntime::new(
        store.clone(),
        RunServices {
            run_id: child_id,
            dispatcher: Arc::new(Broker::new(store.clone())),
        },
    );
    runtime
        .resolve_human(child_id, gate, true, BTreeMap::new())
        .await
        .expect("the typed values gate resolves");

    let result = tokio::time::timeout(Duration::from_secs(20), spawned)
        .await
        .expect("dispatch settles")
        .expect("dispatch task");
    assert!(!result.is_error, "{}", result.content);
    assert!(
        result.content.contains("note body"),
        "the text input crossed: {}",
        result.content
    );
    assert!(
        result.content.contains("DOC-BODY-42"),
        "the file input reached the stage as a path to the bytes Start read: {}",
        result.content
    );
    assert!(
        result.content.contains(&format!("shot={}", shot.display())),
        "the image input crossed as an image value, not as raw bytes: {}",
        result.content
    );
    assert!(
        result.content.contains(&data.to_string()),
        "the JSON input crossed as text: {}",
        result.content
    );
    assert_eq!(child_runs(&store, run_id).len(), 1);

    let broker = Broker::new(store.clone());
    let relative = invocation(
        run_id,
        &task,
        workflow_tool(&child_path),
        serde_json::json!({"file": "doc.txt"}),
    );
    let result = tokio::time::timeout(Duration::from_secs(10), broker.dispatch(relative))
        .await
        .expect("relative path call settles");
    assert!(result.is_error, "{}", result.content);
    assert!(
        result
            .content
            .contains(r#"requires an absolute path for "file""#),
        "{}",
        result.content
    );

    let empty = invocation(
        run_id,
        &task,
        workflow_tool(&child_path),
        serde_json::json!({}),
    );
    let result = tokio::time::timeout(Duration::from_secs(10), broker.dispatch(empty))
        .await
        .expect("empty arguments call settles");
    assert!(result.is_error, "{}", result.content);
    assert!(
        result.content.contains("requires at least one of"),
        "{}",
        result.content
    );
    assert_eq!(
        child_runs(&store, run_id).len(),
        1,
        "refused calls must not start child runs"
    );
}

#[tokio::test]
async fn workflow_tool_rejects_invalid_child_stage_and_decision_before_run() {
    let dir = tempfile::tempdir().unwrap();

    let mut timeout_child = Workflow::default();
    let input = timeout_child.add_node(
        NodeKind::Start(StartDefinition::default()),
        Point::default(),
        None,
    );
    let stage = timeout_child.add_node(
        NodeKind::CodeStage(CodeStageDefinition {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), "cat".into()],
            timeout_secs: 0,
            ..CodeStageDefinition::default()
        }),
        Point { x: 160.0, y: 0.0 },
        None,
    );
    let output = timeout_child.add_node(
        NodeKind::End(EndDefinition::default()),
        Point { x: 320.0, y: 0.0 },
        None,
    );
    timeout_child
        .connect(input, PortId::Out, stage, PortId::In)
        .unwrap();
    timeout_child
        .connect(stage, PortId::Out, output, PortId::In)
        .unwrap();

    let mut decision_child = Workflow::default();
    let input = decision_child.add_node(
        NodeKind::Start(StartDefinition::default()),
        Point::default(),
        None,
    );
    let mut decision = forseti::model::DecisionDefinition::default();
    decision.fallback = "missing-option".into();
    let branch = decision_child.add_node(
        NodeKind::Decision(decision),
        Point { x: 160.0, y: 0.0 },
        None,
    );
    let output = decision_child.add_node(
        NodeKind::End(EndDefinition::default()),
        Point { x: 320.0, y: 0.0 },
        None,
    );
    decision_child
        .connect(input, PortId::Out, branch, PortId::In)
        .unwrap();
    decision_child
        .connect(branch, PortId::Branch(0), output, PortId::In)
        .unwrap();

    for (case, child, expected) in [
        (
            "timeout",
            timeout_child,
            "stage timeout must be between 1 and 300 seconds",
        ),
        (
            "decision",
            decision_child,
            "decision fallback names an unknown option",
        ),
    ] {
        let case_dir = dir.path().join(case);
        std::fs::create_dir_all(&case_dir).unwrap();
        let path = case_dir.join("child.forseti.json");
        std::fs::write(&path, serde_json::to_vec_pretty(&child).unwrap()).unwrap();
        let (store, run_id) = start_parent(parent_workflow(&path, true), None, &case_dir).await;
        let task = active_task(&store, run_id).await;
        let broker = Broker::new(store.clone());
        let result = tokio::time::timeout(
            Duration::from_secs(10),
            broker.dispatch(invocation(
                run_id,
                &task,
                workflow_tool(&path),
                serde_json::json!({"input": "payload"}),
            )),
        )
        .await
        .expect("validation error call settles");
        assert!(result.is_error, "{}", result.content);
        assert!(result.content.contains(expected), "{}", result.content);
        assert_eq!(child_runs(&store, run_id).len(), 0);
    }
}
