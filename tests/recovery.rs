use std::{collections::BTreeMap, sync::Arc};

use forseti::{
    broker::Broker,
    dispatch::RunServices,
    external::{ExternalRuntime, PumpResult},
    model::{
        AgentDefinition, AgentMode, AgentTool, BinaryValue, CodeStageDefinition, CommandTool,
        DefaultEffect, EndDefinition, ImageValue, NodeKind, Point, PortId, Rect, ReviewMode,
        ReviewRequirements, SectionStatus, StartDefinition, StartValues, Value, Workflow,
        WorkflowPolicy, WorkflowToolDefinition,
    },
    run::{NodeStatus, ReceivedValue, Runner},
    store::{CallRecord, CallStatus, RunLifecycle, Store, WorkflowCallParent},
    task::{MessageAuthor, TaskMessage, TaskStage, now_ms},
};

#[tokio::test]
async fn reopening_store_recovers_pending_review_and_graph() {
    let dir = tempfile::tempdir().unwrap();
    let database = dir.path().join("state").join("runtime.redb");
    let mut workflow = Workflow::default();
    workflow.policy = WorkflowPolicy {
        default_effect: DefaultEffect::Allow,
        ..WorkflowPolicy::default()
    };
    let chat = workflow.add_node(
        NodeKind::Chat {
            text: "restart".into(),
        },
        Point::default(),
        None,
    );
    let agent = workflow.add_node(
        NodeKind::Agent(AgentDefinition {
            agent_id: "researcher".into(),
            mode: AgentMode::External,
            reviews: ReviewRequirements {
                plan: ReviewMode::Required,
                diff: ReviewMode::Off,
            },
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
        .connect(agent, PortId::Out, output, PortId::In)
        .unwrap();
    let run_id;
    let task_id;
    {
        let store = Store::open(&database).unwrap();
        let runner = Runner::new(workflow.clone(), dir.path().to_path_buf()).unwrap();
        let source_path = dir.path().join("source.forseti.json");
        let run = store
            .create_run(
                Some(source_path),
                dir.path().to_path_buf(),
                workflow,
                Some(runner),
            )
            .unwrap();
        run_id = run.id;
        let broker = Arc::new(Broker::new(store.clone()));
        let runtime = ExternalRuntime::new(
            store.clone(),
            RunServices {
                run_id,
                dispatcher: broker,
            },
        );
        runtime.pump(run_id).await.unwrap();
        task_id = store.list_tasks(run_id).unwrap()[0].id;
        forseti::review::submit_plan(&store, task_id, "# Plan").unwrap();
        let task = store.load_task(task_id).unwrap();
        store
            .update_task(task_id, task.revision, |task| {
                task.inputs.push(ReceivedValue {
                    value: Arc::new(Value::Image(ImageValue {
                        path: dir.path().join("pixel.png"),
                        bytes: Arc::new(vec![0x89, b'P', b'N', b'G']),
                        mime: "image/png".into(),
                    })),
                    source_title: "image".into(),
                });
                task.inputs.push(ReceivedValue {
                    value: Arc::new(Value::File(BinaryValue {
                        path: dir.path().join("binary.bin"),
                        bytes: Arc::new(vec![0xff, 0x00, 0x80]),
                    })),
                    source_title: "binary".into(),
                });
                task.messages.push(TaskMessage {
                    author: MessageAuthor::User,
                    body: "persist me".into(),
                    timestamp_ms: now_ms(),
                    review_id: None,
                });
                Ok(())
            })
            .unwrap();
        store
            .insert_call(&CallRecord {
                format_version: 1,
                id: uuid::Uuid::new_v4(),
                run_id,
                task_id: Some(task_id),
                node_id: None,
                agent_id: "researcher".into(),
                tool: CommandTool {
                    name: "echo".into(),
                    description: "echo".into(),
                    program: "/bin/echo".into(),
                    ..CommandTool::default()
                }
                .into(),
                arguments: serde_json::json!({"value":"never"}),
                matched_rule_ids: Vec::new(),
                status: CallStatus::Running,
                owner_id: None,
                heartbeat_at_ms: Some(now_ms().saturating_sub(10_000)),
                result: None,
            })
            .unwrap();
        drop(runtime);
        drop(store);
    }
    let store = Store::open(&database).unwrap();
    let run = store.load_run(run_id).unwrap();
    assert_eq!(run.lifecycle, RunLifecycle::Active);
    assert!(run.external_runner.is_some());
    assert_eq!(
        run.source_path.as_deref(),
        Some(dir.path().join("source.forseti.json").as_path())
    );
    let task = store.load_task(task_id).unwrap();
    assert_eq!(task.stage, TaskStage::WaitingPlanReview);
    assert!(
        task.inputs.iter().any(|input| {
            matches!(input.value.as_ref(), Value::Text(text) if text == "restart")
        })
    );
    assert!(task.inputs.iter().any(|input| {
        matches!(input.value.as_ref(), Value::Image(image)
            if image.bytes.as_slice() == [0x89, b'P', b'N', b'G'])
    }));
    assert!(task.inputs.iter().any(|input| {
        matches!(input.value.as_ref(), Value::File(file)
            if file.bytes.as_slice() == [0xff, 0x00, 0x80])
    }));
    assert!(
        task.messages
            .iter()
            .any(|message| message.body == "persist me")
    );
    let group = store.load_group(task.group_id).unwrap();
    assert!(group.member_task_ids.contains(&task_id));
    let review = store.load_review(task.current_plan.unwrap()).unwrap();
    assert_eq!(review.status, forseti::review::ReviewStatus::Pending);
    let stale_revision = task.revision;
    store
        .update_task(task_id, stale_revision, |_| Ok(()))
        .unwrap();
    assert!(matches!(
        store.update_task(task_id, stale_revision, |_| Ok(())),
        Err(forseti::store::StoreError::Conflict)
    ));
    // A recovered broker marks stale Running calls Interrupted without replay.
    let broker = Arc::new(Broker::new(store.clone()));
    let runtime = ExternalRuntime::new(
        store.clone(),
        RunServices {
            run_id,
            dispatcher: broker,
        },
    );
    runtime.recover(run_id).unwrap();
    runtime.pump(run_id).await.unwrap();
    let calls = store.list_calls(run_id).unwrap();
    assert_eq!(calls.len(), 1, "no call should be replayed");
    assert_eq!(calls[0].status, CallStatus::Interrupted);
    assert_eq!(
        store.load_task(task_id).unwrap().stage,
        TaskStage::WaitingPlanReview
    );
}

#[tokio::test]
async fn stale_workflow_call_cancels_child_run() {
    let dir = tempfile::tempdir().unwrap();
    let database = dir.path().join("state").join("runtime.redb");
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
    let definition = WorkflowToolDefinition {
        name: "summarize".into(),
        description: "summarize".into(),
        path: child_path.clone(),
    };
    let run_id;
    let child_run_id;
    let call_id = uuid::Uuid::new_v4();
    {
        let store = Store::open(&database).unwrap();
        let run = store
            .create_run(None, dir.path().to_path_buf(), Workflow::default(), None)
            .unwrap();
        run_id = run.id;
        let child_runner = Runner::new_callable(
            child.clone(),
            dir.path().to_path_buf(),
            StartValues {
                text: Some("keep".to_owned()),
                ..StartValues::default()
            },
        )
        .unwrap();
        let child_run = store
            .create_workflow_run(
                WorkflowCallParent {
                    run_id,
                    task_id: None,
                    call_id,
                },
                child_path,
                dir.path().to_path_buf(),
                child.clone(),
                child_runner,
            )
            .unwrap();
        child_run_id = child_run.id;
        store
            .insert_call(&CallRecord {
                format_version: 1,
                id: call_id,
                run_id,
                task_id: None,
                node_id: None,
                agent_id: "researcher".into(),
                tool: AgentTool::Workflow(definition),
                arguments: serde_json::json!({"input": "keep"}),
                matched_rule_ids: Vec::new(),
                status: CallStatus::Running,
                owner_id: None,
                heartbeat_at_ms: Some(now_ms().saturating_sub(10_000)),
                result: None,
            })
            .unwrap();
        drop(store);
    }
    let store = Store::open(&database).unwrap();
    let runtime = ExternalRuntime::new(
        store.clone(),
        RunServices {
            run_id,
            dispatcher: Arc::new(Broker::new(store.clone())),
        },
    );
    runtime.recover(run_id).unwrap();
    let calls = store.list_calls(run_id).unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].status, CallStatus::Interrupted);
    assert_eq!(
        store.load_run(child_run_id).unwrap().lifecycle,
        RunLifecycle::Cancelled
    );
}

/// Sections are execution units that survive a crash: the persisted runner keeps
/// the upstream section Complete, never replays its blocks, and leaves the
/// downstream section untouched behind the approval that separates the two.
#[tokio::test]
async fn sectioned_run_recovers_without_repeating_blocks() {
    let dir = tempfile::tempdir().unwrap();
    let database = dir.path().join("state").join("runtime.redb");
    let log = dir.path().join("blocks.log");
    let marker = |text: &str| {
        NodeKind::CodeStage(CodeStageDefinition {
            program: "/bin/sh".into(),
            args: vec![
                "-c".into(),
                format!("printf '%s\\n' {text} >> '{}'", log.display()),
            ],
            ..CodeStageDefinition::default()
        })
    };
    let lines = || {
        std::fs::read_to_string(&log)
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };

    let mut workflow = Workflow::default();
    let intake = workflow.add_section(
        "Intake",
        Rect {
            x: -40.0,
            y: -40.0,
            width: 560.0,
            height: 220.0,
        },
    );
    let publish = workflow.add_section(
        "Publish",
        Rect {
            x: -40.0,
            y: 300.0,
            width: 560.0,
            height: 220.0,
        },
    );
    let draft = workflow.add_node(marker("draft"), Point::default(), None);
    let review = workflow.add_node(marker("review"), Point { x: 240.0, y: 0.0 }, None);
    let approval = workflow.add_node(
        NodeKind::HumanGate {
            instructions: "release publish".into(),
            parameters: Vec::new(),
        },
        Point { x: 240.0, y: 150.0 },
        None,
    );
    let ship = workflow.add_node(marker("ship"), Point { x: 240.0, y: 340.0 }, None);
    workflow
        .connect(draft, PortId::Out, review, PortId::In)
        .unwrap();
    workflow
        .connect(review, PortId::Out, approval, PortId::In)
        .unwrap();
    workflow
        .connect(review, PortId::Out, ship, PortId::In)
        .unwrap();
    workflow
        .connect(approval, PortId::Approved, ship, PortId::In)
        .unwrap();
    assert_eq!(workflow.section_members(intake), vec![draft, review]);
    assert_eq!(workflow.section_members(publish), vec![ship]);
    assert_eq!(
        workflow.section_of(approval),
        None,
        "the approval between the frames belongs to neither"
    );

    let run_id;
    {
        let store = Store::open(&database).unwrap();
        let runner = Runner::new(workflow.clone(), dir.path().to_path_buf()).unwrap();
        let run = store
            .create_run(None, dir.path().to_path_buf(), workflow, Some(runner))
            .unwrap();
        run_id = run.id;
        let runtime = ExternalRuntime::new(
            store.clone(),
            RunServices {
                run_id,
                dispatcher: Arc::new(Broker::new(store.clone())),
            },
        );
        assert_eq!(
            runtime.pump(run_id).await.unwrap(),
            PumpResult::WaitingForHuman,
            "the run stops after Intake, before Publish"
        );
        let runner = store
            .load_run(run_id)
            .unwrap()
            .external_runner
            .expect("persisted runner");
        assert_eq!(runner.section_status(intake), SectionStatus::Complete);
        assert_eq!(
            runner.section_status(publish),
            SectionStatus::Pending,
            "Publish has not started while the approval waits"
        );
        assert_eq!(runner.node_run(ship).unwrap().status, NodeStatus::Pending);
        assert_eq!(lines(), vec!["draft", "review"]);
    }

    // Crash and restore: the reloaded runner must not replay Intake.
    let store = Store::open(&database).unwrap();
    let runtime = ExternalRuntime::new(
        store.clone(),
        RunServices {
            run_id,
            dispatcher: Arc::new(Broker::new(store.clone())),
        },
    );
    runtime.recover(run_id).unwrap();
    let runner = store
        .load_run(run_id)
        .unwrap()
        .external_runner
        .expect("recovered runner");
    assert_eq!(
        runner.section_status(intake),
        SectionStatus::Complete,
        "section unit order survived the round trip"
    );
    assert_eq!(runner.section_status(publish), SectionStatus::Pending);
    runtime
        .resolve_human(run_id, approval, true, BTreeMap::new())
        .await
        .unwrap();
    assert_eq!(
        store.load_run(run_id).unwrap().lifecycle,
        RunLifecycle::Completed
    );
    let runner = store
        .load_run(run_id)
        .unwrap()
        .external_runner
        .expect("finished runner");
    assert_eq!(runner.section_status(intake), SectionStatus::Complete);
    assert_eq!(runner.section_status(publish), SectionStatus::Complete);
    assert_eq!(
        lines(),
        vec!["draft", "review", "ship"],
        "each block ran exactly once, upstream section before downstream"
    );
}
