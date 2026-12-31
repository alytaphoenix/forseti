use std::{collections::BTreeMap, path::PathBuf, sync::Arc, time::Duration};

use forseti::{
    broker::Broker,
    dispatch::{RunServices, ToolDispatcher, ToolInvocation},
    external::{DelegateSpec, ExternalRuntime},
    model::{
        AgentGroupDefinition, AgentMember, CommandTool, DefaultEffect, GroupFlow, GroupId,
        NodeKind, Point, PortId, ReviewMode, ReviewRequirements, RunId, StartPolicy, TaskId,
        Workflow, WorkflowPolicy,
    },
    review::{DiffSide, ReviewAnchor, ReviewStatus},
    run::Runner,
    store::{RunLifecycle, Store},
    task::{GroupRecord, MessageAuthor, TaskRecord, TaskStage, send_user_message},
};

fn policy() -> WorkflowPolicy {
    WorkflowPolicy {
        default_effect: DefaultEffect::Allow,
        ..WorkflowPolicy::default()
    }
}

fn group_workflow(flow: GroupFlow) -> Workflow {
    let mut workflow = Workflow::default();
    workflow.policy = policy();
    let chat = workflow.add_node(
        NodeKind::Chat {
            text: "hello".into(),
        },
        Point::default(),
        None,
    );
    let group = workflow.add_node(
        NodeKind::AgentGroup(AgentGroupDefinition {
            members: vec![
                AgentMember {
                    agent_id: "a".into(),
                    instructions: "do a".into(),
                },
                AgentMember {
                    agent_id: "b".into(),
                    instructions: "do b".into(),
                },
            ],
            flow,
            start: StartPolicy::Immediate,
            reviews: ReviewRequirements::default(),
        }),
        Point { x: 200.0, y: 0.0 },
        None,
    );
    let output = workflow.add_node(NodeKind::TextOutput, Point { x: 400.0, y: 0.0 }, None);
    workflow
        .connect(chat, PortId::Out, group, PortId::In)
        .unwrap();
    workflow
        .connect(group, PortId::Out, output, PortId::In)
        .unwrap();
    workflow
}

async fn start(workflow: Workflow, dir: &std::path::Path) -> (Arc<Store>, RunId, ExternalRuntime) {
    let store = Store::open(dir.join("runtime.redb")).unwrap();
    let runner = Runner::new(workflow.clone(), dir.to_path_buf()).unwrap();
    let run = store
        .create_run(None, dir.to_path_buf(), workflow, Some(runner))
        .unwrap();
    let broker = Arc::new(Broker::new(store.clone()));
    let runtime = ExternalRuntime::new(
        store.clone(),
        RunServices {
            run_id: run.id,
            dispatcher: broker,
        },
    );
    runtime.pump(run.id).await.unwrap();
    (store, run.id, runtime)
}

async fn task_for(store: &Store, run_id: RunId, agent: &str) -> forseti::task::TaskRecord {
    store
        .list_tasks(run_id)
        .unwrap()
        .into_iter()
        .find(|task| task.agent_id == agent && task.stage == TaskStage::Active)
        .expect("active task")
}

#[tokio::test]
async fn concurrent_pumps_do_not_duplicate_graph_tasks() {
    let dir = tempfile::tempdir().unwrap();
    let workflow = group_workflow(GroupFlow::Parallel);
    let store = Store::open(dir.path().join("runtime.redb")).unwrap();
    let runner = Runner::new(workflow.clone(), dir.path().to_path_buf()).unwrap();
    let run = store
        .create_run(None, dir.path().to_path_buf(), workflow, Some(runner))
        .unwrap();
    let broker = Arc::new(Broker::new(store.clone()));
    let services = RunServices {
        run_id: run.id,
        dispatcher: broker,
    };
    let first = ExternalRuntime::new(store.clone(), services.clone());
    let second = ExternalRuntime::new(store.clone(), services);
    let _ = tokio::join!(first.pump(run.id), second.pump(run.id));
    let groups = store.list_groups(run.id).unwrap();
    assert_eq!(groups.len(), 1);
    assert_eq!(store.list_tasks(run.id).unwrap().len(), 2);
    assert_eq!(groups[0].member_task_ids.len(), 2);
}

#[tokio::test]
async fn parallel_group_is_visible_together_and_keeps_declaration_order() {
    let dir = tempfile::tempdir().unwrap();
    let (store, run_id, runtime) = start(group_workflow(GroupFlow::Parallel), dir.path()).await;
    let a = task_for(&store, run_id, "a").await;
    let b = task_for(&store, run_id, "b").await;
    assert!(a.stage == TaskStage::Active && b.stage == TaskStage::Active);
    runtime.complete_task(b.id, "B").await.unwrap();
    runtime.complete_task(a.id, "A").await.unwrap();
    assert!(
        send_user_message(&store, run_id, a.id, "too late").is_err(),
        "terminal task accepted chat"
    );
    let group_id = store.load_task(a.id).unwrap().group_id;
    let collected = runtime
        .collect_group(run_id, None, group_id, false)
        .await
        .unwrap();
    assert_eq!(collected.status, forseti::task::GroupStatus::Completed);
    assert_eq!(collected.members[0].result.as_deref(), Ok("A"));
    let run = store.load_run(run_id).unwrap();
    let runner = run.external_runner.unwrap();
    let output = run
        .workflow
        .nodes
        .values()
        .find(|node| matches!(node.kind, NodeKind::TextOutput))
        .unwrap();
    let values = &runner.node_run(output.id).unwrap().received;
    assert_eq!(values[0].value.text_preview(), "A");
    assert_eq!(values[1].value.text_preview(), "B");
}

#[tokio::test]
async fn sequential_group_hides_later_members_until_prior_terminal() {
    let dir = tempfile::tempdir().unwrap();
    let (store, run_id, runtime) = start(group_workflow(GroupFlow::Sequential), dir.path()).await;
    assert!(
        store
            .list_tasks(run_id)
            .unwrap()
            .iter()
            .any(|task| { task.agent_id == "b" && task.stage == TaskStage::Deferred })
    );
    let a = task_for(&store, run_id, "a").await;
    let a_id = a.id;
    runtime.complete_task(a_id, "A").await.unwrap();
    let b = task_for(&store, run_id, "b").await;
    runtime.complete_task(b.id, "B").await.unwrap();
    let run = store.load_run(run_id).unwrap();
    assert_eq!(run.lifecycle, RunLifecycle::Completed);
}

#[tokio::test]
async fn failed_member_does_not_cancel_sibling() {
    let dir = tempfile::tempdir().unwrap();
    let (store, run_id, runtime) = start(group_workflow(GroupFlow::Parallel), dir.path()).await;
    let a = task_for(&store, run_id, "a").await;
    let b = task_for(&store, run_id, "b").await;
    runtime.fail_task(a.id, "boom").await.unwrap();
    runtime.complete_task(b.id, "B").await.unwrap();
    let run = store.load_run(run_id).unwrap();
    assert_eq!(run.lifecycle, RunLifecycle::Failed);
    let output = run
        .workflow
        .nodes
        .values()
        .find(|node| matches!(node.kind, NodeKind::TextOutput))
        .unwrap();
    assert!(
        run.external_runner
            .unwrap()
            .node_run(output.id)
            .unwrap()
            .received
            .iter()
            .any(|value| value.value.text_preview() == "B")
    );
}

#[tokio::test]
async fn chat_and_reviews_preserve_versions_and_anchors() {
    let dir = tempfile::tempdir().unwrap();
    std::process::Command::new("git")
        .current_dir(dir.path())
        .args(["init", "-q"])
        .status()
        .unwrap();
    std::fs::write(
        dir.path().join(".git/info/exclude"),
        "runtime.redb\nruntime.redb.lock\n",
    )
    .unwrap();
    std::fs::write(dir.path().join("tracked.txt"), "base\n").unwrap();
    std::process::Command::new("git")
        .current_dir(dir.path())
        .args(["add", "."])
        .status()
        .unwrap();
    std::process::Command::new("git")
        .current_dir(dir.path())
        .args([
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.com",
            "commit",
            "-qm",
            "base",
        ])
        .status()
        .unwrap();
    let mut workflow = group_workflow(GroupFlow::Sequential);
    workflow.policy = policy();
    if let Some(node) = workflow
        .nodes
        .values_mut()
        .find(|node| matches!(node.kind, NodeKind::AgentGroup(_)))
    {
        node.kind = NodeKind::AgentGroup(AgentGroupDefinition {
            members: vec![AgentMember {
                agent_id: "a".into(),
                instructions: "review".into(),
            }],
            flow: GroupFlow::Sequential,
            start: StartPolicy::Immediate,
            reviews: ReviewRequirements {
                plan: ReviewMode::Required,
                diff: ReviewMode::Required,
                ..ReviewRequirements::default()
            },
        });
    }
    let (store, run_id, runtime) = start(workflow, dir.path()).await;
    let task = task_for(&store, run_id, "a").await;
    let chat = send_user_message(&store, run_id, task.id, "follow up").unwrap();
    assert!(
        chat.messages.iter().any(|message| {
            message.author == MessageAuthor::User && message.body == "follow up"
        })
    );
    let plan = forseti::review::submit_plan(&store, task.id, "line one\nline two").unwrap();
    forseti::review::add_comment(
        &store,
        plan.id,
        ReviewAnchor::PlanLine { line: 2 },
        "explain line two",
    )
    .unwrap();
    let resolution = forseti::review::resolve(&store, task.id, plan.id, false, "revise").unwrap();
    assert_eq!(resolution, forseti::review::ReviewResolution::Active);
    let task_after = store.load_task(task.id).unwrap();
    assert!(task_after.stage == TaskStage::Active);
    assert!(task_after.messages.iter().any(|message| {
        message.author == MessageAuthor::Reviewer && message.body.contains("explain line two")
    }));
    let plan2 = forseti::review::submit_plan(&store, task.id, "line one\nline two fixed").unwrap();
    assert!(forseti::review::resolve(&store, task.id, plan.id, true, "").is_err());
    // carried threads must be acknowledged on the new version before approval
    assert!(!plan2.threads.is_empty());
    for thread in &plan2.threads {
        forseti::review::resolve_thread(&store, plan2.id, thread.id).unwrap();
    }
    forseti::review::resolve(&store, task.id, plan2.id, true, "").unwrap();
    std::fs::write(dir.path().join("tracked.txt"), "changed\n").unwrap();
    std::fs::write(dir.path().join("new.txt"), "untracked\n").unwrap();
    let task = runtime.complete_task(task.id, "done").await.unwrap();
    assert_eq!(task.stage, TaskStage::WaitingDiffReview);
    let reviews = store.list_reviews(task.id).unwrap();
    let diff = reviews
        .iter()
        .find(|review| review.kind == forseti::review::ReviewKind::Diff)
        .unwrap();
    let snapshot = match &diff.content {
        forseti::review::ReviewContent::Diff(snapshot) => snapshot,
        _ => panic!("not a diff"),
    };
    assert!(
        snapshot
            .files
            .iter()
            .any(|file| file.path == PathBuf::from("tracked.txt"))
    );
    assert!(
        snapshot
            .files
            .iter()
            .any(|file| file.path == PathBuf::from("new.txt"))
    );
    forseti::review::add_comment(
        &store,
        diff.id,
        ReviewAnchor::DiffLine {
            path: PathBuf::from("tracked.txt"),
            side: DiffSide::New,
            line: 1,
        },
        "check this",
    )
    .unwrap();
    forseti::review::resolve(&store, task.id, diff.id, false, "").unwrap();
    std::fs::write(dir.path().join("tracked.txt"), "changed again\n").unwrap();
    let task = runtime.complete_task(task.id, "done").await.unwrap();
    assert_eq!(task.stage, TaskStage::WaitingDiffReview);
    let diff2 = store
        .list_reviews(task.id)
        .unwrap()
        .into_iter()
        .find(|review| {
            review.kind == forseti::review::ReviewKind::Diff
                && review.status == ReviewStatus::Pending
        })
        .unwrap();
    for thread in &diff2.threads {
        forseti::review::resolve_thread(&store, diff2.id, thread.id).unwrap();
    }
    runtime
        .resolve_review(run_id, task.id, diff2.id, true, "approved")
        .await
        .unwrap();
    let task = store.load_task(task.id).unwrap();
    assert_eq!(task.stage, TaskStage::Succeeded);
    let old = store.load_review(plan.id).unwrap();
    assert_eq!(old.status, ReviewStatus::ChangesRequested);
    assert!(
        old.threads.iter().any(|thread| {
            thread
                .messages
                .iter()
                .any(|message| message.body == "explain line two")
        }),
        "legacy comments migrate into threads on load"
    );
    assert!(
        store
            .list_reviews(task.id)
            .unwrap()
            .iter()
            .any(|review| review.version == 2)
    );
}

#[tokio::test]
async fn broker_denies_active_task_while_human_gate_is_pending() {
    let dir = tempfile::tempdir().unwrap();
    let mut workflow = Workflow::default();
    workflow.policy = policy();
    let chat = workflow.add_node(
        NodeKind::Chat {
            text: "gate".into(),
        },
        Point::default(),
        None,
    );
    let gate = workflow.add_node(
        NodeKind::HumanGate {
            instructions: "wait".into(),
            parameters: Vec::new(),
        },
        Point { x: 160.0, y: 0.0 },
        None,
    );
    let output = workflow.add_node(NodeKind::TextOutput, Point { x: 320.0, y: 0.0 }, None);
    workflow
        .connect(chat, PortId::Out, gate, PortId::In)
        .unwrap();
    workflow
        .connect(gate, PortId::Approved, output, PortId::In)
        .unwrap();
    let (store, run_id, _runtime) = start(workflow, dir.path()).await;
    let group = forseti::task::GroupRecord::new(
        run_id,
        None,
        None,
        "manual".into(),
        GroupFlow::Sequential,
        StartPolicy::Immediate,
    );
    store.insert_group(&group).unwrap();
    let tool = CommandTool {
        name: "echo".into(),
        description: "echo".into(),
        program: "/bin/echo".into(),
        ..CommandTool::default()
    };
    let mut task = forseti::task::TaskRecord::new(
        group.id,
        run_id,
        None,
        None,
        0,
        "a".into(),
        "task".into(),
        "work".into(),
        Vec::new(),
        vec![tool.clone().into()],
        ReviewRequirements::default(),
    );
    task.stage = TaskStage::Active;
    store.insert_task(&task).unwrap();
    let broker = Broker::new(store);
    let result = broker
        .dispatch(ToolInvocation {
            run_id,
            task_id: Some(task.id),
            node_id: None,
            agent_id: "a".into(),
            tool: tool.into(),
            arguments: serde_json::json!({"value":"blocked"}),
        })
        .await;
    assert!(result.is_error);
    assert!(result.content.contains("human gate"));
}

#[tokio::test]
async fn broker_denies_wrong_agent_disconnected_tool_and_deferred_task() {
    let dir = tempfile::tempdir().unwrap();
    let (store, run_id, _runtime) = start(group_workflow(GroupFlow::Sequential), dir.path()).await;
    let a = task_for(&store, run_id, "a").await;
    let b = store
        .list_tasks(run_id)
        .unwrap()
        .into_iter()
        .find(|task| task.agent_id == "b")
        .unwrap();
    let broker = Broker::new(store);
    let tool = CommandTool {
        name: "echo".into(),
        description: "echo".into(),
        program: "/bin/echo".into(),
        ..CommandTool::default()
    };
    let wrong_agent = broker
        .dispatch(ToolInvocation {
            run_id,
            task_id: Some(a.id),
            node_id: a.node_id,
            agent_id: "b".into(),
            tool: tool.clone().into(),
            arguments: serde_json::json!({}),
        })
        .await;
    assert!(wrong_agent.is_error);
    let disconnected = broker
        .dispatch(ToolInvocation {
            run_id,
            task_id: Some(a.id),
            node_id: a.node_id,
            agent_id: "a".into(),
            tool: tool.into(),
            arguments: serde_json::json!({}),
        })
        .await;
    assert!(disconnected.is_error);
    let deferred = broker
        .dispatch(ToolInvocation {
            run_id,
            task_id: Some(b.id),
            node_id: b.node_id,
            agent_id: "b".into(),
            tool: CommandTool::default().into(),
            arguments: serde_json::json!({}),
        })
        .await;
    assert!(deferred.is_error);
}

#[tokio::test]
async fn human_gate_before_group_blocks_then_rejects_without_tasks() {
    let dir = tempfile::tempdir().unwrap();
    let mut workflow = Workflow::default();
    workflow.policy = policy();
    let chat = workflow.add_node(
        NodeKind::Chat {
            text: "gate".into(),
        },
        Point::default(),
        None,
    );
    let gate = workflow.add_node(
        NodeKind::HumanGate {
            instructions: "approve group?".into(),
            parameters: Vec::new(),
        },
        Point { x: 160.0, y: 0.0 },
        None,
    );
    let group = workflow.add_node(
        NodeKind::AgentGroup(AgentGroupDefinition {
            members: vec![AgentMember {
                agent_id: "a".into(),
                instructions: "work".into(),
            }],
            flow: GroupFlow::Sequential,
            start: StartPolicy::Immediate,
            reviews: ReviewRequirements::default(),
        }),
        Point { x: 320.0, y: 0.0 },
        None,
    );
    workflow
        .connect(chat, PortId::Out, gate, PortId::In)
        .unwrap();
    workflow
        .connect(gate, PortId::Approved, group, PortId::In)
        .unwrap();
    let (store, run_id, runtime) = start(workflow, dir.path()).await;
    assert_eq!(
        store.load_run(run_id).unwrap().lifecycle,
        RunLifecycle::Active
    );
    assert!(store.list_tasks(run_id).unwrap().is_empty());
    runtime
        .resolve_human(run_id, gate, false, BTreeMap::new())
        .await
        .unwrap();
    assert!(store.list_tasks(run_id).unwrap().is_empty());
    assert_eq!(
        store.load_run(run_id).unwrap().lifecycle,
        RunLifecycle::Completed
    );
}

#[tokio::test]
async fn delegation_budget_and_depth_fail_before_creating_tasks() {
    let dir = tempfile::tempdir().unwrap();
    let mut workflow = group_workflow(GroupFlow::Parallel);
    workflow.policy.max_tasks_per_run = 2;
    let (store, run_id, runtime) = start(workflow, dir.path()).await;
    let a = task_for(&store, run_id, "a").await;
    let error = runtime
        .delegate(
            run_id,
            Some(a.id),
            DelegateSpec {
                title: "over budget".into(),
                instructions: "no".into(),
                agent_ids: vec!["b".into()],
                flow: GroupFlow::Sequential,
                start: StartPolicy::Immediate,
                reviews: ReviewRequirements::default(),
            },
        )
        .await
        .unwrap_err();
    assert!(error.to_string().contains("budget"));
    assert_eq!(store.list_groups(run_id).unwrap().len(), 1);
    assert_eq!(store.list_tasks(run_id).unwrap().len(), 2);

    let dir = tempfile::tempdir().unwrap();
    let mut workflow = group_workflow(GroupFlow::Parallel);
    workflow.policy.max_delegation_depth = 1;
    let (store, run_id, runtime) = start(workflow, dir.path()).await;
    let a = task_for(&store, run_id, "a").await;
    let child_group = runtime
        .delegate(
            run_id,
            Some(a.id),
            DelegateSpec {
                title: "child".into(),
                instructions: "child".into(),
                agent_ids: vec!["b".into()],
                flow: GroupFlow::Sequential,
                start: StartPolicy::Immediate,
                reviews: ReviewRequirements::default(),
            },
        )
        .await
        .unwrap();
    let child = store
        .list_tasks(run_id)
        .unwrap()
        .into_iter()
        .find(|task| task.group_id == child_group)
        .unwrap();
    let error = runtime
        .delegate(
            run_id,
            Some(child.id),
            DelegateSpec {
                title: "grandchild".into(),
                instructions: "too deep".into(),
                agent_ids: vec!["a".into()],
                flow: GroupFlow::Sequential,
                start: StartPolicy::Immediate,
                reviews: ReviewRequirements::default(),
            },
        )
        .await
        .unwrap_err();
    assert!(error.to_string().contains("depth"));
    assert_eq!(store.list_groups(run_id).unwrap().len(), 2);
}

#[tokio::test]
async fn manual_and_scheduled_delegation_hold_run_until_finished() {
    let dir = tempfile::tempdir().unwrap();
    let (store, run_id, runtime) = start(group_workflow(GroupFlow::Parallel), dir.path()).await;
    let a = task_for(&store, run_id, "a").await;
    let b = task_for(&store, run_id, "b").await;
    let manual = runtime
        .delegate(
            run_id,
            Some(a.id),
            DelegateSpec {
                title: "manual".into(),
                instructions: "manual child".into(),
                agent_ids: vec!["b".into()],
                flow: GroupFlow::Sequential,
                start: StartPolicy::Manual,
                reviews: ReviewRequirements::default(),
            },
        )
        .await
        .unwrap();
    runtime
        .delegate(
            run_id,
            Some(b.id),
            DelegateSpec {
                title: "scheduled".into(),
                instructions: "scheduled child".into(),
                agent_ids: vec!["a".into()],
                flow: GroupFlow::Parallel,
                start: StartPolicy::ScheduledAt(0),
                reviews: ReviewRequirements::default(),
            },
        )
        .await
        .unwrap();
    let child = store
        .list_tasks(run_id)
        .unwrap()
        .into_iter()
        .find(|task| task.group_id == manual)
        .unwrap();
    assert_eq!(child.stage, TaskStage::Deferred);
    runtime
        .start_group(run_id, Some(a.id), manual)
        .await
        .unwrap();
    let child = store.load_task(child.id).unwrap();
    assert_eq!(child.stage, TaskStage::Active);
    runtime.complete_task(a.id, "A").await.unwrap();
    runtime.complete_task(b.id, "B").await.unwrap();
    runtime.complete_task(child.id, "child").await.unwrap();
    let scheduled = store
        .list_tasks(run_id)
        .unwrap()
        .into_iter()
        .find(|task| task.title == "scheduled")
        .unwrap();
    runtime
        .complete_task(scheduled.id, "scheduled child")
        .await
        .unwrap();
    let run = store.load_run(run_id).unwrap();
    assert_eq!(run.lifecycle, RunLifecycle::Completed);
}

#[tokio::test]
async fn cancel_marks_nested_tasks_and_groups() {
    let dir = tempfile::tempdir().unwrap();
    let (store, run_id, runtime) = start(group_workflow(GroupFlow::Parallel), dir.path()).await;
    let a = task_for(&store, run_id, "a").await;
    let group: GroupId = runtime
        .delegate(
            run_id,
            Some(a.id),
            DelegateSpec {
                title: "nested".into(),
                instructions: "nested".into(),
                agent_ids: vec!["b".into()],
                flow: GroupFlow::Sequential,
                start: StartPolicy::Manual,
                reviews: ReviewRequirements::default(),
            },
        )
        .await
        .unwrap();
    runtime.cancel(run_id).await.unwrap();
    assert_eq!(
        store.load_run(run_id).unwrap().lifecycle,
        RunLifecycle::Cancelled
    );
    assert!(
        store
            .list_tasks(run_id)
            .unwrap()
            .iter()
            .all(|task| task.stage == TaskStage::Cancelled)
    );
    assert_eq!(
        store.load_group(group).unwrap().status,
        forseti::task::GroupStatus::Cancelled
    );
    tokio::time::sleep(Duration::from_millis(10)).await;
    let _: TaskId = a.id;
}

#[tokio::test]
async fn atomic_group_insert_enforces_budget_and_repairs_missing_tasks() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("runtime.redb")).unwrap();
    let run = store
        .create_run(None, dir.path().to_path_buf(), Workflow::default(), None)
        .unwrap();
    let mut group = GroupRecord::new(
        run.id,
        None,
        None,
        "first".into(),
        GroupFlow::Parallel,
        StartPolicy::Immediate,
    );
    let task = TaskRecord::new(
        group.id,
        run.id,
        None,
        None,
        0,
        "a".into(),
        "first".into(),
        "do a".into(),
        Vec::new(),
        Vec::new(),
        ReviewRequirements::default(),
    );
    group.member_task_ids.push(task.id);
    let updated = store
        .insert_group_with_tasks(run.id, run.revision, Some(1), &group, &[task.clone()])
        .unwrap();
    assert_eq!(store.list_tasks(run.id).unwrap().len(), 1);

    let mut over_budget = GroupRecord::new(
        run.id,
        None,
        None,
        "second".into(),
        GroupFlow::Parallel,
        StartPolicy::Immediate,
    );
    let second = TaskRecord::new(
        over_budget.id,
        run.id,
        None,
        None,
        0,
        "b".into(),
        "second".into(),
        "do b".into(),
        Vec::new(),
        Vec::new(),
        ReviewRequirements::default(),
    );
    over_budget.member_task_ids.push(second.id);
    let error = store
        .insert_group_with_tasks(
            run.id,
            updated.revision,
            Some(1),
            &over_budget,
            &[second.clone()],
        )
        .unwrap_err();
    assert!(
        matches!(error, forseti::store::StoreError::Invalid(message) if message == "task budget reached")
    );
    assert!(store.load_group(over_budget.id).is_err());
    assert!(store.load_task(second.id).is_err());

    let mut partial = GroupRecord::new(
        run.id,
        None,
        None,
        "partial".into(),
        GroupFlow::Parallel,
        StartPolicy::Immediate,
    );
    let repaired = TaskRecord::new(
        partial.id,
        run.id,
        None,
        None,
        0,
        "c".into(),
        "partial".into(),
        "do c".into(),
        Vec::new(),
        Vec::new(),
        ReviewRequirements::default(),
    );
    partial.member_task_ids.push(repaired.id);
    store.insert_group(&partial).unwrap();
    let current = store.load_run(run.id).unwrap();
    store
        .insert_group_with_tasks(
            run.id,
            current.revision,
            None,
            &partial,
            &[repaired.clone()],
        )
        .unwrap();
    assert_eq!(store.load_task(repaired.id).unwrap().agent_id, "c");
    assert!(
        store
            .load_group(partial.id)
            .unwrap()
            .member_task_ids
            .contains(&repaired.id)
    );
}

#[tokio::test]
async fn concurrent_delegates_cannot_exceed_task_cap() {
    let dir = tempfile::tempdir().unwrap();
    let mut workflow = group_workflow(GroupFlow::Parallel);
    workflow.policy.max_tasks_per_run = 3;
    let (store, run_id, runtime) = start(workflow, dir.path()).await;
    let other = ExternalRuntime::new(
        store.clone(),
        RunServices {
            run_id,
            dispatcher: Arc::new(Broker::new(store.clone())),
        },
    );
    let spec = DelegateSpec {
        title: "one more".into(),
        instructions: "do one more".into(),
        agent_ids: vec!["a".into()],
        flow: GroupFlow::Parallel,
        start: StartPolicy::Immediate,
        reviews: ReviewRequirements::default(),
    };
    let (first, second) = tokio::join!(
        runtime.delegate(run_id, None, spec.clone()),
        other.delegate(run_id, None, spec)
    );
    assert!(first.is_ok() != second.is_ok(), "{first:?} {second:?}");
    assert_eq!(store.list_tasks(run_id).unwrap().len(), 3);
    assert_eq!(store.list_groups(run_id).unwrap().len(), 2);
}

#[tokio::test]
async fn recovery_reconciles_partial_cancellation_and_preserves_success() {
    let dir = tempfile::tempdir().unwrap();
    let (store, run_id, runtime) = start(group_workflow(GroupFlow::Parallel), dir.path()).await;
    let task = task_for(&store, run_id, "a").await;
    let group_id = task.group_id;
    let call_id = uuid::Uuid::new_v4();
    let completed_call_id = uuid::Uuid::new_v4();
    for (id, status) in [
        (call_id, forseti::store::CallStatus::Running),
        (completed_call_id, forseti::store::CallStatus::Succeeded),
    ] {
        store
            .insert_call(&forseti::store::CallRecord {
                format_version: 1,
                id,
                run_id,
                task_id: Some(task.id),
                node_id: None,
                agent_id: "a".into(),
                tool: CommandTool::default().into(),
                arguments: serde_json::json!({}),
                matched_rule_ids: Vec::new(),
                status,
                owner_id: None,
                heartbeat_at_ms: Some(forseti::task::now_ms()),
                result: None,
            })
            .unwrap();
    }
    store
        .insert_approval(&forseti::store::ApprovalRecord {
            format_version: 1,
            revision: 1,
            id: uuid::Uuid::new_v4(),
            run_id,
            call_id,
            status: forseti::store::ApprovalStatus::Pending,
            created_at_ms: forseti::task::now_ms(),
            resolved_at_ms: None,
        })
        .unwrap();
    let current = store.load_run(run_id).unwrap();
    store
        .update_run(run_id, current.revision, |run| {
            run.lifecycle = RunLifecycle::Cancelled;
            Ok(())
        })
        .unwrap();
    runtime.recover(run_id).unwrap();
    assert!(
        store
            .list_tasks(run_id)
            .unwrap()
            .iter()
            .all(|task| task.stage == TaskStage::Cancelled)
    );
    assert_eq!(
        store.load_group(group_id).unwrap().status,
        forseti::task::GroupStatus::Cancelled
    );
    assert_eq!(
        store.load_call(call_id).unwrap().status,
        forseti::store::CallStatus::Cancelled
    );
    assert_eq!(
        store.load_call(completed_call_id).unwrap().status,
        forseti::store::CallStatus::Succeeded
    );
    assert_eq!(
        store
            .load_approval(store.list_approvals(run_id).unwrap()[0].id)
            .unwrap()
            .status,
        forseti::store::ApprovalStatus::Cancelled
    );
    runtime.cancel(run_id).await.unwrap();
    assert_eq!(
        store.load_call(completed_call_id).unwrap().status,
        forseti::store::CallStatus::Succeeded
    );
}
