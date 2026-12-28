use std::{
    collections::HashMap,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    sync::{Arc, Mutex},
    thread::JoinHandle,
    time::Duration,
};

use forseti::{
    agent::{self, AgentError, AgentRequest},
    dispatch::{ToolDispatcher, ToolInvocation},
    model::{
        AgentDefinition, AgentRoute, AgentTool, BinaryValue, CommandTool, ImageValue,
        RouteStrategy, RunId, Value,
    },
    run::ReceivedValue,
    tool::{CommandResult, execute_command},
};
use serde_json::{Value as Json, json};

#[derive(Clone, Debug)]
struct Record {
    path: String,
    headers: HashMap<String, String>,
    body: Json,
}

struct TestServer {
    address: String,
    records: Arc<Mutex<Vec<Record>>>,
    handle: Option<JoinHandle<()>>,
    stop: Arc<std::sync::atomic::AtomicBool>,
}

impl TestServer {
    fn start(
        expected: usize,
        handler: impl Fn(usize, &Json, &HashMap<String, String>) -> (u16, String) + Send + 'static,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let address = format!("http://{}", listener.local_addr().expect("address"));
        let records = Arc::new(Mutex::new(Vec::new()));
        let captured = records.clone();
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let thread_stop = stop.clone();
        let handle = std::thread::spawn(move || {
            listener
                .set_nonblocking(true)
                .expect("nonblocking listener");
            for index in 0..expected {
                let mut socket = loop {
                    if thread_stop.load(std::sync::atomic::Ordering::SeqCst) {
                        return;
                    }
                    match listener.accept() {
                        Ok((stream, _)) => break stream,
                        Err(_) => std::thread::sleep(Duration::from_millis(2)),
                    }
                };
                socket.set_nonblocking(false).expect("blocking stream");
                let (path, headers, body) = read_request(&mut socket);
                let body: Json = serde_json::from_slice(&body).unwrap_or(Json::Null);
                captured.lock().expect("records").push(Record {
                    path,
                    headers: headers.clone(),
                    body: body.clone(),
                });
                let (status, response) = handler(index, &body, &headers);
                let reason = if status == 200 { "OK" } else { "Error" };
                let response = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}",
                    response.len()
                );
                socket
                    .write_all(response.as_bytes())
                    .expect("write response");
                socket.flush().expect("flush");
            }
        });
        Self {
            address,
            records,
            handle: Some(handle),
            stop,
        }
    }

    fn base(&self) -> String {
        format!("{}/v1", self.address)
    }

    fn records(&self) -> Vec<Record> {
        self.records.lock().expect("records").clone()
    }

    fn join(mut self) {
        if let Some(handle) = self.handle.take() {
            handle.join().expect("server thread");
        }
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn read_request(socket: &mut TcpStream) -> (String, HashMap<String, String>, Vec<u8>) {
    socket
        .set_read_timeout(Some(Duration::from_secs(10)))
        .expect("timeout");
    let mut buffer = Vec::new();
    let mut chunk = [0_u8; 4096];
    let header_end = loop {
        let read = socket.read(&mut chunk).expect("read");
        assert!(read > 0, "connection closed before headers");
        buffer.extend_from_slice(&chunk[..read]);
        if let Some(position) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
            break position + 4;
        }
    };
    let headers_text = String::from_utf8_lossy(&buffer[..header_end]);
    let mut lines = headers_text.split("\r\n");
    let request_line = lines.next().unwrap_or_default();
    let path = request_line
        .split_whitespace()
        .nth(1)
        .unwrap_or_default()
        .to_owned();
    let mut headers = HashMap::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
        }
    }
    let content_length = headers
        .get("content-length")
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(0);
    let mut body = buffer[header_end..].to_vec();
    while body.len() < content_length {
        let read = socket.read(&mut chunk).expect("read body");
        assert!(read > 0, "connection closed before body");
        body.extend_from_slice(&chunk[..read]);
    }
    body.truncate(content_length);
    (path, headers, body)
}

fn text_response(text: &str) -> String {
    json!({ "choices": [{ "message": { "role": "assistant", "content": text } }] }).to_string()
}

fn tool_call_response(id: &str, name: &str, arguments: Json) -> String {
    json!({
        "choices": [{
            "message": {
                "role": "assistant",
                "content": null,
                "tool_calls": [{
                    "id": id,
                    "type": "function",
                    "function": { "name": name, "arguments": arguments.to_string() }
                }]
            }
        }]
    })
    .to_string()
}

#[derive(Debug)]
struct DirectTestDispatcher;

impl ToolDispatcher for DirectTestDispatcher {
    fn dispatch(
        &self,
        invocation: ToolInvocation,
    ) -> futures::future::BoxFuture<'static, CommandResult> {
        Box::pin(async move {
            let AgentTool::Command(tool) = invocation.tool else {
                panic!("direct dispatcher expects command tools");
            };
            execute_command(
                &tool,
                &invocation.arguments,
                &std::env::current_dir().expect("cwd"),
            )
            .await
        })
    }
}

fn request(
    base: &str,
    efficient: &str,
    capable: &str,
    inputs: Vec<ReceivedValue>,
    tools: Vec<CommandTool>,
) -> AgentRequest {
    AgentRequest {
        run_id: RunId(uuid::Uuid::new_v4()),
        node_id: None,
        task_id: None,
        agent_id: "default".into(),
        definition: AgentDefinition {
            base_url: base.to_owned(),
            api_key_env: String::new(),
            efficient_model: efficient.to_owned(),
            capable_model: capable.to_owned(),
            system_prompt: "You are a test agent.".into(),
            ..AgentDefinition::default()
        },
        run_working_dir: std::env::current_dir().expect("cwd"),
        inputs,
        tools: tools.into_iter().map(AgentTool::from).collect(),
        history: Vec::new(),
        dispatcher: Arc::new(DirectTestDispatcher),
    }
}

fn text_input(title: &str, text: &str) -> ReceivedValue {
    ReceivedValue {
        value: Arc::new(Value::Text(text.into())),
        source_title: title.into(),
    }
}

fn echo_tool(program: &str, timeout: u64) -> CommandTool {
    CommandTool {
        name: "echo_json".into(),
        description: "Echo JSON arguments".into(),
        parameters: json!({
            "type": "object",
            "properties": { "value": { "type": "string" } },
            "required": ["value"],
            "additionalProperties": false
        }),
        program: program.into(),
        args: Vec::new(),
        working_dir: None,
        timeout_secs: timeout,
    }
}

#[tokio::test]
async fn sends_auth_models_tools_text_and_images_and_decodes_text() {
    let key_name = "FORSETI_TEST_AUTH_KEY";
    unsafe { std::env::set_var(key_name, "secret-token") };
    let server = TestServer::start(1, |_, request, _| {
        assert_eq!(request["model"], "efficient-a");
        (200, text_response("final answer"))
    });
    let mut agent_request = request(
        &server.base(),
        "efficient-a",
        "capable-a",
        vec![
            text_input("Chat", "hello"),
            ReceivedValue {
                value: Arc::new(Value::Image(ImageValue {
                    path: "/tmp/picture.png".into(),
                    bytes: Arc::new(vec![1, 2, 3]),
                    mime: "image/png".into(),
                })),
                source_title: "Image".into(),
            },
        ],
        vec![echo_tool("/bin/cat", 5)],
    );
    agent_request.definition.api_key_env = key_name.into();

    let output = agent::execute(agent_request).await.expect("agent");
    assert_eq!(output.text, "final answer");
    assert_eq!(output.selected_models, vec!["efficient-a"]);
    assert!(output.tool_calls.is_empty());

    let records = server.records();
    let record = &records[0];
    assert_eq!(record.path, "/v1/chat/completions");
    assert_eq!(
        record.headers.get("authorization").map(String::as_str),
        Some("Bearer secret-token")
    );
    assert_eq!(record.body["tools"][0]["function"]["name"], "echo_json");
    let user_message = record.body["messages"]
        .as_array()
        .expect("messages")
        .iter()
        .find(|message| message["role"] == "user")
        .expect("user message");
    let serialized = serde_json::to_string(user_message).expect("messages");
    assert!(serialized.contains("[Chat]\\nhello"), "{serialized}");
    assert!(
        serialized.contains("data:image/png;base64,AQID"),
        "{serialized}"
    );
    server.join();
}

#[tokio::test]
async fn route_policy_selects_the_requested_model() {
    for (strategy, expected) in [
        (RouteStrategy::EfficientOnly, "efficient-a"),
        (RouteStrategy::CapableOnly, "capable-a"),
    ] {
        let server = TestServer::start(1, move |_, request, _| {
            assert_eq!(request["model"], expected);
            (200, text_response("final answer"))
        });
        let mut agent_request = request(
            &server.base(),
            "efficient-a",
            "capable-a",
            vec![text_input("Chat", "hello")],
            Vec::new(),
        );
        agent_request.definition.route = AgentRoute {
            enabled: true,
            strategy,
        };
        let output = agent::execute(agent_request).await.expect("agent");
        assert_eq!(output.selected_models, vec![expected.to_owned()]);
        server.join();
    }
}

#[tokio::test]
async fn executes_tool_call_and_preserves_call_and_result_history() {
    let server = TestServer::start(2, |index, request, _| {
        if index == 0 {
            assert_eq!(request["model"], "efficient-a");
            (
                200,
                tool_call_response("call_1", "echo_json", json!({ "value": "payload" })),
            )
        } else {
            assert_eq!(
                request["messages"]
                    .as_array()
                    .expect("messages")
                    .last()
                    .expect("last")["role"],
                "tool"
            );
            (200, text_response("tool completed"))
        }
    });
    let output = agent::execute(request(
        &server.base(),
        "efficient-a",
        "capable-a",
        vec![text_input("Chat", "use a tool")],
        vec![echo_tool("/bin/cat", 5)],
    ))
    .await
    .expect("agent");
    assert_eq!(output.text, "tool completed");
    assert_eq!(output.tool_calls.len(), 1);
    assert_eq!(output.tool_calls[0].name, "echo_json");
    assert!(!output.tool_calls[0].is_error);
    let records = server.records();
    let second = &records[1].body;
    let messages = second["messages"].as_array().expect("messages");
    let assistant = messages
        .iter()
        .find(|message| message["role"] == "assistant" && message.get("tool_calls").is_some())
        .expect("assistant call");
    assert_eq!(assistant["tool_calls"][0]["id"], "call_1");
    let tool = messages
        .iter()
        .rev()
        .find(|message| message["role"] == "tool")
        .expect("tool result");
    assert_eq!(tool["tool_call_id"], "call_1");
    assert_eq!(tool["content"], "{\"value\":\"payload\"}");
    server.join();
}

#[tokio::test]
async fn failed_tool_result_escalates_to_capable_model() {
    let server = TestServer::start(2, |index, request, _| {
        if index == 0 {
            assert_eq!(request["model"], "efficient-a");
            (
                200,
                tool_call_response("call_fail", "echo_json", json!({ "value": "x" })),
            )
        } else {
            assert_eq!(request["model"], "capable-a", "request was {}", request);
            (200, text_response("recovered"))
        }
    });
    let output = agent::execute(request(
        &server.base(),
        "efficient-a",
        "capable-a",
        vec![text_input("Chat", "fail once")],
        vec![echo_tool("/usr/bin/false", 5)],
    ))
    .await
    .expect("agent");
    assert_eq!(output.text, "recovered");
    assert_eq!(output.selected_models, vec!["efficient-a", "capable-a"]);
    assert!(output.tool_calls[0].is_error);
    server.join();
}

#[tokio::test]
async fn surfaces_http_and_missing_key_and_malformed_response_errors() {
    let server = TestServer::start(1, |_, _, _| (500, "local agent failure".into()));
    let error = agent::execute(request(
        &server.base(),
        "efficient-a",
        "capable-a",
        vec![text_input("Chat", "x")],
        Vec::new(),
    ))
    .await
    .expect_err("http error");
    assert!(matches!(error, AgentError::Provider { status: 500, .. }));
    assert!(error.to_string().contains("local agent failure"));
    server.join();

    let missing = "FORSETI_TEST_MISSING_KEY_987654";
    unsafe { std::env::remove_var(missing) };
    let mut missing_request = request(
        "http://127.0.0.1:9/v1",
        "efficient-a",
        "capable-a",
        vec![text_input("Chat", "x")],
        Vec::new(),
    );
    missing_request.definition.api_key_env = missing.into();
    let error = agent::execute(missing_request)
        .await
        .expect_err("missing key");
    assert!(matches!(error, AgentError::MissingApiKey { .. }));

    let server = TestServer::start(1, |_, _, _| (200, "not json".into()));
    let error = agent::execute(request(
        &server.base(),
        "efficient-a",
        "capable-a",
        vec![text_input("Chat", "x")],
        Vec::new(),
    ))
    .await
    .expect_err("malformed");
    assert!(matches!(error, AgentError::Json(_)));
    server.join();
}

#[tokio::test]
async fn rejects_non_utf8_file_before_provider_request() {
    let input = ReceivedValue {
        value: Arc::new(Value::File(BinaryValue {
            path: "/tmp/binary.bin".into(),
            bytes: Arc::new(vec![0xff, 0xfe]),
        })),
        source_title: "Media".into(),
    };
    let error = agent::execute(request(
        "http://127.0.0.1:9/v1",
        "efficient-a",
        "capable-a",
        vec![input],
        Vec::new(),
    ))
    .await
    .expect_err("non-utf8");
    assert!(error.to_string().contains("non-UTF-8"));
    assert!(error.to_string().contains("Media Output"));
}

#[tokio::test]
async fn unknown_tool_and_invalid_arguments_are_error_results() {
    let server = TestServer::start(3, |index, request, _| match index {
        0 => (200, tool_call_response("unknown", "not_defined", json!({}))),
        1 => {
            let last = request["messages"]
                .as_array()
                .expect("messages")
                .last()
                .expect("last");
            assert_eq!(last["role"], "tool");
            assert!(
                last["content"]
                    .as_str()
                    .expect("content")
                    .contains("unknown tool")
            );
            (200, tool_call_response("invalid", "echo_json", json!({})))
        }
        _ => {
            let last = request["messages"]
                .as_array()
                .expect("messages")
                .last()
                .expect("last");
            assert!(
                last["content"]
                    .as_str()
                    .expect("content")
                    .contains("invalid tool arguments")
            );
            (200, text_response("finished"))
        }
    });
    let output = agent::execute(request(
        &server.base(),
        "efficient-a",
        "capable-a",
        vec![text_input("Chat", "x")],
        vec![echo_tool("/bin/cat", 5)],
    ))
    .await
    .expect("agent");
    assert_eq!(output.text, "finished");
    assert_eq!(output.tool_calls.len(), 2);
    assert!(output.tool_calls.iter().all(|call| call.is_error));
    server.join();
}

#[tokio::test]
async fn tool_round_limit_fails_agent() {
    let server = TestServer::start(9, |_, _, _| {
        (
            200,
            tool_call_response("call", "echo_json", json!({ "value": "x" })),
        )
    });
    let error = agent::execute(request(
        &server.base(),
        "efficient-a",
        "capable-a",
        vec![text_input("Chat", "loop")],
        vec![echo_tool("/bin/cat", 5)],
    ))
    .await
    .expect_err("loop limit");
    assert!(error.to_string().contains("tool-calling rounds"));
    server.join();
}

struct FixedHttpServer {
    url: String,
    hits: Arc<Mutex<Vec<String>>>,
    stop: Arc<std::sync::atomic::AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl FixedHttpServer {
    fn start(
        handler: impl Fn(&str) -> (u16, Vec<(String, String)>, Vec<u8>) + Send + 'static,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let hits = Arc::new(Mutex::new(Vec::new()));
        let thread_hits = hits.clone();
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let thread_stop = stop.clone();
        let handle = std::thread::spawn(move || {
            while !thread_stop.load(std::sync::atomic::Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        stream.set_nonblocking(false).unwrap();
                        let (path, _, _) = read_request(&mut stream);
                        thread_hits.lock().unwrap().push(path.clone());
                        let (status, headers, body) = handler(&path);
                        let reason = match status {
                            200 => "OK",
                            302 => "Found",
                            _ => "Error",
                        };
                        let mut head = format!(
                            "HTTP/1.1 {status} {reason}\r\nContent-Length: {}\r\nConnection: close\r\n",
                            body.len()
                        );
                        for (name, value) in headers {
                            head.push_str(&format!("{name}: {value}\r\n"));
                        }
                        head.push_str("\r\n");
                        let mut response = head.into_bytes();
                        response.extend_from_slice(&body);
                        let _ = stream.write_all(&response);
                        let _ = stream.flush();
                        let _ = stream.shutdown(std::net::Shutdown::Write);
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            url,
            hits,
            stop,
            handle: Some(handle),
        }
    }

    fn hits(&self) -> Vec<String> {
        self.hits.lock().unwrap().clone()
    }
}

impl Drop for FixedHttpServer {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

#[tokio::test]
async fn agent_provider_blocks_redirects_caps_success_and_redacts_secret() {
    let target = FixedHttpServer::start(|_| {
        (
            200,
            Vec::new(),
            text_response("redirect target").into_bytes(),
        )
    });
    let source = FixedHttpServer::start({
        let target_url = target.url.clone();
        move |_| {
            (
                302,
                vec![(
                    "Location".into(),
                    format!("{target_url}/v1/chat/completions"),
                )],
                b"redirecting".to_vec(),
            )
        }
    });
    let error = agent::execute(request(
        &source.url,
        "efficient",
        "capable",
        vec![text_input("Chat", "hello")],
        Vec::new(),
    ))
    .await
    .expect_err("302 must fail provider request");
    assert!(error.to_string().contains("302"), "{error}");
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(source.hits(), vec!["/chat/completions"]);
    assert!(
        target.hits().is_empty(),
        "redirect target must never be called"
    );

    let oversized = FixedHttpServer::start(|_| {
        (
            200,
            Vec::new(),
            vec![b'a'; forseti::stage::MAX_HTTP_BODY_BYTES + 64],
        )
    });
    let error = agent::execute(request(
        &oversized.url,
        "efficient",
        "capable",
        vec![text_input("Chat", "hello")],
        Vec::new(),
    ))
    .await
    .expect_err("oversized agent body rejected");
    assert!(
        error.to_string().contains("exceeded 1048576 bytes"),
        "{error}"
    );

    let key = "agent-secret-key-abcdef987654";
    let secret_server = FixedHttpServer::start(move |_| {
        (
            401,
            Vec::new(),
            format!("upstream echoed bearer {key}").into_bytes(),
        )
    });
    let mut req = request(
        &secret_server.url,
        "efficient",
        "capable",
        vec![text_input("Chat", "hello")],
        Vec::new(),
    );
    req.definition.api_key_env = "FORSETI_TEST_AGENT_SECRET_KEY".into();
    unsafe { std::env::set_var("FORSETI_TEST_AGENT_SECRET_KEY", key) };
    let error = agent::execute(req).await.expect_err("401 provider error");
    unsafe { std::env::remove_var("FORSETI_TEST_AGENT_SECRET_KEY") };
    assert!(!error.to_string().contains(key), "{error}");
    assert!(error.to_string().contains("[REDACTED]"), "{error}");
}

#[test]
fn agent_url_validation_and_debug_redaction() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    for url in ["not-a-url", "ftp://localhost/v1", "/relative", "http://"] {
        let error = rt
            .block_on(agent::execute(request(
                url,
                "efficient",
                "capable",
                vec![text_input("Chat", "hello")],
                Vec::new(),
            )))
            .expect_err("invalid base URL");
        assert!(error.to_string().contains("HTTP(S) URL"), "{url}: {error}");
    }

    let mut req = request(
        "http://localhost:1/v1",
        "efficient",
        "capable",
        vec![text_input("Chat", "sensitive input body")],
        Vec::new(),
    );
    req.definition.system_prompt = "sensitive system prompt".into();
    let debug = format!("{req:?}");
    assert!(!debug.contains("sensitive input body"), "{debug}");
    assert!(!debug.contains("sensitive system prompt"), "{debug}");
}

#[test]
fn skills_enforce_per_file_total_and_regular_file_bounds() {
    let root = tempfile::tempdir().unwrap();
    let sparse = root.path().join("huge.md");
    std::fs::File::create(&sparse)
        .unwrap()
        .set_len((agent::MAX_SKILL_BYTES + 1) as u64)
        .unwrap();
    let mut workflow = forseti::model::Workflow::default();
    workflow.add_node(
        forseti::model::NodeKind::Agent(AgentDefinition {
            skills: vec![sparse.clone()],
            ..AgentDefinition::default()
        }),
        forseti::model::Point::default(),
        None,
    );
    let error = agent::resolve_skills(&mut workflow, root.path()).expect_err("per-file cap");
    assert!(error.contains("exceeds 262144 bytes"), "{error}");

    let mut paths = Vec::new();
    for index in 0..5 {
        let path = root.path().join(format!("skill-{index}.md"));
        std::fs::write(&path, "x".repeat(220_000)).unwrap();
        paths.push(path);
    }
    let mut workflow = forseti::model::Workflow::default();
    // Two agents with three 220 KB skills each must pass the per-agent total.
    for node_skills in [paths[..3].to_vec(), paths[3..].to_vec()] {
        workflow.add_node(
            forseti::model::NodeKind::Agent(AgentDefinition {
                skills: node_skills,
                ..AgentDefinition::default()
            }),
            forseti::model::Point::default(),
            None,
        );
    }
    agent::resolve_skills(&mut workflow, root.path()).expect("per-agent total respected");

    let mut workflow = forseti::model::Workflow::default();
    workflow.add_node(
        forseti::model::NodeKind::Agent(AgentDefinition {
            skills: paths.clone(),
            ..AgentDefinition::default()
        }),
        forseti::model::Point::default(),
        None,
    );
    let error = agent::resolve_skills(&mut workflow, root.path()).expect_err("total cap");
    assert_eq!(error, "skills exceed 1048576 total bytes");

    #[cfg(unix)]
    {
        let fifo = root.path().join("fifo.md");
        let status = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap();
        assert!(status.success());
        let mut workflow = forseti::model::Workflow::default();
        workflow.add_node(
            forseti::model::NodeKind::Agent(AgentDefinition {
                skills: vec![fifo],
                ..AgentDefinition::default()
            }),
            forseti::model::Point::default(),
            None,
        );
        let error = agent::resolve_skills(&mut workflow, root.path()).expect_err("FIFO rejected");
        assert!(error.contains("not a regular file"), "{error}");
    }
}

fn dock_session_workflow(
    base_url: &str,
    tool: &CommandTool,
) -> (forseti::model::Workflow, forseti::model::NodeId) {
    use forseti::model::{
        AgentMode, DefaultEffect, EndDefinition, EndTarget, NodeKind, Point, PolicyRule, PortId,
        RuleEffect, StartDefinition, StartInput, StartInputKind, StartPolicy, StartSource,
        Workflow, WorkflowPolicy,
    };
    let mut workflow = Workflow::default();
    workflow.policy = WorkflowPolicy {
        default_effect: DefaultEffect::Deny,
        rules: vec![PolicyRule {
            id: "approve-cmd-echo".into(),
            agent_ids: vec!["dock-helper".into()],
            tool_names: vec![tool.name.clone()],
            argument_schema: json!({"type": "object"}),
            effect: RuleEffect::RequireApproval,
        }],
        ..WorkflowPolicy::default()
    };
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
        Some("Start".into()),
    );
    let agent_node = workflow.add_node(
        NodeKind::Agent(AgentDefinition {
            agent_id: "dock-helper".into(),
            mode: AgentMode::Embedded,
            base_url: base_url.to_owned(),
            api_key_env: String::new(),
            efficient_model: "efficient-a".into(),
            capable_model: "capable-a".into(),
            system_prompt: "Answer concisely.".into(),
            start: StartPolicy::Immediate,
            ..AgentDefinition::default()
        }),
        Point { x: 300.0, y: 0.0 },
        Some("Helper".into()),
    );
    let end = workflow.add_node(
        NodeKind::End(EndDefinition {
            target: EndTarget::Chat,
        }),
        Point { x: 600.0, y: 0.0 },
        Some("End".into()),
    );
    let tool_node = workflow.add_node(
        NodeKind::Tool(tool.clone()),
        Point { x: 300.0, y: 200.0 },
        None,
    );
    workflow
        .connect(start, PortId::Out, agent_node, PortId::In)
        .unwrap();
    workflow
        .connect(agent_node, PortId::Out, end, PortId::In)
        .unwrap();
    workflow
        .connect(tool_node, PortId::Tools, agent_node, PortId::Tools)
        .unwrap();
    workflow.validate().expect("session workflow valid");
    (workflow, agent_node)
}

async fn pump_dock_run_to_terminal(store: &Arc<forseti::store::Store>, run_id: RunId) {
    let store = store.clone();
    let approver = tokio::spawn({
        let store = store.clone();
        async move {
            for _ in 0..400 {
                if let Ok(approvals) = store.list_approvals(run_id) {
                    for approval in approvals {
                        if approval.status == forseti::store::ApprovalStatus::Pending {
                            let _ = store.resolve_approval(run_id, approval.id, true);
                        }
                    }
                }
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
        }
    });
    let dispatcher: Arc<dyn ToolDispatcher> = Arc::new(forseti::broker::Broker::new(store.clone()));
    let services = forseti::dispatch::RunServices { run_id, dispatcher };
    let runtime = forseti::external::ExternalRuntime::new(store.clone(), services);
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            match runtime.pump(run_id).await {
                Ok(forseti::external::PumpResult::Finished(lifecycle)) => {
                    if lifecycle != forseti::store::RunLifecycle::Completed {
                        let record = store.load_run(run_id).unwrap();
                        panic!("dock run ended with {lifecycle:?}: {record:?}");
                    }
                    break;
                }
                Ok(_) => tokio::time::sleep(Duration::from_millis(20)).await,
                Err(error) => panic!("pump failed: {error}"),
            }
        }
    })
    .await
    .expect("run finished within timeout");
    approver.abort();
}

#[tokio::test]
async fn dock_sessions_two_turn_history_broker_approval_concurrency_and_reply_once() {
    use forseti::model::{AgentMessage, AgentRole, AgentSessionId, StartValues};
    use forseti::run::Runner;
    use forseti::store::CallStatus;
    use forseti::task::MessageAuthor;

    let tool = CommandTool {
        name: "cmd_echo".into(),
        description: "Runs a test command".into(),
        parameters: json!({"type": "object"}),
        program: "sh".into(),
        args: vec!["-c".into(), "printf broker-approved-ok".into()],
        working_dir: None,
        timeout_secs: 15,
    };
    let server = TestServer::start(5, |_, request, _| {
        let messages = request["messages"].as_array().cloned().unwrap_or_default();
        let serialized = serde_json::to_string(&messages).unwrap_or_default();
        if serialized.contains("broker-approved-ok") {
            return (200, text_response("turn-2-final"));
        }
        let last_user = messages
            .iter()
            .rev()
            .find(|message| message["role"] == "user")
            .map(|message| message.to_string())
            .unwrap_or_default();
        if last_user.contains("turn-2-prompt") {
            (
                200,
                tool_call_response("call-dock-1", "cmd_echo", json!({})),
            )
        } else if last_user.contains("alpha-prompt") {
            (200, text_response("alpha-reply"))
        } else if last_user.contains("beta-prompt") {
            (200, text_response("beta-reply"))
        } else {
            (200, text_response("turn-1-answer"))
        }
    });

    let dir = tempfile::tempdir().expect("tempdir");
    let store = forseti::store::Store::open(dir.path().join("dock-sessions.redb")).expect("store");
    let (workflow, _) = dock_session_workflow(&server.base(), &tool);

    // Session 1, turn 1: plain text answer persisted into the dock conversation.
    let session_one = AgentSessionId(uuid::Uuid::new_v4());
    let conversation_one = store
        .create_dock_conversation(session_one, None, "Session One")
        .expect("conversation one");
    let runner_one = Runner::new_with_history(
        workflow.clone(),
        dir.path().to_path_buf(),
        StartValues {
            text: Some("turn-1-prompt".into()),
            ..StartValues::default()
        },
        Vec::new(),
    )
    .unwrap();
    let run_one = store
        .create_run_in_conversation(
            conversation_one.id,
            None,
            dir.path().to_path_buf(),
            workflow.clone(),
            Some(runner_one),
        )
        .expect("run one");
    store
        .append_message(
            conversation_one.id,
            conversation_one.revision,
            forseti::conversation::ConversationMessage {
                author: MessageAuthor::User,
                body: "turn-1-prompt".into(),
                timestamp_ms: forseti::task::now_ms(),
                run_id: run_one.id,
                node_id: None,
                attachments: Vec::new(),
            },
        )
        .expect("user message one");
    pump_dock_run_to_terminal(&store, run_one.id).await;
    let loaded_one = store.load_run(run_one.id).unwrap();
    let runner_one = loaded_one.external_runner.clone().unwrap();
    let posted_one = store.post_run_replies(run_one.id, &runner_one).unwrap();
    assert_eq!(posted_one, 0, "pump already posted the terminal reply once");
    assert_eq!(store.post_run_replies(run_one.id, &runner_one).unwrap(), 0);
    let conv_one = store.load_conversation(conversation_one.id).unwrap();
    assert_eq!(
        conv_one
            .messages
            .iter()
            .filter(|m| m.author == MessageAuthor::Agent)
            .count(),
        1
    );

    // Session 1, turn 2: prior User/Assistant history precedes new input, then a brokered tool call.
    let history: Vec<AgentMessage> = conv_one
        .messages
        .iter()
        .filter_map(|m| match m.author {
            MessageAuthor::User => Some(AgentMessage {
                role: AgentRole::User,
                text: m.body.clone(),
            }),
            MessageAuthor::Agent => Some(AgentMessage {
                role: AgentRole::Assistant,
                text: m.body.clone(),
            }),
            MessageAuthor::Reviewer => None,
        })
        .collect();
    let conv_one_latest = store.load_conversation(conversation_one.id).unwrap();
    let runner_two = Runner::new_with_history(
        workflow.clone(),
        dir.path().to_path_buf(),
        StartValues {
            text: Some("turn-2-prompt".into()),
            ..StartValues::default()
        },
        history,
    )
    .unwrap();
    let run_two = store
        .create_run_in_conversation(
            conversation_one.id,
            None,
            dir.path().to_path_buf(),
            workflow.clone(),
            Some(runner_two),
        )
        .expect("run two");
    store
        .append_message(
            conversation_one.id,
            conv_one_latest.revision,
            forseti::conversation::ConversationMessage {
                author: MessageAuthor::User,
                body: "turn-2-prompt".into(),
                timestamp_ms: forseti::task::now_ms(),
                run_id: run_two.id,
                node_id: None,
                attachments: Vec::new(),
            },
        )
        .unwrap();
    pump_dock_run_to_terminal(&store, run_two.id).await;
    let loaded_two = store.load_run(run_two.id).unwrap();
    let runner_two = loaded_two.external_runner.clone().unwrap();
    assert_eq!(
        store.post_run_replies(run_two.id, &runner_two).unwrap(),
        0,
        "run_two reply already posted once by pump"
    );
    assert_eq!(store.post_run_replies(run_two.id, &runner_two).unwrap(), 0);

    // Two different sessions can run concurrently with separate runs and conversations.
    let session_alpha = AgentSessionId(uuid::Uuid::new_v4());
    let session_beta = AgentSessionId(uuid::Uuid::new_v4());
    let conv_alpha = store
        .create_dock_conversation(session_alpha, None, "Alpha")
        .unwrap();
    let conv_beta = store
        .create_dock_conversation(session_beta, None, "Beta")
        .unwrap();
    let make_run = |conv_id, prompt: &str| {
        let runner = Runner::new_with_history(
            workflow.clone(),
            dir.path().to_path_buf(),
            StartValues {
                text: Some(prompt.into()),
                ..StartValues::default()
            },
            Vec::new(),
        )
        .unwrap();
        store
            .create_run_in_conversation(
                conv_id,
                None,
                dir.path().to_path_buf(),
                workflow.clone(),
                Some(runner),
            )
            .unwrap()
    };
    let run_alpha = make_run(conv_alpha.id, "alpha-prompt");
    let run_beta = make_run(conv_beta.id, "beta-prompt");
    assert_ne!(run_alpha.id, run_beta.id);
    assert_ne!(run_alpha.conversation, run_beta.conversation);
    tokio::join!(
        pump_dock_run_to_terminal(&store, run_alpha.id),
        pump_dock_run_to_terminal(&store, run_beta.id),
    );
    let runner_alpha = store
        .load_run(run_alpha.id)
        .unwrap()
        .external_runner
        .unwrap();
    let runner_beta = store
        .load_run(run_beta.id)
        .unwrap()
        .external_runner
        .unwrap();
    store.post_run_replies(run_alpha.id, &runner_alpha).unwrap();
    store.post_run_replies(run_beta.id, &runner_beta).unwrap();
    assert_eq!(
        store
            .load_conversation(conv_alpha.id)
            .unwrap()
            .messages
            .iter()
            .filter(|m| m.author == MessageAuthor::Agent && m.body == "alpha-reply")
            .count(),
        1
    );
    assert_eq!(
        store
            .load_conversation(conv_beta.id)
            .unwrap()
            .messages
            .iter()
            .filter(|m| m.author == MessageAuthor::Agent && m.body == "beta-reply")
            .count(),
        1
    );

    let records = server.records();
    server.join();
    assert_eq!(records.len(), 5);
    // Turn 2's first model request contains prior user/assistant turns before new prompt.
    let turn_two_first = &records[1].body["messages"];
    let msgs = turn_two_first.as_array().unwrap();
    let pos_of = |needle: &str| {
        msgs.iter()
            .position(|m| m.to_string().contains(needle))
            .unwrap_or_else(|| panic!("missing {needle} in {msgs:?}"))
    };
    assert!(pos_of("turn-1-prompt") < pos_of("turn-2-prompt"));
    assert!(pos_of("turn-1-answer") < pos_of("turn-2-prompt"));

    // Tool call passed Broker policy and approval before executing.
    let calls = store.list_calls(run_two.id).unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].status, CallStatus::Succeeded);
    assert!(
        calls[0]
            .matched_rule_ids
            .contains(&"approve-cmd-echo".to_owned())
    );
    assert!(
        calls[0]
            .result
            .as_ref()
            .is_some_and(|r| r.content.contains("broker-approved-ok"))
    );
    let approvals = store.list_approvals(run_two.id).unwrap();
    assert_eq!(approvals.len(), 1);
    assert_eq!(
        approvals[0].status,
        forseti::store::ApprovalStatus::Approved
    );
    let conv_final = store.load_conversation(conversation_one.id).unwrap();
    assert_eq!(
        conv_final
            .messages
            .iter()
            .filter(|m| m.author == MessageAuthor::Agent)
            .count(),
        2,
        "one assistant reply per turn despite repeated post_run_replies"
    );
}

#[tokio::test]
async fn agent_history_budget_keeps_only_complete_recent_turns() {
    use forseti::model::{AgentMessage, AgentRole};
    let server = TestServer::start(1, |_, _, _| (200, text_response("ok")));
    let mut req = request(
        &server.base(),
        "efficient-a",
        "capable-a",
        vec![text_input("Start", "current-input")],
        Vec::new(),
    );
    req.history = vec![
        AgentMessage {
            role: AgentRole::User,
            text: format!("old-u-{}", "x".repeat(40_000)),
        },
        AgentMessage {
            role: AgentRole::Assistant,
            text: format!("old-a-{}", "y".repeat(40_000)),
        },
        AgentMessage {
            role: AgentRole::User,
            text: "orphan-unmatched-user".into(),
        },
        AgentMessage {
            role: AgentRole::User,
            text: "recent-user".into(),
        },
        AgentMessage {
            role: AgentRole::Assistant,
            text: "recent-assistant".into(),
        },
    ];
    let output = agent::execute(req).await.expect("execute with history");
    assert_eq!(output.text, "ok");
    let records = server.records();
    server.join();
    let serialized = records[0].body["messages"].to_string();
    assert!(serialized.contains("recent-user"), "{serialized}");
    assert!(serialized.contains("recent-assistant"), "{serialized}");
    assert!(serialized.contains("current-input"));
    assert!(
        !serialized.contains("old-u-"),
        "oversized older pair excluded"
    );
    assert!(
        !serialized.contains("orphan-unmatched-user"),
        "unmatched turn excluded"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn app_level_dock_send_turn_pump_finished_and_fresh_app_reopen() {
    use forseti::app::{Message, assemble_app, update};
    use forseti::library::{LibraryFile, TemplateCatalog};
    use forseti::model::AgentSessionId;
    use forseti::settings::Settings;

    let server = TestServer::start(2, |index, _, _| {
        (
            200,
            text_response(if index == 0 { "reply-one" } else { "reply-two" }),
        )
    });
    let tool = CommandTool {
        name: "cmd_echo".into(),
        description: "Runs a test command".into(),
        parameters: json!({"type": "object"}),
        program: "sh".into(),
        args: vec!["-c".into(), "printf broker-approved-ok".into()],
        working_dir: None,
        timeout_secs: 15,
    };
    let (workflow, agent_node) = dock_session_workflow(&server.base(), &tool);
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("app-dock.redb");
    let settings_path = dir.path().join("settings.json");
    let library_path = dir.path().join("library.json");
    let store = forseti::store::Store::open(&db_path).expect("store");

    let mut app = assemble_app(
        TemplateCatalog::new(LibraryFile::default()),
        false,
        None,
        library_path.clone(),
        Some(store.clone()),
        None,
        db_path.clone(),
        Settings::default(),
        settings_path.clone(),
        None,
    );
    let _ = update(
        &mut app,
        Message::WorkflowLoaded(
            dir.path().join("dock.forseti.json"),
            0,
            Ok(workflow.clone()),
        ),
    );
    assert_eq!(app.active_tab().workflow.agent_sessions.len(), 0);
    let _ = update(&mut app, Message::DockNewSession(agent_node));
    let session_id: AgentSessionId = app.active_tab().selected_session.expect("selected session");

    // Empty draft creates no run.
    let _ = update(&mut app, Message::DockSendTurn);
    assert_eq!(store.list_runs().unwrap().len(), 0);
    assert!(
        app.active_tab().dock_sessions[&session_id]
            .running_run
            .is_none()
    );

    // Turn 1 through the app message handlers.
    let _ = update(&mut app, Message::DockDraft("first input".into()));
    let _ = update(&mut app, Message::DockSendTurn);
    let run1 = store.list_runs().unwrap()[0].id;
    assert_eq!(
        app.active_tab().dock_sessions[&session_id].running_run,
        Some(run1)
    );
    // Concurrent send on same session creates no second run.
    let _ = update(&mut app, Message::DockSendTurn);
    assert_eq!(store.list_runs().unwrap().len(), 1);

    pump_dock_run_to_terminal(&store, run1).await;
    let _ = update(&mut app, Message::PumpFinished(run1, Ok(())));
    assert_eq!(
        app.active_tab().dock_sessions[&session_id].running_run,
        None
    );
    assert_eq!(
        app.active_tab().dock_sessions[&session_id].selected_run,
        Some(run1)
    );
    let conv_id = store
        .dock_conversations(&[session_id].into_iter().collect())
        .unwrap()[&session_id]
        .id;
    assert_eq!(
        store
            .load_conversation(conv_id)
            .unwrap()
            .messages
            .iter()
            .filter(|m| m.author == forseti::task::MessageAuthor::Agent)
            .count(),
        1
    );

    // Duplicate PumpFinished and refresh do not duplicate the reply.
    let _ = update(&mut app, Message::PumpFinished(run1, Ok(())));
    assert_eq!(
        store
            .load_conversation(conv_id)
            .unwrap()
            .messages
            .iter()
            .filter(|m| m.author == forseti::task::MessageAuthor::Agent)
            .count(),
        1
    );

    // Turn 2 through the app, using durable conversation history.
    let _ = update(&mut app, Message::DockDraft("second input".into()));
    let _ = update(&mut app, Message::DockSendTurn);
    assert_eq!(store.list_runs().unwrap().len(), 2);
    let run2 = store
        .list_runs()
        .unwrap()
        .into_iter()
        .map(|r| r.id)
        .find(|id| *id != run1)
        .unwrap();
    pump_dock_run_to_terminal(&store, run2).await;
    let _ = update(&mut app, Message::PumpFinished(run2, Ok(())));
    assert_eq!(
        app.active_tab().dock_sessions[&session_id].running_run,
        None
    );
    assert_eq!(
        store
            .load_conversation(conv_id)
            .unwrap()
            .messages
            .iter()
            .filter(|m| m.author == forseti::task::MessageAuthor::Agent)
            .count(),
        2
    );

    let records = server.records();
    server.join();
    assert_eq!(records.len(), 2);
    let msgs = records[1].body["messages"].as_array().unwrap();
    let pos_of = |needle: &str| {
        msgs.iter()
            .position(|m| m.to_string().contains(needle))
            .expect("needle in messages")
    };
    let (p_u1, p_a1, p_u2) = (
        pos_of("first input"),
        pos_of("reply-one"),
        pos_of("second input"),
    );
    assert!(
        p_u1 < p_a1 && p_a1 < p_u2,
        "expected prior User, prior Assistant, then new User: {msgs:?}"
    );
    assert_eq!(msgs[p_u1]["role"], "user");
    assert_eq!(msgs[p_a1]["role"], "assistant");
    assert_eq!(msgs[p_u2]["role"], "user");

    // Persist session definitions and reopen the same database in a fresh app.
    let workflow_path = dir.path().join("saved-dock.forseti.json");
    forseti::files::save_workflow(&workflow_path, &app.active_tab().workflow)
        .expect("save workflow");
    drop(app);
    let reopened_store = forseti::store::Store::open(&db_path).expect("reopen store");
    let mut app_same_db = assemble_app(
        TemplateCatalog::new(LibraryFile::default()),
        false,
        None,
        library_path.clone(),
        Some(reopened_store.clone()),
        None,
        db_path.clone(),
        Settings::default(),
        settings_path.clone(),
        None,
    );
    let loaded = forseti::files::load_workflow(&workflow_path).unwrap();
    let _ = update(
        &mut app_same_db,
        Message::WorkflowLoaded(workflow_path.clone(), 0, Ok(loaded)),
    );
    assert!(
        app_same_db
            .active_tab()
            .workflow
            .agent_sessions
            .iter()
            .any(|c| c.id == session_id)
    );
    let restored = app_same_db
        .active_tab()
        .dock_sessions
        .get(&session_id)
        .and_then(|s| s.conversation.as_ref())
        .expect("restored dock conversation");
    assert_eq!(restored.id, conv_id);
    assert_eq!(
        restored.messages.len(),
        4,
        "two user and two agent messages reload after reopen"
    );

    // Same workflow against an empty database creates valid empty history.
    let empty_db = dir.path().join("empty-fresh.redb");
    let empty_store = forseti::store::Store::open(&empty_db).unwrap();
    let mut app_empty_db = assemble_app(
        TemplateCatalog::new(LibraryFile::default()),
        false,
        None,
        library_path,
        Some(empty_store),
        None,
        empty_db,
        Settings::default(),
        settings_path,
        None,
    );
    let _ = update(
        &mut app_empty_db,
        Message::WorkflowLoaded(
            workflow_path.clone(),
            0,
            Ok(forseti::files::load_workflow(&workflow_path).unwrap()),
        ),
    );
    let empty_conv = app_empty_db
        .active_tab()
        .dock_sessions
        .get(&session_id)
        .and_then(|s| s.conversation.as_ref())
        .expect("empty db conversation");
    assert!(empty_conv.messages.is_empty());
}
