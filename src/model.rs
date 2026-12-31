use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::Arc,
};

use serde::{Deserialize, Serialize};

pub const WORKFLOW_FORMAT_VERSION: u32 = 5;

/// Node footprint on the canvas, shared by the renderer and by geometric section
/// membership so both agree on where a block sits.
pub const NODE_WIDTH: f32 = 224.0;
pub const NODE_HEIGHT: f32 = 128.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct RunId(pub uuid::Uuid);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct TaskId(pub uuid::Uuid);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct GroupId(pub uuid::Uuid);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct NodeId(pub u64);

/// A UI-local workflow tab. It is deliberately absent from serialized workflows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TabId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PortId {
    In,
    Out,
    Tools,
    True,
    False,
    Decision,
    Approved,
    Rejected,
    Response,
    File,
    Image,
    Data,
    Branch(u8),
}

impl PortId {
    pub fn is_output(self) -> bool {
        !matches!(self, Self::In | Self::Tools)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Viewport {
    pub x: f32,
    pub y: f32,
    pub zoom: f32,
}

impl Default for Viewport {
    fn default() -> Self {
        Self {
            x: 0.0,
            y: 0.0,
            zoom: 1.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DataType {
    Any,
    Text,
    Image,
    File,
    Boolean,
    Tool,
}

impl DataType {
    pub fn label(self) -> &'static str {
        match self {
            Self::Any => "Any",
            Self::Text => "Text",
            Self::Image => "Image",
            Self::File => "File",
            Self::Boolean => "Boolean",
            Self::Tool => "Tool",
        }
    }

    pub fn is_compatible(self, target: Self) -> bool {
        if self == Self::Tool || target == Self::Tool {
            return self == Self::Tool && target == Self::Tool;
        }
        self == target || self == Self::Any || target == Self::Any
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BinaryValue {
    pub path: PathBuf,
    pub bytes: Arc<Vec<u8>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImageValue {
    pub path: PathBuf,
    pub bytes: Arc<Vec<u8>>,
    pub mime: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Value {
    Text(String),
    Image(ImageValue),
    File(BinaryValue),
    Boolean(bool),
}

impl Value {
    pub fn data_type(&self) -> DataType {
        match self {
            Self::Text(_) => DataType::Text,
            Self::Image(_) => DataType::Image,
            Self::File(_) => DataType::File,
            Self::Boolean(_) => DataType::Boolean,
        }
    }

    pub fn is_textual(&self) -> bool {
        matches!(self, Self::Text(_) | Self::Boolean(_))
    }

    pub fn text_preview(&self) -> String {
        match self {
            Self::Text(value) => value.clone(),
            Self::Boolean(value) => value.to_string(),
            Self::Image(value) => value
                .path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| "image".to_owned()),
            Self::File(value) => value
                .path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| "file".to_owned()),
        }
    }

    pub fn bytes(&self) -> &[u8] {
        match self {
            Self::Text(value) => value.as_bytes(),
            Self::Boolean(value) => {
                if *value {
                    b"true"
                } else {
                    b"false"
                }
            }
            Self::Image(value) => &value.bytes,
            Self::File(value) => &value.bytes,
        }
    }

    pub fn default_file_name(&self) -> String {
        let path = match self {
            Self::Image(value) => Some(value.path.as_path()),
            Self::File(value) => Some(value.path.as_path()),
            Self::Text(_) | Self::Boolean(_) => None,
        };
        path.and_then(|path| path.file_name())
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| match self {
                Self::Text(_) | Self::Boolean(_) => "text.txt".to_owned(),
                Self::Image(_) => "image.bin".to_owned(),
                Self::File(_) => "media.bin".to_owned(),
            })
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentMode {
    #[default]
    Embedded,
    External,
    Orchestrator,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GroupFlow {
    #[default]
    Sequential,
    Parallel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "type", content = "unix_ms")]
pub enum StartPolicy {
    Immediate,
    Manual,
    ScheduledAt(i64),
}

impl Default for StartPolicy {
    fn default() -> Self {
        Self::Immediate
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewMode {
    #[default]
    Off,
    Required,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewerKind {
    Agent,
    #[default]
    Human,
    AgentThenHuman,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewRequirements {
    pub plan: ReviewMode,
    pub diff: ReviewMode,
    #[serde(default)]
    pub reviewer: ReviewerKind,
    #[serde(default)]
    pub reviewer_agent_id: Option<String>,
}

impl ReviewRequirements {
    pub fn validate(&self) -> Result<(), String> {
        if self.plan == ReviewMode::Off && self.diff == ReviewMode::Off {
            return Ok(());
        }
        match self.reviewer {
            ReviewerKind::Human => Ok(()),
            ReviewerKind::Agent | ReviewerKind::AgentThenHuman
                if self.reviewer_agent_id.as_deref().is_none_or(|id| id.trim().is_empty()) =>
            {
                Err("agent review requires a nonblank reviewer agent id".into())
            }
            ReviewerKind::Agent | ReviewerKind::AgentThenHuman => Ok(()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "type", content = "value")]
pub enum ContractSection {
    Static(String),
    Skill(PathBuf),
    Input,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct ContractDefinition {
    pub sections: Vec<ContractSection>,
    pub reviews: ReviewRequirements,
}

impl Default for ContractDefinition {
    fn default() -> Self {
        Self {
            sections: vec![ContractSection::Static(String::new())],
            reviews: ReviewRequirements::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentMember {
    pub agent_id: String,
    pub instructions: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentGroupDefinition {
    pub members: Vec<AgentMember>,
    pub flow: GroupFlow,
    pub start: StartPolicy,
    pub reviews: ReviewRequirements,
}

impl Default for AgentGroupDefinition {
    fn default() -> Self {
        Self {
            members: Vec::new(),
            flow: GroupFlow::Sequential,
            start: StartPolicy::Immediate,
            reviews: ReviewRequirements::default(),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RouteStrategy {
    #[default]
    EfficientFirst,
    EfficientOnly,
    CapableOnly,
}

/// Which Switchyard tier an extra model target overrides.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelTargetTier {
    Efficient,
    Capable,
}

impl ModelTargetTier {
    pub fn key(&self) -> &'static str {
        match self {
            Self::Efficient => "efficient",
            Self::Capable => "capable",
        }
    }
}

/// Transport for an extra Switchyard route target. ACP targets are text-only
/// model candidates: the subprocess runs its own tool loop and returns text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "type")]
pub enum ModelTargetTransport {
    Http {
        base_url: String,
        #[serde(default)]
        api_key_env: String,
    },
    Acp {
        config: AcpConfig,
    },
}

/// Overrides the Efficient or Capable candidate model served by an HTTP-routed
/// embedded agent. Only used when the node itself uses HTTP transport; node-level
/// `acp` transport remains mutually exclusive with route policy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelTarget {
    pub model_id: String,
    pub tier: ModelTargetTier,
    pub transport: ModelTargetTransport,
}

impl ModelTarget {
    /// Mistral Vibe as a Capable-tier ACP target (`vibe-acp`).
    pub fn vibe() -> Self {
        Self {
            model_id: "vibe".to_owned(),
            tier: ModelTargetTier::Capable,
            transport: ModelTargetTransport::Acp {
                config: AcpConfig::vibe(),
            },
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.model_id.trim().is_empty() {
            return Err("route target model id must not be empty".to_owned());
        }
        match &self.transport {
            ModelTargetTransport::Http {
                base_url,
                api_key_env: _,
            } => {
                let parsed = reqwest::Url::parse(base_url.trim()).map_err(|_| {
                    "route target base URL must be an absolute HTTP(S) URL with a host".to_owned()
                })?;
                if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
                    return Err(
                        "route target base URL must be an absolute HTTP(S) URL with a host"
                            .to_owned(),
                    );
                }
                Ok(())
            }
            ModelTargetTransport::Acp { config } => config.validate(),
        }
    }
}

/// Per-workflow attention notifications. Credentials are resolved only from the
/// named environment variable; the URL is the only secret-looking value stored.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationSettings {
    #[serde(default)]
    pub system: bool,
    #[serde(default)]
    pub webhook_url: Option<String>,
    #[serde(default)]
    pub webhook_token_env: Option<String>,
}

/// A persisted, serializable agent turn. This is intentionally separate from the
/// richer graph `Value` and from the workflow conversation record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentMessage {
    pub role: AgentRole,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentRole {
    User,
    Assistant,
}

/// A workflow-persisted embedded-agent dock session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct AgentSessionId(pub uuid::Uuid);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DockView {
    Chat,
    Terminal,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DockSessionConfig {
    pub id: AgentSessionId,
    pub name: String,
    pub agent_node: NodeId,
    pub view: DockView,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentRoute {
    pub enabled: bool,
    pub strategy: RouteStrategy,
}

pub const DEFAULT_ACP_TIMEOUT_SECS: u64 = 600;

/// A stdio MCP server exposed to an ACP agent for one session.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcpMcpServerConfig {
    pub name: String,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: std::collections::BTreeMap<String, String>,
}

/// Agent Client Protocol (ACP) stdio transport for an embedded agent node.
/// When set on an embedded `AgentDefinition`, `agent::execute` runs the turn
/// against an ACP subprocess instead of an OpenAI-compatible HTTP endpoint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcpConfig {
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: std::collections::BTreeMap<String, String>,
    /// Auto-approve `allow` permission requests; otherwise reject/cancel them.
    #[serde(default)]
    pub auto_approve: bool,
    #[serde(default = "default_acp_timeout_secs")]
    pub timeout_secs: u64,
    #[serde(default)]
    pub mcp_servers: Vec<AcpMcpServerConfig>,
}

fn default_acp_timeout_secs() -> u64 {
    DEFAULT_ACP_TIMEOUT_SECS
}

impl Default for AcpConfig {
    fn default() -> Self {
        Self {
            command: String::new(),
            args: Vec::new(),
            env: std::collections::BTreeMap::new(),
            auto_approve: false,
            timeout_secs: DEFAULT_ACP_TIMEOUT_SECS,
            mcp_servers: Vec::new(),
        }
    }
}

impl AcpConfig {
    /// Launch a Vali bot as an ACP agent subprocess (`vali acp --bot <target>`).
    pub fn vali_bot(target: impl Into<String>) -> Self {
        Self {
            command: "vali".to_owned(),
            args: vec!["acp".to_owned(), "--bot".to_owned(), target.into()],
            ..Self::default()
        }
    }

    /// Launch Mistral Vibe's ACP adapter (`vibe-acp`).
    pub fn vibe() -> Self {
        Self {
            command: "vibe-acp".to_owned(),
            ..Self::default()
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.command.trim().is_empty() {
            return Err("ACP command must not be empty".to_owned());
        }
        if self.timeout_secs == 0 {
            return Err("ACP timeout must be greater than zero".to_owned());
        }
        for server in &self.mcp_servers {
            if server.name.trim().is_empty() || server.command.trim().is_empty() {
                return Err("ACP MCP server name and command must not be empty".to_owned());
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct AgentDefinition {
    pub base_url: String,
    pub api_key_env: String,
    pub efficient_model: String,
    pub capable_model: String,
    pub system_prompt: String,
    #[serde(default = "default_agent_id")]
    pub agent_id: String,
    #[serde(default)]
    pub mode: AgentMode,
    #[serde(default)]
    pub start: StartPolicy,
    #[serde(default)]
    pub reviews: ReviewRequirements,
    #[serde(default)]
    pub skills: Vec<PathBuf>,
    #[serde(default)]
    pub route: AgentRoute,
    #[serde(default)]
    pub acp: Option<AcpConfig>,
    /// Optional per-tier candidate overrides for Switchyard routing (HTTP node
    /// transport only). At most one target per tier; that target takes slot 0 of
    /// its Switchyard `RoutingCategory`.
    #[serde(default)]
    pub model_targets: Vec<ModelTarget>,
}

impl AgentDefinition {
    pub fn model_target(&self, tier: ModelTargetTier) -> Option<&ModelTarget> {
        self.model_targets.iter().find(|target| target.tier == tier)
    }
}

fn default_agent_id() -> String {
    "default".to_owned()
}

impl Default for AgentDefinition {
    fn default() -> Self {
        Self {
            base_url: "https://api.openai.com/v1".to_owned(),
            api_key_env: "OPENAI_API_KEY".to_owned(),
            efficient_model: "gpt-4.1-mini".to_owned(),
            capable_model: "gpt-4.1".to_owned(),
            system_prompt: String::new(),
            agent_id: default_agent_id(),
            mode: AgentMode::Embedded,
            start: StartPolicy::Immediate,
            reviews: ReviewRequirements::default(),
            skills: Vec::new(),
            route: AgentRoute::default(),
            acp: None,
            model_targets: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DefaultEffect {
    Allow,
    #[default]
    Deny,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleEffect {
    Allow,
    RequireApproval,
    Deny,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PolicyRule {
    pub id: String,
    #[serde(default)]
    pub agent_ids: Vec<String>,
    #[serde(default)]
    pub tool_names: Vec<String>,
    #[serde(default = "default_object_schema")]
    pub argument_schema: serde_json::Value,
    pub effect: RuleEffect,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkflowPolicy {
    #[serde(default)]
    pub default_effect: DefaultEffect,
    #[serde(default)]
    pub max_calls_per_run: Option<u32>,
    #[serde(default = "default_max_tasks")]
    pub max_tasks_per_run: u32,
    #[serde(default = "default_max_depth")]
    pub max_delegation_depth: u32,
    #[serde(default)]
    pub rules: Vec<PolicyRule>,
}

fn default_object_schema() -> serde_json::Value {
    serde_json::json!({"type": "object"})
}
fn default_max_tasks() -> u32 {
    64
}
fn default_max_depth() -> u32 {
    4
}

impl Default for WorkflowPolicy {
    fn default() -> Self {
        Self {
            default_effect: DefaultEffect::Deny,
            max_calls_per_run: None,
            max_tasks_per_run: default_max_tasks(),
            max_delegation_depth: default_max_depth(),
            rules: Vec::new(),
        }
    }
}

impl WorkflowPolicy {
    pub fn legacy_allow() -> Self {
        Self {
            default_effect: DefaultEffect::Allow,
            ..Self::default()
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct CommandTool {
    pub name: String,
    pub description: String,
    pub parameters: serde_json::Value,
    pub program: String,
    pub args: Vec<String>,
    pub working_dir: Option<PathBuf>,
    pub timeout_secs: u64,
}

impl Default for CommandTool {
    fn default() -> Self {
        Self {
            name: "command_tool".to_owned(),
            description: String::new(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
            program: String::new(),
            args: Vec::new(),
            working_dir: None,
            timeout_secs: 30,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct WorkflowToolDefinition {
    pub name: String,
    pub description: String,
    pub path: PathBuf,
}

impl Default for WorkflowToolDefinition {
    fn default() -> Self {
        Self {
            name: "workflow".to_owned(),
            description: String::new(),
            path: PathBuf::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum AgentTool {
    Command(CommandTool),
    Workflow(WorkflowToolDefinition),
}

impl From<CommandTool> for AgentTool {
    fn from(tool: CommandTool) -> Self {
        Self::Command(tool)
    }
}

static WORKFLOW_TOOL_PARAMETERS: std::sync::LazyLock<serde_json::Value> = std::sync::LazyLock::new(
    || {
        serde_json::json!({
            "type": "object",
            "properties": {
                "input": { "type": "string", "maxLength": 1048576 },
                "file": { "type": "string", "description": "absolute path to a file handed to the workflow's file input" },
                "image": { "type": "string", "description": "absolute path to an image handed to the workflow's image input" },
                "data": { "description": "structured JSON handed to the workflow's JSON input" }
            },
            "required": [],
            "additionalProperties": false
        })
    },
);

impl AgentTool {
    pub fn name(&self) -> &str {
        match self {
            Self::Command(tool) => &tool.name,
            Self::Workflow(tool) => &tool.name,
        }
    }

    pub fn description(&self) -> &str {
        match self {
            Self::Command(tool) => &tool.description,
            Self::Workflow(tool) => &tool.description,
        }
    }

    pub fn parameters(&self) -> &serde_json::Value {
        match self {
            Self::Command(tool) => &tool.parameters,
            Self::Workflow(_) => &WORKFLOW_TOOL_PARAMETERS,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogicOperation {
    #[default]
    And,
    Or,
    Xor,
    Not,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Predicate {
    Contains(String),
    Equals(String),
    Matches(String),
    IsEmpty,
    IsTrue,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct CodeStageDefinition {
    pub program: String,
    pub args: Vec<String>,
    pub working_dir: Option<PathBuf>,
    pub timeout_secs: u64,
}

impl Default for CodeStageDefinition {
    fn default() -> Self {
        Self {
            program: String::new(),
            args: Vec::new(),
            working_dir: None,
            timeout_secs: 30,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct ContainerDefinition {
    pub image: String,
    pub command: String,
    pub args: Vec<String>,
    pub workspace: PathBuf,
    pub timeout_secs: u64,
}

impl Default for ContainerDefinition {
    fn default() -> Self {
        Self {
            image: String::new(),
            command: String::new(),
            args: Vec::new(),
            workspace: PathBuf::new(),
            timeout_secs: 30,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FilePredicate {
    #[default]
    Exists,
    NotExists,
    Contains(String),
    Matches(String),
    IsEmpty,
}

pub const DEFAULT_STAGE_MAX_BYTES: u64 = 1_048_576;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct HttpHeader {
    pub name: String,
    pub value: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HttpMethod {
    #[default]
    Get,
    Post,
    Put,
    Patch,
    Delete,
}

impl HttpMethod {
    pub fn label(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
            Self::Put => "PUT",
            Self::Patch => "PATCH",
            Self::Delete => "DELETE",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct HttpRequestDefinition {
    pub url: String,
    pub method: HttpMethod,
    pub headers: Vec<HttpHeader>,
    pub body: String,
    pub timeout_secs: u64,
}

impl Default for HttpRequestDefinition {
    fn default() -> Self {
        Self {
            url: String::new(),
            method: HttpMethod::Get,
            headers: Vec::new(),
            body: String::new(),
            timeout_secs: 30,
        }
    }
}

/// Largest number of branches one Decision block can expose.
pub const MAX_DECISION_OPTIONS: usize = 6;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionMode {
    #[default]
    Rules,
    Model,
    Logic,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionProvider {
    #[default]
    SystemOne,
    Chat,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct DecisionOption {
    pub id: String,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct DecisionRule {
    pub predicate: Predicate,
    pub option: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct DecisionModel {
    pub provider: DecisionProvider,
    /// Full URL the block POSTs to, used verbatim — no path is appended, so a
    /// local System One or chat model can live on any path.
    pub endpoint: String,
    /// Environment variable holding the bearer key; empty sends no auth header.
    pub api_key_env: String,
    pub model: String,
    pub instructions: String,
    pub timeout_secs: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct DecisionDefinition {
    pub mode: DecisionMode,
    #[serde(default)]
    pub logic_operation: LogicOperation,
    pub options: Vec<DecisionOption>,
    pub rules: Vec<DecisionRule>,
    /// Option id used when no rule matches (Rules mode).
    pub fallback: String,
    pub model: DecisionModel,
}

impl Default for DecisionDefinition {
    fn default() -> Self {
        Self {
            mode: DecisionMode::Rules,
            logic_operation: LogicOperation::And,
            options: vec![
                DecisionOption {
                    id: "approve".to_owned(),
                    description: String::new(),
                },
                DecisionOption {
                    id: "revise".to_owned(),
                    description: String::new(),
                },
            ],
            rules: Vec::new(),
            fallback: "approve".to_owned(),
            model: DecisionModel {
                provider: DecisionProvider::SystemOne,
                endpoint: String::new(),
                api_key_env: String::new(),
                model: String::new(),
                instructions: String::new(),
                timeout_secs: 30,
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct HumanGateParameter {
    pub name: String,
    pub prompt: String,
    pub required: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GithubPrAction {
    #[default]
    Create,
    Comment,
    View,
}

impl GithubPrAction {
    pub fn label(self) -> &'static str {
        match self {
            Self::Create => "Create",
            Self::Comment => "Comment",
            Self::View => "View",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct GithubPrDefinition {
    pub action: GithubPrAction,
    pub gh_path: String,
    #[serde(default = "default_github_git_path")]
    pub git_path: String,
    pub repo: String,
    pub reference: String,
    pub title: String,
    pub base: String,
    pub head: String,
    pub draft: bool,
    pub body: String,
    pub working_dir: Option<PathBuf>,
    pub timeout_secs: u64,
}

fn default_github_git_path() -> String {
    "git".to_owned()
}

impl Default for GithubPrDefinition {
    fn default() -> Self {
        Self {
            action: GithubPrAction::Create,
            gh_path: "gh".to_owned(),
            git_path: default_github_git_path(),
            repo: String::new(),
            reference: String::new(),
            title: String::new(),
            base: String::new(),
            head: String::new(),
            draft: false,
            body: String::new(),
            working_dir: None,
            timeout_secs: 30,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GitAction {
    #[default]
    Commit,
    Push,
}

impl GitAction {
    pub fn label(self) -> &'static str {
        match self {
            Self::Commit => "Commit",
            Self::Push => "Push",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct GitDefinition {
    pub action: GitAction,
    pub git_path: String,
    pub message: String,
    pub remote: String,
    pub branch: String,
    pub working_dir: Option<PathBuf>,
    pub timeout_secs: u64,
}

impl Default for GitDefinition {
    fn default() -> Self {
        Self {
            action: GitAction::Commit,
            git_path: "git".to_owned(),
            message: String::new(),
            remote: "origin".to_owned(),
            branch: String::new(),
            working_dir: None,
            timeout_secs: 30,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JiraAction {
    #[default]
    Create,
    Get,
    Comment,
}

impl JiraAction {
    pub fn label(self) -> &'static str {
        match self {
            Self::Create => "Create",
            Self::Get => "Get",
            Self::Comment => "Comment",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct JiraIssueDefinition {
    pub action: JiraAction,
    pub base_url: String,
    pub email: String,
    pub token_env: String,
    pub project: String,
    pub issue_key: String,
    pub issue_type: String,
    pub summary: String,
    pub description: String,
    pub timeout_secs: u64,
}

impl Default for JiraIssueDefinition {
    fn default() -> Self {
        Self {
            action: JiraAction::Create,
            base_url: String::new(),
            email: String::new(),
            token_env: "JIRA_API_TOKEN".to_owned(),
            project: String::new(),
            issue_key: String::new(),
            issue_type: "Task".to_owned(),
            summary: String::new(),
            description: String::new(),
            timeout_secs: 30,
        }
    }
}

/// Who starts a workflow: an external chat agent through its Workflow Tool, or
/// the human typing in the Forseti conversation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StartSource {
    #[default]
    ExternalAgent,
    Chat,
}

/// The value type a Start input carries. One input per kind; structured JSON
/// travels as text so the existing JSON, Code and agent blocks work unchanged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StartInputKind {
    Text,
    File,
    Image,
    Json,
}

impl StartInputKind {
    pub const ALL: [Self; 4] = [Self::Text, Self::File, Self::Image, Self::Json];

    pub fn label(self) -> &'static str {
        match self {
            Self::Text => "Text",
            Self::File => "File",
            Self::Image => "Image",
            Self::Json => "JSON",
        }
    }

    pub fn default_name(self) -> &'static str {
        match self {
            Self::Text => "input",
            Self::File => "file",
            Self::Image => "image",
            Self::Json => "data",
        }
    }

    pub fn port(self) -> PortId {
        match self {
            Self::Text => PortId::Out,
            Self::File => PortId::File,
            Self::Image => PortId::Image,
            Self::Json => PortId::Data,
        }
    }

    /// A `File` input hands the next block the absolute path as text, so its
    /// port is typed `Text`; an `Image` input carries the decoded image.
    pub fn data_type(self) -> DataType {
        match self {
            Self::Text | Self::Json | Self::File => DataType::Text,
            Self::Image => DataType::Image,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartInput {
    pub kind: StartInputKind,
    pub name: String,
    pub required: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartDefinition {
    #[serde(default)]
    pub source: StartSource,
    #[serde(default)]
    pub inputs: Vec<StartInput>,
}

impl Default for StartDefinition {
    fn default() -> Self {
        Self {
            source: StartSource::ExternalAgent,
            inputs: vec![StartInput {
                kind: StartInputKind::Text,
                name: StartInputKind::Text.default_name().to_owned(),
                required: true,
            }],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct WebhookTriggerDefinition {
    pub path: String,
    pub token_env: String,
}

impl Default for WebhookTriggerDefinition {
    fn default() -> Self {
        Self {
            path: "/webhook".to_owned(),
            token_env: "FORSETI_WEBHOOK_TOKEN".to_owned(),
        }
    }
}

/// The values handed to a run's Start part: tool arguments from an external
/// agent, or a chat message with its attachments. File and image inputs cross the
/// boundary as paths; the runner reads their bytes.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct StartValues {
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub file: Option<PathBuf>,
    #[serde(default)]
    pub image: Option<PathBuf>,
    #[serde(default)]
    pub json: Option<serde_json::Value>,
}

impl StartValues {
    pub fn is_empty(&self) -> bool {
        self.text.is_none() && self.file.is_none() && self.image.is_none() && self.json.is_none()
    }
}

/// Largest file or image a Start input reads into a run.
pub const MAX_START_INPUT_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EndTarget {
    #[default]
    ExternalAgent,
    Chat,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EndDefinition {
    #[serde(default)]
    pub target: EndTarget,
}

/// A named region of the canvas. Membership is geometric: a block belongs to the
/// section whose rectangle contains the block's centre.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct SectionId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Section {
    pub id: SectionId,
    pub name: String,
    pub rect: Rect,
}

/// Derived state of a section, for the canvas frame, outline and Activity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SectionStatus {
    #[default]
    Pending,
    Running,
    Complete,
    Failed,
    Skipped,
}

/// Scheduling unit for [`Workflow::section_aware_order`]: a named section or a
/// single block that sits outside every section.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum OrderUnit {
    Node(u64),
    Section(u64),
}

fn contains_point(rect: Rect, point: Point) -> bool {
    point.x >= rect.x
        && point.x <= rect.x + rect.width
        && point.y >= rect.y
        && point.y <= rect.y + rect.height
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind", content = "settings")]
pub enum NodeKind {
    Chat {
        text: String,
    },
    Image {
        path: PathBuf,
    },
    Scope {
        root: PathBuf,
        max_file_bytes: u64,
        max_total_bytes: u64,
    },
    Media {
        path: PathBuf,
    },
    Agent(AgentDefinition),
    AgentGroup(AgentGroupDefinition),
    Tool(CommandTool),
    Start(StartDefinition),
    WebhookTrigger(WebhookTriggerDefinition),
    End(EndDefinition),
    WorkflowTool(WorkflowToolDefinition),
    Logic {
        operation: LogicOperation,
    },
    Conditional {
        predicate: Predicate,
    },
    HumanGate {
        instructions: String,
        #[serde(default)]
        parameters: Vec<HumanGateParameter>,
    },
    Decision(DecisionDefinition),
    CodeStage(CodeStageDefinition),
    Container(ContainerDefinition),
    FileRead {
        path: PathBuf,
        max_bytes: u64,
    },
    FileCheck {
        path: PathBuf,
        max_bytes: u64,
        predicate: FilePredicate,
    },
    HttpRequest(HttpRequestDefinition),
    RestOutput(HttpRequestDefinition),
    JsonExtract {
        pointer: String,
    },
    FileWrite {
        path: PathBuf,
    },
    Env {
        name: String,
    },
    GithubPr(GithubPrDefinition),
    JiraIssue(JiraIssueDefinition),
    TextOutput,
    CodeOutput {
        language: String,
    },
    ImageOutput,
    MediaOutput,
    Contract(ContractDefinition),
    Git(GitDefinition),
}

impl NodeKind {
    pub fn default_for_kind(kind: &str) -> Self {
        match kind {
            "agent" => Self::Agent(AgentDefinition::default()),
            "agent-group" => Self::AgentGroup(AgentGroupDefinition::default()),
            "tool" => Self::Tool(CommandTool::default()),
            "start" => Self::Start(StartDefinition::default()),
            "webhook-trigger" => Self::WebhookTrigger(WebhookTriggerDefinition::default()),
            "end" => Self::End(EndDefinition::default()),
            "workflow-tool" => Self::WorkflowTool(WorkflowToolDefinition::default()),
            "logic-and" => Self::Logic {
                operation: LogicOperation::And,
            },
            "logic-or" => Self::Logic {
                operation: LogicOperation::Or,
            },
            "logic-xor" => Self::Logic {
                operation: LogicOperation::Xor,
            },
            "logic-not" => Self::Logic {
                operation: LogicOperation::Not,
            },
            "conditional-contains" => Self::Conditional {
                predicate: Predicate::Contains(String::new()),
            },
            "conditional-equals" => Self::Conditional {
                predicate: Predicate::Equals(String::new()),
            },
            "conditional-matches" => Self::Conditional {
                predicate: Predicate::Matches(String::new()),
            },
            "conditional-is-empty" => Self::Conditional {
                predicate: Predicate::IsEmpty,
            },
            "conditional-is-true" => Self::Conditional {
                predicate: Predicate::IsTrue,
            },
            "decision" => Self::Decision(DecisionDefinition::default()),
            "code-stage" => Self::CodeStage(CodeStageDefinition::default()),
            "container" => Self::Container(ContainerDefinition::default()),
            "file-read" => Self::FileRead {
                path: PathBuf::new(),
                max_bytes: DEFAULT_STAGE_MAX_BYTES,
            },
            "file-check" => Self::FileCheck {
                path: PathBuf::new(),
                max_bytes: DEFAULT_STAGE_MAX_BYTES,
                predicate: FilePredicate::default(),
            },
            "http-request" => Self::HttpRequest(HttpRequestDefinition::default()),
            "rest-output" => Self::RestOutput(HttpRequestDefinition::default()),
            "json-extract" => Self::JsonExtract {
                pointer: String::new(),
            },
            "file-write" => Self::FileWrite {
                path: PathBuf::new(),
            },
            "env" => Self::Env {
                name: String::new(),
            },
            "github-pr" => Self::GithubPr(GithubPrDefinition::default()),
            "jira-issue" => Self::JiraIssue(JiraIssueDefinition::default()),
            "contract" => Self::Contract(ContractDefinition::default()),
            "git" => Self::Git(GitDefinition::default()),
            _ => Self::Chat {
                text: String::new(),
            },
        }
    }

    pub fn inputs(&self) -> &'static [PortDef] {
        match self {
            Self::Chat { .. }
            | Self::Image { .. }
            | Self::Scope { .. }
            | Self::Media { .. }
            | Self::Tool(_)
            | Self::WorkflowTool(_)
            | Self::Start(_)
            | Self::WebhookTrigger(_)
            | Self::Env { .. } => &[],
            Self::Agent(_) | Self::AgentGroup(_) => &AGENT_INPUTS,
            Self::Contract(_) | Self::Git(_) => &TEXT_INPUTS,
            Self::CodeStage(_)
            | Self::Container(_)
            | Self::FileRead { .. }
            | Self::FileCheck { .. }
            | Self::HttpRequest(_)
            | Self::RestOutput(_)
            | Self::JsonExtract { .. }
            | Self::FileWrite { .. }
            | Self::GithubPr(_)
            | Self::JiraIssue(_) => &TEXT_INPUTS,
            Self::Logic { .. } => &LOGIC_INPUTS,
            Self::Conditional { .. } => &ANY_INPUTS,
            Self::HumanGate { .. } => &ANY_INPUTS,
            Self::Decision(definition) if definition.mode == DecisionMode::Logic => &LOGIC_INPUTS,
            Self::Decision(_) => &ANY_INPUTS,
            Self::TextOutput => &ANY_INPUTS,
            Self::CodeOutput { .. } => &TEXT_INPUTS,
            Self::ImageOutput => &IMAGE_INPUTS,
            Self::MediaOutput => &FILE_INPUTS,
            Self::End(_) => &TEXT_INPUTS,
        }
    }

    pub fn outputs(&self) -> &'static [PortDef] {
        match self {
            Self::Chat { .. } | Self::Scope { .. } => &TEXT_OUTPUTS,
            Self::Start(_) => &START_OUTPUTS,
            Self::WebhookTrigger(_) => &TEXT_OUTPUTS,
            Self::Image { .. } => &IMAGE_OUTPUTS,
            Self::Media { .. } => &FILE_OUTPUTS,
            Self::Agent(_) | Self::AgentGroup(_) | Self::Contract(_) | Self::Git(_) => &TEXT_OUTPUTS,
            Self::Tool(_) | Self::WorkflowTool(_) => &TOOL_OUTPUTS,
            Self::Logic { .. } => &BOOLEAN_OUTPUTS,
            Self::Conditional { .. } => &CONDITIONAL_OUTPUTS,
            Self::HumanGate { .. } => &HUMAN_GATE_OUTPUTS,
            Self::Decision(definition) if definition.mode == DecisionMode::Logic => {
                &DECISION_LOGIC_OUTPUTS
            }
            Self::Decision(definition) => {
                &DECISION_OUTPUTS[definition.options.len().min(MAX_DECISION_OPTIONS)][..]
            }
            Self::CodeStage(_)
            | Self::Container(_)
            | Self::FileCheck { .. }
            | Self::HttpRequest(_)
            | Self::GithubPr(_)
            | Self::JiraIssue(_) => &STAGE_OUTPUTS,
            Self::FileRead { .. }
            | Self::JsonExtract { .. }
            | Self::FileWrite { .. }
            | Self::Env { .. } => &TEXT_OUTPUTS,
            Self::TextOutput
            | Self::CodeOutput { .. }
            | Self::ImageOutput
            | Self::MediaOutput
            | Self::RestOutput(_)
            | Self::End(_) => &[],
        }
    }

    pub fn input_port(&self, id: PortId) -> Option<&'static PortDef> {
        self.inputs().iter().find(|port| port.id == id)
    }

    pub fn output_port(&self, id: PortId) -> Option<&'static PortDef> {
        self.outputs().iter().find(|port| port.id == id)
    }

    /// Block-specific name for one output port, when the block names its own ports.
    pub fn output_port_name(&self, id: PortId) -> Option<String> {
        match self {
            Self::Decision(definition) => match id {
                PortId::Branch(index) => definition
                    .options
                    .get(index as usize)
                    .map(|option| option.id.clone()),
                PortId::Decision if definition.mode == DecisionMode::Logic => {
                    Some("decision".to_owned())
                }
                PortId::Response => Some("response".to_owned()),
                _ => None,
            },
            _ => None,
        }
    }

    pub fn has_data_input(&self) -> bool {
        self.inputs().iter().any(|port| port.id == PortId::In)
    }

    /// Deterministic stages that can run without any received value, using their
    /// configured input instead. They still skip when an upstream branch did not
    /// select them.
    pub fn input_optional(&self) -> bool {
        matches!(
            self,
            Self::CodeStage(_)
                | Self::Container(_)
                | Self::Contract(_)
                | Self::FileRead { .. }
                | Self::FileCheck { .. }
                | Self::HttpRequest(_)
                | Self::RestOutput(_)
                | Self::GithubPr(_)
                | Self::JiraIssue(_)
                | Self::Git(_)
        )
    }

    pub fn agent_tool(&self) -> Option<AgentTool> {
        match self {
            Self::Tool(definition) => Some(AgentTool::Command(definition.clone())),
            Self::WorkflowTool(definition) => Some(AgentTool::Workflow(definition.clone())),
            _ => None,
        }
    }

    pub fn default_title(&self) -> &'static str {
        match self {
            Self::Chat { .. } => "Chat",
            Self::Image { .. } => "Image",
            Self::Scope { .. } => "Scope",
            Self::Media { .. } => "Media",
            Self::Contract(_) => "Contract",
            Self::Git(definition) => match definition.action {
                GitAction::Commit => "Git Commit",
                GitAction::Push => "Git Push",
            },
            Self::Agent(_) => "Switchyard Auto Agent",
            Self::AgentGroup(_) => "Agent Group",
            Self::Tool(_) => "Command Tool",
            Self::WorkflowTool(_) => "Workflow Tool",
            Self::Start(_) => "Start",
            Self::WebhookTrigger(_) => "Webhook Trigger",
            Self::End(_) => "End",
            Self::Logic { operation } => match operation {
                LogicOperation::And => "Logic And",
                LogicOperation::Or => "Logic Or",
                LogicOperation::Xor => "Logic Xor",
                LogicOperation::Not => "Logic Not",
            },
            Self::Conditional { predicate } => match predicate {
                Predicate::Contains(_) => "Conditional Contains",
                Predicate::Equals(_) => "Conditional Equals",
                Predicate::Matches(_) => "Conditional Matches",
                Predicate::IsEmpty => "Conditional Is Empty",
                Predicate::IsTrue => "Conditional Is True",
            },
            Self::HumanGate { .. } => "Human Gate",
            Self::Decision(_) => "Decision",
            Self::CodeStage(_) => "Code Stage",
            Self::Container(_) => "Container",
            Self::FileRead { .. } => "File Read",
            Self::FileCheck { .. } => "File Check",
            Self::HttpRequest(_) => "HTTP Request",
            Self::RestOutput(_) => "REST Output",
            Self::JsonExtract { .. } => "JSON Extract",
            Self::FileWrite { .. } => "File Write",
            Self::Env { .. } => "Environment Variable",
            Self::GithubPr(_) => "GitHub PR",
            Self::JiraIssue(_) => "Jira Issue",
            Self::TextOutput => "Text Output",
            Self::CodeOutput { .. } => "Code Output",
            Self::ImageOutput => "Image Output",
            Self::MediaOutput => "Media Output",
        }
    }

    pub fn kind_label(&self) -> &'static str {
        match self {
            Self::Chat { .. } => "Chat",
            Self::Image { .. } => "Image",
            Self::Scope { .. } => "Scope",
            Self::Media { .. } => "Media",
            Self::Contract(_) => "Contract",
            Self::Git(_) => "Git",
            Self::Agent(_) => "Agent",
            Self::AgentGroup(_) => "Agent Group",
            Self::Tool(_) => "Tool",
            Self::WorkflowTool(_) => "Workflow",
            Self::Start(_) => "Start",
            Self::WebhookTrigger(_) => "Webhook",
            Self::End(_) => "End",
            Self::Logic { .. } => "Logic",
            Self::Conditional { .. } => "Conditional",
            Self::HumanGate { .. } => "Human Gate",
            Self::Decision(_) => "Decision",
            Self::CodeStage(_) => "Code",
            Self::Container(_) => "Container",
            Self::FileRead { .. } | Self::FileCheck { .. } | Self::FileWrite { .. } => "File",
            Self::HttpRequest(_) => "HTTP",
            Self::RestOutput(_) => "REST",
            Self::JsonExtract { .. } => "JSON",
            Self::Env { .. } => "Environment",
            Self::GithubPr(_) => "GitHub",
            Self::JiraIssue(_) => "Jira",
            Self::TextOutput | Self::CodeOutput { .. } | Self::ImageOutput | Self::MediaOutput => {
                "Output"
            }
        }
    }

    pub fn template_category(&self) -> &'static str {
        match self {
            Self::Start(_)
            | Self::Chat { .. }
            | Self::Image { .. }
            | Self::Scope { .. }
            | Self::Media { .. }
            | Self::Env { .. }
            | Self::FileRead { .. } => "Input",
            Self::Agent(_) | Self::AgentGroup(_) | Self::Contract(_) => "Agent",
            Self::Git(_) => "Pipeline",
            Self::Tool(_) | Self::WorkflowTool(_) => "Tool",
            Self::WebhookTrigger(_) => "Triggers",
            Self::CodeStage(_)
            | Self::Container(_)
            | Self::FileCheck { .. }
            | Self::HttpRequest(_)
            | Self::JsonExtract { .. }
            | Self::FileWrite { .. }
            | Self::GithubPr(_)
            | Self::JiraIssue(_) => "Pipeline",
            Self::Logic { .. } => "Logic",
            Self::Conditional { .. } | Self::HumanGate { .. } | Self::Decision(_) => "Control",
            Self::TextOutput
            | Self::CodeOutput { .. }
            | Self::ImageOutput
            | Self::MediaOutput
            | Self::RestOutput(_)
            | Self::End(_) => "Output",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortDef {
    pub id: PortId,
    pub data_type: DataType,
    pub label: &'static str,
}

const AGENT_INPUTS: [PortDef; 2] = [
    PortDef {
        id: PortId::In,
        data_type: DataType::Any,
        label: "input",
    },
    PortDef {
        id: PortId::Tools,
        data_type: DataType::Tool,
        label: "tools",
    },
];
const LOGIC_INPUTS: [PortDef; 1] = [PortDef {
    id: PortId::In,
    data_type: DataType::Boolean,
    label: "input",
}];
const ANY_INPUTS: [PortDef; 1] = [PortDef {
    id: PortId::In,
    data_type: DataType::Any,
    label: "input",
}];
const TEXT_INPUTS: [PortDef; 1] = [PortDef {
    id: PortId::In,
    data_type: DataType::Text,
    label: "input",
}];
const IMAGE_INPUTS: [PortDef; 1] = [PortDef {
    id: PortId::In,
    data_type: DataType::Image,
    label: "input",
}];
const FILE_INPUTS: [PortDef; 1] = [PortDef {
    id: PortId::In,
    data_type: DataType::File,
    label: "input",
}];
const TEXT_OUTPUTS: [PortDef; 1] = [PortDef {
    id: PortId::Out,
    data_type: DataType::Text,
    label: "output",
}];
/// Start emits each declared input on its own port; undeclared kinds emit nothing.
const START_OUTPUTS: [PortDef; 4] = [
    PortDef {
        id: PortId::Out,
        data_type: DataType::Text,
        label: "text",
    },
    PortDef {
        id: PortId::File,
        data_type: DataType::Text,
        label: "file",
    },
    PortDef {
        id: PortId::Image,
        data_type: DataType::Image,
        label: "image",
    },
    PortDef {
        id: PortId::Data,
        data_type: DataType::Text,
        label: "data (json)",
    },
];
const IMAGE_OUTPUTS: [PortDef; 1] = [PortDef {
    id: PortId::Out,
    data_type: DataType::Image,
    label: "output",
}];
const FILE_OUTPUTS: [PortDef; 1] = [PortDef {
    id: PortId::Out,
    data_type: DataType::File,
    label: "output",
}];
const TOOL_OUTPUTS: [PortDef; 1] = [PortDef {
    id: PortId::Tools,
    data_type: DataType::Tool,
    label: "tools",
}];
const BOOLEAN_OUTPUTS: [PortDef; 1] = [PortDef {
    id: PortId::Out,
    data_type: DataType::Boolean,
    label: "output",
}];
const CONDITIONAL_OUTPUTS: [PortDef; 3] = [
    PortDef {
        id: PortId::True,
        data_type: DataType::Any,
        label: "true",
    },
    PortDef {
        id: PortId::False,
        data_type: DataType::Any,
        label: "false",
    },
    PortDef {
        id: PortId::Decision,
        data_type: DataType::Boolean,
        label: "decision",
    },
];
const HUMAN_GATE_OUTPUTS: [PortDef; 4] = [
    PortDef {
        id: PortId::Approved,
        data_type: DataType::Any,
        label: "approved",
    },
    PortDef {
        id: PortId::Rejected,
        data_type: DataType::Any,
        label: "rejected",
    },
    PortDef {
        id: PortId::Decision,
        data_type: DataType::Boolean,
        label: "decision",
    },
    PortDef {
        id: PortId::Response,
        data_type: DataType::Text,
        label: "response",
    },
];

static DECISION_OUTPUTS: std::sync::LazyLock<[Vec<PortDef>; MAX_DECISION_OPTIONS + 1]> =
    std::sync::LazyLock::new(|| {
        std::array::from_fn(|count| {
            let mut ports: Vec<PortDef> = (0..count as u8)
                .map(|index| PortDef {
                    id: PortId::Branch(index),
                    data_type: DataType::Any,
                    label: "branch",
                })
                .collect();
            ports.push(PortDef {
                id: PortId::Response,
                data_type: DataType::Text,
                label: "response",
            });
            ports
        })
    });

static DECISION_LOGIC_OUTPUTS: [PortDef; 4] = [
    PortDef {
        id: PortId::Branch(0),
        data_type: DataType::Any,
        label: "branch",
    },
    PortDef {
        id: PortId::Branch(1),
        data_type: DataType::Any,
        label: "branch",
    },
    PortDef {
        id: PortId::Decision,
        data_type: DataType::Boolean,
        label: "decision",
    },
    PortDef {
        id: PortId::Response,
        data_type: DataType::Text,
        label: "response",
    },
];

/// Every deterministic pipeline stage emits its primary payload on `Out` plus a
/// `Decision` and exactly one of `True`/`False` carrying the same payload, so the
/// existing conditional routing pattern selects exclusive downstream paths.
const STAGE_OUTPUTS: [PortDef; 4] = [
    PortDef {
        id: PortId::Out,
        data_type: DataType::Text,
        label: "output",
    },
    PortDef {
        id: PortId::True,
        data_type: DataType::Text,
        label: "true",
    },
    PortDef {
        id: PortId::False,
        data_type: DataType::Text,
        label: "false",
    },
    PortDef {
        id: PortId::Decision,
        data_type: DataType::Boolean,
        label: "decision",
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Edge {
    pub from: NodeId,
    pub from_port: PortId,
    pub to: NodeId,
    pub to_port: PortId,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(from = "NodeWire")]
pub struct Node {
    pub id: NodeId,
    pub title: String,
    pub position: Point,
    pub kind: NodeKind,
}

/// Wire form of [`Node`], so blocks saved by format v1–v3 keep loading.
#[derive(Debug, Clone, PartialEq, Deserialize)]
struct NodeWire {
    id: NodeId,
    title: String,
    position: Point,
    kind: NodeKindWire,
}

impl From<NodeWire> for Node {
    fn from(wire: NodeWire) -> Self {
        Self {
            id: wire.id,
            title: wire.title,
            position: wire.position,
            kind: wire.kind.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(untagged)]
enum NodeKindWire {
    Legacy(LegacyBoundary),
    Current(NodeKind),
}

impl From<NodeKindWire> for NodeKind {
    fn from(wire: NodeKindWire) -> Self {
        match wire {
            NodeKindWire::Legacy(boundary) => match boundary {
                LegacyBoundary::AgentInput => NodeKind::Start(StartDefinition::default()),
                LegacyBoundary::AgentOutput => NodeKind::End(EndDefinition::default()),
            },
            NodeKindWire::Current(kind) => kind,
        }
    }
}

/// The pre-v4 boundary blocks: unit variants carrying no `settings`, which the
/// current shape cannot express. They only ever exist on the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
enum LegacyBoundary {
    AgentInput,
    AgentOutput,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(transparent)]
pub struct NodeBlueprint {
    pub kind: NodeKind,
}

/// A stored blueprint is the node kind itself, plus the pre-v4 boundary shapes.
impl<'de> Deserialize<'de> for NodeBlueprint {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        NodeKindWire::deserialize(deserializer).map(|kind| Self { kind: kind.into() })
    }
}

impl NodeBlueprint {
    pub fn new(kind: NodeKind) -> Self {
        Self { kind }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WorkflowError {
    #[error("{0}")]
    Invalid(String),
}

impl WorkflowError {
    fn invalid(message: impl Into<String>) -> Self {
        Self::Invalid(message.into())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Workflow {
    pub format_version: u32,
    pub name: String,
    pub nodes: BTreeMap<NodeId, Node>,
    pub edges: Vec<Edge>,
    pub next_node_id: u64,
    pub viewport: Viewport,
    #[serde(default)]
    pub policy: WorkflowPolicy,
    #[serde(default)]
    pub sections: BTreeMap<SectionId, Section>,
    #[serde(default)]
    pub next_section_id: u64,
    #[serde(default)]
    pub notifications: NotificationSettings,
    #[serde(default)]
    pub agent_sessions: Vec<DockSessionConfig>,
}

impl Default for Workflow {
    fn default() -> Self {
        Self {
            format_version: WORKFLOW_FORMAT_VERSION,
            name: "untitled".to_owned(),
            nodes: BTreeMap::new(),
            edges: Vec::new(),
            next_node_id: 1,
            viewport: Viewport::default(),
            policy: WorkflowPolicy::default(),
            sections: BTreeMap::new(),
            next_section_id: 1,
            notifications: NotificationSettings::default(),
            agent_sessions: Vec::new(),
        }
    }
}

impl Workflow {
    pub fn agent_starter() -> Self {
        let mut workflow = Self::default();
        workflow.name = "Agent assistant".to_owned();
        let chat = workflow.add_node(
            NodeKind::Chat {
                text: String::new(),
            },
            Point { x: 0.0, y: 0.0 },
            None,
        );
        let agent = workflow.add_node(
            NodeKind::Agent(AgentDefinition {
                agent_id: "assistant".to_owned(),
                mode: AgentMode::External,
                ..AgentDefinition::default()
            }),
            Point { x: 280.0, y: 0.0 },
            None,
        );
        let output = workflow.add_node(NodeKind::TextOutput, Point { x: 560.0, y: 0.0 }, None);
        workflow
            .connect(chat, PortId::Out, agent, PortId::In)
            .expect("starter chat connects to agent");
        workflow
            .connect(agent, PortId::Out, output, PortId::In)
            .expect("starter agent connects to output");
        workflow
    }

    pub fn add_node(&mut self, kind: NodeKind, position: Point, title: Option<&str>) -> NodeId {
        let base = title
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or(kind.default_title());
        let title = self.unique_title(base);
        let id = NodeId(self.next_node_id);
        self.next_node_id += 1;
        self.nodes.insert(
            id,
            Node {
                id,
                title,
                position,
                kind,
            },
        );
        id
    }

    pub fn duplicate_node(&mut self, id: NodeId) -> Result<NodeId, WorkflowError> {
        let node = self
            .nodes
            .get(&id)
            .ok_or_else(|| WorkflowError::invalid("node does not exist"))?;
        let kind = node.kind.clone();
        let position = Point {
            x: node.position.x + 24.0,
            y: node.position.y + 24.0,
        };
        let title = self.unique_title(&format!("{} Copy", node.title));
        let new_id = NodeId(self.next_node_id);
        self.next_node_id += 1;
        self.nodes.insert(
            new_id,
            Node {
                id: new_id,
                title,
                position,
                kind,
            },
        );
        Ok(new_id)
    }

    pub fn remove_node(&mut self, id: NodeId) -> bool {
        if self.nodes.remove(&id).is_none() {
            return false;
        }
        self.edges.retain(|edge| edge.from != id && edge.to != id);
        self.agent_sessions
            .retain(|session| session.agent_node != id);
        true
    }

    pub fn add_section(&mut self, name: &str, rect: Rect) -> SectionId {
        let name = self.unique_section_name(name);
        let id = SectionId(self.next_section_id);
        self.next_section_id += 1;
        self.sections.insert(id, Section { id, name, rect });
        id
    }

    /// Deleting a section never deletes blocks; they simply become unsectioned.
    pub fn remove_section(&mut self, id: SectionId) -> bool {
        self.sections.remove(&id).is_some()
    }

    pub fn set_section_name(&mut self, id: SectionId, name: &str) {
        if let Some(section) = self.sections.get_mut(&id) {
            section.name = name.trim().to_owned();
        }
    }

    pub fn set_section_rect(&mut self, id: SectionId, rect: Rect) {
        if let Some(section) = self.sections.get_mut(&id) {
            section.rect = rect;
        }
    }

    /// Move a section together with the blocks inside it.
    pub fn move_section(&mut self, id: SectionId, position: Point) {
        let Some(section) = self.sections.get(&id) else {
            return;
        };
        let delta_x = position.x - section.rect.x;
        let delta_y = position.y - section.rect.y;
        let members = self.section_members(id);
        for member in members {
            if let Some(node) = self.nodes.get_mut(&member) {
                node.position.x += delta_x;
                node.position.y += delta_y;
            }
        }
        if let Some(section) = self.sections.get_mut(&id) {
            section.rect.x = position.x;
            section.rect.y = position.y;
        }
    }

    pub fn unique_section_name(&self, base: &str) -> String {
        let base = if base.trim().is_empty() {
            "Section"
        } else {
            base.trim()
        };
        let existing: BTreeSet<String> = self
            .sections
            .values()
            .map(|section| section.name.to_lowercase())
            .collect();
        if !existing.contains(&base.to_lowercase()) {
            return base.to_owned();
        }
        (2_u64..)
            .find_map(|suffix| {
                let candidate = format!("{base} {suffix}");
                (!existing.contains(&candidate.to_lowercase())).then_some(candidate)
            })
            .expect("u64 section name suffix exhausted")
    }

    /// Geometric membership: a block belongs to the section whose rectangle holds
    /// the block's centre. Validation rejects blocks inside two rectangles, so the
    /// first match in identifier order is unambiguous.
    pub fn section_of(&self, id: NodeId) -> Option<SectionId> {
        let node = self.nodes.get(&id)?;
        let centre = Point {
            x: node.position.x + NODE_WIDTH / 2.0,
            y: node.position.y + NODE_HEIGHT / 2.0,
        };
        self.sections
            .values()
            .find(|section| contains_point(section.rect, centre))
            .map(|section| section.id)
    }

    pub fn section_members(&self, id: SectionId) -> Vec<NodeId> {
        if self.sections.contains_key(&id) {
            self.nodes
                .keys()
                .copied()
                .filter(|node| self.section_of(*node) == Some(id))
                .collect()
        } else {
            Vec::new()
        }
    }

    /// Sections with at least one edge into a member of `id`.
    pub fn upstream_sections(&self, id: SectionId) -> BTreeSet<SectionId> {
        let mut upstream = BTreeSet::new();
        if !self.sections.contains_key(&id) {
            return upstream;
        }
        for edge in &self.edges {
            if self.section_of(edge.to) == Some(id)
                && let Some(source) = self.section_of(edge.from)
                && source != id
            {
                upstream.insert(source);
            }
        }
        upstream
    }

    /// Node order that keeps every section's blocks contiguous, ordering sections
    /// by their own dependency graph so a section never starts before the sections
    /// feeding it have finished. Falls back to the plain node order when the
    /// section graph itself is cyclic, which the acyclic node graph still runs.
    pub fn section_aware_order(&self) -> Result<Vec<NodeId>, WorkflowError> {
        let node_order = self.topological_order()?;
        let unit_of = |id: NodeId| match self.section_of(id) {
            Some(section) => OrderUnit::Section(section.0),
            None => OrderUnit::Node(id.0),
        };
        let units: BTreeSet<OrderUnit> = self.nodes.keys().map(|id| unit_of(*id)).collect();
        if units.is_empty() {
            return Ok(node_order);
        }
        let mut indegree: BTreeMap<OrderUnit, usize> =
            units.iter().copied().map(|unit| (unit, 0)).collect();
        let mut outgoing: BTreeMap<OrderUnit, BTreeSet<OrderUnit>> = units
            .iter()
            .copied()
            .map(|unit| (unit, BTreeSet::new()))
            .collect();
        for edge in &self.edges {
            let from = unit_of(edge.from);
            let to = unit_of(edge.to);
            if from == to || !outgoing.get_mut(&from).expect("unit edges").insert(to) {
                continue;
            }
            *indegree.get_mut(&to).expect("unit indegree") += 1;
        }
        let mut ready = std::collections::BinaryHeap::new();
        for unit in &units {
            if indegree[unit] == 0 {
                ready.push(std::cmp::Reverse(*unit));
            }
        }
        let mut order = Vec::with_capacity(node_order.len());
        let mut done: BTreeSet<OrderUnit> = BTreeSet::new();
        while let Some(std::cmp::Reverse(unit)) = ready.pop() {
            if !done.insert(unit) {
                continue;
            }
            match unit {
                OrderUnit::Node(id) => order.push(NodeId(id)),
                OrderUnit::Section(section) => order.extend(
                    node_order
                        .iter()
                        .filter(|node| self.section_of(**node) == Some(SectionId(section))),
                ),
            }
            for next in outgoing[&unit].iter().copied() {
                let count = indegree.get_mut(&next).expect("unit indegree");
                *count -= 1;
                if *count == 0 {
                    ready.push(std::cmp::Reverse(next));
                }
            }
        }
        if order.len() != node_order.len() {
            return Ok(node_order);
        }
        Ok(order)
    }

    pub fn connect(
        &mut self,
        from: NodeId,
        from_port: PortId,
        to: NodeId,
        to_port: PortId,
    ) -> Result<(), WorkflowError> {
        let source = self
            .nodes
            .get(&from)
            .ok_or_else(|| WorkflowError::invalid("source node does not exist"))?;
        let target = self
            .nodes
            .get(&to)
            .ok_or_else(|| WorkflowError::invalid("target node does not exist"))?;
        let source_port = source.kind.output_port(from_port).ok_or_else(|| {
            WorkflowError::invalid(format!(
                "{} has no output port {:?}",
                source.title, from_port
            ))
        })?;
        let target_port = target.kind.input_port(to_port).ok_or_else(|| {
            WorkflowError::invalid(format!("{} has no input port {:?}", target.title, to_port))
        })?;
        if self.edges.iter().any(|edge| {
            *edge
                == Edge {
                    from,
                    from_port,
                    to,
                    to_port,
                }
        }) {
            return Err(WorkflowError::invalid("that connection already exists"));
        }
        if !source_port.data_type.is_compatible(target_port.data_type) {
            return Err(WorkflowError::invalid(format!(
                "{} cannot connect {} to {}: incompatible types",
                source.title,
                source_port.data_type.label(),
                target_port.data_type.label()
            )));
        }
        if self.can_reach(to, from) {
            return Err(WorkflowError::invalid(
                "that connection would create a cycle",
            ));
        }
        self.edges.push(Edge {
            from,
            from_port,
            to,
            to_port,
        });
        Ok(())
    }

    pub fn disconnect(&mut self, edge: &Edge) -> bool {
        let before = self.edges.len();
        self.edges.retain(|candidate| candidate != edge);
        self.edges.len() != before
    }

    /// Remove one Decision option, dropping the edges that used its port and
    /// shifting the later branch ports down, and dropping the rules and fallback
    /// that named it. Returns false — changing nothing — when the block would be
    /// left with fewer than two options or the index is out of range.
    pub fn remove_decision_option(&mut self, id: NodeId, index: usize) -> bool {
        {
            let Some(node) = self.nodes.get_mut(&id) else {
                return false;
            };
            let NodeKind::Decision(definition) = &mut node.kind else {
                return false;
            };
            if definition.options.len() <= 2 || index >= definition.options.len() {
                return false;
            }
            let removed = definition.options.remove(index).id;
            definition.rules.retain(|rule| rule.option != removed);
            if definition.fallback == removed {
                definition.fallback = definition.options[0].id.clone();
            }
        }

        let removed_index = index as u8;
        self.edges.retain_mut(|edge| {
            if edge.from != id {
                return true;
            }
            match edge.from_port {
                PortId::Branch(port) if port == removed_index => false,
                PortId::Branch(port) if port > removed_index => {
                    edge.from_port = PortId::Branch(port - 1);
                    true
                }
                _ => true,
            }
        });
        true
    }

    /// Rename one Decision option, repointing the rules and the fallback that
    /// used the old id. Returns false when the node or index does not exist.
    pub fn rename_decision_option(&mut self, id: NodeId, index: usize, new_id: String) -> bool {
        let Some(node) = self.nodes.get_mut(&id) else {
            return false;
        };
        let NodeKind::Decision(definition) = &mut node.kind else {
            return false;
        };
        if index >= definition.options.len() {
            return false;
        }
        let old_id = std::mem::replace(&mut definition.options[index].id, new_id);
        let new_id = definition.options[index].id.clone();
        for rule in &mut definition.rules {
            if rule.option == old_id {
                rule.option = new_id.clone();
            }
        }
        if definition.fallback == old_id {
            definition.fallback = new_id;
        }
        true
    }

    /// The first incoming Contract data edge, matching runner policy selection.
    pub fn incoming_contract(&self, id: NodeId) -> Option<NodeId> {
        self.edges
            .iter()
            .find(|edge| {
                edge.to == id
                    && edge.to_port == PortId::In
                    && self.workflow_node_is_contract(edge.from)
            })
            .map(|edge| edge.from)
    }

    fn workflow_node_is_contract(&self, id: NodeId) -> bool {
        self.nodes
            .get(&id)
            .is_some_and(|node| matches!(node.kind, NodeKind::Contract(_)))
    }

    pub fn contract_reviews(&self, id: NodeId) -> Option<ReviewRequirements> {
        let contract_id = self.incoming_contract(id)?;
        let node = self.nodes.get(&contract_id)?;
        let NodeKind::Contract(definition) = &node.kind else {
            return None;
        };
        Some(definition.reviews.clone())
    }

    pub fn incident_edges(&self, id: NodeId) -> Vec<(Edge, &'static str)> {
        self.edges
            .iter()
            .filter(|edge| edge.from == id || edge.to == id)
            .map(|edge| {
                (
                    *edge,
                    if edge.from == id {
                        "outgoing"
                    } else {
                        "incoming"
                    },
                )
            })
            .collect()
    }

    pub fn node_title(&self, id: NodeId) -> Option<&str> {
        self.nodes.get(&id).map(|node| node.title.as_str())
    }

    /// Returns the coordinator node after workflow validation has established
    /// that there is at most one Orchestrator agent.
    pub fn orchestrator_id(&self) -> Option<NodeId> {
        self.nodes
            .values()
            .find(|node| {
                matches!(&node.kind, NodeKind::Agent(agent) if agent.mode == AgentMode::Orchestrator)
            })
            .map(|node| node.id)
    }

    fn validate_orchestrator(&self) -> Result<(), WorkflowError> {
        let orchestrators = self
            .nodes
            .values()
            .filter(|node| {
                matches!(&node.kind, NodeKind::Agent(agent) if agent.mode == AgentMode::Orchestrator)
            })
            .collect::<Vec<_>>();
        if orchestrators.is_empty() {
            return Ok(());
        }
        if orchestrators.len() != 1 {
            return Err(WorkflowError::invalid(
                "orchestrator workflows require exactly one orchestrator",
            ));
        }
        let coordinator = orchestrators[0];
        let NodeKind::Agent(coordinator_agent) = &coordinator.kind else {
            unreachable!("orchestrator node is an Agent")
        };

        for node in self.nodes.values() {
            if let NodeKind::Agent(agent) = &node.kind
                && agent.mode == AgentMode::Embedded
            {
                return Err(WorkflowError::invalid(
                    "orchestrator workflows cannot contain embedded agents",
                ));
            }
        }

        let mut worker_ids = BTreeSet::new();
        let mut workers = Vec::new();
        for node in self.nodes.values() {
            match &node.kind {
                NodeKind::Agent(agent) if agent.mode == AgentMode::External => {
                    workers.push(node);
                    if agent.agent_id == coordinator_agent.agent_id
                        || !worker_ids.insert(agent.agent_id.clone())
                    {
                        return Err(WorkflowError::invalid(
                            "orchestrator worker agent ids must be unique and differ from the coordinator",
                        ));
                    }
                }
                NodeKind::AgentGroup(group) => {
                    workers.push(node);
                    for member in &group.members {
                        if member.agent_id == coordinator_agent.agent_id
                            || !worker_ids.insert(member.agent_id.clone())
                        {
                            return Err(WorkflowError::invalid(
                                "orchestrator worker agent ids must be unique and differ from the coordinator",
                            ));
                        }
                    }
                }
                _ => {}
            }
        }
        if worker_ids.is_empty() {
            return Err(WorkflowError::invalid(
                "orchestrator workflows require at least one external worker",
            ));
        }

        let has_input = self
            .edges
            .iter()
            .any(|edge| edge.to == coordinator.id && edge.to_port == PortId::In);
        let has_output = self
            .edges
            .iter()
            .any(|edge| edge.from == coordinator.id && edge.from_port == PortId::Out);
        if !has_input || !has_output {
            return Err(WorkflowError::invalid(format!(
                "{}: orchestrator requires a data input and output edge",
                coordinator.title
            )));
        }

        for worker in workers {
            let has_input = self
                .edges
                .iter()
                .any(|edge| edge.to == worker.id && edge.to_port == PortId::In);
            let has_output = self
                .edges
                .iter()
                .any(|edge| edge.from == worker.id && edge.from_port == PortId::Out);
            if has_input || has_output {
                return Err(WorkflowError::invalid(format!(
                    "{}: orchestrator workers must be disconnected from data edges",
                    worker.title
                )));
            }
        }
        Ok(())
    }

    fn validate_notifications(&self) -> Result<(), WorkflowError> {
        if let Some(url) = self.notifications.webhook_url.as_deref() {
            let parsed = reqwest::Url::parse(url.trim()).map_err(|_| {
                WorkflowError::invalid("webhook notification URL must be a valid http(s) URL")
            })?;
            if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
                return Err(WorkflowError::invalid(
                    "webhook notification URL must use http or https and include a host",
                ));
            }
        }
        if self
            .notifications
            .webhook_token_env
            .as_deref()
            .is_some_and(|value| value.trim().is_empty())
        {
            return Err(WorkflowError::invalid(
                "webhook notification token environment name must not be empty",
            ));
        }
        Ok(())
    }

    fn validate_dock_sessions(&self) -> Result<(), WorkflowError> {
        let mut ids = BTreeSet::new();
        for session in &self.agent_sessions {
            if !ids.insert(session.id) {
                return Err(WorkflowError::invalid(format!(
                    "duplicate dock session id {}",
                    session.id.0
                )));
            }
            if session.name.trim().is_empty() {
                return Err(WorkflowError::invalid(
                    "dock session names must not be empty",
                ));
            }
            match self.nodes.get(&session.agent_node) {
                Some(Node {
                    kind:
                        NodeKind::Agent(AgentDefinition {
                            mode: AgentMode::Embedded,
                            ..
                        }),
                    ..
                }) => {}
                Some(_) => {
                    return Err(WorkflowError::invalid(
                        "dock sessions require embedded agents",
                    ));
                }
                None => {
                    return Err(WorkflowError::invalid(format!(
                        "dock session references unknown agent node {}",
                        session.agent_node.0
                    )));
                }
            }
        }
        Ok(())
    }

    pub fn validate(&self) -> Result<(), WorkflowError> {
        if self.format_version != WORKFLOW_FORMAT_VERSION {
            return Err(WorkflowError::invalid(format!(
                "unsupported workflow format version {}",
                self.format_version
            )));
        }
        let mut seen_ids = BTreeSet::new();
        for (key, node) in &self.nodes {
            if !seen_ids.insert(node.id) {
                return Err(WorkflowError::invalid(format!(
                    "duplicate node id {}",
                    node.id.0
                )));
            }
            if key != &node.id {
                return Err(WorkflowError::invalid(format!(
                    "node map key {} does not match node id {}",
                    key.0, node.id.0
                )));
            }
        }
        if let Some(max_id) = self.nodes.keys().next_back() {
            if self.next_node_id <= max_id.0 {
                return Err(WorkflowError::invalid(
                    "next_node_id is not greater than every existing node id",
                ));
            }
        }
        let mut unique = BTreeSet::new();
        for edge in &self.edges {
            if !unique.insert(*edge) {
                return Err(WorkflowError::invalid("duplicate edge"));
            }
            let source = self.nodes.get(&edge.from).ok_or_else(|| {
                WorkflowError::invalid(format!("edge references unknown source {}", edge.from.0))
            })?;
            let target = self.nodes.get(&edge.to).ok_or_else(|| {
                WorkflowError::invalid(format!("edge references unknown target {}", edge.to.0))
            })?;
            let source_port = source.kind.output_port(edge.from_port).ok_or_else(|| {
                WorkflowError::invalid(format!(
                    "{} has no output port {:?}",
                    source.title, edge.from_port
                ))
            })?;
            let target_port = target.kind.input_port(edge.to_port).ok_or_else(|| {
                WorkflowError::invalid(format!(
                    "{} has no input port {:?}",
                    target.title, edge.to_port
                ))
            })?;
            if !source_port.data_type.is_compatible(target_port.data_type) {
                return Err(WorkflowError::invalid(format!(
                    "{} to {} has incompatible types {} to {}",
                    source.title,
                    target.title,
                    source_port.data_type.label(),
                    target_port.data_type.label()
                )));
            }
        }
        self.validate_boundaries()?;
        self.validate_sections()?;
        self.validate_policy()?;
        self.validate_routes()?;
        self.validate_orchestrator()?;
        self.validate_notifications()?;
        self.validate_dock_sessions()?;
        self.validate_contracts()?;
        if let Some(node) = self.nodes.values().find(
            |node| matches!(&node.kind, NodeKind::AgentGroup(group) if group.members.is_empty()),
        ) {
            return Err(WorkflowError::invalid(format!(
                "{}: agent group requires at least one member",
                node.title
            )));
        }
        self.topological_order()?;
        Ok(())
    }

    fn validate_contracts(&self) -> Result<(), WorkflowError> {
        for node in self.nodes.values() {
            let NodeKind::Contract(definition) = &node.kind else {
                continue;
            };
            definition
                .reviews
                .validate()
                .map_err(|error| WorkflowError::invalid(format!("{}: {error}", node.title)))?;
            let input_count = definition
                .sections
                .iter()
                .filter(|section| matches!(section, ContractSection::Input))
                .count();
            if input_count > 1 {
                return Err(WorkflowError::invalid(format!(
                    "{}: a Contract allows at most one Input section",
                    node.title
                )));
            }
            let incoming = self
                .edges
                .iter()
                .filter(|edge| edge.to == node.id && edge.to_port == PortId::In)
                .count();
            if input_count == 1 && incoming == 0 {
                return Err(WorkflowError::invalid(format!(
                    "{}: Contract Input requires an incoming text edge",
                    node.title
                )));
            }
            if input_count == 0 && incoming != 0 {
                return Err(WorkflowError::invalid(format!(
                    "{}: Contract without Input cannot receive text edges",
                    node.title
                )));
            }
            let outgoing = self
                .edges
                .iter()
                .filter(|edge| edge.from == node.id)
                .collect::<Vec<_>>();
            if outgoing.len() != 1 {
                return Err(WorkflowError::invalid(format!(
                    "{}: Contract requires exactly one outgoing edge",
                    node.title
                )));
            }
            for edge in outgoing {
                let target = self.nodes.get(&edge.to).ok_or_else(|| {
                    WorkflowError::invalid("Contract edge references an unknown target")
                })?;
                if edge.to_port != PortId::In
                    || !matches!(target.kind, NodeKind::Agent(_) | NodeKind::AgentGroup(_))
                {
                    return Err(WorkflowError::invalid(format!(
                        "{}: Contract must connect to an Agent or Agent Group input",
                        node.title
                    )));
                }
                if let NodeKind::Agent(agent) = &target.kind {
                    if agent.mode == AgentMode::Embedded
                        && (definition.reviews.plan != ReviewMode::Off
                            || definition.reviews.diff != ReviewMode::Off)
                    {
                        return Err(WorkflowError::invalid(format!(
                            "{}: Contract reviews require a non-embedded target agent",
                            node.title
                        )));
                    }
                }
            }
        }
        for node in self.nodes.values() {
            if !matches!(node.kind, NodeKind::Agent(_) | NodeKind::AgentGroup(_)) {
                continue;
            }
            let contracts = self
                .edges
                .iter()
                .filter(|edge| {
                    edge.to == node.id
                        && self.nodes.get(&edge.from).is_some_and(|source| {
                            matches!(source.kind, NodeKind::Contract(_))
                        })
                })
                .count();
            if contracts > 1 {
                return Err(WorkflowError::invalid(format!(
                    "{}: Agent or Agent Group accepts at most one incoming Contract",
                    node.title
                )));
            }
        }
        Ok(())
    }

    fn validate_routes(&self) -> Result<(), WorkflowError> {
        let routed = self
            .nodes
            .values()
            .any(|node| matches!(&node.kind, NodeKind::Agent(agent) if agent.route.enabled));
        if !routed {
            return Ok(());
        }
        for node in self.nodes.values() {
            match &node.kind {
                NodeKind::Agent(agent) => {
                    if agent.mode == AgentMode::External {
                        return Err(WorkflowError::invalid(
                            "routed workflows require embedded agents; External MCP bypasses Forseti routing",
                        ));
                    }
                    if agent.mode == AgentMode::Orchestrator {
                        return Err(WorkflowError::invalid(
                            "routed workflows require embedded agents; Orchestrator bypasses Forseti routing",
                        ));
                    }
                    if !agent.route.enabled {
                        return Err(WorkflowError::invalid(
                            "routed workflows require every Agent node to enable routing",
                        ));
                    }
                    let has_input = self
                        .edges
                        .iter()
                        .any(|edge| edge.to == node.id && edge.to_port == PortId::In);
                    let has_output = self
                        .edges
                        .iter()
                        .any(|edge| edge.from == node.id && edge.from_port == PortId::Out);
                    if !has_input || !has_output {
                        return Err(WorkflowError::invalid(format!(
                            "{}: routed agents require a data input and output edge",
                            node.title
                        )));
                    }
                }
                NodeKind::AgentGroup(_) => {
                    return Err(WorkflowError::invalid(
                        "routed workflows do not support agent groups; use embedded Agent nodes",
                    ));
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// The workflow parts: one Start and one End, or neither, always on the same
    /// channel, with at most one Start input of each declared type.
    fn validate_boundaries(&self) -> Result<(), WorkflowError> {
        let starts = self
            .nodes
            .values()
            .filter(|node| matches!(node.kind, NodeKind::Start(_)))
            .collect::<Vec<_>>();
        let ends = self
            .nodes
            .values()
            .filter(|node| matches!(node.kind, NodeKind::End(_)))
            .count();
        let triggers = self
            .nodes
            .values()
            .filter(|node| matches!(node.kind, NodeKind::WebhookTrigger(_)))
            .count();
        if triggers > 0 {
            if triggers != 1 || !starts.is_empty() || ends > 1 {
                return Err(WorkflowError::invalid(
                    "webhook workflows require one Webhook Trigger, no Start, and at most one End",
                ));
            }
            return Ok(());
        }
        if !matches!((starts.len(), ends), (0, 0) | (1, 1)) {
            return Err(WorkflowError::invalid(
                "workflows with a Start require exactly one Start and one End",
            ));
        }
        let Some(start) = starts.first() else {
            return Ok(());
        };
        let NodeKind::Start(definition) = &start.kind else {
            unreachable!("filtered on Start");
        };
        let end = self
            .nodes
            .values()
            .find_map(|node| match &node.kind {
                NodeKind::End(definition) => Some(definition),
                _ => None,
            })
            .expect("checked pair");
        let start_external = definition.source == StartSource::ExternalAgent;
        let end_external = end.target == EndTarget::ExternalAgent;
        if start_external != end_external {
            return Err(WorkflowError::invalid(
                "Start and End must use the same channel (external agent or chat)",
            ));
        }
        if definition.inputs.is_empty() {
            return Err(WorkflowError::invalid(format!(
                "{}: Start declares no inputs",
                start.title
            )));
        }
        let mut kinds = BTreeSet::new();
        let mut names = BTreeSet::new();
        for input in &definition.inputs {
            if input.name.trim().is_empty() {
                return Err(WorkflowError::invalid(format!(
                    "{}: Start input names must not be empty",
                    start.title
                )));
            }
            if !kinds.insert(input.kind) {
                return Err(WorkflowError::invalid(format!(
                    "{}: Start declares more than one {} input",
                    start.title,
                    input.kind.label()
                )));
            }
            if !names.insert(input.name.trim().to_lowercase()) {
                return Err(WorkflowError::invalid("Start input names must be unique"));
            }
        }
        Ok(())
    }

    fn validate_sections(&self) -> Result<(), WorkflowError> {
        let mut names = BTreeSet::new();
        for section in self.sections.values() {
            if section.name.trim().is_empty() {
                return Err(WorkflowError::invalid(format!(
                    "section {} requires a name",
                    section.id.0
                )));
            }
            if !names.insert(section.name.to_lowercase()) {
                return Err(WorkflowError::invalid(format!(
                    "section names must be unique: {}",
                    section.name
                )));
            }
            if section.rect.width <= 0.0
                || section.rect.height <= 0.0
                || !section.rect.width.is_finite()
                || !section.rect.height.is_finite()
            {
                return Err(WorkflowError::invalid(format!(
                    "{}: section width and height must be greater than zero",
                    section.name
                )));
            }
        }
        for node in self.nodes.values() {
            let centre = Point {
                x: node.position.x + NODE_WIDTH / 2.0,
                y: node.position.y + NODE_HEIGHT / 2.0,
            };
            if self
                .sections
                .values()
                .filter(|section| contains_point(section.rect, centre))
                .count()
                > 1
            {
                return Err(WorkflowError::invalid(format!(
                    "{} sits in more than one section; move it or resize the sections",
                    node.title
                )));
            }
        }
        Ok(())
    }

    fn validate_policy(&self) -> Result<(), WorkflowError> {
        let policy = &self.policy;
        if policy.max_tasks_per_run == 0 || policy.max_delegation_depth == 0 {
            return Err(WorkflowError::invalid(
                "task limit and delegation depth must be nonzero",
            ));
        }
        let identifier = regex::Regex::new(r"^[A-Za-z0-9_-]{1,64}$").expect("identifier regex");
        let mut ids = BTreeSet::new();
        for rule in &policy.rules {
            if !identifier.is_match(&rule.id) {
                return Err(WorkflowError::invalid(format!(
                    "policy rule id must match ^[A-Za-z0-9_-]{{1,64}}$: {}",
                    rule.id
                )));
            }
            if !ids.insert(rule.id.clone()) {
                return Err(WorkflowError::invalid(format!(
                    "duplicate policy rule id: {}",
                    rule.id
                )));
            }
            if !rule.argument_schema.is_object() {
                return Err(WorkflowError::invalid(format!(
                    "policy rule {} argument schema must be an object",
                    rule.id
                )));
            }
            jsonschema::validator_for(&rule.argument_schema).map_err(|error| {
                WorkflowError::invalid(format!(
                    "policy rule {} has invalid argument schema: {error}",
                    rule.id
                ))
            })?;
        }
        for node in self.nodes.values() {
            if let NodeKind::Agent(agent) = &node.kind {
                if matches!(agent.mode, AgentMode::External | AgentMode::Orchestrator)
                    && !identifier.is_match(&agent.agent_id)
                {
                    return Err(WorkflowError::invalid(format!(
                        "{}: agent id must match ^[A-Za-z0-9_-]{{1,64}}$",
                        node.title
                    )));
                }
                if agent.mode == AgentMode::Embedded
                    && (agent.start != StartPolicy::Immediate
                        || agent.reviews.plan != ReviewMode::Off
                        || agent.reviews.diff != ReviewMode::Off)
                {
                    return Err(WorkflowError::invalid(format!(
                        "{}: embedded agents require immediate start and review off",
                        node.title
                    )));
                }
                agent
                    .reviews
                    .validate()
                    .map_err(|error| WorkflowError::invalid(format!("{}: {error}", node.title)))?;

                if let Some(acp) = &agent.acp {
                    if agent.mode != AgentMode::Embedded {
                        return Err(WorkflowError::invalid(format!(
                            "{}: ACP transport requires an embedded agent",
                            node.title
                        )));
                    }
                    if agent.route.enabled {
                        return Err(WorkflowError::invalid(format!(
                            "{}: ACP transport does not use OpenAI route policy",
                            node.title
                        )));
                    }
                    acp.validate().map_err(WorkflowError::invalid)?;
                }
                let mut seen_tiers = BTreeSet::new();
                let mut seen_model_ids = BTreeSet::new();
                for target in &agent.model_targets {
                    if !seen_tiers.insert(target.tier) {
                        return Err(WorkflowError::invalid(format!(
                            "{}: at most one route target is allowed per tier",
                            node.title
                        )));
                    }
                    if target.model_id == agent.efficient_model
                        || target.model_id == agent.capable_model
                        || !seen_model_ids.insert(target.model_id.clone())
                    {
                        return Err(WorkflowError::invalid(format!(
                            "{}: route target model id '{}' must be unique and differ from base model IDs",
                            node.title, target.model_id
                        )));
                    }
                    target.validate().map_err(|error| {
                        WorkflowError::invalid(format!(
                            "{}: route target '{}': {error}",
                            node.title, target.model_id
                        ))
                    })?;
                }
            }
            if let NodeKind::AgentGroup(group) = &node.kind {
                group
                    .reviews
                    .validate()
                    .map_err(|error| WorkflowError::invalid(format!("{}: {error}", node.title)))?;
                for member in &group.members {
                    if !identifier.is_match(&member.agent_id) {
                        return Err(WorkflowError::invalid(format!(
                            "{}: group agent id must match ^[A-Za-z0-9_-]{{1,64}}$",
                            node.title
                        )));
                    }
                    if member.instructions.trim().is_empty() {
                        return Err(WorkflowError::invalid(format!(
                            "{}: group member instructions must not be empty",
                            node.title
                        )));
                    }
                }
            }
        }
        Ok(())
    }

    pub fn topological_order(&self) -> Result<Vec<NodeId>, WorkflowError> {
        let mut indegree: BTreeMap<NodeId, usize> = self.nodes.keys().map(|id| (*id, 0)).collect();
        let mut outgoing: BTreeMap<NodeId, Vec<NodeId>> =
            self.nodes.keys().map(|id| (*id, Vec::new())).collect();
        for edge in &self.edges {
            let Some(count) = indegree.get_mut(&edge.to) else {
                return Err(WorkflowError::invalid("edge references unknown node"));
            };
            *count += 1;
            outgoing.entry(edge.from).or_default().push(edge.to);
        }
        let mut ready = std::collections::BinaryHeap::new();
        for (id, count) in &indegree {
            if *count == 0 {
                ready.push(std::cmp::Reverse(*id));
            }
        }
        let mut order = Vec::with_capacity(self.nodes.len());
        while let Some(std::cmp::Reverse(id)) = ready.pop() {
            order.push(id);
            for next in outgoing.get(&id).cloned().unwrap_or_default() {
                let Some(next_count) = indegree.get_mut(&next) else {
                    return Err(WorkflowError::invalid("edge references unknown node"));
                };
                *next_count -= 1;
                if *next_count == 0 {
                    ready.push(std::cmp::Reverse(next));
                }
            }
        }
        if order.len() != self.nodes.len() {
            return Err(WorkflowError::invalid("workflow contains a cycle"));
        }
        Ok(order)
    }

    fn unique_title(&self, base: &str) -> String {
        let base = if base.trim().is_empty() {
            "Node"
        } else {
            base.trim()
        };
        let existing: BTreeSet<String> = self
            .nodes
            .values()
            .map(|node| node.title.to_lowercase())
            .collect();
        if !existing.contains(&base.to_lowercase()) {
            return base.to_owned();
        }
        (2_u64..)
            .find_map(|suffix| {
                let candidate = format!("{base} {suffix}");
                (!existing.contains(&candidate.to_lowercase())).then_some(candidate)
            })
            .expect("u64 title suffix exhausted")
    }

    fn can_reach(&self, start: NodeId, target: NodeId) -> bool {
        let mut stack = vec![start];
        let mut visited = BTreeSet::new();
        while let Some(current) = stack.pop() {
            if current == target {
                return true;
            }
            if !visited.insert(current) {
                continue;
            }
            stack.extend(
                self.edges
                    .iter()
                    .filter(|edge| edge.from == current)
                    .map(|edge| edge.to),
            );
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn source(workflow: &mut Workflow) -> NodeId {
        workflow.add_node(
            NodeKind::Chat {
                text: "hello".into(),
            },
            Point::default(),
            None,
        )
    }

    fn output(workflow: &mut Workflow) -> NodeId {
        workflow.add_node(NodeKind::TextOutput, Point { x: 160.0, y: 0.0 }, None)
    }
    fn orchestrator_workflow() -> Workflow {
        let mut workflow = Workflow::default();
        let chat = source(&mut workflow);
        let coordinator = workflow.add_node(
            NodeKind::Agent(AgentDefinition {
                agent_id: "orchestrator".into(),
                mode: AgentMode::Orchestrator,
                system_prompt: "coordinate".into(),
                ..AgentDefinition::default()
            }),
            Point { x: 160.0, y: 0.0 },
            None,
        );
        workflow.add_node(
            NodeKind::Agent(AgentDefinition {
                agent_id: "researcher".into(),
                mode: AgentMode::External,
                system_prompt: "research".into(),
                ..AgentDefinition::default()
            }),
            Point { x: 0.0, y: 160.0 },
            None,
        );
        let output = output(&mut workflow);
        workflow
            .connect(chat, PortId::Out, coordinator, PortId::In)
            .expect("coordinator input");
        workflow
            .connect(coordinator, PortId::Out, output, PortId::In)
            .expect("coordinator output");
        workflow
    }

    #[test]
    fn agent_starter_builds_valid_default_deny_workflow() {
        let workflow = Workflow::agent_starter();
        assert_eq!(workflow.name, "Agent assistant");
        assert_eq!(workflow.nodes.len(), 3);
        assert_eq!(workflow.edges.len(), 2);
        assert_eq!(workflow.policy, WorkflowPolicy::default());
        assert_eq!(workflow.policy.default_effect, DefaultEffect::Deny);

        let chat = workflow
            .nodes
            .values()
            .find(|node| matches!(node.kind, NodeKind::Chat { .. }))
            .expect("chat node");
        assert_eq!(chat.position, Point { x: 0.0, y: 0.0 });
        assert!(matches!(&chat.kind, NodeKind::Chat { text } if text.is_empty()));

        let agent = workflow
            .nodes
            .values()
            .find(|node| matches!(node.kind, NodeKind::Agent(_)))
            .expect("agent node");
        assert_eq!(agent.position, Point { x: 280.0, y: 0.0 });
        assert!(matches!(
            &agent.kind,
            NodeKind::Agent(definition)
                if definition.agent_id == "assistant" && definition.mode == AgentMode::External
        ));

        let output = workflow
            .nodes
            .values()
            .find(|node| matches!(node.kind, NodeKind::TextOutput))
            .expect("output node");
        assert_eq!(output.position, Point { x: 560.0, y: 0.0 });

        assert!(workflow.edges.contains(&Edge {
            from: chat.id,
            from_port: PortId::Out,
            to: agent.id,
            to_port: PortId::In,
        }));
        assert!(workflow.edges.contains(&Edge {
            from: agent.id,
            from_port: PortId::Out,
            to: output.id,
            to_port: PortId::In,
        }));

        let temp_dir = tempfile::tempdir().expect("tempdir");
        crate::run::validate_for_run(&workflow, temp_dir.path())
            .expect("starter validates for run");
    }

    #[test]
    fn connects_compatible_edges() {
        let mut workflow = Workflow::default();
        let from = source(&mut workflow);
        let to = output(&mut workflow);
        workflow
            .connect(from, PortId::Out, to, PortId::In)
            .expect("connect");
        assert_eq!(workflow.edges.len(), 1);
        workflow.validate().expect("valid");
    }

    #[test]
    fn decision_outputs_track_the_configured_options() {
        let ports = NodeKind::Decision(DecisionDefinition::default()).outputs();
        assert_eq!(
            ports.iter().map(|port| port.id).collect::<Vec<_>>(),
            vec![PortId::Branch(0), PortId::Branch(1), PortId::Response]
        );
        let mut definition = DecisionDefinition::default();
        definition.options.push(DecisionOption {
            id: "escalate".into(),
            description: String::new(),
        });
        definition.options.push(DecisionOption {
            id: "archive".into(),
            description: String::new(),
        });
        let ports = NodeKind::Decision(definition).outputs();
        assert_eq!(ports.len(), 5);
        assert_eq!(ports.last().map(|port| port.id), Some(PortId::Response));
        let mut logic = DecisionDefinition::default();
        logic.mode = DecisionMode::Logic;
        let ports = NodeKind::Decision(logic).outputs();
        assert_eq!(
            ports.iter().map(|port| port.id).collect::<Vec<_>>(),
            vec![
                PortId::Branch(0),
                PortId::Branch(1),
                PortId::Decision,
                PortId::Response,
            ]
        );
    }

    #[test]
    fn removing_a_decision_option_rewires_edges_rules_and_fallback() {
        let mut workflow = Workflow::default();
        let mut definition = DecisionDefinition::default();
        definition.options.push(DecisionOption {
            id: "escalate".into(),
            description: String::new(),
        });
        definition.rules = vec![
            DecisionRule {
                predicate: Predicate::Contains("keep".into()),
                option: "approve".into(),
            },
            DecisionRule {
                predicate: Predicate::Contains("remove".into()),
                option: "revise".into(),
            },
        ];
        definition.fallback = "revise".into();
        let decision = workflow.add_node(NodeKind::Decision(definition), Point::default(), None);
        let approve_output = output(&mut workflow);
        let revise_output = output(&mut workflow);
        let escalate_output = output(&mut workflow);
        for (port, sink) in [
            (PortId::Branch(0), approve_output),
            (PortId::Branch(1), revise_output),
            (PortId::Branch(2), escalate_output),
        ] {
            workflow
                .connect(decision, port, sink, PortId::In)
                .expect("connect branch");
        }

        assert!(workflow.remove_decision_option(decision, 1));
        workflow.validate().expect("rewired workflow validates");
        assert!(
            !workflow
                .edges
                .iter()
                .any(|edge| edge.from == decision && edge.to == revise_output)
        );
        assert!(workflow.edges.iter().any(|edge| {
            edge.from == decision
                && edge.to == escalate_output
                && edge.from_port == PortId::Branch(1)
        }));
        assert!(
            !workflow
                .edges
                .iter()
                .any(|edge| edge.from == decision && edge.from_port == PortId::Branch(2))
        );
        let NodeKind::Decision(definition) = &workflow.nodes.get(&decision).expect("decision").kind
        else {
            panic!("decision node")
        };
        assert_eq!(definition.options.len(), 2);
        assert_eq!(definition.rules.len(), 1);
        assert_eq!(definition.rules[0].option, "approve");
        assert_eq!(definition.fallback, "approve");

        let before = workflow.clone();
        assert!(!workflow.remove_decision_option(decision, 0));
        assert_eq!(workflow, before);
    }

    #[test]
    fn renaming_a_decision_option_repoints_rules_and_fallback() {
        let mut workflow = Workflow::default();
        let decision = workflow.add_node(
            NodeKind::Decision(DecisionDefinition {
                rules: vec![DecisionRule {
                    predicate: Predicate::Contains("revise".into()),
                    option: "revise".into(),
                }],
                fallback: "revise".into(),
                ..DecisionDefinition::default()
            }),
            Point::default(),
            None,
        );
        assert!(workflow.rename_decision_option(decision, 1, "rework".into()));
        let NodeKind::Decision(definition) = &workflow.nodes.get(&decision).expect("decision").kind
        else {
            panic!("decision node")
        };
        assert_eq!(definition.options[1].id, "rework");
        assert_eq!(definition.rules[0].option, "rework");
        assert_eq!(definition.fallback, "rework");
    }

    #[test]
    fn validate_rejects_an_edge_from_a_branch_port_the_block_does_not_have() {
        let mut workflow = Workflow::default();
        let decision = workflow.add_node(
            NodeKind::Decision(DecisionDefinition::default()),
            Point::default(),
            None,
        );
        let sink = output(&mut workflow);
        workflow.edges.push(Edge {
            from: decision,
            from_port: PortId::Branch(2),
            to: sink,
            to_port: PortId::In,
        });
        let error = workflow
            .validate()
            .expect_err("invalid branch edge")
            .to_string();
        assert!(error.contains("has no output port"), "{error}");
    }

    #[test]
    fn tool_connections_only_reach_agent_tools_port() {
        let mut workflow = Workflow::default();
        let tool = workflow.add_node(
            NodeKind::Tool(CommandTool::default()),
            Point::default(),
            None,
        );
        let agent = workflow.add_node(
            NodeKind::Agent(AgentDefinition::default()),
            Point { x: 160.0, y: 0.0 },
            None,
        );
        let text_output = output(&mut workflow);

        workflow
            .connect(tool, PortId::Tools, agent, PortId::Tools)
            .expect("tool to agent");
        let error = workflow
            .connect(tool, PortId::Tools, text_output, PortId::In)
            .unwrap_err();
        assert!(error.to_string().contains("incompatible"));
        assert_eq!(workflow.edges.len(), 1);
    }

    #[test]
    fn start_end_and_sections_validate() {
        let mut workflow = Workflow::default();
        let start = workflow.add_node(
            NodeKind::Start(StartDefinition::default()),
            Point::default(),
            None,
        );
        workflow.add_node(
            NodeKind::End(EndDefinition::default()),
            Point { x: 320.0, y: 0.0 },
            None,
        );
        workflow.validate().expect("Start and End validate");
        assert_eq!(
            serde_json::to_value(&workflow.nodes[&start].kind).expect("serialize Start")["kind"],
            "start",
            "Start keeps its own kind tag"
        );

        assert!(workflow.remove_node(start));
        let error = workflow
            .validate()
            .expect_err("a lone End is not a workflow shape");
        assert_eq!(
            error.to_string(),
            "workflows with a Start require exactly one Start and one End"
        );

        let start = workflow.add_node(
            NodeKind::Start(StartDefinition {
                source: StartSource::Chat,
                ..StartDefinition::default()
            }),
            Point::default(),
            None,
        );
        assert_eq!(
            workflow.validate().expect_err("mixed channels").to_string(),
            "Start and End must use the same channel (external agent or chat)"
        );
        for node in workflow.nodes.values_mut() {
            if let NodeKind::End(definition) = &mut node.kind {
                definition.target = EndTarget::Chat;
            }
        }
        workflow.validate().expect("chat Start with chat End");

        {
            let NodeKind::Start(definition) =
                &mut workflow.nodes.get_mut(&start).expect("start").kind
            else {
                unreachable!()
            };
            definition.inputs.push(StartInput {
                kind: StartInputKind::Text,
                name: "another".to_owned(),
                required: false,
            });
        }
        assert_eq!(
            workflow
                .validate()
                .expect_err("one input per kind")
                .to_string(),
            "Start: Start declares more than one Text input"
        );
        {
            let NodeKind::Start(definition) =
                &mut workflow.nodes.get_mut(&start).expect("start").kind
            else {
                unreachable!()
            };
            definition.inputs.truncate(1);
            definition.inputs.push(StartInput {
                kind: StartInputKind::Json,
                name: String::new(),
                required: false,
            });
        }
        assert!(
            workflow
                .validate()
                .expect_err("empty input name")
                .to_string()
                .contains("Start input names must not be empty")
        );
        {
            let NodeKind::Start(definition) =
                &mut workflow.nodes.get_mut(&start).expect("start").kind
            else {
                unreachable!()
            };
            definition.inputs[1].name = "INPUT".to_owned();
        }
        assert_eq!(
            workflow
                .validate()
                .expect_err("duplicate names")
                .to_string(),
            "Start input names must be unique"
        );
        {
            let NodeKind::Start(definition) =
                &mut workflow.nodes.get_mut(&start).expect("start").kind
            else {
                unreachable!()
            };
            definition.inputs.truncate(1);
        }

        workflow.validate().expect("no sections validates");
        let first = workflow.add_section(
            "Prepare",
            Rect {
                x: 0.0,
                y: 0.0,
                width: 400.0,
                height: 300.0,
            },
        );
        workflow.validate().expect("one section validates");
        let second = workflow.add_section(
            "prepare",
            Rect {
                x: 900.0,
                y: 900.0,
                width: 400.0,
                height: 300.0,
            },
        );
        assert_ne!(first, second);
        workflow.validate().expect("created names are deduplicated");
        workflow.set_section_name(second, "prepare");
        assert_eq!(
            workflow
                .validate()
                .expect_err("duplicate section names")
                .to_string(),
            "section names must be unique: prepare"
        );
        workflow.set_section_name(second, "Publish");
        workflow.set_section_rect(
            first,
            Rect {
                x: 0.0,
                y: 0.0,
                width: 0.0,
                height: 300.0,
            },
        );
        assert!(
            workflow
                .validate()
                .expect_err("empty rect")
                .to_string()
                .contains("section width and height must be greater than zero")
        );
    }

    #[test]
    fn section_membership_is_geometric_and_unambiguous() {
        let mut workflow = Workflow::default();
        let inside = workflow.add_node(
            NodeKind::Chat {
                text: "inside".into(),
            },
            Point { x: 40.0, y: 40.0 },
            Some("Inside"),
        );
        let outside = workflow.add_node(
            NodeKind::Chat {
                text: "outside".into(),
            },
            Point { x: 300.0, y: 40.0 },
            Some("Outside"),
        );
        let edge_case = workflow.add_node(
            NodeKind::Chat {
                text: "edge".into(),
            },
            Point { x: 100.0, y: 40.0 },
            Some("Edge"),
        );
        let section = workflow.add_section(
            "Draft",
            Rect {
                x: 0.0,
                y: 0.0,
                width: 300.0,
                height: 200.0,
            },
        );
        assert_eq!(workflow.section_of(inside), Some(section));
        // Membership uses the block centre, so a block whose body overlaps the
        // frame but whose centre is outside does not belong to it.
        assert_eq!(workflow.section_of(outside), None);
        assert_eq!(workflow.section_of(edge_case), Some(section));
        assert_eq!(workflow.section_members(section), vec![inside, edge_case]);
        assert_eq!(workflow.section_of(NodeId(999)), None);

        let downstream = workflow.add_section(
            "Review",
            Rect {
                x: 600.0,
                y: 0.0,
                width: 300.0,
                height: 200.0,
            },
        );
        let reviewer = workflow.add_node(
            NodeKind::TextOutput,
            Point { x: 640.0, y: 40.0 },
            Some("Reviewer"),
        );
        workflow
            .connect(inside, PortId::Out, reviewer, PortId::In)
            .expect("connect sections");
        assert_eq!(
            workflow.upstream_sections(downstream),
            BTreeSet::from([section])
        );
        assert!(workflow.upstream_sections(section).is_empty());
        let order = workflow.section_aware_order().expect("order");
        let position = |id: NodeId| order.iter().position(|node| *node == id).expect("ordered");
        assert!(
            position(edge_case) < position(reviewer),
            "every block of an upstream section runs before the section it feeds"
        );

        // A block inside two frames is ambiguous.
        let overlap = workflow.add_section(
            "Overlap",
            Rect {
                x: 160.0,
                y: 0.0,
                width: 400.0,
                height: 300.0,
            },
        );
        let error = workflow.validate().expect_err("ambiguous membership");
        assert!(
            error
                .to_string()
                .contains("Edge sits in more than one section; move it or resize the sections")
        );
        workflow.remove_section(overlap);
        workflow.validate().expect("unambiguous again");

        // Deleting a section keeps its blocks.
        assert!(workflow.remove_section(section));
        assert!(workflow.nodes.contains_key(&inside));
        assert_eq!(workflow.section_of(inside), None);
        assert!(workflow.validate().is_ok());
    }

    #[test]
    fn legacy_agent_boundary_kinds_decode_as_start_and_end() {
        for (legacy, expected) in [
            (
                serde_json::json!({ "kind": "agent_input" }),
                NodeKind::Start(StartDefinition::default()),
            ),
            (
                serde_json::json!({ "kind": "agent_output" }),
                NodeKind::End(EndDefinition::default()),
            ),
        ] {
            let node: Node = serde_json::from_value(serde_json::json!({
                "id": 7,
                "title": "Boundary",
                "position": { "x": 1.0, "y": 2.0 },
                "kind": legacy,
            }))
            .expect("legacy boundary node");
            assert_eq!(node.kind, expected);
            let blueprint: NodeBlueprint =
                serde_json::from_value(legacy).expect("legacy blueprint");
            assert_eq!(blueprint.kind, expected);
        }
    }

    #[test]
    fn start_and_end_ports_are_typed() {
        let start = NodeKind::Start(StartDefinition::default());
        assert!(start.inputs().is_empty());
        assert_eq!(
            start
                .outputs()
                .iter()
                .map(|port| (port.id, port.data_type))
                .collect::<Vec<_>>(),
            vec![
                (PortId::Out, DataType::Text),
                (PortId::File, DataType::Text),
                (PortId::Image, DataType::Image),
                (PortId::Data, DataType::Text),
            ]
        );
        assert_eq!(StartInputKind::Json.port(), PortId::Data);
        assert_eq!(StartInputKind::File.data_type(), DataType::Text);
        assert_eq!(StartInputKind::Image.data_type(), DataType::Image);
        let end = NodeKind::End(EndDefinition::default());
        assert_eq!(end.inputs().len(), 1);
        assert!(end.outputs().is_empty());
        assert_eq!(start.default_title(), "Start");
        assert_eq!(end.kind_label(), "End");
        assert_eq!(start.template_category(), "Input");
        assert_eq!(end.template_category(), "Output");
    }

    #[test]
    fn start_end_and_workflow_tool_ports_reach_only_compatible_endpoints() {
        let mut workflow = Workflow::default();
        let tool = workflow.add_node(
            NodeKind::WorkflowTool(WorkflowToolDefinition {
                name: "callable".into(),
                description: "callable workflow".into(),
                path: "child.forseti.json".into(),
            }),
            Point::default(),
            None,
        );
        let agent = workflow.add_node(
            NodeKind::Agent(AgentDefinition::default()),
            Point { x: 160.0, y: 0.0 },
            None,
        );
        let boundary_input = workflow.add_node(
            NodeKind::Start(StartDefinition::default()),
            Point { x: 320.0, y: 0.0 },
            None,
        );
        let boundary_output = workflow.add_node(
            NodeKind::End(EndDefinition::default()),
            Point { x: 480.0, y: 0.0 },
            None,
        );
        let text_output = output(&mut workflow);

        workflow
            .connect(tool, PortId::Tools, agent, PortId::Tools)
            .expect("workflow tool to agent");
        assert!(
            workflow
                .connect(tool, PortId::Tools, text_output, PortId::In)
                .is_err()
        );
        let chat = workflow.add_node(
            NodeKind::Chat {
                text: "hello".into(),
            },
            Point { x: 640.0, y: 0.0 },
            None,
        );
        assert!(
            workflow
                .connect(chat, PortId::Out, boundary_input, PortId::In)
                .is_err()
        );
        workflow
            .connect(chat, PortId::Out, boundary_output, PortId::In)
            .expect("text into End");
        assert!(
            workflow
                .connect(boundary_output, PortId::Out, text_output, PortId::In)
                .is_err()
        );
    }

    #[test]
    fn routed_agents_require_data_input_and_output_edges() {
        let mut workflow = Workflow::default();
        let from = source(&mut workflow);
        let agent = workflow.add_node(
            NodeKind::Agent(AgentDefinition {
                route: AgentRoute {
                    enabled: true,
                    ..AgentRoute::default()
                },
                ..AgentDefinition::default()
            }),
            Point::default(),
            None,
        );
        let to = output(&mut workflow);
        workflow
            .connect(from, PortId::Out, agent, PortId::In)
            .expect("input");
        let error = workflow.validate().expect_err("missing output");
        assert!(error.to_string().contains("input and output"));
        workflow
            .connect(agent, PortId::Out, to, PortId::In)
            .expect("output");
        workflow.validate().expect("routed graph");
    }

    #[test]
    fn routed_workflows_reject_external_agents_and_unrouted_agents() {
        let mut workflow = Workflow::default();
        let from = source(&mut workflow);
        let agent = workflow.add_node(
            NodeKind::Agent(AgentDefinition {
                mode: AgentMode::External,
                route: AgentRoute {
                    enabled: true,
                    ..AgentRoute::default()
                },
                ..AgentDefinition::default()
            }),
            Point::default(),
            None,
        );
        let to = output(&mut workflow);
        workflow
            .connect(from, PortId::Out, agent, PortId::In)
            .expect("input");
        workflow
            .connect(agent, PortId::Out, to, PortId::In)
            .expect("output");
        let error = workflow.validate().expect_err("external agent");
        assert!(error.to_string().contains("External MCP"));

        let mut workflow = Workflow::default();
        let from = source(&mut workflow);
        let routed = workflow.add_node(
            NodeKind::Agent(AgentDefinition {
                route: AgentRoute {
                    enabled: true,
                    ..AgentRoute::default()
                },
                ..AgentDefinition::default()
            }),
            Point::default(),
            None,
        );
        let unrouted = workflow.add_node(
            NodeKind::Agent(AgentDefinition::default()),
            Point::default(),
            None,
        );
        let to = output(&mut workflow);
        workflow
            .connect(from, PortId::Out, routed, PortId::In)
            .expect("input");
        workflow
            .connect(routed, PortId::Out, to, PortId::In)
            .expect("output");
        let error = workflow.validate().expect_err("unrouted agent");
        assert!(error.to_string().contains("every Agent"));
        assert!(workflow.nodes.contains_key(&unrouted));
    }

    #[test]
    fn routed_workflows_reject_agent_groups() {
        let mut workflow = Workflow::default();
        let from = source(&mut workflow);
        let agent = workflow.add_node(
            NodeKind::Agent(AgentDefinition {
                route: AgentRoute {
                    enabled: true,
                    ..AgentRoute::default()
                },
                ..AgentDefinition::default()
            }),
            Point::default(),
            None,
        );
        workflow.add_node(
            NodeKind::AgentGroup(AgentGroupDefinition {
                members: vec![AgentMember {
                    agent_id: "external".into(),
                    instructions: "work".into(),
                }],
                ..AgentGroupDefinition::default()
            }),
            Point::default(),
            None,
        );
        let to = output(&mut workflow);
        workflow
            .connect(from, PortId::Out, agent, PortId::In)
            .expect("input");
        workflow
            .connect(agent, PortId::Out, to, PortId::In)
            .expect("output");
        let error = workflow.validate().expect_err("agent group");
        assert!(error.to_string().contains("agent groups"));
    }

    #[test]
    fn agent_route_defaults_and_round_trips_through_serde() {
        let legacy: AgentDefinition = serde_json::from_value(json!({
            "base_url": "http://localhost/v1",
            "api_key_env": "",
            "efficient_model": "small",
            "capable_model": "large",
            "system_prompt": ""
        }))
        .expect("legacy agent");
        assert!(!legacy.route.enabled);
        let routed = AgentDefinition {
            route: AgentRoute {
                enabled: true,
                strategy: RouteStrategy::CapableOnly,
            },
            ..legacy
        };
        let encoded = serde_json::to_value(&routed).expect("serialize");
        let decoded: AgentDefinition = serde_json::from_value(encoded).expect("deserialize");
        assert_eq!(decoded, routed);
    }

    #[test]
    fn cycles_duplicate_and_bad_ids_are_rejected_without_mutation() {
        let mut workflow = Workflow::default();
        let a = source(&mut workflow);
        let logic = workflow.add_node(
            NodeKind::Logic {
                operation: LogicOperation::And,
            },
            Point::default(),
            None,
        );
        let conditional = workflow.add_node(
            NodeKind::Conditional {
                predicate: Predicate::IsTrue,
            },
            Point::default(),
            None,
        );
        workflow
            .connect(logic, PortId::Out, conditional, PortId::In)
            .expect("connect");

        let before = workflow.edges.clone();
        assert!(
            workflow
                .connect(conditional, PortId::Decision, logic, PortId::In)
                .is_err()
        );
        assert!(
            workflow
                .connect(logic, PortId::Out, conditional, PortId::In)
                .is_err()
        );
        assert!(
            workflow
                .connect(conditional, PortId::Decision, a, PortId::In)
                .is_err()
        );
        assert_eq!(workflow.edges, before);
    }

    #[test]
    fn duplicate_and_delete_use_fresh_identity_and_clean_edges() {
        let mut workflow = Workflow::default();
        let a = source(&mut workflow);
        let b = output(&mut workflow);
        workflow
            .connect(a, PortId::Out, b, PortId::In)
            .expect("connect");
        let duplicate = workflow.duplicate_node(a).expect("duplicate");
        assert_ne!(a, duplicate);
        assert!(
            workflow
                .edges
                .iter()
                .all(|edge| edge.from != duplicate && edge.to != duplicate)
        );
        assert!(workflow.remove_node(a));
        assert!(workflow.edges.is_empty());
    }

    #[test]
    fn orchestrator_mode_deserializes_and_legacy_mode_defaults_to_embedded() {
        let legacy: AgentDefinition = serde_json::from_value(json!({
            "base_url": "http://localhost/v1",
            "api_key_env": "",
            "efficient_model": "small",
            "capable_model": "large",
            "system_prompt": ""
        }))
        .expect("legacy agent");
        assert_eq!(legacy.mode, AgentMode::Embedded);

        let orchestrator = AgentDefinition {
            mode: AgentMode::Orchestrator,
            ..legacy
        };
        let encoded = serde_json::to_value(&orchestrator).expect("serialize orchestrator");
        assert_eq!(encoded["mode"], "orchestrator");
        let decoded: AgentDefinition =
            serde_json::from_value(encoded).expect("deserialize orchestrator");
        assert_eq!(decoded.mode, AgentMode::Orchestrator);
    }

    #[test]
    fn orchestrator_accepts_disconnected_external_worker_and_tool_edge() {
        let mut workflow = orchestrator_workflow();
        let worker = workflow
            .nodes
            .values()
            .find(|node| {
                matches!(&node.kind, NodeKind::Agent(agent) if agent.mode == AgentMode::External)
            })
            .expect("worker")
            .id;
        let tool = workflow.add_node(
            NodeKind::Tool(CommandTool::default()),
            Point { x: 0.0, y: 320.0 },
            None,
        );
        workflow
            .connect(tool, PortId::Tools, worker, PortId::Tools)
            .expect("worker tool edge");
        assert!(workflow.orchestrator_id().is_some());
        workflow.validate().expect("valid orchestrator workflow");
    }

    #[test]
    fn orchestrator_accepts_disconnected_agent_group_worker_pool() {
        let mut workflow = orchestrator_workflow();
        let worker = workflow
            .nodes
            .values()
            .find(|node| {
                matches!(&node.kind, NodeKind::Agent(agent) if agent.mode == AgentMode::External)
            })
            .expect("worker")
            .id;
        assert!(workflow.remove_node(worker));
        workflow.add_node(
            NodeKind::AgentGroup(AgentGroupDefinition {
                members: vec![
                    AgentMember {
                        agent_id: "researcher".into(),
                        instructions: "research".into(),
                    },
                    AgentMember {
                        agent_id: "reviewer".into(),
                        instructions: "review".into(),
                    },
                ],
                ..AgentGroupDefinition::default()
            }),
            Point { x: 0.0, y: 160.0 },
            None,
        );
        workflow.validate().expect("valid worker pool");
    }

    #[test]
    fn orchestrator_rejects_missing_duplicate_and_colliding_workers() {
        let mut missing = orchestrator_workflow();
        let worker = missing
            .nodes
            .values()
            .find(|node| {
                matches!(&node.kind, NodeKind::Agent(agent) if agent.mode == AgentMode::External)
            })
            .expect("worker")
            .id;
        assert!(missing.remove_node(worker));
        assert_eq!(
            missing.validate().expect_err("missing worker").to_string(),
            "orchestrator workflows require at least one external worker"
        );

        let mut duplicate = orchestrator_workflow();
        duplicate.add_node(
            NodeKind::AgentGroup(AgentGroupDefinition {
                members: vec![AgentMember {
                    agent_id: "researcher".into(),
                    instructions: "duplicate".into(),
                }],
                ..AgentGroupDefinition::default()
            }),
            Point { x: 0.0, y: 320.0 },
            None,
        );
        assert_eq!(
            duplicate
                .validate()
                .expect_err("duplicate worker")
                .to_string(),
            "orchestrator worker agent ids must be unique and differ from the coordinator"
        );

        let mut collision = orchestrator_workflow();
        collision.add_node(
            NodeKind::AgentGroup(AgentGroupDefinition {
                members: vec![AgentMember {
                    agent_id: "orchestrator".into(),
                    instructions: "collision".into(),
                }],
                ..AgentGroupDefinition::default()
            }),
            Point { x: 0.0, y: 320.0 },
            None,
        );
        assert_eq!(
            collision
                .validate()
                .expect_err("coordinator collision")
                .to_string(),
            "orchestrator worker agent ids must be unique and differ from the coordinator"
        );
    }

    #[test]
    fn orchestrator_rejects_embedded_agents_and_multiple_coordinators() {
        let mut embedded = orchestrator_workflow();
        embedded.add_node(
            NodeKind::Agent(AgentDefinition::default()),
            Point { x: 320.0, y: 160.0 },
            None,
        );
        assert_eq!(
            embedded.validate().expect_err("embedded agent").to_string(),
            "orchestrator workflows cannot contain embedded agents"
        );

        let mut multiple = orchestrator_workflow();
        multiple.add_node(
            NodeKind::Agent(AgentDefinition {
                agent_id: "second".into(),
                mode: AgentMode::Orchestrator,
                ..AgentDefinition::default()
            }),
            Point { x: 320.0, y: 160.0 },
            None,
        );
        assert_eq!(
            multiple
                .validate()
                .expect_err("multiple coordinators")
                .to_string(),
            "orchestrator workflows require exactly one orchestrator"
        );
    }

    #[test]
    fn orchestrator_requires_coordinator_data_input_and_output() {
        let mut missing_input = orchestrator_workflow();
        let coordinator = missing_input.orchestrator_id().expect("coordinator");
        missing_input
            .edges
            .retain(|edge| !(edge.to == coordinator && edge.to_port == PortId::In));
        assert!(
            missing_input
                .validate()
                .expect_err("missing input")
                .to_string()
                .contains("orchestrator requires a data input and output edge")
        );

        let mut missing_output = orchestrator_workflow();
        let coordinator = missing_output.orchestrator_id().expect("coordinator");
        missing_output
            .edges
            .retain(|edge| !(edge.from == coordinator && edge.from_port == PortId::Out));
        assert!(
            missing_output
                .validate()
                .expect_err("missing output")
                .to_string()
                .contains("orchestrator requires a data input and output edge")
        );
    }

    #[test]
    fn orchestrator_rejects_worker_data_edges() {
        let mut incoming = orchestrator_workflow();
        let chat = incoming
            .nodes
            .values()
            .find(|node| matches!(node.kind, NodeKind::Chat { .. }))
            .expect("chat")
            .id;
        let worker = incoming
            .nodes
            .values()
            .find(|node| {
                matches!(&node.kind, NodeKind::Agent(agent) if agent.mode == AgentMode::External)
            })
            .expect("worker")
            .id;
        incoming
            .connect(chat, PortId::Out, worker, PortId::In)
            .expect("worker input");
        assert!(
            incoming
                .validate()
                .expect_err("connected worker")
                .to_string()
                .contains("orchestrator workers must be disconnected from data edges")
        );

        let mut outgoing = orchestrator_workflow();
        let worker = outgoing
            .nodes
            .values()
            .find(|node| {
                matches!(&node.kind, NodeKind::Agent(agent) if agent.mode == AgentMode::External)
            })
            .expect("worker")
            .id;
        let extra_output = output(&mut outgoing);
        outgoing
            .connect(worker, PortId::Out, extra_output, PortId::In)
            .expect("worker output");
        assert!(
            outgoing
                .validate()
                .expect_err("connected worker")
                .to_string()
                .contains("orchestrator workers must be disconnected from data edges")
        );
    }

    #[test]
    fn contract_graph_invariants_are_enforced() {
        let mut valid = Workflow::default();
        let contract = valid.add_node(
            NodeKind::Contract(ContractDefinition {
                sections: vec![
                    ContractSection::Static("instructions".into()),
                    ContractSection::Skill("SKILL.md".into()),
                ],
                ..ContractDefinition::default()
            }),
            Point::default(),
            None,
        );
        let agent = valid.add_node(
            NodeKind::Agent(AgentDefinition::default()),
            Point { x: 200.0, y: 0.0 },
            None,
        );
        valid
            .connect(contract, PortId::Out, agent, PortId::In)
            .expect("Contract to Agent");
        valid.validate().expect("valid Contract graph");

        let mut missing_input = valid.clone();
        missing_input.edges.clear();
        if let Some(node) = missing_input.nodes.get_mut(&contract) {
            node.kind = NodeKind::Contract(ContractDefinition {
                sections: vec![ContractSection::Input],
                ..ContractDefinition::default()
            });
        }
        assert!(
            missing_input
                .validate()
                .expect_err("Input section without incoming text")
                .to_string()
                .contains("incoming text edge")
        );

        let mut multiple_outgoing = valid.clone();
        let output = multiple_outgoing.add_node(
            NodeKind::TextOutput,
            Point { x: 200.0, y: 160.0 },
            None,
        );
        multiple_outgoing
            .connect(contract, PortId::Out, output, PortId::In)
            .expect("second Contract output");
        assert!(
            multiple_outgoing
                .validate()
                .expect_err("multiple Contract outputs")
                .to_string()
                .contains("exactly one outgoing edge")
        );

        let mut static_with_input = valid.clone();
        if let Some(node) = static_with_input.nodes.get_mut(&contract) {
            node.kind = NodeKind::Contract(ContractDefinition {
                sections: vec![ContractSection::Static("instructions".into())],
                ..ContractDefinition::default()
            });
        }
        let source = static_with_input.add_node(
            NodeKind::Chat { text: "hello".into() },
            Point { x: -200.0, y: 0.0 },
            None,
        );
        static_with_input
            .connect(source, PortId::Out, contract, PortId::In)
            .expect("invalid static Contract input");
        assert!(
            static_with_input
                .validate()
                .expect_err("static Contract with input")
                .to_string()
                .contains("without Input")
        );
    }

    #[test]
    fn node_blueprint_only_contains_kind() {
        let blueprint = NodeBlueprint::new(NodeKind::CodeOutput {
            language: "rust".into(),
        });
        assert_eq!(
            blueprint.kind,
            NodeKind::CodeOutput {
                language: "rust".into()
            }
        );
        let json = serde_json::to_value(&blueprint).expect("serialize");
        assert_eq!(
            json,
            json!({ "kind": "code_output", "settings": { "language": "rust" } })
        );
    }
}
