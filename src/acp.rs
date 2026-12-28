//! Agent Client Protocol (ACP) support for Forseti agents and runs.
//!
//! - Client: [`run_acp_prompt`] spawns an ACP agent subprocess over stdio and runs
//!   one prompt turn, returning assistant text and observed tool calls. Embedded
//!   `AgentDefinition` nodes with `definition.acp = Some(...)` execute through it.
//! - Server: [`serve_acp_agent`] exposes an embedded agent node of a workflow as an
//!   ACP agent over stdio (used by the `forseti-acp` binary), running each prompt
//!   through Forseti's durable `Runner`, `ExternalRuntime`, and `Broker`.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use agent_client_protocol::{
    AcpAgent, AcpAgentConfig as SdkAcpAgentConfig, Agent, Client, ConnectTo,
    schema::ProtocolVersion,
    v1::{ConnectionTo, schema},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::{
    agent::{AgentError, AgentOutput, AgentRequest, ToolCallRecord},
    broker::Broker,
    conversation::ConversationId,
    dispatch::{RunServices, ToolDispatcher},
    external::{ExternalRuntime, PumpResult},
    model::{
        AcpConfig, AgentMessage, AgentMode, EndDefinition, EndTarget, NodeId, NodeKind, Point,
        PortId, RunId, StartDefinition, StartInput, StartInputKind, StartSource, StartValues,
        Value, Workflow,
    },
    run::Runner,
    store::{ApprovalStatus, RunLifecycle, Store},
};

/// Streaming event observed from a remote ACP agent during one prompt turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AcpClientEvent {
    Delta(String),
    ToolCall { title: String, status: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcpObservedToolCall {
    pub title: String,
    pub failed: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AcpTurnOutcome {
    pub text: String,
    pub stop_reason: schema::StopReason,
    pub tool_calls: Vec<AcpObservedToolCall>,
}

/// Permission policy applied to `session/request_permission` on the client.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcpPermissionPolicy {
    AutoApprove,
    Deny,
}

impl AcpPermissionPolicy {
    pub fn from_auto_approve(auto_approve: bool) -> Self {
        if auto_approve {
            Self::AutoApprove
        } else {
            Self::Deny
        }
    }

    pub fn outcome(self, options: &[schema::PermissionOption]) -> schema::RequestPermissionOutcome {
        let pick = |kinds: &[schema::PermissionOptionKind]| {
            options
                .iter()
                .find(|option| kinds.contains(&option.kind))
                .map(|option| option.option_id.clone())
        };
        match self {
            Self::AutoApprove => {
                if let Some(id) = pick(&[
                    schema::PermissionOptionKind::AllowOnce,
                    schema::PermissionOptionKind::AllowAlways,
                ]) {
                    return schema::RequestPermissionOutcome::Selected(
                        schema::SelectedPermissionOutcome::new(id),
                    );
                }
            }
            Self::Deny => {
                if let Some(id) = pick(&[
                    schema::PermissionOptionKind::RejectOnce,
                    schema::PermissionOptionKind::RejectAlways,
                ]) {
                    return schema::RequestPermissionOutcome::Selected(
                        schema::SelectedPermissionOutcome::new(id),
                    );
                }
            }
        }
        schema::RequestPermissionOutcome::Cancelled
    }
}

/// Build ACP wire stdio MCP server declarations from persisted config.
pub fn build_mcp_servers(config: &AcpConfig) -> Vec<schema::McpServer> {
    config
        .mcp_servers
        .iter()
        .map(|server| {
            let env = server
                .env
                .iter()
                .map(|(name, value)| schema::EnvVariable::new(name.clone(), value.clone()))
                .collect();
            schema::McpServer::Stdio(
                schema::McpServerStdio::new(server.name.clone(), server.command.clone())
                    .args(server.args.clone())
                    .env(env),
            )
        })
        .collect()
}

fn status_label(status: &schema::ToolCallStatus) -> &'static str {
    match status {
        schema::ToolCallStatus::Pending => "pending",
        schema::ToolCallStatus::InProgress => "in_progress",
        schema::ToolCallStatus::Completed => "completed",
        schema::ToolCallStatus::Failed => "failed",
        _ => "unknown",
    }
}

fn consume_notification(
    notif: &schema::SessionNotification,
    text: &mut String,
    tools: &mut Vec<AcpObservedToolCall>,
    tool_index_by_id: &mut BTreeMap<String, usize>,
    events_tx: &Option<mpsc::UnboundedSender<AcpClientEvent>>,
) {
    match &notif.update {
        schema::SessionUpdate::AgentMessageChunk(chunk) => {
            if let schema::ContentBlock::Text(text_content) = &chunk.content {
                text.push_str(&text_content.text);
                if let Some(tx) = events_tx {
                    let _ = tx.send(AcpClientEvent::Delta(text_content.text.clone()));
                }
            }
        }
        schema::SessionUpdate::ToolCall(call) => {
            let status = format!("{:?}", call.status);
            tool_index_by_id.insert(call.tool_call_id.to_string(), tools.len());
            tools.push(AcpObservedToolCall {
                title: call.title.clone(),
                failed: matches!(call.status, schema::ToolCallStatus::Failed),
            });
            if let Some(tx) = events_tx {
                let _ = tx.send(AcpClientEvent::ToolCall {
                    title: call.title.clone(),
                    status,
                });
            }
        }
        schema::SessionUpdate::ToolCallUpdate(update) => {
            let key = update.tool_call_id.to_string();
            let idx = tool_index_by_id.get(&key).copied();
            if let (Some(idx), Some(status)) = (idx, update.fields.status.as_ref())
                && matches!(status, schema::ToolCallStatus::Failed)
            {
                if let Some(entry) = tools.get_mut(idx) {
                    entry.failed = true;
                }
            }
            if let Some(tx) = events_tx {
                let title = update.fields.title.clone().unwrap_or_else(|| key.clone());
                let status = update
                    .fields
                    .status
                    .as_ref()
                    .map(status_label)
                    .unwrap_or("updated");
                let _ = tx.send(AcpClientEvent::ToolCall {
                    title,
                    status: status.to_owned(),
                });
            }
        }
        _ => {}
    }
}

/// Connect to an ACP agent subprocess over stdio and run one prompt turn.
///
/// `AcpAgent` terminates the child process group when the connection finishes
/// or is dropped (including on timeout or task cancellation).
pub async fn run_acp_prompt(
    config: &AcpConfig,
    cwd: &Path,
    mcp_servers: Vec<schema::McpServer>,
    system_prompt: Option<&str>,
    prompt_blocks: Vec<schema::ContentBlock>,
    events_tx: Option<mpsc::UnboundedSender<AcpClientEvent>>,
) -> Result<AcpTurnOutcome, String> {
    config.validate()?;
    if prompt_blocks.is_empty() {
        return Err("ACP prompt requires at least one content block".to_owned());
    }
    let transport_config = SdkAcpAgentConfig::new(config.command.trim())
        .args(config.args.clone())
        .envs(config.env.clone());
    let agent = AcpAgent::new(transport_config);

    let (updates_tx, mut updates_rx) = mpsc::unbounded_channel::<schema::SessionNotification>();
    let permission_policy = AcpPermissionPolicy::from_auto_approve(config.auto_approve);
    let cwd_buf = cwd.to_path_buf();
    let timeout_secs = config.timeout_secs.max(1);
    let system_prompt = system_prompt
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);

    let run = Client
        .v1()
        .name("forseti")
        .on_receive_notification(
            async move |notif: schema::SessionNotification, _cx| {
                let _ = updates_tx.send(notif);
                Ok(())
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .on_receive_request(
            async move |req: schema::RequestPermissionRequest, responder, _cx| {
                let outcome = permission_policy.outcome(&req.options);
                responder.respond(schema::RequestPermissionResponse::new(outcome))?;
                Ok(())
            },
            agent_client_protocol::on_receive_request!(),
        )
        .connect_with(agent, async move |cx: ConnectionTo<Agent>| {
            let init = cx
                .send_request(schema::InitializeRequest::new(ProtocolVersion::V1))
                .block_task()
                .await?;
            let session = cx
                .send_request(
                    schema::NewSessionRequest::new(cwd_buf.clone()).mcp_servers(mcp_servers),
                )
                .block_task()
                .await?;

            let mut prompt_blocks = prompt_blocks;
            if !init.agent_capabilities.prompt_capabilities.image {
                let had_image = prompt_blocks
                    .iter()
                    .any(|block| matches!(block, schema::ContentBlock::Image(_)));
                if had_image {
                    prompt_blocks.retain(|block| !matches!(block, schema::ContentBlock::Image(_)));
                    prompt_blocks.push(schema::ContentBlock::Text(schema::TextContent::new(
                        "[images omitted: ACP agent does not advertise image prompt support]",
                    )));
                }
            }
            let mut prefix = String::new();
            if let Some(system) = &system_prompt {
                prefix.push_str("[System instructions]\n");
                prefix.push_str(system);
                prefix.push_str("\n\n");
            }
            if !prefix.is_empty() {
                prompt_blocks.insert(
                    0,
                    schema::ContentBlock::Text(schema::TextContent::new(prefix)),
                );
            }

            let fut = cx
                .send_request(schema::PromptRequest::new(
                    session.session_id,
                    prompt_blocks,
                ))
                .block_task();
            tokio::pin!(fut);

            let mut text = String::new();
            let mut tools: Vec<AcpObservedToolCall> = Vec::new();
            let mut tool_index_by_id: BTreeMap<String, usize> = BTreeMap::new();
            let mut updates_open = true;
            let prompt_response = loop {
                tokio::select! {
                    result = &mut fut => break result,
                    message = updates_rx.recv(), if updates_open => {
                        match message {
                            Some(notif) => consume_notification(
                                &notif,
                                &mut text,
                                &mut tools,
                                &mut tool_index_by_id,
                                &events_tx,
                            ),
                            None => updates_open = false,
                        }
                    }
                }
            };
            while let Ok(notif) = updates_rx.try_recv() {
                consume_notification(
                    &notif,
                    &mut text,
                    &mut tools,
                    &mut tool_index_by_id,
                    &events_tx,
                );
            }

            let response = prompt_response.map_err(|error| {
                agent_client_protocol::Error::internal_error().data(serde_json::json!({
                    "message": format!("ACP prompt failed: {error}")
                }))
            })?;
            Ok(AcpTurnOutcome {
                text,
                stop_reason: response.stop_reason,
                tool_calls: tools,
            })
        });

    match tokio::time::timeout(Duration::from_secs(timeout_secs), run).await {
        Ok(Ok(outcome)) => Ok(outcome),
        Ok(Err(error)) => Err(format!("ACP error: {error}")),
        Err(_) => Err(format!("ACP turn timed out after {timeout_secs}s")),
    }
}

/// Run one ACP model-target call for Switchyard routing.
///
/// Serializes the OpenAI-style message list into a stateless prompt (prior turns
/// become explicit context because each call spawns a fresh ACP session) and
/// returns final assistant text only. Observed ACP tool calls already ran inside
/// the subprocess and are never surfaced as model tool-call requests.
pub(crate) async fn run_acp_model_turn(
    config: &AcpConfig,
    llm_request: &switchyard_protocol::LlmRequest,
    cwd: &Path,
) -> Result<String, AgentError> {
    fn blocks_text(blocks: &[switchyard_protocol::ContentBlock]) -> String {
        let mut parts = Vec::new();
        for block in blocks {
            match block {
                switchyard_protocol::ContentBlock::Text { text }
                | switchyard_protocol::ContentBlock::Refusal { text } => parts.push(text.clone()),
                switchyard_protocol::ContentBlock::ToolResult(result) => {
                    let text = blocks_text(&result.content);
                    if result.is_error == Some(true) {
                        parts.push(format!("[error] {text}"));
                    } else {
                        parts.push(text);
                    }
                }
                _ => {}
            }
        }
        parts.join("\n")
    }

    let system_prompt = {
        let text = llm_request
            .instructions
            .iter()
            .map(|block| blocks_text(&block.content))
            .filter(|text| !text.trim().is_empty())
            .collect::<Vec<_>>()
            .join("\n\n");
        (!text.trim().is_empty()).then_some(text)
    };

    let push_last_message =
        |message: &switchyard_protocol::Message, prompt_blocks: &mut Vec<schema::ContentBlock>| {
            let text = blocks_text(&message.content);
            if !text.trim().is_empty() {
                prompt_blocks.push(schema::ContentBlock::Text(schema::TextContent::new(text)));
            }
            for block in &message.content {
                if let switchyard_protocol::ContentBlock::Image {
                    source: switchyard_protocol::ImageSource::Base64 { media_type, data },
                } = block
                {
                    prompt_blocks.push(schema::ContentBlock::Image(schema::ImageContent::new(
                        data.clone(),
                        media_type.clone().unwrap_or_else(|| "image/png".to_owned()),
                    )));
                }
            }
        };

    let mut prompt_blocks = Vec::new();
    if llm_request.messages.len() > 1 {
        let mut context = String::from("[Prior conversation turns]\n");
        for message in &llm_request.messages[..llm_request.messages.len() - 1] {
            let role = match message.role {
                switchyard_protocol::Role::User => "User",
                switchyard_protocol::Role::Assistant => "Assistant",
                switchyard_protocol::Role::Tool => "Tool result",
                _ => "Context",
            };
            let text = blocks_text(&message.content);
            if !text.trim().is_empty() {
                context.push_str(role);
                context.push_str(": ");
                context.push_str(&text);
                context.push('\n');
            }
        }
        prompt_blocks.push(schema::ContentBlock::Text(schema::TextContent::new(
            context,
        )));
    }
    if let Some(last) = llm_request.messages.last() {
        push_last_message(last, &mut prompt_blocks);
    }

    let outcome = run_acp_prompt(
        config,
        cwd,
        build_mcp_servers(config),
        system_prompt.as_deref(),
        prompt_blocks,
        None,
    )
    .await
    .map_err(AgentError::Message)?;

    if outcome.stop_reason != schema::StopReason::EndTurn {
        return Err(AgentError::Message(format!(
            "ACP model target ended with {:?} (partial response: {} bytes)",
            outcome.stop_reason,
            outcome.text.len()
        )));
    }
    if outcome.text.trim().is_empty() {
        return Err(AgentError::Message(
            "ACP model target returned an empty response".into(),
        ));
    }
    Ok(outcome.text)
}

/// Execute an embedded Forseti agent request through its configured ACP transport.
pub async fn execute_acp_request(
    request: &AgentRequest,
    config: &AcpConfig,
) -> Result<AgentOutput, AgentError> {
    config.validate().map_err(AgentError::Message)?;
    if request.inputs.is_empty() {
        return Err(AgentError::Message(
            "agent requires at least one input part".into(),
        ));
    }
    let mut prompt_blocks = Vec::with_capacity(request.inputs.len());
    for input in &request.inputs {
        match input.value.as_ref() {
            Value::Text(text) => prompt_blocks.push(schema::ContentBlock::Text(
                schema::TextContent::new(format!("[{}]\n{text}", input.source_title)),
            )),
            Value::Boolean(value) => prompt_blocks.push(schema::ContentBlock::Text(
                schema::TextContent::new(format!("[{}]\n{value}", input.source_title)),
            )),
            Value::Image(image) => {
                prompt_blocks.push(schema::ContentBlock::Image(schema::ImageContent::new(
                    STANDARD.encode(image.bytes.as_slice()),
                    image.mime.clone(),
                )));
            }
            Value::File(file) => {
                let contents = std::str::from_utf8(&file.bytes).map_err(|_| {
                    AgentError::Message(format!(
                        "non-UTF-8 file {} cannot be sent to an ACP text prompt",
                        file.path.display()
                    ))
                })?;
                prompt_blocks.push(schema::ContentBlock::Text(schema::TextContent::new(
                    format!("[{}]\n{contents}", input.source_title),
                )));
            }
        }
    }

    // Prior complete turns are carried explicitly because each turn starts a fresh ACP process.
    let history = super::agent::bounded_history_messages(&request.history);
    if !history.is_empty() {
        let mut context = String::from("[Prior conversation turns]\n");
        for message in &history {
            let role = match message.role {
                switchyard_protocol::Role::User => "User",
                _ => "Assistant",
            };
            for block in &message.content {
                if let switchyard_protocol::ContentBlock::Text { text } = block {
                    context.push_str(role);
                    context.push_str(": ");
                    context.push_str(text);
                    context.push('\n');
                }
            }
        }
        prompt_blocks.insert(
            0,
            schema::ContentBlock::Text(schema::TextContent::new(context)),
        );
    }

    let mcp_servers = build_mcp_servers(config);
    let outcome = run_acp_prompt(
        config,
        &request.run_working_dir,
        mcp_servers,
        Some(&request.definition.system_prompt),
        prompt_blocks,
        None,
    )
    .await
    .map_err(AgentError::Message)?;

    if outcome.stop_reason != schema::StopReason::EndTurn {
        return Err(AgentError::Message(format!(
            "ACP turn ended with {:?} (partial response: {} bytes)",
            outcome.stop_reason,
            outcome.text.len()
        )));
    }

    Ok(AgentOutput {
        text: outcome.text,
        selected_models: vec![format!("acp:{}", config.command.trim())],
        tool_calls: outcome
            .tool_calls
            .into_iter()
            .map(|call| ToolCallRecord {
                name: call.title,
                is_error: call.failed,
                duration: Duration::default(),
                diagnostic: if call.failed {
                    "reported by ACP agent (failed)".into()
                } else {
                    "reported by ACP agent".into()
                },
            })
            .collect(),
    })
}

/// Synthesize a standalone Start(Chat) -> embedded Agent -> End(Chat) graph that
/// preserves the agent and connected tool `NodeId`s for `Broker` authorization.
pub fn build_agent_turn_workflow(
    parent: &Workflow,
    agent_node: NodeId,
) -> Result<Workflow, String> {
    let mut synth = Workflow {
        name: format!("{} (ACP turn)", parent.name),
        policy: parent.policy.clone(),
        notifications: parent.notifications.clone(),
        ..Workflow::default()
    };
    let agent = parent
        .nodes
        .get(&agent_node)
        .cloned()
        .ok_or_else(|| "ACP target agent node does not exist".to_owned())?;
    if !matches!(&agent.kind, NodeKind::Agent(a) if a.mode == AgentMode::Embedded) {
        return Err("ACP transport requires an embedded agent".to_owned());
    }
    synth.nodes.insert(agent_node, agent);
    let tool_edges: Vec<crate::model::Edge> = parent
        .edges
        .iter()
        .filter(|edge| {
            edge.to == agent_node
                && edge.to_port == PortId::Tools
                && parent
                    .nodes
                    .get(&edge.from)
                    .is_some_and(|node| node.kind.agent_tool().is_some())
        })
        .cloned()
        .collect();
    for edge in &tool_edges {
        if let Some(tool_node) = parent.nodes.get(&edge.from).cloned() {
            synth.nodes.insert(tool_node.id, tool_node);
        }
    }
    synth.next_node_id = synth.nodes.keys().map(|id| id.0).max().unwrap_or(0) + 1;
    let start = synth.add_node(
        NodeKind::Start(StartDefinition {
            source: StartSource::Chat,
            inputs: vec![StartInput {
                kind: StartInputKind::Text,
                name: "input".to_owned(),
                required: true,
            }],
        }),
        Point { x: 0.0, y: 0.0 },
        Some("Start"),
    );
    let end = synth.add_node(
        NodeKind::End(EndDefinition {
            target: EndTarget::Chat,
        }),
        Point { x: 600.0, y: 0.0 },
        Some("End"),
    );
    synth
        .connect(start, PortId::Out, agent_node, PortId::In)
        .map_err(|error| error.to_string())?;
    synth
        .connect(agent_node, PortId::Out, end, PortId::In)
        .map_err(|error| error.to_string())?;
    for edge in &tool_edges {
        if synth.nodes.contains_key(&edge.from) {
            synth
                .connect(edge.from, edge.from_port, agent_node, PortId::Tools)
                .map_err(|error| format!("connected tool edge is invalid: {error}"))?;
        }
    }
    synth.validate().map_err(|error| error.to_string())?;
    Ok(synth)
}

/// Run one synthesized agent turn durably in redb and return its reply text.
pub async fn run_durable_agent_turn(
    store: &Arc<Store>,
    parent_workflow: &Workflow,
    agent_node: NodeId,
    source_path: Option<PathBuf>,
    working_dir: &Path,
    conversation: Option<ConversationId>,
    prompt_text: &str,
    history: Vec<AgentMessage>,
    timeout: Duration,
    mut cancel: Option<tokio::sync::watch::Receiver<bool>>,
) -> Result<Option<(String, RunId)>, String> {
    let synth = build_agent_turn_workflow(parent_workflow, agent_node)?;
    crate::run::validate_for_run(&synth, working_dir)?;
    let runner = Runner::new_with_history(
        synth.clone(),
        working_dir.to_path_buf(),
        StartValues {
            text: Some(prompt_text.to_owned()),
            ..StartValues::default()
        },
        history,
    )
    .map_err(|error| error.to_string())?;
    let record = match conversation {
        Some(conversation_id) => store.create_run_in_conversation(
            conversation_id,
            source_path,
            working_dir.to_path_buf(),
            synth,
            Some(runner),
        ),
        None => store.create_run(source_path, working_dir.to_path_buf(), synth, Some(runner)),
    }
    .map_err(|error| error.to_string())?;
    let run_id = record.id;

    let dispatcher: Arc<dyn ToolDispatcher> = Arc::new(Broker::new(store.clone()));
    let runtime = ExternalRuntime::new(store.clone(), RunServices { run_id, dispatcher });
    let pump = async {
        loop {
            if cancel.as_ref().is_some_and(|rx| *rx.borrow()) {
                let _ = runtime.cancel(run_id).await;
                break Ok(RunLifecycle::Cancelled);
            }
            let step = runtime.pump(run_id);
            tokio::pin!(step);
            let cancelled = async {
                match cancel.as_mut() {
                    Some(rx) => {
                        if *rx.borrow() {
                            return true;
                        }
                        let _ = rx.changed().await;
                        true
                    }
                    None => std::future::pending::<bool>().await,
                }
            };
            tokio::pin!(cancelled);
            let step_outcome = tokio::select! {
                result = &mut step => Some(result),
                _ = &mut cancelled => None,
            };
            let Some(step_result) = step_outcome else {
                let _ = runtime.cancel(run_id).await;
                break Ok(RunLifecycle::Cancelled);
            };
            match step_result {
                Ok(PumpResult::Finished(lifecycle)) => break Ok(lifecycle),
                Ok(PumpResult::WaitingForHuman) => {
                    break Err("run is waiting on a human gate".to_owned());
                }
                Ok(_) => tokio::time::sleep(Duration::from_millis(25)).await,
                Err(error) => break Err(error.to_string()),
            }
        }
    };
    let lifecycle = match tokio::time::timeout(timeout, pump).await {
        Ok(result) => result?,
        Err(_) => {
            let _ = runtime.cancel(run_id).await;
            return Err(format!(
                "ACP workflow agent turn timed out after {}s",
                timeout.as_secs()
            ));
        }
    };
    let loaded = store.load_run(run_id).map_err(|error| error.to_string())?;
    let runner = loaded
        .external_runner
        .ok_or_else(|| "run has no stored runner".to_owned())?;
    if lifecycle == RunLifecycle::Cancelled {
        return Ok(None);
    }
    if lifecycle != RunLifecycle::Completed {
        let pending_approvals = store
            .list_approvals(run_id)
            .unwrap_or_default()
            .into_iter()
            .filter(|approval| approval.status == ApprovalStatus::Pending)
            .count();
        return Err(format!(
            "run ended with {lifecycle:?} ({pending_approvals} pending tool approvals)"
        ));
    }
    if let Some((_, reply)) = runner.chat_replies().into_iter().next() {
        return Ok(Some((reply, run_id)));
    }
    if let Some((_, text)) = extract_agent_text(parent_workflow, agent_node, &runner) {
        return Ok(Some((text, run_id)));
    }
    Ok(Some(("".to_owned(), run_id)))
}

fn extract_agent_text(
    parent_workflow: &Workflow,
    agent_node: NodeId,
    runner: &Runner,
) -> Option<(NodeId, String)> {
    for node in parent_workflow.nodes.values() {
        if node.id == agent_node
            && let Some(run) = runner.node_run(agent_node)
            && let Some(values) = run.emitted.get(&PortId::Out)
        {
            for value in values {
                if let Value::Text(text) = value.as_ref() {
                    return Some((node.id, text.clone()));
                }
            }
        }
    }
    None
}

pub fn prompt_blocks_to_text(prompt: &[schema::ContentBlock]) -> String {
    let mut out = String::new();
    for block in prompt {
        match block {
            schema::ContentBlock::Text(text) => {
                if !out.is_empty() {
                    out.push('\n');
                }
                out.push_str(&text.text);
            }
            schema::ContentBlock::ResourceLink(link) => {
                out.push_str(&format!("\n[resource: {}]", link.uri));
            }
            _ => {}
        }
    }
    out.trim().to_owned()
}

struct AcpSessionState {
    conversation_id: ConversationId,
    working_dir: PathBuf,
    history: Vec<AgentMessage>,
    cancel_tx: tokio::sync::watch::Sender<bool>,
    active: bool,
}

/// Serve an embedded agent node of `workflow` as an ACP v1 agent over `transport`.
///
/// Every prompt creates a durable run in `store` with complete prior conversation
/// history, drives it through `ExternalRuntime` + `Broker`, and reports the final
/// reply to the ACP client as `session/update` chunks before `session/prompt`'s response.
pub async fn serve_acp_agent(
    store: Arc<Store>,
    workflow: Workflow,
    source_path: Option<PathBuf>,
    agent_node: NodeId,
    transport: impl ConnectTo<Agent> + 'static,
) -> Result<(), String> {
    type SharedSessions =
        Arc<std::sync::Mutex<BTreeMap<String, Arc<std::sync::Mutex<AcpSessionState>>>>>;
    let sessions: SharedSessions = Arc::new(std::sync::Mutex::new(BTreeMap::new()));

    let sessions_new = sessions.clone();
    let store_new = store.clone();
    let source_new = source_path.clone();

    let sessions_prompt = sessions.clone();
    let store_prompt = store.clone();
    let workflow_prompt = workflow;
    let source_prompt = source_path;

    Agent
        .v1()
        .name("forseti-acp")
        .on_receive_request(
            async move |_req: schema::InitializeRequest, responder, _cx| {
                responder.respond(schema::InitializeResponse::new(ProtocolVersion::V1))?;
                Ok(())
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |req: schema::NewSessionRequest, responder, _cx| {
                let session_id = Uuid::new_v4().to_string();
                let key = crate::model::AgentSessionId(Uuid::new_v4());
                let title = format!("ACP session {}", Uuid::new_v4().simple());
                match store_new.create_dock_conversation(key, source_new.clone(), &title) {
                    Ok(record) if req.cwd.is_dir() => {
                        let (cancel_tx, _cancel_rx) = tokio::sync::watch::channel(false);
                        let entry = Arc::new(std::sync::Mutex::new(AcpSessionState {
                            conversation_id: record.id,
                            working_dir: req.cwd.clone(),
                            history: Vec::new(),
                            cancel_tx,
                            active: false,
                        }));
                        if let Ok(mut map) = sessions_new.lock() {
                            map.insert(session_id.clone(), entry);
                        }
                        let _ = responder.respond(schema::NewSessionResponse::new(session_id));
                    }
                    Ok(_) => {
                        let _ = responder
                            .respond_with_internal_error("session cwd directory does not exist");
                    }
                    Err(error) => {
                        let _ = responder.respond_with_internal_error(error.to_string());
                    }
                }
                Ok(())
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |req: schema::PromptRequest, responder, cx: ConnectionTo<Client>| {
                let entry = sessions_prompt
                    .lock()
                    .ok()
                    .and_then(|map| map.get(&req.session_id.to_string()).cloned());
                let Some(entry) = entry else {
                    let _ = responder.respond_with_internal_error("unknown ACP session");
                    return Ok(());
                };
                let (conversation_id, working_dir, history, cancel_rx) = {
                    let mut state = match entry.lock() {
                        Ok(guard) => guard,
                        Err(_) => {
                            let _ = responder.respond_with_internal_error("session lock poisoned");
                            return Ok(());
                        }
                    };
                    if state.active {
                        let _ = responder
                            .respond_with_internal_error("session already has an active prompt");
                        return Ok(());
                    }
                    let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
                    state.cancel_tx = cancel_tx;
                    state.active = true;
                    (
                        state.conversation_id,
                        state.working_dir.clone(),
                        state.history.clone(),
                        cancel_rx,
                    )
                };

                let prompt_text = prompt_blocks_to_text(&req.prompt);
                if prompt_text.is_empty() {
                    if let Ok(mut state) = entry.lock() {
                        state.active = false;
                    }
                    let _ = responder.respond_with_internal_error("prompt text must not be empty");
                    return Ok(());
                }

                let session_id = req.session_id.clone();
                let store = store_prompt.clone();
                let workflow = workflow_prompt.clone();
                let source = source_prompt.clone();
                tokio::spawn(async move {
                    let result = run_durable_agent_turn(
                        &store,
                        &workflow,
                        agent_node,
                        source,
                        &working_dir,
                        Some(conversation_id),
                        &prompt_text,
                        history.clone(),
                        Duration::from_secs(600),
                        Some(cancel_rx),
                    )
                    .await;
                    if let Ok(mut state) = entry.lock() {
                        state.active = false;
                    }
                    match result {
                        Ok(Some((text, _run_id))) => {
                            if let Ok(mut state) = entry.lock() {
                                state.history.push(AgentMessage {
                                    role: crate::model::AgentRole::User,
                                    text: prompt_text,
                                });
                                state.history.push(AgentMessage {
                                    role: crate::model::AgentRole::Assistant,
                                    text: text.clone(),
                                });
                            }
                            let _ = cx.send_notification(schema::SessionNotification::new(
                                session_id,
                                schema::SessionUpdate::AgentMessageChunk(
                                    schema::ContentChunk::new(schema::ContentBlock::Text(
                                        schema::TextContent::new(text),
                                    )),
                                ),
                            ));
                            let _ = responder
                                .respond(schema::PromptResponse::new(schema::StopReason::EndTurn));
                        }
                        Ok(None) => {
                            let _ = responder.respond(schema::PromptResponse::new(
                                schema::StopReason::Cancelled,
                            ));
                        }
                        Err(error) => {
                            let _ = responder.respond_with_internal_error(error);
                        }
                    }
                });
                Ok(())
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_notification(
            async move |notif: schema::CancelNotification, _cx| {
                let cancel_tx = sessions
                    .lock()
                    .ok()
                    .and_then(|map| map.get(&notif.session_id.to_string()).cloned())
                    .and_then(|entry| entry.lock().ok().map(|state| state.cancel_tx.clone()));
                if let Some(tx) = cancel_tx {
                    let _ = tx.send(true);
                }
                Ok(())
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .connect_to(transport)
        .await
        .map_err(|error| format!("ACP server failed: {error}"))
}
