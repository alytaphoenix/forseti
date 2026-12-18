use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::Arc,
};

use serde::{Deserialize, Serialize};

pub const WORKFLOW_FORMAT_VERSION: u32 = 4;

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
pub struct ReviewRequirements {
    pub plan: ReviewMode,
    pub diff: ReviewMode,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogicOperation {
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

impl Default for GithubPrDefinition {
    fn default() -> Self {
        Self {
            action: GithubPrAction::Create,
            gh_path: "gh".to_owned(),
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
    CodeStage(CodeStageDefinition),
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
}

impl NodeKind {
    pub fn default_for_kind(kind: &str) -> Self {
        match kind {
            "agent" => Self::Agent(AgentDefinition::default()),
            "agent-group" => Self::AgentGroup(AgentGroupDefinition::default()),
            "tool" => Self::Tool(CommandTool::default()),
            "start" => Self::Start(StartDefinition::default()),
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
            "code-stage" => Self::CodeStage(CodeStageDefinition::default()),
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
            | Self::Env { .. } => &[],
            Self::Agent(_) | Self::AgentGroup(_) => &AGENT_INPUTS,
            Self::CodeStage(_)
            | Self::FileRead { .. }
            | Self::FileCheck { .. }
            | Self::HttpRequest(_)
            | Self::JsonExtract { .. }
            | Self::FileWrite { .. }
            | Self::GithubPr(_)
            | Self::JiraIssue(_) => &TEXT_INPUTS,
            Self::Logic { .. } => &LOGIC_INPUTS,
            Self::Conditional { .. } => &ANY_INPUTS,
            Self::HumanGate { .. } => &ANY_INPUTS,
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
            Self::Image { .. } => &IMAGE_OUTPUTS,
            Self::Media { .. } => &FILE_OUTPUTS,
            Self::Agent(_) | Self::AgentGroup(_) => &TEXT_OUTPUTS,
            Self::Tool(_) | Self::WorkflowTool(_) => &TOOL_OUTPUTS,
            Self::Logic { .. } => &BOOLEAN_OUTPUTS,
            Self::Conditional { .. } => &CONDITIONAL_OUTPUTS,
            Self::HumanGate { .. } => &HUMAN_GATE_OUTPUTS,
            Self::CodeStage(_)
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
            | Self::End(_) => &[],
        }
    }

    pub fn input_port(&self, id: PortId) -> Option<&'static PortDef> {
        self.inputs().iter().find(|port| port.id == id)
    }

    pub fn output_port(&self, id: PortId) -> Option<&'static PortDef> {
        self.outputs().iter().find(|port| port.id == id)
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
                | Self::FileRead { .. }
                | Self::FileCheck { .. }
                | Self::HttpRequest(_)
                | Self::GithubPr(_)
                | Self::JiraIssue(_)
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
            Self::Agent(_) => "Switchyard Auto Agent",
            Self::AgentGroup(_) => "Agent Group",
            Self::Tool(_) => "Command Tool",
            Self::WorkflowTool(_) => "Workflow Tool",
            Self::Start(_) => "Start",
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
            Self::CodeStage(_) => "Code Stage",
            Self::FileRead { .. } => "File Read",
            Self::FileCheck { .. } => "File Check",
            Self::HttpRequest(_) => "HTTP Request",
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
            Self::Agent(_) => "Agent",
            Self::AgentGroup(_) => "Agent Group",
            Self::Tool(_) => "Tool",
            Self::WorkflowTool(_) => "Workflow",
            Self::Start(_) => "Start",
            Self::End(_) => "End",
            Self::Logic { .. } => "Logic",
            Self::Conditional { .. } => "Conditional",
            Self::HumanGate { .. } => "Human Gate",
            Self::CodeStage(_) => "Code",
            Self::FileRead { .. } | Self::FileCheck { .. } | Self::FileWrite { .. } => "File",
            Self::HttpRequest(_) => "HTTP",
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
            Self::Agent(_) | Self::AgentGroup(_) => "Agent",
            Self::Tool(_) | Self::WorkflowTool(_) => "Tool",
            Self::CodeStage(_)
            | Self::FileCheck { .. }
            | Self::HttpRequest(_)
            | Self::JsonExtract { .. }
            | Self::FileWrite { .. }
            | Self::GithubPr(_)
            | Self::JiraIssue(_) => "Pipeline",
            Self::Logic { .. } => "Logic",
            Self::Conditional { .. } | Self::HumanGate { .. } => "Control",
            Self::TextOutput
            | Self::CodeOutput { .. }
            | Self::ImageOutput
            | Self::MediaOutput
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
        }
    }
}

impl Workflow {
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
                if agent.mode == AgentMode::External && !identifier.is_match(&agent.agent_id) {
                    return Err(WorkflowError::invalid(format!(
                        "{}: agent id must match ^[A-Za-z0-9_-]{{1,64}}$",
                        node.title
                    )));
                }
                if agent.mode == AgentMode::Embedded
                    && (agent.start != StartPolicy::Immediate
                        || agent.reviews != ReviewRequirements::default())
                {
                    return Err(WorkflowError::invalid(format!(
                        "{}: embedded agents require immediate start and review off",
                        node.title
                    )));
                }
            }
            if let NodeKind::AgentGroup(group) = &node.kind {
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
