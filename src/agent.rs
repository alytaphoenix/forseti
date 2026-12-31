use std::{
    collections::HashMap,
    io::Read,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use futures::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use switchyard_libsy::{
    Algorithm, PickerMode, RoutingOutcome, RuntimeModels, StageRouter, StageRouterConfig, State,
    Step,
};
use switchyard_protocol::{
    Category as RoutingCategory, ContentBlock, ImageSource, InstructionBlock, LlmRequest,
    LlmResponse, Message, Metadata, ModelId, Request, Response, Role, Tool as ProviderTool,
    ToolCall, ToolDefinition, ToolResult, WireFormat, text_response,
};
use switchyard_translation::{decode_aggregated_response, encode_request};

use crate::{
    dispatch::ToolDispatcher,
    model::{
        AgentDefinition, AgentMessage, AgentRole, AgentTool, ModelTarget, ModelTargetTier,
        ModelTargetTransport, NodeId, NodeKind, RouteStrategy, RunId, TaskId, Workflow,
    },
    run::ReceivedValue,
    tool,
};

const MAX_TOOL_ROUNDS: usize = 8;
const MAX_TOOL_CALLS: usize = 32;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);

/// Largest skill file that can be inlined into an agent system prompt.
pub const MAX_SKILL_BYTES: usize = 262_144;
pub const MAX_TOTAL_SKILL_BYTES: usize = 1024 * 1024;

/// Inline every agent node's configured skill files into its system prompt.
/// Runners and run validation resolve skills on their own workflow copy, so the
/// saved workflow keeps the configured paths and nothing is appended twice.
pub fn resolve_skills(workflow: &mut Workflow, run_working_dir: &Path) -> Result<(), String> {
    for node in workflow.nodes.values_mut() {
        let NodeKind::Agent(definition) = &mut node.kind else {
            continue;
        };
        if definition.skills.is_empty() {
            continue;
        }
        let mut sections = Vec::new();
        if !definition.system_prompt.trim().is_empty() {
            sections.push(definition.system_prompt.clone());
        }
        let mut total_skill_bytes = 0_usize;
        for path in &definition.skills {
            let text = load_skill(path, run_working_dir)?;
            total_skill_bytes = total_skill_bytes.saturating_add(text.len());
            if total_skill_bytes > MAX_TOTAL_SKILL_BYTES {
                return Err(format!("skills exceed {MAX_TOTAL_SKILL_BYTES} total bytes"));
            }
            sections.push(format!("## Skill: {}\n\n{}", path.display(), text));
        }
        definition.system_prompt = sections.join("\n\n");
    }
    crate::contract::resolve_skills(workflow, run_working_dir)
}

/// Load one skill using the same path, UTF-8, size, and file-type rules for
/// Agent and Contract sections.
pub(crate) fn load_skill(path: &Path, run_working_dir: &Path) -> Result<String, String> {
    let resolved = skill_file(path, run_working_dir);
    let metadata = std::fs::metadata(&resolved)
        .map_err(|error| format!("could not read skill {}: {error}", path.display()))?;
    if !metadata.is_file() {
        return Err(format!("skill {} is not a regular file", path.display()));
    }
    let file = std::fs::File::open(&resolved)
        .map_err(|error| format!("could not read skill {}: {error}", path.display()))?;
    let mut contents = Vec::new();
    file.take((MAX_SKILL_BYTES + 1) as u64)
        .read_to_end(&mut contents)
        .map_err(|error| format!("could not read skill {}: {error}", path.display()))?;
    if contents.len() > MAX_SKILL_BYTES {
        return Err(format!(
            "skill {} exceeds {MAX_SKILL_BYTES} bytes",
            path.display()
        ));
    }
    let text = String::from_utf8(contents)
        .map_err(|_| format!("skill {} is not UTF-8", path.display()))?;
    if text.trim().is_empty() {
        return Err(format!("skill {} is empty", path.display()));
    }
    Ok(text)
}

/// A directory means `<dir>/SKILL.md`; a file is read as-is.
fn skill_file(path: &Path, run_working_dir: &Path) -> PathBuf {
    let resolved = if path.is_absolute() {
        path.to_path_buf()
    } else {
        run_working_dir.join(path)
    };
    if resolved.is_dir() {
        resolved.join("SKILL.md")
    } else {
        resolved
    }
}

#[derive(Clone)]
pub struct AgentRequest {
    pub run_id: RunId,
    pub node_id: Option<NodeId>,
    pub task_id: Option<TaskId>,
    pub agent_id: String,
    pub definition: AgentDefinition,
    pub run_working_dir: PathBuf,
    pub inputs: Vec<ReceivedValue>,
    pub tools: Vec<AgentTool>,
    /// Complete prior User/Assistant turns, oldest first.
    pub history: Vec<AgentMessage>,
    pub dispatcher: Arc<dyn ToolDispatcher>,
}

impl std::fmt::Debug for AgentRequest {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AgentRequest")
            .field("run_id", &self.run_id)
            .field("node_id", &self.node_id)
            .field("task_id", &self.task_id)
            .field("agent_id", &self.agent_id)
            .field("run_working_dir", &self.run_working_dir)
            .field("tools", &self.tools)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentOutput {
    pub text: String,
    pub selected_models: Vec<String>,
    pub tool_calls: Vec<ToolCallRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCallRecord {
    pub name: String,
    pub is_error: bool,
    pub duration: std::time::Duration,
    pub diagnostic: String,
}

#[derive(Debug, thiserror::Error)]
pub enum AgentError {
    #[error("{0}")]
    Message(String),
    #[error("provider returned HTTP {status}: {body}")]
    Provider { status: u16, body: String },
    #[error("environment variable {name} is missing or empty")]
    MissingApiKey { name: String },
    #[error(transparent)]
    Http(#[from] reqwest::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}

/// Convert complete prior turns into provider messages, retaining only as much
/// of the newest history as fits the 64 KiB budget. Truncation is UTF-8 safe.
pub(crate) fn bounded_history_messages(history: &[AgentMessage]) -> Vec<Message> {
    const BUDGET: usize = 64 * 1024;
    fn to_message(message: &AgentMessage) -> Message {
        Message {
            role: match message.role {
                AgentRole::User => Role::User,
                AgentRole::Assistant => Role::Assistant,
            },
            content: vec![ContentBlock::Text {
                text: message.text.clone(),
            }],
        }
    }
    let mut pairs: Vec<(&AgentMessage, &AgentMessage)> = Vec::new();
    let mut pending_user: Option<&AgentMessage> = None;
    for message in history {
        match message.role {
            AgentRole::User => pending_user = Some(message),
            AgentRole::Assistant => {
                if let Some(user) = pending_user.take() {
                    pairs.push((user, message));
                }
            }
        }
    }
    let mut used = 0usize;
    let mut kept = Vec::new();
    for (user, assistant) in pairs.into_iter().rev() {
        let bytes = user.text.len() + assistant.text.len();
        if used + bytes > BUDGET {
            break;
        }
        used += bytes;
        kept.push((to_message(user), to_message(assistant)));
    }
    kept.into_iter()
        .rev()
        .flat_map(|(user, assistant)| [user, assistant])
        .collect()
}

pub async fn execute(request: AgentRequest) -> Result<AgentOutput, AgentError> {
    if let Some(acp) = &request.definition.acp {
        return crate::acp::execute_acp_request(&request, acp).await;
    }
    let definition = request.definition;
    if definition.efficient_model.trim().is_empty() || definition.capable_model.trim().is_empty() {
        return Err(AgentError::Message(
            "efficient and capable model IDs are required".into(),
        ));
    }
    let content = convert_inputs(&request.inputs)?;
    if content.is_empty() {
        return Err(AgentError::Message(
            "agent requires at least one input part".into(),
        ));
    }
    let mut messages = bounded_history_messages(&request.history);
    messages.push(Message {
        role: Role::User,
        content,
    });

    let executor = ModelExecutor {
        default_base_url: definition.base_url.clone(),
        default_api_key_env: definition.api_key_env.clone(),
        default_client: tokio::sync::OnceCell::new(),
        targets: definition.model_targets.clone(),
        run_working_dir: request.run_working_dir.clone(),
    };
    // StageRouter selects `first_model_for(category)`, so an override target must
    // occupy slot 0 of its tier to be reachable at all.
    let efficient = definition
        .model_target(ModelTargetTier::Efficient)
        .map(|target| ModelId::from(target.model_id.clone()))
        .unwrap_or_else(|| ModelId::from(definition.efficient_model.clone()));
    let capable = definition
        .model_target(ModelTargetTier::Capable)
        .map(|target| ModelId::from(target.model_id.clone()))
        .unwrap_or_else(|| ModelId::from(definition.capable_model.clone()));
    let route_strategy = if definition.route.enabled {
        definition.route.strategy
    } else {
        RouteStrategy::EfficientFirst
    };
    let mut any_models = vec![efficient.clone()];
    if capable.as_str() != efficient.as_str() {
        any_models.push(capable.clone());
    }
    let models = std::sync::Arc::new(RuntimeModels::new(HashMap::from([
        (RoutingCategory::Efficient, vec![efficient.clone()]),
        (RoutingCategory::Capable, vec![capable.clone()]),
        (RoutingCategory::Any, any_models),
    ])));
    // Efficient-first Auto routing. The 0.3 threshold lets one hard tool failure
    // corroborate an escalation instead of requiring a second error.
    let router = std::sync::Arc::new(
        StageRouter::new(StageRouterConfig::new(PickerMode::EfficientFirst, 0.3))
            .map_err(|error| AgentError::Message(error.to_string()))?,
    ) as std::sync::Arc<dyn Algorithm>;

    let instructions = if definition.system_prompt.trim().is_empty() {
        Vec::new()
    } else {
        vec![InstructionBlock {
            role: Role::System,
            content: vec![ContentBlock::Text {
                text: definition.system_prompt.clone(),
            }],
        }]
    };
    let tools = request
        .tools
        .iter()
        .map(|tool| {
            ProviderTool::Function(ToolDefinition {
                name: tool.name().to_owned(),
                description: Some(tool.description().to_owned()),
                parameters: tool.parameters().clone(),
                strict: None,
            })
        })
        .collect::<Vec<_>>();

    let mut selected_models = Vec::new();
    let mut tool_calls = Vec::new();
    let mut rounds = 0_usize;
    let mut total_calls = 0_usize;
    loop {
        let mut llm_request = LlmRequest::default();
        llm_request.model = Some(efficient.to_string());
        llm_request.instructions = instructions.clone();
        llm_request.messages = messages.clone();
        llm_request.tools = tools.clone();
        let provider_request = Request {
            llm_request,
            raw_request: None,
            metadata: Some(Metadata {
                wire_format: Some(WireFormat::OpenAiChat),
                ..Metadata::default()
            }),
        };

        let (response, selected_model) = send_turn(
            route_strategy,
            router.clone(),
            provider_request,
            models.clone(),
            &executor,
            &efficient,
            &capable,
            definition.route.enabled,
        )
        .await?;
        selected_models.push(selected_model);
        let aggregate = response
            .llm_response
            .into_agg()
            .await
            .map_err(|error| AgentError::Message(error.to_string()))?;
        let first = aggregate
            .first_output()
            .ok_or_else(|| AgentError::Message("provider returned no output".into()))?;
        let assistant_content = first.content.clone();
        messages.push(Message {
            role: first.role,
            content: assistant_content.clone(),
        });

        let calls = assistant_content
            .iter()
            .filter_map(|block| match block {
                ContentBlock::ToolCall(call) => Some(call.clone()),
                _ => None,
            })
            .collect::<Vec<_>>();
        if calls.is_empty() {
            let text = assistant_content
                .iter()
                .filter_map(|block| match block {
                    ContentBlock::Text { text } => Some(text.as_str()),
                    _ => None,
                })
                .collect::<String>();
            if text.is_empty() {
                return Err(AgentError::Message(
                    "provider returned an empty final response".into(),
                ));
            }
            return Ok(AgentOutput {
                text,
                selected_models,
                tool_calls,
            });
        }

        rounds += 1;
        if rounds > MAX_TOOL_ROUNDS {
            return Err(AgentError::Message(format!(
                "agent exceeded {MAX_TOOL_ROUNDS} tool-calling rounds"
            )));
        }
        for call in calls {
            total_calls += 1;
            if total_calls > MAX_TOOL_CALLS {
                return Err(AgentError::Message(format!(
                    "agent exceeded {MAX_TOOL_CALLS} total tool calls"
                )));
            }
            let result = execute_tool_call(
                &call,
                &request.tools,
                &request.run_working_dir,
                request.run_id,
                request.node_id,
                request.task_id,
                &request.agent_id,
                request.dispatcher.clone(),
            )
            .await;
            tool_calls.push(ToolCallRecord {
                name: call.name.clone(),
                is_error: result.is_error,
                duration: result.duration,
                diagnostic: if result.is_error {
                    result.content.clone()
                } else {
                    String::new()
                },
            });
            messages.push(Message {
                role: Role::Tool,
                content: vec![ContentBlock::ToolResult(ToolResult {
                    tool_call_id: call.id.clone(),
                    content: vec![ContentBlock::Text {
                        text: result.content,
                    }],
                    is_error: Some(result.is_error),
                })],
            });
        }
    }
}

async fn send_turn(
    strategy: RouteStrategy,
    router: std::sync::Arc<dyn Algorithm>,
    request: Request,
    models: std::sync::Arc<RuntimeModels>,
    executor: &ModelExecutor,
    efficient: &ModelId,
    capable: &ModelId,
    allow_fallbacks: bool,
) -> Result<(Response, String), AgentError> {
    let selected = match strategy {
        RouteStrategy::EfficientFirst => {
            let outcome = route(router, request, models, executor).await?;
            let primary = outcome
                .selected_model_ids
                .first()
                .map(ToString::to_string)
                .unwrap_or_default();
            if let Some(response) = outcome.response {
                return Ok((response, primary));
            }
            if !allow_fallbacks {
                // Un-routed agents must preserve single-attempt error semantics
                // (a 500 or redirect is surfaced, never retried on another model).
                return executor
                    .send(&primary, outcome.request)
                    .await
                    .map(|response| (response, primary));
            }
            // FallThrough returns response=None; with route policy enabled the
            // client tries `selected_model_ids` (primary + fallbacks) in order.
            return send_candidates(executor, outcome.request, outcome.selected_model_ids).await;
        }
        RouteStrategy::EfficientOnly => efficient.clone(),
        RouteStrategy::CapableOnly => capable.clone(),
    };
    let mut request = request;
    request.llm_request.model = Some(selected.to_string());
    let response = executor.send(selected.as_str(), request).await?;
    Ok((response, selected.to_string()))
}

async fn send_candidates(
    executor: &ModelExecutor,
    mut request: Request,
    candidates: Vec<ModelId>,
) -> Result<(Response, String), AgentError> {
    let mut last_error = None;
    for candidate in candidates {
        request.llm_request.model = Some(candidate.to_string());
        match executor.send(candidate.as_str(), request.clone()).await {
            Ok(response) => return Ok((response, candidate.to_string())),
            Err(error) => last_error = Some(error),
        }
    }
    Err(last_error
        .unwrap_or_else(|| AgentError::Message("routing selected no candidate models".into())))
}

async fn route(
    router: std::sync::Arc<dyn Algorithm>,
    request: Request,
    models: std::sync::Arc<RuntimeModels>,
    executor: &ModelExecutor,
) -> Result<RoutingOutcome, AgentError> {
    let stream = router.run_stream(request, models, State::default());
    tokio::pin!(stream);
    loop {
        match stream.next().await {
            Some(Ok(Step::CallModel(call))) => {
                let provider_request = call.request.clone();
                let candidates = if call.models.is_empty() {
                    provider_request
                        .llm_request
                        .model
                        .as_deref()
                        .map(|model| vec![ModelId::from(model.to_owned())])
                        .unwrap_or_default()
                } else if call.recover_errors {
                    call.models.clone()
                } else {
                    call.models.iter().take(1).cloned().collect()
                };
                // Passing Err into respond lets libsy apply its own recovery when
                // all candidates fail (respecting call.recover_errors).
                let result = send_candidates(executor, provider_request, candidates)
                    .await
                    .map(|(response, _)| response)
                    .map_err(|error| {
                        switchyard_libsy::LibsyError::external("forseti provider call", error)
                    });
                call.respond(std::future::ready(result))
                    .await
                    .map_err(|error| AgentError::Message(error.to_string()))?;
            }
            Some(Ok(Step::CallDecision(_))) => {
                return Err(AgentError::Message(
                    "Switchyard Auto selected an unsupported decision call".into(),
                ));
            }
            Some(Ok(Step::Done(outcome))) => return Ok(*outcome),
            Some(Err(error)) => return Err(AgentError::Message(error.to_string())),
            None => {
                return Err(AgentError::Message(
                    "Switchyard routing ended without an outcome".into(),
                ));
            }
        }
    }
}

fn convert_inputs(inputs: &[ReceivedValue]) -> Result<Vec<ContentBlock>, AgentError> {
    inputs
        .iter()
        .map(|input| match input.value.as_ref() {
            crate::model::Value::Text(text) => Ok(ContentBlock::Text {
                text: format!("[{}]\n{text}", input.source_title),
            }),
            crate::model::Value::Boolean(value) => Ok(ContentBlock::Text {
                text: format!("[{}]\n{value}", input.source_title),
            }),
            crate::model::Value::Image(image) => Ok(ContentBlock::Image {
                source: ImageSource::Base64 {
                    media_type: Some(image.mime.clone()),
                    data: STANDARD.encode(image.bytes.as_slice()),
                },
            }),
            crate::model::Value::File(file) => match std::str::from_utf8(&file.bytes) {
                Ok(contents) => Ok(ContentBlock::Text {
                    text: format!("[{}]\n{contents}", input.source_title),
                }),
                Err(_) => Err(AgentError::Message(format!(
                    "non-UTF-8 file {} cannot be sent to an agent; route it to Media Output",
                    file.path.display()
                ))),
            },
        })
        .collect()
}

async fn execute_tool_call(
    call: &ToolCall,
    tools: &[AgentTool],
    _working_dir: &std::path::Path,
    run_id: RunId,
    node_id: Option<NodeId>,
    task_id: Option<TaskId>,
    agent_id: &str,
    dispatcher: Arc<dyn ToolDispatcher>,
) -> tool::CommandResult {
    let Some(matched) = tools.iter().find(|tool| tool.name() == call.name) else {
        return tool::CommandResult {
            content: format!("unknown tool: {}", call.name),
            is_error: true,
            duration: Duration::ZERO,
        };
    };
    dispatcher
        .dispatch(crate::dispatch::ToolInvocation {
            run_id,
            task_id,
            node_id,
            agent_id: agent_id.to_owned(),
            tool: matched.clone(),
            arguments: call.arguments.clone(),
        })
        .await
}

fn resolve_api_key(api_key_env: &str) -> Result<Option<String>, AgentError> {
    if api_key_env.trim().is_empty() {
        return Ok(None);
    }
    match std::env::var(api_key_env.trim()) {
        Ok(value) if !value.is_empty() => Ok(Some(value)),
        _ => Err(AgentError::MissingApiKey {
            name: api_key_env.trim().to_owned(),
        }),
    }
}

/// Executes Switchyard model calls against either the node's default HTTP
/// endpoint or a configured per-tier `ModelTarget` (HTTP or ACP).
struct ModelExecutor {
    default_base_url: String,
    default_api_key_env: String,
    default_client: tokio::sync::OnceCell<ProviderClient>,
    targets: Vec<ModelTarget>,
    run_working_dir: PathBuf,
}

impl ModelExecutor {
    async fn send(&self, model_id: &str, mut request: Request) -> Result<Response, AgentError> {
        let Some(target) = self
            .targets
            .iter()
            .find(|target| target.model_id == model_id)
        else {
            // Resolve the default HTTP API key/client only when an HTTP call is
            // actually made, so pure ACP-target runs never need OPENAI_API_KEY.
            let client = self
                .default_client
                .get_or_try_init(|| async {
                    ProviderClient::new(
                        &self.default_base_url,
                        resolve_api_key(&self.default_api_key_env)?,
                    )
                })
                .await?;
            return client.send(request).await;
        };
        match &target.transport {
            ModelTargetTransport::Http {
                base_url,
                api_key_env,
            } => {
                let client = ProviderClient::new(base_url, resolve_api_key(api_key_env)?)?;
                request.llm_request.model = Some(target.model_id.clone());
                client.send(request).await
            }
            ModelTargetTransport::Acp { config } => {
                let text = crate::acp::run_acp_model_turn(
                    config,
                    &request.llm_request,
                    &self.run_working_dir,
                )
                .await?;
                let mut response = Response {
                    llm_response: LlmResponse::Agg(text_response(
                        Some(target.model_id.clone()),
                        text,
                    )),
                    metadata: request.metadata.clone(),
                    upstream_headers: reqwest::header::HeaderMap::new(),
                };
                response.set_served_model(&ModelId::from(target.model_id.clone()));
                Ok(response)
            }
        }
    }
}

struct ProviderClient {
    http: reqwest::Client,
    endpoint: String,
    api_key: Option<String>,
}

impl ProviderClient {
    fn new(base_url: &str, api_key: Option<String>) -> Result<Self, AgentError> {
        let base_url = base_url.trim().trim_end_matches('/');
        if base_url.is_empty() {
            return Err(AgentError::Message("agent base URL is required".into()));
        }
        let parsed = reqwest::Url::parse(base_url).map_err(|_| {
            AgentError::Message("agent base URL must be an absolute HTTP(S) URL with a host".into())
        })?;
        if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
            return Err(AgentError::Message(
                "agent base URL must be an absolute HTTP(S) URL with a host".into(),
            ));
        }
        Ok(Self {
            http: reqwest::Client::builder()
                .timeout(REQUEST_TIMEOUT)
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .map_err(|error| AgentError::Message(error.to_string()))?,
            endpoint: format!("{base_url}/chat/completions"),
            api_key,
        })
    }

    async fn send(&self, request: Request) -> Result<Response, AgentError> {
        let body = encode_request(&request.llm_request, WireFormat::OpenAiChat)
            .map_err(|error| AgentError::Message(error.to_string()))?;
        let mut builder = self
            .http
            .post(&self.endpoint)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .header(reqwest::header::ACCEPT, "application/json");
        if let Some(api_key) = &self.api_key {
            builder = builder.bearer_auth(api_key);
        }
        let response = builder.body(serde_json::to_vec(&body)?).send().await?;
        let status = response.status();
        let headers = response.headers().clone();
        let key = self.api_key.as_deref().unwrap_or("");
        if !status.is_success() {
            let bytes =
                crate::stage::read_response_capped(response, crate::stage::MAX_HTTP_BODY_BYTES)
                    .await
                    .map_err(|error| {
                        AgentError::Message(crate::stage::redact_secrets(&error, &[key]))
                    })?;
            let mut excerpt =
                crate::stage::redact_secrets(&String::from_utf8_lossy(&bytes), &[key]);
            if excerpt.len() > 4096 {
                let mut end = 4096;
                while !excerpt.is_char_boundary(end) {
                    end -= 1;
                }
                excerpt.truncate(end);
            }
            return Err(AgentError::Provider {
                status: status.as_u16(),
                body: excerpt,
            });
        }
        let bytes = crate::stage::read_response_capped(response, crate::stage::MAX_HTTP_BODY_BYTES)
            .await
            .map_err(|error| AgentError::Message(crate::stage::redact_secrets(&error, &[key])))?;
        let value = serde_json::from_slice::<Value>(&bytes)?;
        let aggregate = decode_aggregated_response(&value, WireFormat::OpenAiChat)
            .map_err(|error| AgentError::Message(error.to_string()))?;
        Ok(Response {
            llm_response: LlmResponse::Agg(aggregate),
            metadata: request.metadata.clone(),
            upstream_headers: headers,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(role: AgentRole, text: impl Into<String>) -> AgentMessage {
        AgentMessage {
            role,
            text: text.into(),
        }
    }

    fn role_of(message: &Message) -> Role {
        message.role
    }

    fn text_of(message: &Message) -> &str {
        match &message.content[0] {
            ContentBlock::Text { text } => text.as_str(),
            _ => panic!("expected text block"),
        }
    }

    #[test]
    fn bounded_history_messages_preserves_pair_order_and_drops_unmatched() {
        let history = vec![
            msg(AgentRole::User, "u1"),
            msg(AgentRole::Assistant, "a1"),
            msg(AgentRole::Assistant, "orphan-assistant"),
            msg(AgentRole::User, "orphan-user"),
            msg(AgentRole::User, "u2"),
            msg(AgentRole::Assistant, "a2"),
            msg(AgentRole::User, "u3"),
            msg(AgentRole::Assistant, "a3"),
            msg(AgentRole::User, "trailing-unmatched-user"),
        ];
        let out = bounded_history_messages(&history);
        let roles: Vec<Role> = out.iter().map(role_of).collect();
        assert_eq!(
            roles,
            vec![
                Role::User,
                Role::Assistant,
                Role::User,
                Role::Assistant,
                Role::User,
                Role::Assistant
            ]
        );
        let texts: Vec<&str> = out.iter().map(text_of).collect();
        assert_eq!(texts, vec!["u1", "a1", "u2", "a2", "u3", "a3"]);
    }

    #[test]
    fn bounded_history_messages_enforces_pair_budget_without_splitting_turns() {
        let history = vec![
            msg(AgentRole::User, format!("u-old-{}", "x".repeat(40_000))),
            msg(
                AgentRole::Assistant,
                format!("a-old-{}", "y".repeat(40_000)),
            ),
            msg(AgentRole::User, "u-recent"),
            msg(AgentRole::Assistant, "a-recent"),
        ];
        let out = bounded_history_messages(&history);
        assert_eq!(out.len(), 2);
        assert_eq!(role_of(&out[0]), Role::User);
        assert_eq!(role_of(&out[1]), Role::Assistant);
        assert_eq!(text_of(&out[0]), "u-recent");
        assert_eq!(text_of(&out[1]), "a-recent");
    }
}
