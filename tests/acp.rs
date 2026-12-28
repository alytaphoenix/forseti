use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::JoinHandle,
    time::Duration,
};

use agent_client_protocol::v1::schema;
use forseti::{
    acp::{AcpPermissionPolicy, run_acp_prompt},
    agent::{AgentRequest, execute},
    dispatch::{ToolDispatcher, ToolInvocation},
    model::{
        AcpConfig, AgentDefinition, AgentMessage, AgentMode, AgentRole, AgentTool, NodeKind, Point,
        PortId, RunId, StartDefinition, StartInput, StartInputKind, StartSource, Value, Workflow,
    },
    run::ReceivedValue,
    store::Store,
    tool::CommandResult,
};
use serde_json::{Value as Json, json};

struct MockOpenAi {
    base_url: String,
    bodies: Arc<Mutex<Vec<Json>>>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl MockOpenAi {
    fn start(replies: Vec<&'static str>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock openai");
        listener.set_nonblocking(true).expect("nonblocking");
        let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
        let bodies: Arc<Mutex<Vec<Json>>> = Arc::new(Mutex::new(Vec::new()));
        let thread_bodies = bodies.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = stop.clone();
        let handle = std::thread::spawn(move || {
            let mut index = 0usize;
            while !thread_stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        stream.set_nonblocking(false).ok();
                        let body = read_http_body(&mut stream);
                        thread_bodies.lock().unwrap().push(body);
                        let text = replies
                            .get(index)
                            .or_else(|| replies.last())
                            .copied()
                            .unwrap_or("mock");
                        index += 1;
                        let payload = json!({
                            "id": "chatcmpl-mock",
                            "object": "chat.completion",
                            "created": 1,
                            "model": "mock-model",
                            "choices": [{
                                "index": 0,
                                "message": {"role": "assistant", "content": text},
                                "finish_reason": "stop"
                            }]
                        })
                        .to_string();
                        let response = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            payload.len(),
                            payload
                        );
                        let _ = stream.write_all(response.as_bytes());
                        let _ = stream.flush();
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(2)),
                }
            }
        });
        Self {
            base_url,
            bodies,
            stop,
            handle: Some(handle),
        }
    }
}

impl Drop for MockOpenAi {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn read_http_body(stream: &mut TcpStream) -> Json {
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .expect("read timeout");
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    let header_end = loop {
        let n = stream.read(&mut chunk).expect("read headers");
        assert!(n > 0, "EOF before headers");
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
    };
    let headers = String::from_utf8_lossy(&buf[..header_end]).to_ascii_lowercase();
    let len = headers
        .lines()
        .find_map(|l| l.strip_prefix("content-length:"))
        .and_then(|v| v.trim().parse::<usize>().ok())
        .unwrap_or(0);
    while buf.len() < header_end + len {
        let n = stream.read(&mut chunk).expect("read body");
        assert!(n > 0, "EOF before body");
        buf.extend_from_slice(&chunk[..n]);
    }
    serde_json::from_slice(&buf[header_end..header_end + len]).expect("valid JSON body")
}

#[derive(Debug)]
struct UnusedDispatcher;

impl ToolDispatcher for UnusedDispatcher {
    fn dispatch(
        &self,
        _invocation: ToolInvocation,
    ) -> futures::future::BoxFuture<'static, CommandResult> {
        Box::pin(async move {
            CommandResult {
                content: "dispatcher not expected in ACP client test".into(),
                is_error: true,
                duration: Duration::ZERO,
            }
        })
    }
}

fn make_http_agent_workflow(
    name: &str,
    base_url: &str,
    prompt: &str,
) -> (Workflow, forseti::model::NodeId) {
    let mut workflow = Workflow::default();
    workflow.name = name.into();
    workflow.policy = forseti::model::WorkflowPolicy::legacy_allow();
    let start = workflow.add_node(
        NodeKind::Start(StartDefinition {
            source: StartSource::Chat,
            inputs: vec![StartInput {
                kind: StartInputKind::Text,
                name: "input".into(),
                required: true,
            }],
        }),
        Point { x: 0.0, y: 0.0 },
        Some("Start"),
    );
    let agent = workflow.add_node(
        NodeKind::Agent(AgentDefinition {
            base_url: base_url.into(),
            api_key_env: String::new(),
            system_prompt: prompt.into(),
            agent_id: "acp-target".into(),
            ..Default::default()
        }),
        Point { x: 200.0, y: 0.0 },
        Some("Target Agent"),
    );
    let end = workflow.add_node(
        NodeKind::End(forseti::model::EndDefinition {
            target: forseti::model::EndTarget::Chat,
        }),
        Point { x: 400.0, y: 0.0 },
        Some("End"),
    );
    workflow
        .connect(start, PortId::Out, agent, PortId::In)
        .unwrap();
    workflow
        .connect(agent, PortId::Out, end, PortId::In)
        .unwrap();
    (workflow, agent)
}

#[test]
fn acp_model_validation_and_permission_policy() {
    let mut workflow = Workflow::default();
    let agent_node = workflow.add_node(
        NodeKind::Agent(AgentDefinition {
            acp: Some(AcpConfig {
                command: "   ".into(),
                ..Default::default()
            }),
            ..Default::default()
        }),
        Point::default(),
        Some("ACP"),
    );
    assert!(workflow.validate().is_err(), "empty ACP command rejected");

    if let Some(NodeKind::Agent(agent)) = workflow.nodes.get_mut(&agent_node).map(|n| &mut n.kind) {
        agent.acp = Some(AcpConfig {
            command: "claude-code-acp".into(),
            ..Default::default()
        });
        agent.mode = AgentMode::External;
    }
    assert!(workflow.validate().is_err(), "non-embedded ACP rejected");

    if let Some(NodeKind::Agent(agent)) = workflow.nodes.get_mut(&agent_node).map(|n| &mut n.kind) {
        agent.mode = AgentMode::Embedded;
    }
    assert!(workflow.validate().is_ok());

    let vali = AcpConfig::vali_bot("researcher");
    assert_eq!(vali.command, "vali");
    assert_eq!(vali.args, vec!["acp", "--bot", "researcher"]);
    assert_eq!(vali.timeout_secs, 600);

    let vibe = AcpConfig::vibe();
    assert_eq!(vibe.command, "vibe-acp");
    assert!(vibe.args.is_empty());
    assert_eq!(vibe.timeout_secs, 600);
    assert!(vibe.validate().is_ok());

    let options = vec![
        schema::PermissionOption::new(
            "opt-allow",
            "Allow",
            schema::PermissionOptionKind::AllowOnce,
        ),
        schema::PermissionOption::new(
            "opt-reject",
            "Reject",
            schema::PermissionOptionKind::RejectOnce,
        ),
    ];
    assert_eq!(
        AcpPermissionPolicy::AutoApprove.outcome(&options),
        schema::RequestPermissionOutcome::Selected(schema::SelectedPermissionOutcome::new(
            "opt-allow"
        ))
    );
    assert_eq!(
        AcpPermissionPolicy::Deny.outcome(&options),
        schema::RequestPermissionOutcome::Selected(schema::SelectedPermissionOutcome::new(
            "opt-reject"
        ))
    );
    assert_eq!(
        AcpPermissionPolicy::Deny.outcome(&options[..1]),
        schema::RequestPermissionOutcome::Cancelled
    );

    // Old v4 JSON without `acp` decodes cleanly with acp disabled.
    let json = json!({
        "format_version": 4,
        "name": "Legacy",
        "base_url": "https://api.openai.com/v1",
        "api_key_env": "OPENAI_API_KEY",
        "efficient_model": "gpt-4.1-mini",
        "capable_model": "gpt-4.1",
        "system_prompt": ""
    });
    let decoded: AgentDefinition = serde_json::from_value(json).unwrap();
    assert!(decoded.acp.is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn forseti_acp_binary_serves_durable_agent_over_stdio() {
    let mock = MockOpenAi::start(vec!["reply-from-forseti"]);
    let dir = tempfile::tempdir().expect("tempdir");
    let (workflow, _agent_node) =
        make_http_agent_workflow("Forseti ACP Serve Test", &mock.base_url, "Be helpful");
    workflow.validate().expect("valid workflow");
    let workflow_path = dir.path().join("serve.forseti.json");
    forseti::files::save_workflow(&workflow_path, &workflow).expect("save workflow");
    let db_path = dir.path().join("acp-serve.redb");

    let config = AcpConfig {
        command: env!("CARGO_BIN_EXE_forseti-acp").to_owned(),
        args: vec![
            "--workflow".into(),
            workflow_path.to_string_lossy().into_owned(),
            "--database".into(),
            db_path.to_string_lossy().into_owned(),
        ],
        timeout_secs: 30,
        ..Default::default()
    };
    let outcome = run_acp_prompt(
        &config,
        dir.path(),
        Vec::new(),
        None,
        vec![schema::ContentBlock::Text(schema::TextContent::new(
            "ping through ACP",
        ))],
        None,
    )
    .await
    .expect("ACP subprocess prompt succeeds");
    assert_eq!(outcome.text, "reply-from-forseti");
    assert_eq!(outcome.stop_reason, schema::StopReason::EndTurn);

    let bodies = mock.bodies.lock().unwrap();
    assert_eq!(bodies.len(), 1);
    assert!(bodies[0].to_string().contains("ping through ACP"));

    // A real redb run was persisted for the turn.
    let store = Store::open(&db_path).expect("open db after run");
    assert_eq!(store.list_runs().unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn embedded_agent_acp_transport_runs_through_agent_execute() {
    let mock = MockOpenAi::start(vec!["acp-transport-answer"]);
    let dir = tempfile::tempdir().expect("tempdir");
    let (inner_workflow, _inner_node) =
        make_http_agent_workflow("Inner ACP Target", &mock.base_url, "Inner instructions");
    inner_workflow.validate().expect("valid inner workflow");
    let inner_path = dir.path().join("inner.forseti.json");
    forseti::files::save_workflow(&inner_path, &inner_workflow).expect("save inner workflow");
    let db_path = dir.path().join("inner-acp.redb");

    // Outer embedded agent uses ACP transport to call inner Forseti agent via forseti-acp.
    let acp_config = AcpConfig {
        command: env!("CARGO_BIN_EXE_forseti-acp").to_owned(),
        args: vec![
            "--workflow".into(),
            inner_path.to_string_lossy().into_owned(),
            "--database".into(),
            db_path.to_string_lossy().into_owned(),
        ],
        timeout_secs: 45,
        ..Default::default()
    };

    let mut definition = AgentDefinition {
        agent_id: "outer-acp".into(),
        mode: AgentMode::Embedded,
        acp: Some(acp_config),
        ..Default::default()
    };
    // Give outer agent an ACP preset-style config pointing at inner workflow.
    if let Some(acp) = &mut definition.acp {
        acp.command = env!("CARGO_BIN_EXE_forseti-acp").to_owned();
        acp.args = vec![
            "--workflow".into(),
            inner_path.to_string_lossy().into_owned(),
            "--agent-id".into(),
            "acp-target".into(),
            "--database".into(),
            db_path.to_string_lossy().into_owned(),
        ];
    }

    let output = execute(AgentRequest {
        run_id: RunId(uuid::Uuid::new_v4()),
        node_id: None,
        task_id: None,
        agent_id: definition.agent_id.clone(),
        definition,
        run_working_dir: dir.path().to_path_buf(),
        inputs: vec![ReceivedValue {
            value: Arc::new(Value::Text("current user question".into())),
            source_title: "Input".into(),
        }],
        tools: Vec::<AgentTool>::new(),
        history: vec![
            AgentMessage {
                role: AgentRole::User,
                text: "prior user turn".into(),
            },
            AgentMessage {
                role: AgentRole::Assistant,
                text: "prior assistant turn".into(),
            },
        ],
        dispatcher: Arc::new(UnusedDispatcher),
    })
    .await
    .expect("ACP agent execute succeeds");

    assert_eq!(output.text, "acp-transport-answer");
    assert!(output.selected_models[0].starts_with("acp:"));

    let bodies = mock.bodies.lock().unwrap();
    assert_eq!(bodies.len(), 1, "inner agent called OpenAI endpoint once");
    let text_dump = bodies[0].to_string();
    let p_prior_u = text_dump
        .find("prior user turn")
        .expect("prior user included");
    let p_prior_a = text_dump
        .find("prior assistant turn")
        .expect("prior assistant included");
    let p_current = text_dump
        .find("current user question")
        .expect("current user input included");
    assert!(p_prior_u < p_prior_a && p_prior_a < p_current);
}

struct SlowOpenAi {
    base_url: String,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl Drop for SlowOpenAi {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn start_slow_openai(delay: Duration, reply: &'static str) -> SlowOpenAi {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind slow mock openai");
    listener.set_nonblocking(true).expect("nonblocking");
    let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
    let stop = Arc::new(AtomicBool::new(false));
    let thread_stop = stop.clone();
    let handle = std::thread::spawn(move || {
        while !thread_stop.load(Ordering::SeqCst) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    stream
                        .set_nonblocking(false)
                        .expect("blocking slow mock stream");
                    let _ = read_http_body(&mut stream);
                    std::thread::sleep(delay);
                    if thread_stop.load(Ordering::SeqCst) {
                        break;
                    }
                    let payload = json!({
                        "id": "chatcmpl-slow",
                        "object": "chat.completion",
                        "created": 1,
                        "model": "mock-model",
                        "choices": [{
                            "index": 0,
                            "message": {"role": "assistant", "content": reply},
                            "finish_reason": "stop"
                        }]
                    })
                    .to_string();
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        payload.len(),
                        payload
                    );
                    let _ = stream.write_all(response.as_bytes());
                    let _ = stream.flush();
                }
                Err(_) => std::thread::sleep(Duration::from_millis(2)),
            }
        }
    });
    SlowOpenAi {
        base_url,
        stop,
        handle: Some(handle),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn forseti_acp_server_cancels_slow_turn_via_wire_session_cancel() {
    use agent_client_protocol::{AcpAgent, AcpAgentConfig, Client, schema::ProtocolVersion};

    let slow = start_slow_openai(Duration::from_millis(1500), "should-not-finish-prompt");
    let dir = tempfile::tempdir().expect("tempdir");
    let (workflow, _agent_node) =
        make_http_agent_workflow("Slow ACP Target", &slow.base_url, "Be slow");
    let workflow_path = dir.path().join("slow.forseti.json");
    forseti::files::save_workflow(&workflow_path, &workflow).unwrap();
    let db_path = dir.path().join("slow-acp.redb");

    let transport = AcpAgent::new(AcpAgentConfig::new(env!("CARGO_BIN_EXE_forseti-acp")).args(
        vec![
            "--workflow".into(),
            workflow_path.to_string_lossy().into_owned(),
            "--database".into(),
            db_path.to_string_lossy().into_owned(),
        ],
    ));

    tokio::time::timeout(Duration::from_secs(10), async move {
        Client
            .v1()
            .name("forseti-cancel-test")
            .connect_with(transport, async |cx| {
                let init = cx
                    .send_request(schema::InitializeRequest::new(ProtocolVersion::V1))
                    .block_task()
                    .await?;
                assert!(
                    !init.agent_capabilities.prompt_capabilities.image,
                    "server must not advertise image capability it does not consume"
                );
                let session = cx
                    .send_request(schema::NewSessionRequest::new(
                        std::env::current_dir().unwrap(),
                    ))
                    .block_task()
                    .await?;
                let prompt = cx
                    .send_request(schema::PromptRequest::new(
                        session.session_id.clone(),
                        vec![schema::ContentBlock::Text(schema::TextContent::new(
                            "go slow",
                        ))],
                    ))
                    .block_task();
                tokio::pin!(prompt);
                tokio::time::sleep(Duration::from_millis(400)).await;
                cx.send_notification(schema::CancelNotification::new(session.session_id))?;
                let response = (&mut prompt).await?;
                assert_eq!(response.stop_reason, schema::StopReason::Cancelled);
                Ok(())
            })
            .await
            .map_err(|error| error.to_string())
    })
    .await
    .expect("cancel returned StopReason::Cancelled within 10s (before 1.5s model delay + pump)")
    .expect("client session succeeded");
}

#[test]
fn model_targets_validate_tier_uniqueness_urls_and_serde() {
    use forseti::model::{ModelTarget, ModelTargetTier, ModelTargetTransport};

    let legacy: AgentDefinition = serde_json::from_value(json!({
        "base_url": "https://api.openai.com/v1",
        "api_key_env": "OPENAI_API_KEY",
        "efficient_model": "gpt-4.1-mini",
        "capable_model": "gpt-4.1",
        "system_prompt": ""
    }))
    .unwrap();
    assert!(legacy.model_targets.is_empty());

    let vibe = ModelTarget::vibe();
    assert_eq!(vibe.model_id, "vibe");
    assert_eq!(vibe.tier, ModelTargetTier::Capable);
    assert!(vibe.validate().is_ok());

    let mut workflow = Workflow::default();
    let node = workflow.add_node(
        NodeKind::Agent(AgentDefinition {
            model_targets: vec![
                ModelTarget {
                    model_id: "third-http".into(),
                    tier: ModelTargetTier::Efficient,
                    transport: ModelTargetTransport::Http {
                        base_url: "http://127.0.0.1:11434/v1".into(),
                        api_key_env: String::new(),
                    },
                },
                vibe.clone(),
            ],
            ..Default::default()
        }),
        Point::default(),
        Some("Routed agent"),
    );
    assert!(workflow.validate().is_ok());

    // Duplicate tier targets are rejected.
    if let Some(NodeKind::Agent(agent)) = workflow.nodes.get_mut(&node).map(|n| &mut n.kind) {
        agent.model_targets.push(ModelTarget {
            model_id: "vibe-other-id".into(),
            tier: ModelTargetTier::Capable,
            transport: ModelTargetTransport::Acp {
                config: AcpConfig::vibe(),
            },
        });
    }
    assert!(workflow.validate().is_err());

    // Colliding model ID with a base model is rejected.
    if let Some(NodeKind::Agent(agent)) = workflow.nodes.get_mut(&node).map(|n| &mut n.kind) {
        agent.model_targets.truncate(2);
        agent.model_targets[0].model_id = agent.efficient_model.clone();
    }
    assert!(workflow.validate().is_err());

    // Invalid HTTP target URL is rejected.
    if let Some(NodeKind::Agent(agent)) = workflow.nodes.get_mut(&node).map(|n| &mut n.kind) {
        agent.model_targets[0].model_id = "third-http".into();
        if let ModelTargetTransport::Http { base_url, .. } = &mut agent.model_targets[0].transport {
            *base_url = "not-a-url".into();
        }
    }
    assert!(workflow.validate().is_err());

    // Node-level ACP transport remains mutually exclusive with route.enabled even
    // when per-tier model targets exist.
    if let Some(NodeKind::Agent(agent)) = workflow.nodes.get_mut(&node).map(|n| &mut n.kind) {
        agent.acp = Some(AcpConfig::vibe());
        agent.route.enabled = true;
    }
    assert!(workflow.validate().is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn acp_model_target_serves_capable_only_and_failover_in_agent_execute() {
    use forseti::model::{ModelTarget, ModelTargetTier, ModelTargetTransport, RouteStrategy};

    let dir = tempfile::tempdir().expect("tempdir");
    let make_target = |label: &str, reply: &'static str| {
        let mock = MockOpenAi::start(vec![reply]);
        let (mut inner_workflow, inner_node) =
            make_http_agent_workflow(&format!("Inner {label}"), &mock.base_url, "Inner prompt");
        if let Some(NodeKind::Agent(agent)) = inner_workflow
            .nodes
            .get_mut(&inner_node)
            .map(|n| &mut n.kind)
        {
            // Inner node stays on plain HTTP routing (no route.enabled requirement).
            agent.route.enabled = false;
        }
        inner_workflow.validate().expect("valid inner workflow");
        let inner_path = dir.path().join(format!("{label}.forseti.json"));
        forseti::files::save_workflow(&inner_path, &inner_workflow).expect("save inner");
        let config = AcpConfig {
            command: env!("CARGO_BIN_EXE_forseti-acp").to_owned(),
            args: vec![
                "--workflow".into(),
                inner_path.to_string_lossy().into_owned(),
                "--agent-id".into(),
                "acp-target".into(),
                "--database".into(),
                dir.path()
                    .join(format!("{label}.redb"))
                    .to_string_lossy()
                    .into_owned(),
            ],
            timeout_secs: 60,
            ..Default::default()
        };
        (mock, config)
    };

    // 1. CapableOnly strategy resolves the Capable tier's ACP override directly
    // and never contacts the node's HTTP base_url.
    let outer_http = MockOpenAi::start(vec!["http-should-not-be-called"]);
    let (inner_a, target_config_a) = make_target("capable-direct", "served-by-acp-capable");
    // Deliberately set an unset HTTP key env var: pure ACP-target routing must
    // never resolve or require the default HTTP API key.
    let direct_definition = AgentDefinition {
        base_url: outer_http.base_url.clone(),
        api_key_env: "FORSETI_TEST_DEFINITELY_UNSET_HTTP_KEY".into(),
        efficient_model: "http-efficient".into(),
        capable_model: "http-capable".into(),
        route: forseti::model::AgentRoute {
            enabled: true,
            strategy: RouteStrategy::CapableOnly,
        },
        model_targets: vec![ModelTarget {
            model_id: "vibe-model".into(),
            tier: ModelTargetTier::Capable,
            transport: ModelTargetTransport::Acp {
                config: target_config_a,
            },
        }],
        ..Default::default()
    };
    let direct_output = execute(AgentRequest {
        run_id: RunId(uuid::Uuid::new_v4()),
        node_id: None,
        task_id: None,
        agent_id: "outer-target".into(),
        definition: direct_definition,
        run_working_dir: dir.path().to_path_buf(),
        inputs: vec![ReceivedValue {
            value: Arc::new(Value::Text("direct capable prompt".into())),
            source_title: "Input".into(),
        }],
        tools: Vec::new(),
        history: vec![],
        dispatcher: Arc::new(UnusedDispatcher),
    })
    .await
    .expect("CapableOnly ACP target execute succeeds");
    assert_eq!(direct_output.text, "served-by-acp-capable");
    assert_eq!(direct_output.selected_models, vec!["vibe-model".to_owned()]);
    assert!(direct_output.tool_calls.is_empty());
    assert!(outer_http.bodies.lock().unwrap().is_empty());
    assert_eq!(inner_a.bodies.lock().unwrap().len(), 1);

    // 2. EfficientFirst auto routing falls back from an unreachable HTTP primary
    // model to the remaining candidate model target over ACP.
    let (inner_b, target_config_b) = make_target("auto-failover", "served-by-acp-failover");
    let fallback_definition = AgentDefinition {
        base_url: "http://127.0.0.1:1/v1".into(),
        api_key_env: String::new(),
        efficient_model: "http-efficient".into(),
        capable_model: "http-capable".into(),
        route: forseti::model::AgentRoute {
            enabled: true,
            strategy: RouteStrategy::EfficientFirst,
        },
        model_targets: vec![ModelTarget {
            model_id: "vibe-model".into(),
            tier: ModelTargetTier::Capable,
            transport: ModelTargetTransport::Acp {
                config: target_config_b,
            },
        }],
        ..Default::default()
    };
    let fallback_output = execute(AgentRequest {
        run_id: RunId(uuid::Uuid::new_v4()),
        node_id: None,
        task_id: None,
        agent_id: "outer-target".into(),
        definition: fallback_definition,
        run_working_dir: dir.path().to_path_buf(),
        inputs: vec![ReceivedValue {
            value: Arc::new(Value::Text("simple hi".into())),
            source_title: "Input".into(),
        }],
        tools: Vec::new(),
        history: vec![],
        dispatcher: Arc::new(UnusedDispatcher),
    })
    .await
    .expect("ACP failover target execute succeeds");
    assert_eq!(fallback_output.text, "served-by-acp-failover");
    assert_eq!(
        fallback_output.selected_models,
        vec!["vibe-model".to_owned()]
    );
    assert_eq!(inner_b.bodies.lock().unwrap().len(), 1);
}
