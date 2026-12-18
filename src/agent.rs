use std::{
    collections::HashMap,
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
    ToolCall, ToolDefinition, ToolResult, WireFormat,
};
use switchyard_translation::{decode_aggregated_response, encode_request};

use crate::{
    dispatch::ToolDispatcher,
    model::{AgentDefinition, AgentTool, NodeId, NodeKind, RunId, TaskId, Workflow},
    run::ReceivedValue,
    tool,
};

const MAX_TOOL_ROUNDS: usize = 8;
const MAX_TOOL_CALLS: usize = 32;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);

/// Largest skill file that can be inlined into an agent system prompt.
pub const MAX_SKILL_BYTES: usize = 262_144;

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
        for path in &definition.skills {
            let resolved = skill_file(path, run_working_dir);
            let contents = std::fs::read(&resolved)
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
            sections.push(format!("## Skill: {}\n\n{}", path.display(), text));
        }
        definition.system_prompt = sections.join("\n\n");
    }
    Ok(())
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
            .field("definition", &self.definition)
            .field("run_working_dir", &self.run_working_dir)
            .field("inputs", &self.inputs)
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

pub async fn execute(request: AgentRequest) -> Result<AgentOutput, AgentError> {
    let definition = request.definition;
    if definition.base_url.trim().is_empty() {
        return Err(AgentError::Message("agent base URL is required".into()));
    }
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

    let api_key = if definition.api_key_env.trim().is_empty() {
        None
    } else {
        match std::env::var(definition.api_key_env.trim()) {
            Ok(value) if !value.is_empty() => Some(value),
            _ => {
                return Err(AgentError::MissingApiKey {
                    name: definition.api_key_env.trim().to_owned(),
                });
            }
        }
    };
    let client = ProviderClient::new(&definition.base_url, api_key)?;
    let efficient = ModelId::from(definition.efficient_model.clone());
    let capable = ModelId::from(definition.capable_model.clone());
    let models = std::sync::Arc::new(RuntimeModels::new(HashMap::from([
        (RoutingCategory::Efficient, vec![efficient.clone()]),
        (RoutingCategory::Capable, vec![capable.clone()]),
        (
            RoutingCategory::Any,
            vec![efficient.clone(), capable.clone()],
        ),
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

    let mut messages = vec![Message {
        role: Role::User,
        content,
    }];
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

        let outcome = route(router.clone(), provider_request, models.clone(), &client).await?;
        selected_models.push(
            outcome
                .selected_model_id()
                .map_err(|error| AgentError::Message(error.to_string()))?
                .to_string(),
        );
        let response = match outcome.response {
            Some(response) => response,
            None => client.send(outcome.request).await?,
        };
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

async fn route(
    router: std::sync::Arc<dyn Algorithm>,
    request: Request,
    models: std::sync::Arc<RuntimeModels>,
    client: &ProviderClient,
) -> Result<RoutingOutcome, AgentError> {
    let stream = router.run_stream(request, models, State::default());
    tokio::pin!(stream);
    loop {
        match stream.next().await {
            Some(Ok(Step::CallModel(call))) => {
                let provider_request = call.request.clone();
                let target = call.models.first().cloned();
                let result = client.send(provider_request).await;
                let result = result.map_err(|error| {
                    switchyard_libsy::LibsyError::external("forseti provider call", error)
                });
                call.respond(std::future::ready(result))
                    .await
                    .map_err(|error| AgentError::Message(error.to_string()))?;
                let _ = target;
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
        Ok(Self {
            http: reqwest::Client::builder()
                .timeout(REQUEST_TIMEOUT)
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
        let mut response = builder.body(serde_json::to_vec(&body)?).send().await?;
        let status = response.status();
        let headers = response.headers().clone();
        if !status.is_success() {
            let mut body = Vec::new();
            while let Some(chunk) = response.chunk().await? {
                let remaining = 4096_usize.saturating_sub(body.len());
                body.extend_from_slice(&chunk[..chunk.len().min(remaining)]);
                if body.len() >= 4096 {
                    break;
                }
            }
            let excerpt = String::from_utf8_lossy(&body).into_owned();
            return Err(AgentError::Provider {
                status: status.as_u16(),
                body: excerpt,
            });
        }
        let bytes = response.bytes().await?;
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
