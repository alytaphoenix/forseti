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
    model::{AgentDefinition, AgentTool, BinaryValue, CommandTool, ImageValue, RunId, Value},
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
        let handle = std::thread::spawn(move || {
            for index in 0..expected {
                let (mut socket, _) = listener.accept().expect("accept");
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
