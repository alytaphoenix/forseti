use std::{
    collections::BTreeMap,
    io,
    net::TcpListener,
    path::{Path, PathBuf},
    sync::{Arc, RwLock},
    thread::JoinHandle,
    time::Duration,
};

use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    sync::{Semaphore, watch},
};

use crate::{
    broker::Broker,
    dispatch::{RunServices, ToolDispatcher},
    external::{ExternalRuntime, PumpResult},
    model::{NodeKind, RunId, StartValues, TabId, WebhookTriggerDefinition, Workflow},
    run::Runner,
    store::Store,
};

pub const WEBHOOK_PORT: u16 = 8787;
pub const MAX_WEBHOOK_BODY_BYTES: usize = 1_048_576;
pub const MAX_WEBHOOK_CONNECTIONS: usize = 32;
const MAX_HEADER_BYTES: usize = 16 * 1024;

pub fn validate_kind(kind: &NodeKind) -> Result<(), String> {
    match validate_fields(kind).into_iter().next() {
        Some(issue) => Err(issue.message),
        None => Ok(()),
    }
}

pub fn validate_fields(kind: &NodeKind) -> Vec<crate::run::ValidationIssue> {
    use crate::run::ValidationIssue;
    let mut issues = Vec::new();
    let NodeKind::WebhookTrigger(definition) = kind else {
        return issues;
    };
    if !definition.path.starts_with('/')
        || definition.path.chars().any(char::is_whitespace)
        || definition.path.contains(['?', '#'])
    {
        issues.push(ValidationIssue::new(
            "webhook_path",
            "webhook path must be an absolute URL path without a query or fragment",
        ));
    }
    if definition.token_env.trim().is_empty() {
        issues.push(ValidationIssue::new(
            "webhook_token_env",
            "webhook token environment name must not be empty",
        ));
    }
    issues
}

#[derive(Clone)]
struct WebhookSnapshot {
    workflow: Workflow,
    current_path: Option<PathBuf>,
}

pub struct WebhookShared {
    pub store: Arc<Store>,
    snapshots: RwLock<BTreeMap<TabId, WebhookSnapshot>>,
    run_owners: RwLock<BTreeMap<RunId, TabId>>,
}

impl WebhookShared {
    pub fn new(store: Arc<Store>) -> Arc<Self> {
        Arc::new(Self {
            store,
            snapshots: RwLock::new(BTreeMap::new()),
            run_owners: RwLock::new(BTreeMap::new()),
        })
    }

    pub fn update(&self, tab_id: TabId, workflow: Workflow, current_path: Option<PathBuf>) {
        self.snapshots
            .write()
            .expect("webhook snapshots lock")
            .insert(
                tab_id,
                WebhookSnapshot {
                    workflow,
                    current_path,
                },
            );
    }

    pub fn remove(&self, tab_id: TabId) {
        self.snapshots
            .write()
            .expect("webhook snapshots lock")
            .remove(&tab_id);
        self.run_owners
            .write()
            .expect("webhook run owners lock")
            .retain(|_, owner| *owner != tab_id);
    }

    pub fn owner(&self, run_id: RunId) -> Option<TabId> {
        self.run_owners
            .read()
            .expect("webhook run owners lock")
            .get(&run_id)
            .copied()
    }

    fn matches_path(
        &self,
        target: &str,
    ) -> Vec<(TabId, WebhookSnapshot, WebhookTriggerDefinition)> {
        self.snapshots
            .read()
            .expect("webhook snapshots lock")
            .iter()
            .filter_map(|(tab_id, snapshot)| {
                let definition = snapshot.workflow.nodes.values().find_map(|node| {
                    let NodeKind::WebhookTrigger(definition) = &node.kind else {
                        return None;
                    };
                    (definition.path == target).then(|| definition.clone())
                })?;
                Some((*tab_id, snapshot.clone(), definition))
            })
            .collect()
    }

    fn record_owner(&self, run_id: RunId, tab_id: TabId) {
        self.run_owners
            .write()
            .expect("webhook run owners lock")
            .insert(run_id, tab_id);
    }
}

pub struct WebhookHandle {
    shared: Arc<WebhookShared>,
    shutdown: watch::Sender<bool>,
    thread: Option<JoinHandle<()>>,
}

impl WebhookHandle {
    pub fn spawn(shared: Arc<WebhookShared>) -> Result<Self, String> {
        let listener = TcpListener::bind(("127.0.0.1", WEBHOOK_PORT))
            .map_err(|error| format!("could not bind webhook listener: {error}"))?;
        Self::spawn_listener(shared, listener)
    }

    fn spawn_listener(shared: Arc<WebhookShared>, listener: TcpListener) -> Result<Self, String> {
        listener
            .set_nonblocking(true)
            .map_err(|error| format!("could not configure webhook listener: {error}"))?;
        let (shutdown, receiver) = watch::channel(false);
        let thread_shared = shared.clone();
        let thread = std::thread::Builder::new()
            .name("forseti-webhooks".into())
            .spawn(move || serve(listener, thread_shared, receiver))
            .map_err(|error| format!("could not start webhook listener: {error}"))?;
        Ok(Self {
            shared,
            shutdown,
            thread: Some(thread),
        })
    }

    pub fn shared(&self) -> Arc<WebhookShared> {
        self.shared.clone()
    }
}

impl Drop for WebhookHandle {
    fn drop(&mut self) {
        let _ = self.shutdown.send(true);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn serve(listener: TcpListener, shared: Arc<WebhookShared>, shutdown: watch::Receiver<bool>) {
    let Ok(runtime) = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    else {
        return;
    };
    let connections = Arc::new(Semaphore::new(MAX_WEBHOOK_CONNECTIONS));
    while !*shutdown.borrow() {
        match listener.accept() {
            Ok((stream, _)) => {
                let permit = match connections.clone().try_acquire_owned() {
                    Ok(permit) => permit,
                    Err(_) => {
                        drop(stream);
                        continue;
                    }
                };
                let shared = shared.clone();
                let handle = runtime.handle().clone();
                runtime.spawn(async move {
                    let _permit = permit;
                    let _ = handle_connection(stream, shared, handle).await;
                });
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::ConnectionAborted | io::ErrorKind::ConnectionReset
                ) =>
            {
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(_) => {
                // A transient accept error must not disable every webhook for
                // the rest of the application session.
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }
}

struct HttpRequest {
    body: Vec<u8>,
}

struct HttpHead {
    method: String,
    target: String,
    headers: BTreeMap<String, String>,
    content_length: usize,
    header_end: usize,
    buffered: Vec<u8>,
}

async fn handle_connection(
    stream: std::net::TcpStream,
    shared: Arc<WebhookShared>,
    runtime: tokio::runtime::Handle,
) -> Result<(), String> {
    handle_stream(stream, shared, runtime).await
}

async fn handle_stream(
    stream: std::net::TcpStream,
    shared: Arc<WebhookShared>,
    runtime: tokio::runtime::Handle,
) -> Result<(), String> {
    stream
        .set_nonblocking(true)
        .map_err(|error| error.to_string())?;
    let mut stream = TcpStream::from_std(stream).map_err(|error| error.to_string())?;
    let head = match tokio::time::timeout(Duration::from_secs(10), read_headers(&mut stream)).await
    {
        Ok(Ok(head)) => head,
        Ok(Err(message)) => return write_response(&mut stream, 400, &message).await,
        Err(_) => return write_response(&mut stream, 408, "request timeout").await,
    };
    let mut matches = shared.matches_path(&head.target);
    if matches.is_empty() {
        return write_response(&mut stream, 404, "webhook not found").await;
    }
    if matches.len() > 1 {
        return write_response(
            &mut stream,
            409,
            "webhook path is registered by multiple workflow tabs",
        )
        .await;
    }
    let (owner_tab, snapshot, definition) = matches.remove(0);
    let workflow = snapshot.workflow.clone();
    if head.method != "POST" {
        return write_response(&mut stream, 405, "webhooks require POST").await;
    }
    if !authorized(&head.headers, &definition) {
        return write_response(&mut stream, 401, "unauthorized").await;
    }
    let request =
        match tokio::time::timeout(Duration::from_secs(10), read_body(&mut stream, head)).await {
            Ok(Ok(request)) => request,
            Ok(Err(message)) => {
                let status = if message == "webhook body is too large" {
                    413
                } else {
                    400
                };
                return write_response(&mut stream, status, &message).await;
            }
            Err(_) => return write_response(&mut stream, 408, "request timeout").await,
        };
    let Ok(body) = String::from_utf8(request.body) else {
        return write_response(&mut stream, 400, "webhook body must be UTF-8 text").await;
    };
    let working_dir = snapshot
        .current_path
        .as_deref()
        .and_then(Path::parent)
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
    if let Err(error) = crate::run::validate_configuration(&workflow, &working_dir) {
        return write_response(&mut stream, 422, &error).await;
    }
    let values = StartValues {
        text: Some(body),
        ..StartValues::default()
    };
    let runner = match Runner::new_with_inputs(workflow.clone(), working_dir.clone(), values) {
        Ok(runner) => runner,
        Err(error) => return write_response(&mut stream, 422, &error.to_string()).await,
    };
    let record =
        match shared
            .store
            .create_run(snapshot.current_path, working_dir, workflow, Some(runner))
        {
            Ok(record) => record,
            Err(error) => return write_response(&mut stream, 500, &error.to_string()).await,
        };
    let store = shared.store.clone();
    let run_id = record.id;
    shared.record_owner(run_id, owner_tab);
    runtime.spawn(async move {
        drive_run(store, run_id).await;
    });
    write_response(&mut stream, 202, &run_id.0.to_string()).await
}

async fn drive_run(store: Arc<Store>, run_id: crate::model::RunId) {
    drive_run_with_backoff(store, run_id, Duration::from_millis(250)).await;
}

async fn drive_run_with_backoff(store: Arc<Store>, run_id: crate::model::RunId, backoff: Duration) {
    let dispatcher: Arc<dyn ToolDispatcher> = Arc::new(Broker::new(store.clone()));
    let runtime = ExternalRuntime::new(store.clone(), RunServices { run_id, dispatcher });
    runtime.recover(run_id).ok();
    let mut consecutive_errors = 0_u64;
    loop {
        match runtime.pump(run_id).await {
            Ok(PumpResult::Finished(_))
            | Ok(PumpResult::WaitingForHuman)
            | Ok(PumpResult::WaitingForAgents) => break,
            Ok(PumpResult::WaitingForTasks) => {
                consecutive_errors = 0;
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            Ok(PumpResult::InProgress) => {
                consecutive_errors = 0;
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
            Err(_) => {
                consecutive_errors += 1;
                if consecutive_errors >= 8 {
                    let Ok(run) = store.load_run(run_id) else {
                        break;
                    };
                    if run.lifecycle != crate::store::RunLifecycle::Active {
                        break;
                    }
                    if store
                        .update_run(run_id, run.revision, |run| {
                            if run.lifecycle != crate::store::RunLifecycle::Active {
                                return Err(crate::store::StoreError::Conflict);
                            }
                            run.lifecycle = crate::store::RunLifecycle::Failed;
                            Ok(())
                        })
                        .is_ok()
                    {
                        let _ = store.record_event(
                            run_id,
                            None,
                            None,
                            None,
                            "webhook_driver_failed",
                            "webhook driver failed after 8 consecutive pump errors".into(),
                        );
                    }
                    break;
                }
                // Conflicts and transient database errors must not abandon an
                // active run. Back off, then let the durable pump retry.
                tokio::time::sleep(backoff * consecutive_errors.min(8) as u32).await;
            }
        }
    }
}

fn authorized(headers: &BTreeMap<String, String>, definition: &WebhookTriggerDefinition) -> bool {
    let Ok(token) = std::env::var(definition.token_env.trim()) else {
        return false;
    };
    if token.is_empty() {
        return false;
    }
    let expected = format!("Bearer {token}");
    headers
        .get("authorization")
        .is_some_and(|actual| constant_time_eq(actual.as_bytes(), expected.as_bytes()))
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    let mut difference = left.len() ^ right.len();
    for index in 0..left.len().max(right.len()) {
        let a = left.get(index).copied().unwrap_or(0);
        let b = right.get(index).copied().unwrap_or(0);
        difference |= usize::from(a ^ b);
    }
    difference == 0
}

async fn read_headers(stream: &mut TcpStream) -> Result<HttpHead, String> {
    let mut bytes = Vec::new();
    let header_end = loop {
        if let Some(end) = find_bytes(&bytes, b"\r\n\r\n") {
            if end > MAX_HEADER_BYTES {
                return Err("webhook headers are too large".into());
            }
            break end;
        }
        if bytes.len() > MAX_HEADER_BYTES {
            return Err("webhook headers are too large".into());
        }
        let mut chunk = [0_u8; 4096];
        let read = stream
            .read(&mut chunk)
            .await
            .map_err(|error| error.to_string())?;
        if read == 0 {
            return Err("incomplete webhook request".into());
        }
        bytes.extend_from_slice(&chunk[..read]);
    };
    let head = std::str::from_utf8(&bytes[..header_end]).map_err(|error| error.to_string())?;
    let mut lines = head.split("\r\n");
    let request_line = lines
        .next()
        .ok_or_else(|| "missing request line".to_owned())?;
    let parts = request_line.split_whitespace().collect::<Vec<_>>();
    if parts.len() != 3 {
        return Err("invalid request line".into());
    }
    let method = parts[0].to_owned();
    let target = parts[1].to_owned();
    if parts[2] != "HTTP/1.1" {
        return Err("unsupported HTTP version".into());
    }
    let mut headers = BTreeMap::new();
    let mut content_length = None;
    for line in lines {
        let (name, value) = line
            .split_once(':')
            .ok_or_else(|| "invalid HTTP header".to_owned())?;
        let name = name.trim().to_ascii_lowercase();
        if name.is_empty() {
            return Err("invalid HTTP header".into());
        }
        if name == "transfer-encoding" {
            return Err("chunked webhook requests are not supported".into());
        }
        if name == "content-length" {
            if content_length.is_some() {
                return Err("duplicate Content-Length".into());
            }
            content_length = Some(
                value
                    .trim()
                    .parse::<usize>()
                    .map_err(|_| "invalid Content-Length".to_owned())?,
            );
        }
        headers.insert(name, value.trim().to_owned());
    }
    let content_length = content_length.ok_or_else(|| "missing Content-Length".to_owned())?;
    Ok(HttpHead {
        method,
        target,
        headers,
        content_length,
        header_end,
        buffered: bytes,
    })
}

async fn read_body(stream: &mut TcpStream, head: HttpHead) -> Result<HttpRequest, String> {
    if head.content_length > MAX_WEBHOOK_BODY_BYTES {
        return Err("webhook body is too large".into());
    }
    let body_start = head.header_end + 4;
    let mut bytes = head.buffered;
    while bytes.len() < body_start + head.content_length {
        let mut chunk = [0_u8; 4096];
        let read = stream
            .read(&mut chunk)
            .await
            .map_err(|error| error.to_string())?;
        if read == 0 {
            return Err("incomplete webhook body".into());
        }
        bytes.extend_from_slice(&chunk[..read]);
    }
    Ok(HttpRequest {
        body: bytes[body_start..body_start + head.content_length].to_vec(),
    })
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

async fn write_response<W>(stream: &mut W, status: u16, body: &str) -> Result<(), String>
where
    W: tokio::io::AsyncWrite + Unpin,
{
    write_response_with_timeout(stream, status, body, Duration::from_secs(10)).await
}

async fn write_response_with_timeout<W>(
    stream: &mut W,
    status: u16,
    body: &str,
    limit: Duration,
) -> Result<(), String>
where
    W: tokio::io::AsyncWrite + Unpin,
{
    let reason = match status {
        202 => "Accepted",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        408 => "Request Timeout",
        413 => "Payload Too Large",
        422 => "Unprocessable Entity",
        _ => "Internal Server Error",
    };
    let response = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let write = async {
        stream
            .write_all(response.as_bytes())
            .await
            .map_err(|error| error.to_string())?;
        stream.shutdown().await.map_err(|error| error.to_string())
    };
    match tokio::time::timeout(limit, write).await {
        Ok(result) => result,
        Err(_) => Err("response write timed out".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{EndDefinition, EndTarget, NodeId, Point, PortId, WebhookTriggerDefinition};
    use crate::store::Store;
    use std::io::{Read, Write};

    fn workflow(token_env: &str) -> (Workflow, NodeId) {
        let mut workflow = Workflow::default();
        let trigger = workflow.add_node(
            NodeKind::WebhookTrigger(WebhookTriggerDefinition {
                path: "/hook".into(),
                token_env: token_env.into(),
            }),
            Point::default(),
            None,
        );
        let end = workflow.add_node(
            NodeKind::End(EndDefinition {
                target: EndTarget::Chat,
            }),
            Point { x: 200.0, y: 0.0 },
            None,
        );
        workflow
            .connect(trigger, PortId::Out, end, PortId::In)
            .expect("connect trigger");
        workflow.validate().expect("webhook workflow");
        (workflow, trigger)
    }

    fn registry(store: std::sync::Arc<Store>, workflow: Workflow) -> std::sync::Arc<WebhookShared> {
        let shared = WebhookShared::new(store);
        shared.update(TabId(1), workflow, None);
        shared
    }

    fn request(address: std::net::SocketAddr, authorization: &str) -> String {
        let body = "payload";
        let mut stream = std::net::TcpStream::connect(address).expect("connect");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("timeout");
        write!(
            stream,
            "POST /hook HTTP/1.1\r\nHost: localhost\r\nAuthorization: {authorization}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .expect("write request");
        let mut response = String::new();
        stream.read_to_string(&mut response).expect("read response");
        response
    }

    #[test]
    fn localhost_webhook_authenticates_and_creates_a_durable_run() {
        unsafe { std::env::set_var("FORSETI_TEST_WEBHOOK_LOCAL_TOKEN", "secret") };
        let root = tempfile::TempDir::new().expect("tempdir");
        let store = Store::open(root.path().join("runtime.redb")).expect("store");
        let (workflow, trigger) = workflow("FORSETI_TEST_WEBHOOK_LOCAL_TOKEN");
        let shared = registry(store.clone(), workflow);
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let address = listener.local_addr().expect("address");
        let handle = WebhookHandle::spawn_listener(shared, listener).expect("server");
        let response = request(address, "Bearer secret");
        assert!(response.starts_with("HTTP/1.1 202"), "{response}");
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let run = loop {
            let runs = store.list_runs().expect("runs");
            if let Some(run) = runs.first() {
                break run.clone();
            }
            assert!(std::time::Instant::now() < deadline, "run was not created");
            std::thread::sleep(Duration::from_millis(25));
        };
        let emitted = loop {
            let stored = store.load_run(run.id).expect("load run");
            let emitted = stored
                .external_runner
                .as_ref()
                .and_then(|runner| runner.node_run(trigger))
                .and_then(|run| run.emitted.get(&PortId::Out))
                .and_then(|values| values.first())
                .cloned();
            if let Some(emitted) = emitted {
                break emitted;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "trigger payload was not emitted"
            );
            std::thread::sleep(Duration::from_millis(25));
        };
        assert_eq!(
            emitted.as_ref(),
            &crate::model::Value::Text("payload".into())
        );
        drop(handle);
        unsafe { std::env::remove_var("FORSETI_TEST_WEBHOOK_LOCAL_TOKEN") };
    }

    #[test]
    fn boundary_configuration_errors_return_422_without_creating_runs() {
        let env_name = "FORSETI_TEST_WEBHOOK_422_TOKEN";
        unsafe { std::env::set_var(env_name, "secret") };

        let mut code_workflow = Workflow::default();
        let code_trigger = code_workflow.add_node(
            NodeKind::WebhookTrigger(WebhookTriggerDefinition {
                path: "/hook".into(),
                token_env: env_name.into(),
            }),
            Point::default(),
            None,
        );
        let code_stage = code_workflow.add_node(
            NodeKind::CodeStage(crate::model::CodeStageDefinition {
                program: "/usr/bin/true".into(),
                timeout_secs: 0,
                ..crate::model::CodeStageDefinition::default()
            }),
            Point { x: 150.0, y: 0.0 },
            None,
        );
        let code_end = code_workflow.add_node(
            NodeKind::End(EndDefinition {
                target: EndTarget::Chat,
            }),
            Point { x: 300.0, y: 0.0 },
            None,
        );
        code_workflow
            .connect(code_trigger, PortId::Out, code_stage, PortId::In)
            .unwrap();
        code_workflow
            .connect(code_stage, PortId::Out, code_end, PortId::In)
            .unwrap();
        code_workflow.validate().expect("structural workflow");

        let mut fallback_workflow = Workflow::default();
        let fb_trigger = fallback_workflow.add_node(
            NodeKind::WebhookTrigger(WebhookTriggerDefinition {
                path: "/hook".into(),
                token_env: env_name.into(),
            }),
            Point::default(),
            None,
        );
        let decision = fallback_workflow.add_node(
            NodeKind::Decision(crate::model::DecisionDefinition {
                fallback: "missing".into(),
                ..crate::model::DecisionDefinition::default()
            }),
            Point { x: 150.0, y: 0.0 },
            None,
        );
        let fb_end = fallback_workflow.add_node(
            NodeKind::End(EndDefinition {
                target: EndTarget::Chat,
            }),
            Point { x: 300.0, y: 0.0 },
            None,
        );
        fallback_workflow
            .connect(fb_trigger, PortId::Out, decision, PortId::In)
            .unwrap();
        fallback_workflow
            .connect(decision, PortId::Branch(0), fb_end, PortId::In)
            .unwrap();
        fallback_workflow.validate().expect("structural workflow");

        let cases = [
            (
                code_workflow,
                "stage timeout must be between 1 and 300 seconds",
            ),
            (
                fallback_workflow,
                "decision fallback names an unknown option",
            ),
        ];
        for (workflow, expected_message) in cases {
            let root = tempfile::TempDir::new().expect("tempdir");
            let store = Store::open(root.path().join("runtime.redb")).expect("store");
            let shared = registry(store.clone(), workflow);
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
            let address = listener.local_addr().expect("address");
            let handle = WebhookHandle::spawn_listener(shared, listener).expect("server");
            let response = raw_webhook_request(
                address,
                &webhook_request_with_auth(address, "secret", "payload"),
            );
            assert!(response.starts_with("HTTP/1.1 422"), "{response}");
            assert!(response.contains(expected_message), "{response}");
            assert!(store.list_runs().unwrap().is_empty());
            drop(handle);
        }
        unsafe { std::env::remove_var(env_name) };
    }

    fn raw_webhook_request(address: std::net::SocketAddr, request: &str) -> String {
        let mut stream = std::net::TcpStream::connect(address).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        stream.write_all(request.as_bytes()).unwrap();
        stream.flush().unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        response
    }

    fn webhook_request_with_auth(
        _address: std::net::SocketAddr,
        token: &str,
        body: &str,
    ) -> String {
        format!(
            "POST /hook HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {token}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    #[test]
    fn malformed_webhook_requests_are_rejected_before_creating_a_run() {
        let root = tempfile::TempDir::new().expect("tempdir");
        let store = Store::open(root.path().join("runtime.redb")).expect("store");
        let (workflow, trigger) = workflow("FORSETI_TEST_WEBHOOK_MALFORMED_TOKEN");
        let shared = registry(store.clone(), workflow);
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let address = listener.local_addr().expect("address");
        let handle = WebhookHandle::spawn_listener(shared, listener).expect("server");
        unsafe { std::env::set_var("FORSETI_TEST_WEBHOOK_MALFORMED_TOKEN", "secret") };

        let mut oversized = String::from(
            "POST /hook HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer secret\r\nX: ",
        );
        oversized.push_str(&"a".repeat(MAX_HEADER_BYTES));
        oversized.push_str("\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        let response = raw_webhook_request(address, &oversized);
        assert!(response.starts_with("HTTP/1.1 400"), "{response}");
        assert!(response.contains("webhook headers are too large"));

        let duplicate = "POST /hook HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer secret\r\nContent-Length: 0\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        let response = raw_webhook_request(address, duplicate);
        assert!(response.starts_with("HTTP/1.1 400"), "{response}");
        assert!(response.contains("duplicate Content-Length"));

        let missing_length = "POST /hook HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer secret\r\nConnection: close\r\n\r\n";
        let response = raw_webhook_request(address, missing_length);
        assert!(response.starts_with("HTTP/1.1 400"), "{response}");

        let missing_bearer = "POST /hook HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 4\r\nConnection: close\r\n\r\nbody";
        let response = raw_webhook_request(address, missing_bearer);
        assert!(response.starts_with("HTTP/1.1 401"), "{response}");

        let chunked = "POST /hook HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer secret\r\nTransfer-Encoding: chunked\r\nContent-Length: 4\r\nConnection: close\r\n\r\nbody";
        let response = raw_webhook_request(address, chunked);
        assert!(response.starts_with("HTTP/1.1 400"), "{response}");
        assert!(
            store.list_runs().unwrap().is_empty(),
            "chunked request must not create runs"
        );

        let invalid = "INVALID\r\n\r\n";
        let response = raw_webhook_request(address, invalid);
        assert!(response.starts_with("HTTP/1.1 400"), "{response}");
        assert!(store.list_runs().unwrap().is_empty());

        let response = raw_webhook_request(
            address,
            &webhook_request_with_auth(address, "secret", "payload"),
        );
        assert!(response.starts_with("HTTP/1.1 202"), "{response}");
        assert_eq!(store.list_runs().unwrap().len(), 1);
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            let runs = store.list_runs().unwrap();
            let emitted = runs
                .first()
                .and_then(|run| store.load_run(run.id).ok())
                .and_then(|stored| {
                    stored
                        .external_runner
                        .as_ref()
                        .and_then(|runner| runner.node_run(trigger))
                        .and_then(|run| run.emitted.get(&PortId::Out))
                        .and_then(|values| values.first())
                        .cloned()
                });
            if let Some(value) = emitted {
                assert_eq!(value.as_ref(), &crate::model::Value::Text("payload".into()));
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "trigger did not emit body"
            );
            std::thread::sleep(Duration::from_millis(25));
        }
        drop(handle);
        unsafe { std::env::remove_var("FORSETI_TEST_WEBHOOK_MALFORMED_TOKEN") };
    }

    #[test]
    fn webhook_connection_cap_closes_extra_connections() {
        let root = tempfile::TempDir::new().expect("tempdir");
        let store = Store::open(root.path().join("runtime.redb")).expect("store");
        let (workflow, _trigger) = workflow("FORSETI_TEST_WEBHOOK_TOKEN");
        let shared = registry(store.clone(), workflow);
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let address = listener.local_addr().expect("address");
        let handle = WebhookHandle::spawn_listener(shared, listener).expect("server");

        let mut held = Vec::new();
        for _ in 0..MAX_WEBHOOK_CONNECTIONS {
            let mut stream = std::net::TcpStream::connect(address).expect("hold connection");
            stream
                .write_all(b"POST /hook HTTP/1.1\r\n")
                .expect("write partial headers");
            held.push(stream);
        }
        std::thread::sleep(Duration::from_millis(200));

        let mut extra = std::net::TcpStream::connect(address).expect("extra connection");
        extra
            .set_read_timeout(Some(Duration::from_secs(1)))
            .expect("timeout");
        let mut buffer = Vec::new();
        extra
            .read_to_end(&mut buffer)
            .expect("read closed connection");
        assert!(buffer.is_empty());
        assert!(store.list_runs().unwrap().is_empty());
        drop(held);
        drop(handle);
    }

    #[tokio::test]
    async fn webhook_driver_returns_for_human_gate_without_polling_forever() {
        let root = tempfile::TempDir::new().expect("tempdir");
        let store = Store::open(root.path().join("runtime.redb")).expect("store");
        let mut workflow = Workflow::default();
        let trigger = workflow.add_node(
            NodeKind::WebhookTrigger(WebhookTriggerDefinition {
                path: "/gate-hook".into(),
                token_env: "FORSETI_TEST_WEBHOOK_GATE_TOKEN".into(),
            }),
            Point::default(),
            None,
        );
        let gate = workflow.add_node(
            NodeKind::HumanGate {
                instructions: "approve".into(),
                parameters: Vec::new(),
            },
            Point { x: 160.0, y: 0.0 },
            None,
        );
        let end = workflow.add_node(
            NodeKind::End(crate::model::EndDefinition {
                target: crate::model::EndTarget::Chat,
            }),
            Point { x: 320.0, y: 0.0 },
            None,
        );
        workflow
            .connect(trigger, PortId::Out, gate, PortId::In)
            .unwrap();
        workflow
            .connect(gate, PortId::Approved, end, PortId::In)
            .unwrap();
        workflow.validate().expect("gate webhook workflow");
        let runner = Runner::new_with_inputs(
            workflow.clone(),
            root.path().to_path_buf(),
            StartValues {
                text: Some("payload".into()),
                ..StartValues::default()
            },
        )
        .expect("runner");
        let run = store
            .create_run(None, root.path().to_path_buf(), workflow, Some(runner))
            .expect("run");
        tokio::time::timeout(
            Duration::from_secs(3),
            drive_run_with_backoff(store.clone(), run.id, Duration::from_millis(5)),
        )
        .await
        .expect("driver returns at human gate");
        let stored = store.load_run(run.id).expect("stored run");
        assert_eq!(stored.lifecycle, crate::store::RunLifecycle::Active);
        assert!(
            stored
                .external_runner
                .as_ref()
                .and_then(|runner| runner.pending_human())
                .is_some()
        );
    }

    #[tokio::test]
    async fn deferred_scheduled_group_waits_and_resumes() {
        use crate::model::{
            AgentGroupDefinition, AgentMember, GroupFlow, ReviewRequirements, StartPolicy,
        };
        let root = tempfile::TempDir::new().expect("tempdir");
        let store = Store::open(root.path().join("runtime.redb")).expect("store");
        let mut workflow = Workflow::default();
        let trigger = workflow.add_node(
            NodeKind::WebhookTrigger(WebhookTriggerDefinition {
                path: "/deferred-hook".into(),
                token_env: "FORSETI_TEST_WEBHOOK_DEFER_TOKEN".into(),
            }),
            Point::default(),
            None,
        );
        let group = workflow.add_node(
            NodeKind::AgentGroup(AgentGroupDefinition {
                members: vec![AgentMember {
                    agent_id: "worker".into(),
                    instructions: "work".into(),
                }],
                flow: GroupFlow::Sequential,
                start: StartPolicy::ScheduledAt(crate::task::now_ms() as i64 + 250),
                reviews: ReviewRequirements::default(),
            }),
            Point { x: 160.0, y: 0.0 },
            None,
        );
        let end = workflow.add_node(
            NodeKind::End(crate::model::EndDefinition {
                target: crate::model::EndTarget::Chat,
            }),
            Point { x: 320.0, y: 0.0 },
            None,
        );
        workflow
            .connect(trigger, PortId::Out, group, PortId::In)
            .unwrap();
        workflow
            .connect(group, PortId::Out, end, PortId::In)
            .unwrap();
        workflow.validate().expect("deferred workflow");
        let runner = Runner::new_with_inputs(
            workflow.clone(),
            root.path().to_path_buf(),
            StartValues {
                text: Some("work".into()),
                ..StartValues::default()
            },
        )
        .expect("runner");
        let run = store
            .create_run(None, root.path().to_path_buf(), workflow, Some(runner))
            .expect("run");
        let started = std::time::Instant::now();
        tokio::time::timeout(
            Duration::from_secs(6),
            drive_run_with_backoff(store.clone(), run.id, Duration::from_millis(5)),
        )
        .await
        .expect("deferred group resumes within deadline");
        assert!(
            started.elapsed() >= Duration::from_millis(200),
            "driver must use the slower wait for in-progress deferred groups: {:?}",
            started.elapsed()
        );
        let groups = store.list_groups(run.id).expect("groups");
        assert_eq!(groups.len(), 1);
        assert_ne!(groups[0].status, crate::task::GroupStatus::Deferred);
    }

    #[tokio::test]
    async fn response_write_timeout_is_enforced() {
        struct NeverWriter;
        impl tokio::io::AsyncWrite for NeverWriter {
            fn poll_write(
                self: std::pin::Pin<&mut Self>,
                _cx: &mut std::task::Context<'_>,
                _buf: &[u8],
            ) -> std::task::Poll<io::Result<usize>> {
                std::task::Poll::Pending
            }
            fn poll_flush(
                self: std::pin::Pin<&mut Self>,
                _cx: &mut std::task::Context<'_>,
            ) -> std::task::Poll<io::Result<()>> {
                std::task::Poll::Pending
            }
            fn poll_shutdown(
                self: std::pin::Pin<&mut Self>,
                _cx: &mut std::task::Context<'_>,
            ) -> std::task::Poll<io::Result<()>> {
                std::task::Poll::Pending
            }
        }

        let mut writer = NeverWriter;
        let result = tokio::time::timeout(
            Duration::from_secs(1),
            write_response_with_timeout(&mut writer, 202, "accepted", Duration::from_millis(20)),
        )
        .await
        .expect("bounded response timeout");
        assert_eq!(result.unwrap_err(), "response write timed out");
    }

    #[test]
    fn webhook_snapshot_update_never_mixes_workflow_and_path() {
        let root = tempfile::TempDir::new().expect("tempdir");
        let store = Store::open(root.path().join("runtime.redb")).expect("store");
        let (mut workflow_a, _) = workflow("FORSETI_TEST_WEBHOOK_TOKEN");
        workflow_a.name = "a".into();
        let (mut workflow_b, _) = workflow("FORSETI_TEST_WEBHOOK_TOKEN");
        workflow_b.name = "b".into();
        let shared = WebhookShared::new(store);
        shared.update(
            TabId(1),
            workflow_a.clone(),
            Some(PathBuf::from("/tmp/a.forseti.json")),
        );
        let writer_shared = shared.clone();
        let writer = std::thread::spawn(move || {
            for index in 0..200 {
                if index % 2 == 0 {
                    writer_shared.update(
                        TabId(1),
                        workflow_b.clone(),
                        Some(PathBuf::from("/tmp/b.forseti.json")),
                    );
                } else {
                    writer_shared.update(
                        TabId(1),
                        workflow_a.clone(),
                        Some(PathBuf::from("/tmp/a.forseti.json")),
                    );
                }
            }
        });
        for _ in 0..500 {
            let snapshots = shared.snapshots.read().expect("snapshots lock");
            if let Some(snapshot) = snapshots.get(&TabId(1)) {
                let pair_ok = (snapshot.workflow.name == "a"
                    && snapshot.current_path.as_deref()
                        == Some(std::path::Path::new("/tmp/a.forseti.json")))
                    || (snapshot.workflow.name == "b"
                        && snapshot.current_path.as_deref()
                            == Some(std::path::Path::new("/tmp/b.forseti.json")));
                assert!(pair_ok, "mixed snapshot observed");
            }
        }
        writer.join().expect("writer thread");
    }

    #[test]
    fn multi_tab_webhook_routing_tracks_owner_conflicts_and_removal() {
        unsafe { std::env::set_var("FORSETI_TEST_WEBHOOK_MULTI_TOKEN", "secret") };
        let root = tempfile::TempDir::new().expect("tempdir");
        let store = Store::open(root.path().join("runtime.redb")).expect("store");
        let (workflow, _) = workflow("FORSETI_TEST_WEBHOOK_MULTI_TOKEN");
        let shared = WebhookShared::new(store.clone());
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let address = listener.local_addr().expect("address");
        let handle = WebhookHandle::spawn_listener(shared.clone(), listener).expect("server");

        assert!(request(address, "Bearer secret").starts_with("HTTP/1.1 404"));
        shared.update(TabId(1), workflow.clone(), None);
        let response = request(address, "Bearer secret");
        assert!(response.starts_with("HTTP/1.1 202"), "{response}");
        let run_id = store.list_runs().unwrap()[0].id;
        assert_eq!(shared.owner(run_id), Some(TabId(1)));

        shared.update(TabId(2), workflow.clone(), None);
        let conflict = request(address, "Bearer secret");
        assert!(conflict.starts_with("HTTP/1.1 409"), "{conflict}");
        assert!(conflict.contains("webhook path is registered by multiple workflow tabs"));
        assert_eq!(store.list_runs().unwrap().len(), 1);

        shared.remove(TabId(2));
        assert!(request(address, "Bearer secret").starts_with("HTTP/1.1 202"));
        shared.remove(TabId(1));
        assert!(request(address, "Bearer secret").starts_with("HTTP/1.1 404"));
        assert_eq!(shared.owner(run_id), None);

        drop(handle);
        unsafe { std::env::remove_var("FORSETI_TEST_WEBHOOK_MULTI_TOKEN") };
    }

    #[test]
    fn localhost_webhook_rejects_bad_auth_without_creating_a_run() {
        unsafe { std::env::set_var("FORSETI_TEST_WEBHOOK_TOKEN_DENIED", "secret") };
        let root = tempfile::TempDir::new().expect("tempdir");
        let store = Store::open(root.path().join("runtime.redb")).expect("store");
        let (workflow, _) = workflow("FORSETI_TEST_WEBHOOK_TOKEN_DENIED");
        let shared = registry(store.clone(), workflow);
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let address = listener.local_addr().expect("address");
        let handle = WebhookHandle::spawn_listener(shared, listener).expect("server");
        let response = request(address, "Bearer wrong");
        assert!(response.starts_with("HTTP/1.1 401"), "{response}");
        assert!(store.list_runs().expect("runs").is_empty());
        drop(handle);
        unsafe { std::env::remove_var("FORSETI_TEST_WEBHOOK_TOKEN_DENIED") };
    }

    #[tokio::test]
    async fn eighth_pump_failure_marks_run_failed_and_audits() {
        let root = tempfile::TempDir::new().expect("tempdir");
        let store = Store::open(root.path().join("runtime.redb")).expect("store");
        let (workflow, _) = workflow("FORSETI_TEST_WEBHOOK_TOKEN");
        let run = store
            .create_run(None, root.path().to_path_buf(), workflow, None)
            .expect("run");
        drive_run_with_backoff(store.clone(), run.id, Duration::from_millis(1)).await;
        let stored = store.load_run(run.id).expect("stored run");
        assert_eq!(stored.lifecycle, crate::store::RunLifecycle::Failed);
        assert!(
            store
                .load_audit(run.id, 20)
                .expect("audit")
                .iter()
                .any(|event| event.kind == "webhook_driver_failed")
        );
    }
}
