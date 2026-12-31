use std::{collections::BTreeMap, sync::Arc};

use forseti::{
    broker::Broker,
    dispatch::RunServices,
    external::{ExternalError, ExternalRuntime, PumpResult},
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
            acp: None,
            reviews: ReviewRequirements {
                plan: ReviewMode::Required,
                diff: ReviewMode::Off,
                ..ReviewRequirements::default()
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

async fn delayed_stage_runtime(
    dir: &std::path::Path,
) -> (
    Arc<Store>,
    forseti::model::RunId,
    forseti::model::NodeId,
    ExternalRuntime,
    std::path::PathBuf,
) {
    let marker = dir.join("stage-started");
    let mut workflow = Workflow::default();
    let chat = workflow.add_node(NodeKind::Chat { text: "go".into() }, Point::default(), None);
    let stage = workflow.add_node(
        NodeKind::CodeStage(CodeStageDefinition {
            program: "/bin/sh".into(),
            args: vec![
                "-c".into(),
                "printf started > \"$1\"; /bin/sleep 5".into(),
                "sh".into(),
                marker.to_string_lossy().into_owned(),
            ],
            timeout_secs: 10,
            ..CodeStageDefinition::default()
        }),
        Point { x: 200.0, y: 0.0 },
        None,
    );
    let output = workflow.add_node(NodeKind::TextOutput, Point { x: 400.0, y: 0.0 }, None);
    workflow
        .connect(chat, PortId::Out, stage, PortId::In)
        .unwrap();
    workflow
        .connect(stage, PortId::Out, output, PortId::In)
        .unwrap();
    let store = Store::open(dir.join("runtime.redb")).unwrap();
    let runner = Runner::new(workflow.clone(), dir.to_path_buf()).unwrap();
    let run = store
        .create_run(None, dir.to_path_buf(), workflow, Some(runner))
        .unwrap();
    let runtime = ExternalRuntime::new(
        store.clone(),
        RunServices {
            run_id: run.id,
            dispatcher: Arc::new(Broker::new(store.clone())),
        },
    );
    (store, run.id, stage, runtime, marker)
}

async fn wait_for_stage(marker: &std::path::Path) {
    for _ in 0..100 {
        if marker.exists() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    panic!("delayed stage did not start");
}

#[tokio::test]
async fn stale_lease_owner_cannot_publish_delayed_stage_completion() {
    let dir = tempfile::tempdir().unwrap();
    let (store, run_id, stage, runtime, marker) = delayed_stage_runtime(dir.path()).await;
    let handle = tokio::spawn(async move { runtime.pump(run_id).await });
    wait_for_stage(&marker).await;
    let current = store.load_run(run_id).unwrap();
    store
        .update_run(run_id, current.revision, |run| {
            run.lease_owner = Some(uuid::Uuid::new_v4());
            run.lease_until_ms = now_ms().saturating_add(60_000);
            Ok(())
        })
        .unwrap();
    let result = handle.await.unwrap();
    assert!(matches!(result, Err(ExternalError::Conflict)));
    let stored = store.load_run(run_id).unwrap();
    assert_ne!(
        stored
            .external_runner
            .as_ref()
            .and_then(|runner| runner.node_run(stage))
            .map(|node| node.status),
        Some(NodeStatus::Succeeded)
    );
}

#[tokio::test]
async fn cancellation_during_delayed_stage_publishes_no_completion() {
    let dir = tempfile::tempdir().unwrap();
    let (store, run_id, stage, runtime, marker) = delayed_stage_runtime(dir.path()).await;
    let canceller = ExternalRuntime::new(
        store.clone(),
        RunServices {
            run_id,
            dispatcher: Arc::new(Broker::new(store.clone())),
        },
    );
    let handle = tokio::spawn(async move { runtime.pump(run_id).await });
    wait_for_stage(&marker).await;
    canceller.cancel(run_id).await.unwrap();
    let result = handle.await.unwrap();
    assert!(matches!(
        result,
        Ok(PumpResult::Finished(RunLifecycle::Cancelled))
    ));
    let stored = store.load_run(run_id).unwrap();
    assert_ne!(
        stored
            .external_runner
            .as_ref()
            .and_then(|runner| runner.node_run(stage))
            .map(|node| node.status),
        Some(NodeStatus::Succeeded)
    );
}

#[test]
fn dock_session_configs_and_conversation_survive_reopen_and_empty_db() {
    use forseti::model::{AgentSessionId, DockSessionConfig, DockView};

    let dir = tempfile::tempdir().unwrap();
    let workflow_path = dir.path().join("with-dock.forseti.json");
    let mut workflow = Workflow::default();
    let agent_node = workflow.add_node(
        NodeKind::Agent(AgentDefinition {
            agent_id: "dock-persist".into(),
            mode: AgentMode::Embedded,
            ..AgentDefinition::default()
        }),
        Point::default(),
        Some("Dock Agent"),
    );
    let session_id = AgentSessionId(uuid::Uuid::new_v4());
    workflow.agent_sessions = vec![DockSessionConfig {
        id: session_id,
        name: "Persistent Helper".into(),
        agent_node,
        view: DockView::Terminal,
    }];
    forseti::files::save_workflow(&workflow_path, &workflow).expect("save workflow");

    let db_path = dir.path().join("dock.redb");
    let conversation_id = {
        let store = Store::open(&db_path).expect("open store");
        let first = store
            .create_dock_conversation(session_id, Some(workflow_path.clone()), "Persistent Helper")
            .expect("create dock conversation");
        let second = store
            .create_dock_conversation(session_id, Some(workflow_path.clone()), "Persistent Helper")
            .expect("idempotent dock conversation");
        assert_eq!(first.id, second.id);
        store
            .append_message(
                first.id,
                first.revision,
                forseti::conversation::ConversationMessage {
                    author: MessageAuthor::User,
                    body: "remember this turn".into(),
                    timestamp_ms: now_ms(),
                    run_id: forseti::model::RunId(uuid::Uuid::new_v4()),
                    node_id: None,
                    attachments: Vec::new(),
                },
            )
            .expect("append user message");
        first.id
    };

    let loaded_workflow = forseti::files::load_workflow(&workflow_path).expect("reload workflow");
    assert_eq!(loaded_workflow.agent_sessions, workflow.agent_sessions);
    let reopened = Store::open(&db_path).expect("reopen store");
    let ids = std::collections::BTreeSet::from([session_id]);
    let map = reopened
        .dock_conversations(&ids)
        .expect("dock conversations map");
    assert_eq!(map.len(), 1);
    assert_eq!(map[&session_id].id, conversation_id);
    assert_eq!(map[&session_id].messages.len(), 1);
    assert_eq!(map[&session_id].messages[0].body, "remember this turn");
    drop(reopened);

    let empty_store = Store::open(dir.path().join("empty.redb")).expect("empty store");
    assert!(empty_store.dock_conversations(&ids).unwrap().is_empty());
    let fresh = empty_store
        .create_dock_conversation(session_id, Some(workflow_path.clone()), "Persistent Helper")
        .expect("create against empty db");
    assert_eq!(fresh.messages.len(), 0);
    assert_eq!(
        fresh.id, conversation_id,
        "conversation id is deterministic per session"
    );
}

#[tokio::test]
async fn persisted_pending_human_gate_claim_survives_reopen() {
    use forseti::model::NotificationSettings;
    use forseti::notify::{NotificationEvent, deliver_notification};
    use std::io::{Read, Write};

    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("gate-claims.redb");
    let mut workflow = Workflow::default();
    workflow.policy = WorkflowPolicy {
        default_effect: DefaultEffect::Allow,
        ..WorkflowPolicy::default()
    };
    let start = workflow.add_node(
        NodeKind::Start(StartDefinition {
            source: forseti::model::StartSource::Chat,
            inputs: vec![forseti::model::StartInput {
                kind: forseti::model::StartInputKind::Text,
                name: "input".into(),
                required: true,
            }],
        }),
        Point::default(),
        Some("Start"),
    );
    let gate = workflow.add_node(
        NodeKind::HumanGate {
            instructions: "Approve after restart".into(),
            parameters: Vec::new(),
        },
        Point { x: 200.0, y: 0.0 },
        Some("Gate"),
    );
    let end = workflow.add_node(
        NodeKind::End(EndDefinition {
            target: forseti::model::EndTarget::Chat,
        }),
        Point { x: 400.0, y: 0.0 },
        None,
    );
    workflow
        .connect(start, PortId::Out, gate, PortId::In)
        .unwrap();
    workflow
        .connect(gate, PortId::Approved, end, PortId::In)
        .unwrap();

    let mut runner = Runner::new_with_inputs(
        workflow.clone(),
        dir.path().to_path_buf(),
        forseti::model::StartValues {
            text: Some("go".into()),
            ..Default::default()
        },
    )
    .unwrap();
    let broker_store = Store::open(dir.path().join("broker.redb")).unwrap();
    let services = RunServices {
        run_id: forseti::model::RunId(uuid::Uuid::new_v4()),
        dispatcher: Arc::new(Broker::new(broker_store)),
    };
    runner.next_step(&services);
    let mut emitted = BTreeMap::new();
    emitted.insert(PortId::Out, vec![Arc::new(Value::Text("go".into()))]);
    runner.complete(
        start,
        Ok(forseti::run::NodeOutput {
            emitted,
            ..Default::default()
        }),
    );
    let _ = runner.next_step(&services);
    assert!(
        runner.pending_human().is_some(),
        "runner parked at human gate"
    );

    let (claim_key, run_id) = {
        let store = Store::open(&db_path).expect("store");
        let record = store
            .create_run(
                Some(dir.path().join("gate.forseti.json")),
                dir.path().to_path_buf(),
                workflow,
                Some(runner),
            )
            .expect("persist run");
        let stored = store.load_run(record.id).expect("load run");
        let pending = stored
            .external_runner
            .as_ref()
            .unwrap()
            .pending_human()
            .unwrap()
            .clone();
        let (key, _event) = NotificationEvent::for_human_gate(&stored, &pending);
        assert!(store.claim_notification(&key, 1000).expect("initial claim"));
        (key, record.id)
    };

    let reopened = Store::open(&db_path).expect("reopen");
    let stored = reopened.load_run(run_id).expect("load after reopen");
    let pending = stored
        .external_runner
        .as_ref()
        .unwrap()
        .pending_human()
        .unwrap()
        .clone();
    assert_eq!(pending.node_id, gate);
    let (recomputed_key, event) = NotificationEvent::for_human_gate(&stored, &pending);
    assert_eq!(recomputed_key, claim_key);
    assert!(
        !reopened.claim_notification(&claim_key, 2000).unwrap(),
        "duplicate claim refused after reopen"
    );

    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept one");
        stream
            .set_read_timeout(Some(std::time::Duration::from_secs(3)))
            .ok();
        let mut buf = [0u8; 4096];
        let n = stream.read(&mut buf).unwrap_or(0);
        let request = String::from_utf8_lossy(&buf[..n]).to_string();
        let _ = tx.send(request);
        let body = "{}";
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.write_all(response.as_bytes());
    });
    let settings = NotificationSettings {
        system: false,
        webhook_url: Some(format!("http://{addr}/hook")),
        webhook_token_env: None,
    };
    let new_key = format!("{}:new", claim_key);
    assert!(reopened.claim_notification(&new_key, 3000).unwrap());
    deliver_notification(&settings, &event)
        .await
        .expect("deliver new gate");
    let received = rx
        .recv_timeout(std::time::Duration::from_secs(2))
        .expect("one request received");
    assert!(received.starts_with("POST /hook"));
    server
        .join()
        .expect("server thread exits after one request");
    drop(reopened);
}
