use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::Arc,
};

use iced::{Task, widget::text_editor};

use crate::{
    broker::Broker,
    conversation::{ConversationMessage, ConversationRecord},
    dispatch::RunServices,
    files,
    library::{self, LibraryFile, TemplateCatalog, TemplateId},
    model::{
        AgentMode, AgentSessionId, DecisionMode, DecisionOption, DecisionProvider, DecisionRule,
        DockView, Edge, EndTarget, FilePredicate, GitAction, GithubPrAction, GroupFlow, GroupId, HttpMethod,
        HumanGateParameter, JiraAction, LogicOperation, MAX_DECISION_OPTIONS, NodeId, NodeKind,
        Point, PortId, Predicate, Rect, ReviewMode, ReviewRequirements, RunId, SectionId,
        StartInput, StartInputKind, StartPolicy, StartSource, StartValues, TabId, TaskId, Value,
        Viewport, Workflow,
    },
    review::{ReviewAnchor, ReviewId, ReviewRecord},
    run::{NodeFailure, NodeOutput, PendingHuman, RunStatus, RunStep, Runner},
    store::{ApprovalRecord, CallRecord, RunRecord, Store},
    task::{GroupRecord, TaskRecord},
    ui,
};

#[derive(Debug, Clone)]
pub struct PendingApprovalView {
    pub approval: ApprovalRecord,
    pub call: CallRecord,
}

#[derive(Debug, Clone, Default)]
pub struct RuntimeSnapshot {
    pub runs: Vec<RunRecord>,
    pub owned_runs: BTreeMap<TabId, BTreeSet<RunId>>,
    pub activity: BTreeMap<RunId, crate::store::RunActivity>,
    pub dock_conversations: BTreeMap<AgentSessionId, ConversationRecord>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScheduleMode {
    Immediate,
    Manual,
    Scheduled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppRunStatus {
    Idle,
    Running,
    Waiting,
    WaitingForAgent,
    WaitingForTasks,
    Completed,
    Failed,
    Cancelled,
}

impl AppRunStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Idle => "Idle",
            Self::Running => "Running",
            Self::Waiting => "Waiting for human",
            Self::WaitingForAgent => "Waiting for agent",
            Self::WaitingForTasks => "Waiting for tasks",
            Self::Completed => "Completed",
            Self::Failed => "Failed",
            Self::Cancelled => "Cancelled",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PendingAction {
    CloseTab(TabId),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModalKind {
    Discard,
    Library,
    SaveTemplate,
    DeleteTemplate,
    DeleteSelection,
    NewWorkflow,
    Settings,
    Orchestrator,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppPage {
    Design,
    Activity,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesignPanel {
    Configure,
    Inputs,
    Results,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SidebarSection {
    Blocks,
    Outline,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActivitySection {
    Overview,
    Reviews,
    Audit,
    Connection,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsSection {
    Policy,
    Notifications,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyRuleDraft {
    pub id: String,
    pub agent_ids: String,
    pub tool_names: String,
    pub argument_schema: String,
    pub effect: crate::model::RuleEffect,
}

impl Default for PolicyRuleDraft {
    fn default() -> Self {
        Self {
            id: String::new(),
            agent_ids: String::new(),
            tool_names: String::new(),
            argument_schema: "{\"type\":\"object\"}".to_owned(),
            effect: crate::model::RuleEffect::RequireApproval,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolicyRuleField {
    Id,
    Agents,
    Tools,
    Schema,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewSubmission {
    Decision(ReviewId),
    Comment {
        review_id: ReviewId,
        body: String,
    },
    Reply {
        review_id: ReviewId,
        thread_id: uuid::Uuid,
        body: String,
    },
    Resolve {
        review_id: ReviewId,
        thread_id: uuid::Uuid,
    },
    Reassign {
        review_id: ReviewId,
        thread_id: uuid::Uuid,
        agent_id: String,
    },
}

fn split_selectors(value: &str) -> Vec<String> {
    value
        .split(',')
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .collect()
}

impl From<&crate::model::PolicyRule> for PolicyRuleDraft {
    fn from(rule: &crate::model::PolicyRule) -> Self {
        Self {
            id: rule.id.clone(),
            agent_ids: rule.agent_ids.join(", "),
            tool_names: rule.tool_names.join(", "),
            argument_schema: serde_json::to_string_pretty(&rule.argument_schema)
                .unwrap_or_else(|_| "{\"type\":\"object\"}".to_owned()),
            effect: rule.effect,
        }
    }
}

impl PolicyRuleDraft {
    pub fn to_policy_rule(&self) -> Result<crate::model::PolicyRule, String> {
        let schema_text = if self.argument_schema.trim().is_empty() {
            "{\"type\":\"object\"}"
        } else {
            self.argument_schema.trim()
        };
        let argument_schema = serde_json::from_str(schema_text)
            .map_err(|error| format!("invalid argument JSON Schema: {error}"))?;
        Ok(crate::model::PolicyRule {
            id: self.id.trim().to_owned(),
            agent_ids: split_selectors(&self.agent_ids),
            tool_names: split_selectors(&self.tool_names),
            argument_schema,
            effect: self.effect,
        })
    }
}

impl TryFrom<&PolicyRuleDraft> for crate::model::PolicyRule {
    type Error = String;

    fn try_from(draft: &PolicyRuleDraft) -> Result<Self, Self::Error> {
        draft.to_policy_rule()
    }
}

#[derive(Debug, Clone)]
pub struct SaveTemplateForm {
    pub name: String,
    pub description: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContractSectionKind {
    Static,
    Skill,
    Input,
}

impl ContractSectionKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Static => "Static",
            Self::Skill => "Skill",
            Self::Input => "Input",
        }
    }
}

fn contract_section_text(section: &crate::model::ContractSection) -> String {
    match section {
        crate::model::ContractSection::Static(text) => text.clone(),
        crate::model::ContractSection::Skill(path) => path.display().to_string(),
        crate::model::ContractSection::Input => String::new(),
    }
}

fn review_requirements_mut(
    kind: &mut NodeKind,
) -> Option<&mut crate::model::ReviewRequirements> {
    match kind {
        NodeKind::Agent(agent) => Some(&mut agent.reviews),
        NodeKind::AgentGroup(group) => Some(&mut group.reviews),
        NodeKind::Contract(contract) => Some(&mut contract.reviews),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentField {
    BaseUrl,
    ApiKeyEnv,
    EfficientModel,
    CapableModel,
    SystemPrompt,
    AcpCommand,
    AcpArgs,
    AcpTimeout,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelTargetMode {
    Default,
    Http,
    Acp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelTargetField {
    ModelId,
    HttpBaseUrl,
    HttpApiKeyEnv,
    AcpCommand,
    AcpArgs,
    AcpTimeout,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolField {
    Name,
    Description,
    Schema,
    Program,
    Timeout,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathField {
    Image,
    Media,
    ScopeRoot,
    Workflow,
    StagePath,
    StageWorkingDirectory,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopeLimit {
    MaxFileBytes,
    MaxTotalBytes,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowseKind {
    Image,
    Media,
    ScopeFile,
    ScopeDirectory,
    StageFile,
    WorkingDirectory,
    Workflow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PredicateKind {
    Contains,
    Equals,
    Matches,
    IsEmpty,
    IsTrue,
}

impl PredicateKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Contains => "Contains",
            Self::Equals => "Equals",
            Self::Matches => "Matches",
            Self::IsEmpty => "Is Empty",
            Self::IsTrue => "Is True",
        }
    }

    pub fn from_predicate(predicate: &Predicate) -> Self {
        match predicate {
            Predicate::Contains(_) => Self::Contains,
            Predicate::Equals(_) => Self::Equals,
            Predicate::Matches(_) => Self::Matches,
            Predicate::IsEmpty => Self::IsEmpty,
            Predicate::IsTrue => Self::IsTrue,
        }
    }
}

/// Inspector-editable field of a pipeline stage; each variant only applies to
/// the stage kinds that own it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StageField {
    Program,
    WorkingDirectory,
    Timeout,
    Path,
    MaxBytes,
    Url,
    Body,
    Pointer,
    EnvName,
    PredicatePattern,
    GhPath,
    GitPath,
    GitMessage,
    GitRemote,
    GitBranch,
    Repo,
    Reference,
    Title,
    Base,
    Head,
    Project,
    IssueKey,
    IssueType,
    Summary,
    Description,
    Email,
    TokenEnv,
    BaseUrl,
    DecisionEndpoint,
    DecisionApiKeyEnv,
    DecisionModel,
    DecisionInstructions,
    ContainerImage,
    ContainerCommand,
    ContainerWorkspace,
    WebhookPath,
    WebhookTokenEnv,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilePredicateKind {
    Exists,
    NotExists,
    Contains,
    Matches,
    IsEmpty,
}

impl FilePredicateKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Exists => "Exists",
            Self::NotExists => "Not Exists",
            Self::Contains => "Contains",
            Self::Matches => "Matches",
            Self::IsEmpty => "Is Empty",
        }
    }

    pub fn from_predicate(predicate: &FilePredicate) -> Self {
        match predicate {
            FilePredicate::Exists => Self::Exists,
            FilePredicate::NotExists => Self::NotExists,
            FilePredicate::Contains(_) => Self::Contains,
            FilePredicate::Matches(_) => Self::Matches,
            FilePredicate::IsEmpty => Self::IsEmpty,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HttpHeaderField {
    Name,
    Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GateParameterField {
    Name,
    Prompt,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecisionOptionField {
    Id,
    Description,
}

#[derive(Debug, Clone)]
pub enum Message {
    CanvasSelectNode(NodeId),
    CanvasSelectEdge(Edge),
    CanvasClearSelection,
    CanvasMoveNode(NodeId, Point),
    CanvasSetViewport(Viewport),
    CanvasConnect {
        from: NodeId,
        from_port: PortId,
        to: NodeId,
        to_port: PortId,
    },
    CanvasDeleteSelected,
    CanvasEscape,
    CancelDeleteSelection,
    ConfirmDeleteSelection,
    CloseActiveSurface,
    GlobalEvent(iced::Event),
    CanvasFit,
    CanvasZoomIn,
    CanvasZoomOut,
    AddSection,
    CanvasSelectSection(SectionId),
    CanvasMoveSection {
        id: SectionId,
        position: Point,
    },
    CanvasResizeSection {
        id: SectionId,
        rect: Rect,
    },
    SetSectionName(SectionId, String),
    FitSectionToContents(SectionId),
    DeleteSelectedSection,
    SetStartSource(NodeId, StartSource),
    AddStartInput(NodeId),
    RemoveStartInput(NodeId, usize),
    SetStartInputName(NodeId, usize, String),
    SetStartInputKind(NodeId, usize, StartInputKind),
    SetStartInputRequired(NodeId, usize, bool),
    SetEndTarget(NodeId, EndTarget),
    AddTemplate(TemplateId),
    DuplicateSelected,
    DisconnectEdge(Edge),
    NewTab,
    OpenNewWorkflow,
    CloseNewWorkflow,
    CreateBlankWorkflow,
    CreateAgentStarter,
    OpenWorkflow,
    SaveWorkflow,
    SaveWorkflowAs,
    SelectTab(TabId),
    SelectWorkflowTab(TabId),
    SelectDesignPanel(DesignPanel),
    SelectSidebarSection(SidebarSection),
    SidebarSearch(String),
    RenameWorkflow(String),
    ReviewFirstIssue,
    CloseTab(TabId),
    OpenDialogFinished(Option<PathBuf>, u64),
    SaveDialogFinished(TabId, Option<PathBuf>),
    WorkflowLoaded(PathBuf, u64, Result<Workflow, String>),
    WorkflowSaved(TabId, PathBuf, u64, Result<(), String>),
    ConfirmDiscard,
    ConfirmDiscardSave,
    CancelDiscard,
    ConversationDraft(String),
    ConversationAttach(StartInputKind),
    ConversationAttachFinished(TabId, StartInputKind, Option<PathBuf>),
    ConversationRemoveAttachment(StartInputKind),
    SendConversationMessage,
    NewConversation,
    SetNodeTitle(NodeId, String),
    ChatEdited(NodeId, text_editor::Action),
    ContractEdited(NodeId, usize, text_editor::Action),
    SetContractSectionText(NodeId, usize, String),
    SetNodePathString(NodeId, PathField, String),
    BrowseNodePath(NodeId, BrowseKind),
    BrowseFinished(TabId, NodeId, BrowseKind, Option<PathBuf>),
    SetAgentField(NodeId, AgentField, String),
    SetReviewer(NodeId, crate::model::ReviewerKind),
    SetReviewerAgent(NodeId, String),
    SetAgentRouteEnabled(NodeId, bool),
    SetAgentRouteStrategy(NodeId, crate::model::RouteStrategy),
    SetModelTargetMode(NodeId, crate::model::ModelTargetTier, ModelTargetMode),
    SetModelTargetField(
        NodeId,
        crate::model::ModelTargetTier,
        ModelTargetField,
        String,
    ),
    SetToolField(NodeId, ToolField, String),
    SetToolArg(NodeId, usize, String),
    AddToolArg(NodeId),
    RemoveToolArg(NodeId, usize),
    SetScopeLimit(NodeId, ScopeLimit, String),
    SetPredicateKind(NodeId, PredicateKind),
    SetConditionalPattern(NodeId, String),
    SetGateInstructions(NodeId, String),
    AddGateParameter(NodeId),
    RemoveGateParameter(NodeId, usize),
    SetGateParameter(NodeId, usize, GateParameterField, String),
    SetGateParameterRequired(NodeId, usize, bool),
    SetDecisionMode(NodeId, DecisionMode),
    SetDecisionLogicOperation(NodeId, LogicOperation),
    SetDecisionProvider(NodeId, DecisionProvider),
    AddDecisionOption(NodeId),
    RemoveDecisionOption(NodeId, usize),
    SetDecisionOption(NodeId, usize, DecisionOptionField, String),
    AddDecisionRule(NodeId),
    RemoveDecisionRule(NodeId, usize),
    SetDecisionRuleKind(NodeId, usize, PredicateKind),
    SetDecisionRulePattern(NodeId, usize, String),
    SetDecisionRuleOption(NodeId, usize, String),
    SetDecisionFallback(NodeId, String),
    SetHumanAnswer(NodeId, String, String),
    HumanDecisionFinished(TabId, RunId, NodeId, Result<(), String>),
    SetStageField(NodeId, StageField, String),
    SetHttpMethod(NodeId, HttpMethod),
    SetFilePredicateKind(NodeId, FilePredicateKind),
    AddCodeArg(NodeId),
    RemoveCodeArg(NodeId, usize),
    SetCodeArg(NodeId, usize, String),
    AddContainerArg(NodeId),
    RemoveContainerArg(NodeId, usize),
    SetContainerArg(NodeId, usize, String),
    AddContractSection(NodeId, crate::model::ContractSection),
    RemoveContractSection(NodeId, usize),
    MoveContractSectionUp(NodeId, usize),
    MoveContractSectionDown(NodeId, usize),
    SetContractSectionKind(NodeId, usize, ContractSectionKind),
    SetContractSkill(NodeId, usize, String),
    SetContractPlanReview(NodeId, ReviewMode),
    SetContractDiffReview(NodeId, ReviewMode),
    SetContractReviewer(NodeId, crate::model::ReviewerKind),
    SetContractReviewerAgent(NodeId, String),
    AddAgentSkill(NodeId),
    RemoveAgentSkill(NodeId, usize),
    SetAgentSkill(NodeId, usize, String),
    AddHttpHeader(NodeId),
    RemoveHttpHeader(NodeId, usize),
    SetHttpHeader(NodeId, usize, HttpHeaderField, String),
    SetGithubPrAction(NodeId, GithubPrAction),
    SetGithubPrDraft(NodeId, bool),
    SetGitAction(NodeId, GitAction),
    SetJiraAction(NodeId, JiraAction),
    SetCodeLanguage(NodeId, String),
    SetLogicOperation(NodeId, LogicOperation),
    OpenLibrary,
    OpenLibraryCategory(Option<String>),
    CloseLibrary,
    LibrarySearch(String),
    LibraryCategory(Option<String>),
    LibraryAdd(TemplateId),
    LibraryPin(TemplateId),
    LibraryUnpin(TemplateId),
    LibraryDuplicate(TemplateId),
    LibraryDeleteRequest(TemplateId),
    LibraryDeleteConfirm,
    LibraryDeleteCancel,
    LibrarySaveFinished(LibraryFile, u64, Result<(), String>),
    OpenSaveTemplate,
    SaveTemplateName(String),
    SaveTemplateDescription(String),
    ConfirmSaveTemplate,
    CancelSaveTemplate,
    StartRun,
    CancelRun,
    NodeFinished(TabId, u64, NodeId, Result<NodeOutput, NodeFailure>),
    HumanDecision(bool),
    OpenActivity,
    CloseActivity,
    SelectActivitySection(ActivitySection),
    OpenAttention(TabId, AttentionKind),
    CopyAgentCommand,
    CopyReviewArtifact(ReviewId),
    RuntimeTick,
    PumpFinished(RunId, Result<(), String>),
    RuntimeRefreshed(Result<RuntimeSnapshot, String>),
    SelectRun(RunId),
    SelectTask(TaskId),
    SelectGroup(GroupId),
    AttachRun(RunId),
    StartDeferredGroup(GroupId),
    CancelRuntimeRun(RunId),
    ChatDraft(String),
    SendChat,
    ChatSent(TabId, String, Result<(), String>),
    CommentDraft(String),
    DecisionNote(String),
    SelectReview(ReviewId),
    SetReviewAnchor(ReviewAnchor),
    AddReviewComment,
    ReplyDraft(String),
    ReassignDraft(String),
    SelectThread(uuid::Uuid),
    ReplyToThread {
        review_id: ReviewId,
        thread_id: uuid::Uuid,
    },
    ResolveThread {
        review_id: ReviewId,
        thread_id: uuid::Uuid,
    },
    ReassignThread {
        review_id: ReviewId,
        thread_id: uuid::Uuid,
    },
    ReviewDecision(ReviewId, bool),
    ReviewFinished(TabId, ReviewSubmission, Result<(), String>),
    ApproveCall(uuid::Uuid),
    RejectCall(uuid::Uuid),
    DecisionFinished(TabId, uuid::Uuid, Result<(), String>),
    DelegateTitle(String),
    DelegateInstructions(String),
    DelegateAgents(String),
    DelegateFlow(GroupFlow),
    DelegateSchedule(ScheduleMode),
    DelegateScheduleText(String),
    DelegatePlanReview(bool),
    DelegateDiffReview(bool),
    SubmitDelegation,
    DelegateWorker(String, bool),
    DelegationFinished(TabId, Result<(), String>),
    OpenSettings(SettingsSection),
    SelectSettingsSection(SettingsSection),
    CloseSettings,
    PolicyDefaultEffect(crate::model::DefaultEffect),
    PolicyMaxCalls(String),
    PolicyMaxTasks(String),
    PolicyDepth(String),
    PolicyAddRule,
    PolicyRemoveRule(usize),
    PolicyRuleText(usize, PolicyRuleField, String),
    PolicyRuleEffect(usize, crate::model::RuleEffect),
    ConfirmPolicy,
    SetAgentMode(NodeId, AgentMode),
    SetAgentAcpEnabled(NodeId, bool),
    SetAgentAcpAutoApprove(NodeId, bool),
    SetAgentAcpValiPreset(NodeId),
    SetAgentAcpVibePreset(NodeId),
    SetAgentId(NodeId, String),
    SetAgentStart(NodeId, StartPolicy),
    SetAgentSchedule(NodeId, String),
    SetPlanReview(NodeId, ReviewMode),
    SetDiffReview(NodeId, ReviewMode),
    AddGroupMember(NodeId),
    RemoveGroupMember(NodeId, usize),
    SetGroupMemberAgent(NodeId, usize, String),
    SetGroupMemberInstructions(NodeId, usize, String),
    SetGroupFlow(NodeId, GroupFlow),
    SetGroupStart(NodeId, StartPolicy),
    SetGroupSchedule(NodeId, String),
    SelectOutput(NodeId),
    CopyOutput(NodeId),
    SaveOutput(NodeId),
    SaveOutputTo(NodeId, PathBuf),
    OutputSaved(TabId, Result<Option<PathBuf>, String>),
    NotificationsSystem(bool),
    NotificationsWebhook(bool),
    NotificationsWebhookUrl(String),
    NotificationsWebhookTokenEnv(String),
    ConfirmNotifications,
    NewOrchestrator,
    CloseOrchestrator,
    OrchestratorName(String),
    OrchestratorCoordinator(String),
    OrchestratorAddWorker,
    OrchestratorRemoveWorker(usize),
    OrchestratorWorkerId(usize, String),
    OrchestratorWorkerInstructions(usize, String),
    OrchestratorPlanReview(bool),
    OrchestratorDiffReview(bool),
    ConfirmOrchestrator,
    ToggleDock,
    CloseDock,
    DockSideChanged(crate::settings::DockSide),
    DockPresentationChanged(crate::settings::DockPresentation),
    DockSidebarVisible(bool),
    DockSidebarSideChanged(crate::settings::DockSidebarSide),
    DockResized(iced::widget::pane_grid::ResizeEvent),
    DockNewSession(NodeId),
    DockSelectSession(AgentSessionId),
    DockSessionView(DockView),
    DockSessionRename(AgentSessionId, String),
    DockMoveSession(AgentSessionId, bool),
    DockRemoveSession(AgentSessionId),
    DockConfigureSession(AgentSessionId),
    DockDraft(String),
    DockSendTurn,
    SettingsSaveFinished(u64, Result<(), String>),
    NotificationDelivered(RunId, String, Result<(), String>),
    DismissError,
}

#[derive(Debug, Clone)]
struct WorkflowSaveSnapshot {
    revision: u64,
    workflow: Workflow,
    path: PathBuf,
}

#[derive(Debug, Clone)]
struct LibraryWriteSnapshot {
    sequence: u64,
    file: LibraryFile,
}

#[derive(Debug, Clone, Default)]
pub struct DockSessionState {
    pub conversation: Option<ConversationRecord>,
    pub running_run: Option<RunId>,
    pub selected_run: Option<RunId>,
    pub draft: String,
}

#[derive(Debug, Clone)]
pub struct OrchestratorWorkerRow {
    pub agent_id: String,
    pub instructions: String,
}

#[derive(Debug, Clone)]
pub struct OrchestratorForm {
    pub name: String,
    pub coordinator_id: String,
    pub workers: Vec<OrchestratorWorkerRow>,
    pub plan_review: bool,
    pub diff_review: bool,
    pub error: Option<String>,
}

impl Default for OrchestratorForm {
    fn default() -> Self {
        Self {
            name: "Orchestrator".to_owned(),
            coordinator_id: "orchestrator".to_owned(),
            workers: vec![OrchestratorWorkerRow {
                agent_id: "researcher".to_owned(),
                instructions: String::new(),
            }],
            plan_review: false,
            diff_review: false,
            error: None,
        }
    }
}

pub struct WorkflowTab {
    pub workflow: Workflow,
    pub current_path: Option<PathBuf>,
    pub dirty: bool,
    pub workflow_revision: u64,
    pub workflow_save_in_flight: bool,
    pub workflow_save_path: Option<PathBuf>,
    pending_workflow_save: Option<WorkflowSaveSnapshot>,
    pub save_intent: Option<PendingAction>,
    pub selected_node: Option<NodeId>,
    pub selected_edge: Option<Edge>,
    pub selected_section: Option<SectionId>,
    pub runner: Option<Runner>,
    pub services: Option<RunServices>,
    pub run_status: AppRunStatus,
    pub pending_human: Option<PendingHuman>,
    pub human_answers: BTreeMap<(RunId, NodeId), BTreeMap<String, String>>,
    pub human_decision_in_flight: Option<(RunId, NodeId)>,
    pub run_handle: Option<iced::task::Handle>,
    pub run_generation: u64,
    pub errors: Vec<String>,
    pub field_errors: BTreeMap<(NodeId, String), String>,
    pub design_panel: DesignPanel,
    pub activity_section: ActivitySection,
    pub inspector_drafts: BTreeMap<(NodeId, String), String>,
    pub schedule_drafts: BTreeMap<NodeId, String>,
    pub chat_contents: BTreeMap<NodeId, text_editor::Content>,
    pub contract_contents: BTreeMap<(NodeId, usize), text_editor::Content>,
    pub output_contents: BTreeMap<NodeId, text_editor::Content>,
    pub output_selected: Option<NodeId>,
    pub selected_run: Option<RunId>,
    pub selected_task: Option<TaskId>,
    pub selected_group: Option<GroupId>,
    pub runtime_tasks: Vec<TaskRecord>,
    pub runtime_groups: Vec<GroupRecord>,
    pub runtime_approvals: Vec<PendingApprovalView>,
    pub runtime_calls: Vec<CallRecord>,
    pub runtime_reviews: Vec<ReviewRecord>,
    pub runtime_audit: Vec<crate::store::AuditEvent>,
    pub runtime_error: Option<String>,
    pub action_notice: Option<String>,
    pub attached_run: Option<RunId>,
    pub owned_root_runs: BTreeSet<RunId>,
    pub chat_draft: String,
    pub chat_send_in_flight: bool,
    pub conversation: Option<ConversationRecord>,
    pub conversation_draft: String,
    pub conversation_attachments: Vec<(StartInputKind, PathBuf)>,
    pub comment_draft: String,
    pub decision_note: String,
    pub review_submission: Option<ReviewSubmission>,
    pub approval_in_flight: Option<uuid::Uuid>,
    pub selected_review: Option<ReviewId>,
    pub review_anchor: Option<ReviewAnchor>,
    pub reply_draft: String,
    pub reassign_draft: String,
    pub selected_thread: Option<uuid::Uuid>,
    pub delegate_title: String,
    pub delegate_instructions: String,
    pub delegate_agents: String,
    pub delegate_workers: BTreeSet<String>,
    pub delegate_flow: GroupFlow,
    pub delegate_schedule: ScheduleMode,
    pub delegate_schedule_text: String,
    pub delegate_plan_review: bool,
    pub delegate_diff_review: bool,
    pub policy_default_effect: crate::model::DefaultEffect,
    pub policy_max_calls: String,
    pub policy_max_tasks: String,
    pub policy_depth: String,
    pub policy_rules: Vec<PolicyRuleDraft>,
    pub notifications_system: bool,
    pub notifications_webhook_enabled: bool,
    pub notifications_webhook_url: String,
    pub notifications_webhook_token_env: String,
    pub dock_sessions: BTreeMap<AgentSessionId, DockSessionState>,
    pub selected_session: Option<AgentSessionId>,
}

impl WorkflowTab {
    pub fn new(workflow: Workflow, current_path: Option<PathBuf>) -> Self {
        let chat_contents = workflow
            .nodes
            .values()
            .filter_map(|node| match &node.kind {
                NodeKind::Chat { text } => Some((node.id, text_editor::Content::with_text(text))),
                _ => None,
            })
            .collect();
        let mut contract_contents = BTreeMap::new();
        for node in workflow.nodes.values() {
            if let NodeKind::Contract(contract) = &node.kind {
                for (index, section) in contract.sections.iter().enumerate() {
                    contract_contents.insert(
                        (node.id, index),
                        text_editor::Content::with_text(&contract_section_text(section)),
                    );
                }
            }
        }
        let output_selected = workflow
            .nodes
            .values()
            .find(|node| is_output(&node.kind))
            .map(|node| node.id);
        let notifications_system = workflow.notifications.system;
        let notifications_webhook_enabled = workflow.notifications.webhook_url.is_some();
        let notifications_webhook_url = workflow
            .notifications
            .webhook_url
            .clone()
            .unwrap_or_default();
        let notifications_webhook_token_env = workflow
            .notifications
            .webhook_token_env
            .clone()
            .unwrap_or_default();
        let policy_default_effect = workflow.policy.default_effect;
        let policy_max_calls = workflow
            .policy
            .max_calls_per_run
            .map(|value| value.to_string())
            .unwrap_or_default();
        let policy_max_tasks = workflow.policy.max_tasks_per_run.to_string();
        let policy_depth = workflow.policy.max_delegation_depth.to_string();
        let policy_rules = workflow
            .policy
            .rules
            .iter()
            .map(PolicyRuleDraft::from)
            .collect();
        Self {
            workflow,
            current_path,
            dirty: false,
            workflow_revision: 0,
            workflow_save_in_flight: false,
            workflow_save_path: None,
            pending_workflow_save: None,
            save_intent: None,
            selected_node: None,
            selected_edge: None,
            selected_section: None,
            runner: None,
            services: None,
            run_status: AppRunStatus::Idle,
            pending_human: None,
            human_answers: BTreeMap::new(),
            human_decision_in_flight: None,
            run_handle: None,
            run_generation: 0,
            errors: Vec::new(),
            field_errors: BTreeMap::new(),
            design_panel: DesignPanel::Configure,
            activity_section: ActivitySection::Overview,
            inspector_drafts: BTreeMap::new(),
            schedule_drafts: BTreeMap::new(),
            chat_contents,
            contract_contents,
            output_contents: BTreeMap::new(),
            output_selected,
            selected_run: None,
            selected_task: None,
            selected_group: None,
            runtime_tasks: Vec::new(),
            runtime_groups: Vec::new(),
            runtime_approvals: Vec::new(),
            runtime_calls: Vec::new(),
            runtime_reviews: Vec::new(),
            runtime_audit: Vec::new(),
            runtime_error: None,
            action_notice: None,
            attached_run: None,
            owned_root_runs: BTreeSet::new(),
            chat_draft: String::new(),
            chat_send_in_flight: false,
            conversation: None,
            conversation_draft: String::new(),
            conversation_attachments: Vec::new(),
            comment_draft: String::new(),
            decision_note: String::new(),
            review_submission: None,
            approval_in_flight: None,
            selected_review: None,
            review_anchor: None,
            reply_draft: String::new(),
            reassign_draft: String::new(),
            selected_thread: None,
            delegate_title: String::new(),
            delegate_instructions: String::new(),
            delegate_agents: String::new(),
            delegate_workers: BTreeSet::new(),
            delegate_flow: GroupFlow::Sequential,
            delegate_schedule: ScheduleMode::Immediate,
            delegate_schedule_text: String::new(),
            delegate_plan_review: false,
            delegate_diff_review: false,
            policy_default_effect,
            policy_max_calls,
            policy_max_tasks,
            policy_depth,
            policy_rules,
            notifications_system,
            notifications_webhook_enabled,
            notifications_webhook_url,
            notifications_webhook_token_env,
            dock_sessions: BTreeMap::new(),
            selected_session: None,
        }
    }

    pub fn run_active(&self) -> bool {
        matches!(
            self.run_status,
            AppRunStatus::Running
                | AppRunStatus::Waiting
                | AppRunStatus::WaitingForAgent
                | AppRunStatus::WaitingForTasks
        )
    }

    pub fn chat_start(&self) -> Option<crate::model::StartDefinition> {
        self.workflow
            .nodes
            .values()
            .find_map(|node| match &node.kind {
                NodeKind::Start(definition) if definition.source == StartSource::Chat => {
                    Some(definition.clone())
                }
                _ => None,
            })
    }

    pub fn selected_node_value(&self) -> Option<&crate::model::Node> {
        self.selected_node
            .and_then(|id| self.workflow.nodes.get(&id))
    }
}

pub struct Forseti {
    pub tabs: BTreeMap<TabId, WorkflowTab>,
    pub active_tab: TabId,
    pub next_tab_id: u64,
    pub modal: Option<ModalKind>,
    pub page: AppPage,
    pub sidebar_section: SidebarSection,
    pub settings_section: SettingsSection,
    pub settings_error: Option<String>,
    pub library_next_sequence: u64,
    pub library_write_in_flight: bool,
    pending_library_save: Option<LibraryWriteSnapshot>,
    pub library: TemplateCatalog,
    pub library_read_only: bool,
    pub library_error: Option<String>,
    pub library_path: PathBuf,
    pub library_search: String,
    pub sidebar_search: String,
    pub library_category: Option<String>,
    pub save_template_form: Option<SaveTemplateForm>,
    pub template_save_pending: bool,
    pub confirm_delete_template: Option<TemplateId>,
    pub pending_action: Option<PendingAction>,
    pub store: Option<Arc<Store>>,
    pub webhook: Option<crate::webhook::WebhookHandle>,
    pub database_path: PathBuf,
    pub runtime_runs: Vec<RunRecord>,
    pub refresh_in_flight: bool,
    pub pumps_in_flight: BTreeSet<RunId>,
    pub owned_runs: BTreeMap<TabId, BTreeSet<RunId>>,
    pub activity_by_run: BTreeMap<RunId, crate::store::RunActivity>,
    pub canvas_revision: u64,
    pub window_size: iced::Size,
    pub settings: crate::settings::Settings,
    pub settings_path: PathBuf,
    pub settings_next_sequence: u64,
    pub settings_save_in_flight: bool,
    pub settings_in_flight_seq: u64,
    pub settings_dirty: bool,
    pub dock_layout: crate::ui::dock::DockLayoutState,
    pub orchestrator_form: Option<OrchestratorForm>,
}

impl Forseti {
    pub fn active_tab(&self) -> &WorkflowTab {
        self.tabs
            .get(&self.active_tab)
            .expect("active workflow tab exists")
    }

    pub fn active_tab_mut(&mut self) -> &mut WorkflowTab {
        self.tabs
            .get_mut(&self.active_tab)
            .expect("active workflow tab exists")
    }

    pub fn tab(&self, id: TabId) -> Option<&WorkflowTab> {
        self.tabs.get(&id)
    }

    pub fn tab_mut(&mut self, id: TabId) -> Option<&mut WorkflowTab> {
        self.tabs.get_mut(&id)
    }

    pub fn append_tab(&mut self, workflow: Workflow, path: Option<PathBuf>) -> TabId {
        let id = TabId(self.next_tab_id);
        self.next_tab_id = self.next_tab_id.wrapping_add(1);
        self.tabs.insert(id, WorkflowTab::new(workflow, path));
        self.sync_tab_webhook(id);
        self.ensure_tab_dock_conversations(id);
        id
    }

    pub fn new_tab(&mut self) -> TabId {
        let id = self.append_tab(Workflow::default(), None);
        self.select_tab(id);
        id
    }

    pub fn select_tab(&mut self, id: TabId) {
        if self.tabs.contains_key(&id) {
            self.active_tab = id;
            self.bump_canvas();
        }
    }

    pub fn close_tab_now(&mut self, id: TabId) -> bool {
        if self.tabs.remove(&id).is_none() {
            return false;
        }
        if let Some(handle) = &self.webhook {
            handle.shared().remove(id);
        }
        self.owned_runs.remove(&id);
        self.pending_action = self
            .pending_action
            .filter(|action| *action != PendingAction::CloseTab(id));
        if self.tabs.is_empty() {
            let fresh = TabId(self.next_tab_id);
            self.next_tab_id = self.next_tab_id.wrapping_add(1);
            self.tabs
                .insert(fresh, WorkflowTab::new(Workflow::default(), None));
            self.active_tab = fresh;
            self.sync_tab_webhook(fresh);
        } else if !self.tabs.contains_key(&self.active_tab) {
            if let Some(next) = self.tabs.keys().find(|key| **key > id).copied() {
                self.active_tab = next;
            } else if let Some(last) = self.tabs.keys().next_back().copied() {
                self.active_tab = last;
            }
        }
        self.bump_canvas();
        true
    }

    pub fn chat_start(&self) -> Option<crate::model::StartDefinition> {
        self.active_tab().chat_start()
    }

    pub fn selected_is_attached(&self) -> bool {
        let tab = self.active_tab();
        tab.selected_run.is_some() && tab.selected_run == tab.attached_run
    }

    pub fn selected_is_owned(&self) -> bool {
        let tab = self.active_tab();
        let Some(selected) = tab.selected_run else {
            return false;
        };
        tab.attached_run == Some(selected)
            || self
                .owned_runs
                .get(&self.active_tab)
                .is_some_and(|runs| runs.contains(&selected))
            || tab.dock_sessions.values().any(|session| {
                session.selected_run == Some(selected) || session.running_run == Some(selected)
            })
    }

    pub fn visible_pending_human(&self) -> Option<(RunId, &PendingHuman)> {
        if let Some(pending) = self.durable_pending_human() {
            return Some(pending);
        }
        let tab = self.active_tab();
        let pending = tab.pending_human.as_ref()?;
        let run_id = tab.attached_run?;
        if self
            .owned_runs
            .get(&self.active_tab)
            .is_some_and(|owned| !owned.contains(&run_id))
        {
            return None;
        }
        Some((run_id, pending))
    }

    fn durable_pending_human(&self) -> Option<(RunId, &PendingHuman)> {
        let owned = self.owned_runs.get(&self.active_tab);
        let is_owned = |id: RunId| {
            owned.is_none_or(|set| set.contains(&id))
                || self.active_tab().attached_run == Some(id)
                || self.active_tab().owned_root_runs.contains(&id)
        };
        if let Some(selected) = self.active_tab().selected_run.filter(|id| is_owned(*id)) {
            if let Some(run) = self.runtime_runs.iter().find(|record| {
                record.id == selected && record.lifecycle == crate::store::RunLifecycle::Active
            }) {
                if let Some(pending) = run
                    .external_runner
                    .as_ref()
                    .and_then(|runner| runner.pending_human())
                {
                    return Some((run.id, pending));
                }
            }
        }
        self.runtime_runs.iter().find_map(|run| {
            if run.lifecycle != crate::store::RunLifecycle::Active || !is_owned(run.id) {
                return None;
            }
            run.external_runner
                .as_ref()
                .and_then(|runner| runner.pending_human())
                .map(|pending| (run.id, pending))
        })
    }

    pub fn attached_durable_active(&self) -> bool {
        self.selected_is_attached()
            && self.run_active()
            && self
                .active_tab()
                .attached_run
                .and_then(|id| self.runtime_runs.iter().find(|run| run.id == id))
                .is_some_and(|run| {
                    run.lifecycle == crate::store::RunLifecycle::Active
                        && run.external_runner.is_some()
                })
    }

    pub fn run_active(&self) -> bool {
        self.active_tab().run_active()
    }

    pub fn selected_node_value(&self) -> Option<&crate::model::Node> {
        self.active_tab()
            .selected_node
            .and_then(|id| self.active_tab().workflow.nodes.get(&id))
    }

    pub fn node_run(&self, id: NodeId) -> Option<&crate::run::NodeRun> {
        self.active_tab()
            .runner
            .as_ref()
            .and_then(|runner| runner.node_run(id))
    }

    pub fn draft(&self, id: NodeId, key: &str, fallback: impl Into<String>) -> String {
        self.active_tab()
            .inspector_drafts
            .get(&(id, key.to_owned()))
            .cloned()
            .unwrap_or_else(|| fallback.into())
    }

    pub fn draft_ref(&self, id: NodeId, key: &str) -> Option<&str> {
        self.active_tab()
            .inspector_drafts
            .get(&(id, key.to_owned()))
            .map(String::as_str)
    }

    pub fn field_error(&self, id: NodeId, key: &str) -> Option<&str> {
        self.active_tab()
            .field_errors
            .get(&(id, key.to_owned()))
            .map(String::as_str)
    }

    pub fn push_error(&mut self, message: impl Into<String>) {
        self.active_tab_mut().errors.push(message.into());
    }

    fn bump_canvas(&mut self) {
        self.canvas_revision = self.canvas_revision.wrapping_add(1);
    }

    fn mark_dirty(&mut self) {
        self.mark_tab_dirty(self.active_tab);
    }

    #[cfg(test)]
    fn replace_workflow(&mut self, workflow: Workflow, path: Option<PathBuf>) {
        let tab_id = self.active_tab;
        self.tabs.insert(tab_id, WorkflowTab::new(workflow, path));
        self.sync_tab_webhook(tab_id);
        self.bump_canvas();
    }

    fn mark_tab_dirty(&mut self, tab_id: TabId) {
        if let Some(tab) = self.tabs.get_mut(&tab_id) {
            tab.dirty = true;
            tab.workflow_revision = tab.workflow_revision.wrapping_add(1);
            if tab.workflow_save_in_flight {
                if let Some(path) = tab.workflow_save_path.clone() {
                    tab.pending_workflow_save = Some(WorkflowSaveSnapshot {
                        revision: tab.workflow_revision,
                        workflow: tab.workflow.clone(),
                        path,
                    });
                }
            }
        }
        self.bump_canvas();
        self.sync_tab_webhook(tab_id);
    }

    fn sync_tab_webhook(&self, tab_id: TabId) {
        if let (Some(handle), Some(tab)) = (&self.webhook, self.tabs.get(&tab_id)) {
            handle
                .shared()
                .update(tab_id, tab.workflow.clone(), tab.current_path.clone());
        }
    }

    fn push_tab_error(&mut self, tab_id: TabId, message: impl Into<String>) {
        if let Some(tab) = self.tabs.get_mut(&tab_id) {
            tab.errors.push(message.into());
        }
    }

    fn path_owned_by_other_tab(&self, tab_id: TabId, path: &Path) -> bool {
        let canonical = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        let target = canonical(path);
        self.tabs.iter().any(|(id, tab)| {
            *id != tab_id
                && tab
                    .current_path
                    .as_deref()
                    .is_some_and(|existing| canonical(existing) == target)
        })
    }

    fn add_node_from_kind(&mut self, kind: NodeKind, title: &str) {
        if self.run_active() {
            return;
        }
        let zoom = if self.active_tab_mut().workflow.viewport.zoom == 0.0 {
            1.0
        } else {
            self.active_tab_mut().workflow.viewport.zoom
        };
        let position = Point {
            x: (900.0 / 2.0 - self.active_tab_mut().workflow.viewport.x) / zoom,
            y: (500.0 / 2.0 - self.active_tab_mut().workflow.viewport.y) / zoom,
        };
        let id = self
            .active_tab_mut()
            .workflow
            .add_node(kind.clone(), position, Some(title));
        if let NodeKind::Chat { text } = kind {
            self.active_tab_mut()
                .chat_contents
                .insert(id, text_editor::Content::with_text(&text));
        }
        self.active_tab_mut().selected_node = Some(id);
        self.active_tab_mut().selected_edge = None;
        self.initialize_drafts(id);
        self.mark_dirty();
    }

    fn initialize_drafts(&mut self, id: NodeId) {
        let Some(node) = self.active_tab_mut().workflow.nodes.get(&id).cloned() else {
            return;
        };
        let start = match &node.kind {
            NodeKind::Agent(agent) => Some(agent.start),
            NodeKind::AgentGroup(group) => Some(group.start),
            _ => None,
        };
        if let Some(StartPolicy::ScheduledAt(ms)) = start {
            self.active_tab_mut()
                .schedule_drafts
                .insert(id, format_schedule(ms));
        }
        match &node.kind {
            NodeKind::Tool(tool) => {
                self.active_tab_mut()
                    .inspector_drafts
                    .insert((id, "name".into()), tool.name.clone());
                self.active_tab_mut().inspector_drafts.insert(
                    (id, "schema".into()),
                    serde_json::to_string_pretty(&tool.parameters).unwrap_or_default(),
                );
                self.active_tab_mut()
                    .inspector_drafts
                    .insert((id, "timeout".into()), tool.timeout_secs.to_string());
            }
            NodeKind::WorkflowTool(definition) => {
                self.active_tab_mut()
                    .inspector_drafts
                    .insert((id, "name".into()), definition.name.clone());
            }
            NodeKind::Scope {
                max_file_bytes,
                max_total_bytes,
                ..
            } => {
                self.active_tab_mut()
                    .inspector_drafts
                    .insert((id, "max_file_bytes".into()), max_file_bytes.to_string());
                self.active_tab_mut()
                    .inspector_drafts
                    .insert((id, "max_total_bytes".into()), max_total_bytes.to_string());
            }
            NodeKind::CodeStage(stage) => {
                self.active_tab_mut()
                    .inspector_drafts
                    .insert((id, "timeout".into()), stage.timeout_secs.to_string());
            }
            NodeKind::Container(container) => {
                self.active_tab_mut()
                    .inspector_drafts
                    .insert((id, "timeout".into()), container.timeout_secs.to_string());
            }
            NodeKind::HttpRequest(request) | NodeKind::RestOutput(request) => {
                self.active_tab_mut()
                    .inspector_drafts
                    .insert((id, "timeout".into()), request.timeout_secs.to_string());
            }
            NodeKind::Decision(definition) => {
                self.active_tab_mut().inspector_drafts.insert(
                    (id, "timeout".into()),
                    definition.model.timeout_secs.to_string(),
                );
            }
            NodeKind::GithubPr(pull_request) => {
                self.active_tab_mut().inspector_drafts.insert(
                    (id, "timeout".into()),
                    pull_request.timeout_secs.to_string(),
                );
            }
            NodeKind::Git(git) => {
                self.active_tab_mut()
                    .inspector_drafts
                    .insert((id, "timeout".into()), git.timeout_secs.to_string());
            }
            NodeKind::JiraIssue(issue) => {
                self.active_tab_mut()
                    .inspector_drafts
                    .insert((id, "timeout".into()), issue.timeout_secs.to_string());
            }
            NodeKind::FileRead { max_bytes, .. } | NodeKind::FileCheck { max_bytes, .. } => {
                self.active_tab_mut()
                    .inspector_drafts
                    .insert((id, "max_bytes".into()), max_bytes.to_string());
            }
            _ => {}
        }
        if matches!(&node.kind, NodeKind::Contract(_)) {
            self.rebuild_contract_editors(id);
        }
    }

    fn rebuild_contract_editors(&mut self, id: NodeId) {
        let sections = self
            .active_tab()
            .workflow
            .nodes
            .get(&id)
            .and_then(|node| match &node.kind {
                NodeKind::Contract(contract) => Some(contract.sections.clone()),
                _ => None,
            });
        let Some(sections) = sections else {
            return;
        };
        let tab = self.active_tab_mut();
        tab.contract_contents.retain(|(node_id, _), _| *node_id != id);
        for (index, section) in sections.iter().enumerate() {
            tab.contract_contents.insert(
                (id, index),
                text_editor::Content::with_text(&contract_section_text(section)),
            );
        }
    }

    fn set_draft_error(&mut self, id: NodeId, key: &str, error: impl Into<String>) {
        self.active_tab_mut()
            .field_errors
            .insert((id, key.to_owned()), error.into());
    }

    fn clear_draft_error(&mut self, id: NodeId, key: &str) {
        self.active_tab_mut()
            .field_errors
            .remove(&(id, key.to_owned()));
    }

    fn newest_library_file(&self) -> LibraryFile {
        self.pending_library_save
            .as_ref()
            .map(|pending| pending.file.clone())
            .unwrap_or_else(|| self.library.file().clone())
    }

    fn library_catalog_for_mutation(&self) -> TemplateCatalog {
        TemplateCatalog::new(self.newest_library_file())
    }

    fn save_library_file(&mut self, file: LibraryFile) -> Task<Message> {
        self.library_next_sequence += 1;
        let snapshot = LibraryWriteSnapshot {
            sequence: self.library_next_sequence,
            file,
        };
        self.pending_library_save = Some(snapshot.clone());
        if self.library_write_in_flight {
            return Task::none();
        }
        self.start_library_write(snapshot)
    }

    fn start_library_write(&mut self, snapshot: LibraryWriteSnapshot) -> Task<Message> {
        self.library_write_in_flight = true;
        let path = self.library_path.clone();
        let returned = snapshot.file.clone();
        let sequence = snapshot.sequence;
        let file = snapshot.file;
        Task::perform(
            async move {
                let result =
                    tokio::task::spawn_blocking(move || library::save_library(&path, &file))
                        .await
                        .map_err(|error| format!("library save task failed: {error}"))
                        .and_then(|result| result.map_err(|error| error.to_string()));
                Message::LibrarySaveFinished(returned, sequence, result)
            },
            |message| message,
        )
    }

    fn commit_library(&mut self, file: LibraryFile) {
        self.library = TemplateCatalog::new(file);
    }

    fn save_workflow_to(
        &mut self,
        tab_id: TabId,
        path: PathBuf,
        intent: Option<PendingAction>,
    ) -> Task<Message> {
        if self.path_owned_by_other_tab(tab_id, &path) {
            self.push_tab_error(tab_id, "another workflow tab already owns that file");
            return Task::none();
        }
        let Some(tab) = self.tabs.get_mut(&tab_id) else {
            return Task::none();
        };
        tab.save_intent = intent;
        let snapshot = WorkflowSaveSnapshot {
            revision: tab.workflow_revision,
            workflow: tab.workflow.clone(),
            path,
        };
        if tab.workflow_save_in_flight {
            tab.pending_workflow_save = Some(snapshot);
            return Task::none();
        }
        self.start_workflow_write(tab_id, snapshot)
    }

    fn start_workflow_write(
        &mut self,
        tab_id: TabId,
        snapshot: WorkflowSaveSnapshot,
    ) -> Task<Message> {
        let Some(tab) = self.tabs.get_mut(&tab_id) else {
            return Task::none();
        };
        tab.workflow_save_in_flight = true;
        let revision = snapshot.revision;
        let path = snapshot.path;
        tab.workflow_save_path = Some(path.clone());
        let workflow = snapshot.workflow;
        Task::perform(
            async move {
                let message_path = path.clone();
                let result =
                    tokio::task::spawn_blocking(move || files::save_workflow(&path, &workflow))
                        .await
                        .map_err(|error| format!("save task failed: {error}"))
                        .and_then(|result| result.map_err(|error| error.to_string()));
                Message::WorkflowSaved(tab_id, message_path, revision, result)
            },
            |message| message,
        )
    }

    fn request_save(&mut self, tab_id: TabId, intent: Option<PendingAction>) -> Task<Message> {
        let path = self
            .tabs
            .get(&tab_id)
            .and_then(|tab| tab.current_path.clone());
        if let Some(path) = path {
            return self.save_workflow_to(tab_id, path, intent);
        }
        if let Some(tab) = self.tabs.get_mut(&tab_id) {
            tab.save_intent = intent;
        }
        Task::perform(
            async move {
                Message::SaveDialogFinished(
                    tab_id,
                    rfd::AsyncFileDialog::new()
                        .add_filter("Forseti workflow", &["json"])
                        .set_file_name("workflow.forseti.json")
                        .save_file()
                        .await
                        .map(|handle| handle.path().to_path_buf()),
                )
            },
            |message| message,
        )
    }

    fn request_save_as(&mut self) -> Task<Message> {
        if self.run_active() || self.active_tab().workflow_save_in_flight {
            return Task::none();
        }
        let tab_id = self.active_tab;
        self.active_tab_mut().save_intent = None;
        Task::perform(
            async move {
                Message::SaveDialogFinished(
                    tab_id,
                    rfd::AsyncFileDialog::new()
                        .add_filter("Forseti workflow", &["json"])
                        .set_file_name("workflow.forseti.json")
                        .save_file()
                        .await
                        .map(|handle| handle.path().to_path_buf()),
                )
            },
            |message| message,
        )
    }

    fn request_open(&mut self) -> Task<Message> {
        let revision = self.active_tab().workflow_revision;
        Task::perform(
            async move {
                Message::OpenDialogFinished(
                    rfd::AsyncFileDialog::new()
                        .add_filter("Forseti workflow", &["json"])
                        .pick_file()
                        .await
                        .map(|handle| handle.path().to_path_buf()),
                    revision,
                )
            },
            |message| message,
        )
    }

    fn perform_pending(&mut self, action: PendingAction) -> Task<Message> {
        match action {
            PendingAction::CloseTab(tab_id) => {
                self.close_tab_now(tab_id);
                Task::none()
            }
        }
    }

    fn start_run(&mut self, tab_id: TabId) -> Task<Message> {
        let Some(tab) = self.tabs.get(&tab_id) else {
            return Task::none();
        };
        if tab.run_active() {
            return Task::none();
        }
        let working_dir = tab
            .current_path
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_path_buf)
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
        let issues = match crate::run::validate_configuration_issues(&tab.workflow, &working_dir) {
            Ok(issues) => issues,
            Err(message) => {
                self.push_tab_error(tab_id, message);
                return Task::none();
            }
        };
        let mut field_errors = BTreeMap::new();
        for (node_id, issue) in issues {
            field_errors
                .entry((node_id, issue.field))
                .or_insert(issue.message);
        }
        for ((node_id, key), draft) in &tab.inspector_drafts {
            if key == "timeout"
                && !matches!(
                    draft.trim().parse::<u64>(),
                    Ok(seconds) if (1..=300).contains(&seconds)
                )
            {
                field_errors.insert(
                    (*node_id, "timeout".into()),
                    "timeout must be between 1 and 300 seconds".into(),
                );
            } else if key == "max_bytes"
                && !matches!(draft.trim().parse::<u64>(), Ok(limit) if limit > 0)
            {
                field_errors.insert(
                    (*node_id, "max_bytes".into()),
                    "byte limit must be greater than zero".into(),
                );
            }
        }
        if !field_errors.is_empty() {
            let mut rendered = Vec::new();
            {
                let tab = self.tabs.get_mut(&tab_id).expect("tab exists");
                tab.field_errors = field_errors;
                if let Some(first_node) =
                    tab.field_errors.keys().next().map(|(node_id, _)| *node_id)
                {
                    tab.selected_node = Some(first_node);
                    tab.selected_edge = None;
                    tab.design_panel = DesignPanel::Configure;
                }
                for ((node_id, key), message) in &tab.field_errors {
                    let title = tab
                        .workflow
                        .nodes
                        .get(node_id)
                        .map(|node| node.title.as_str())
                        .unwrap_or("node");
                    rendered.push(format!("{title}: {message} (field {key})"));
                }
            }
            self.push_tab_error(tab_id, "fix invalid configuration before running:");
            for message in rendered {
                self.push_tab_error(tab_id, message);
            }
            self.bump_canvas();
            return Task::none();
        }
        if let Some(tab) = self.tabs.get_mut(&tab_id) {
            tab.field_errors.clear();
        }
        let validation = {
            let tab = self.tabs.get(&tab_id).expect("tab exists");
            crate::run::validate_for_run(&tab.workflow, &working_dir)
        };
        if let Err(message) = validation {
            self.push_tab_error(tab_id, message);
            return Task::none();
        }
        let (external, workflow, source_path) = {
            let tab = self.tabs.get(&tab_id).expect("tab exists");
            (
                crate::external::has_external_nodes(&tab.workflow),
                tab.workflow.clone(),
                tab.current_path.clone(),
            )
        };
        let runner = match Runner::new(workflow.clone(), working_dir) {
            Ok(runner) => runner,
            Err(error) => {
                self.push_tab_error(tab_id, error.to_string());
                return Task::none();
            }
        };
        let Some(store) = self.store.clone() else {
            self.push_tab_error(tab_id, "runtime database is unavailable");
            return Task::none();
        };
        let record = match store.create_run(
            source_path,
            runner.run_working_dir().to_path_buf(),
            workflow,
            external.then_some(runner.clone()),
        ) {
            Ok(record) => record,
            Err(error) => {
                self.push_tab_error(tab_id, format!("could not create run record: {error}"));
                return Task::none();
            }
        };
        self.begin_driving(tab_id, store, record, runner, external)
    }

    fn begin_driving(
        &mut self,
        tab_id: TabId,
        store: Arc<Store>,
        record: RunRecord,
        runner: Runner,
        external: bool,
    ) -> Task<Message> {
        let dispatcher: Arc<dyn crate::dispatch::ToolDispatcher> =
            Arc::new(Broker::new(store.clone()));
        let run_id = record.id;
        let Some(tab) = self.tabs.get_mut(&tab_id) else {
            return Task::none();
        };
        tab.services = Some(RunServices {
            run_id,
            dispatcher: dispatcher.clone(),
        });
        tab.run_generation = tab.run_generation.wrapping_add(1);
        tab.run_status = if external {
            AppRunStatus::WaitingForAgent
        } else {
            AppRunStatus::Running
        };
        tab.pending_human = None;
        tab.run_handle = None;
        tab.runner = Some(runner);
        tab.selected_run = Some(run_id);
        tab.attached_run = Some(run_id);
        tab.owned_root_runs.insert(run_id);
        tab.output_contents.clear();
        tab.errors.clear();
        self.bump_canvas();
        if external {
            self.page = AppPage::Activity;
            self.modal = None;
            self.pumps_in_flight.insert(run_id);
            return Self::pump_task(store, run_id, true);
        }
        self.advance_run(tab_id)
    }

    fn pump_task(store: Arc<Store>, run_id: RunId, recover: bool) -> Task<Message> {
        Task::perform(
            async move {
                let dispatcher: Arc<dyn crate::dispatch::ToolDispatcher> =
                    Arc::new(Broker::new(store.clone()));
                let runtime = crate::external::ExternalRuntime::new(
                    store,
                    RunServices { run_id, dispatcher },
                );
                let result = async {
                    if recover {
                        runtime.recover(run_id).map_err(|error| error.to_string())?;
                    }
                    runtime
                        .pump(run_id)
                        .await
                        .map(|_| ())
                        .map_err(|error| error.to_string())
                }
                .await;
                Message::PumpFinished(run_id, result)
            },
            |message| message,
        )
    }

    fn request_attachment(&self, tab_id: TabId, kind: StartInputKind) -> Task<Message> {
        let task = async move {
            let picked = match kind {
                StartInputKind::Image => {
                    rfd::AsyncFileDialog::new()
                        .add_filter(
                            "Image",
                            &["png", "jpg", "jpeg", "gif", "webp", "tiff", "bmp"],
                        )
                        .pick_file()
                        .await
                }
                StartInputKind::Json => {
                    rfd::AsyncFileDialog::new()
                        .add_filter("JSON document", &["json"])
                        .pick_file()
                        .await
                }
                _ => rfd::AsyncFileDialog::new().pick_file().await,
            };
            Message::ConversationAttachFinished(
                tab_id,
                kind,
                picked.map(|handle| handle.path().to_path_buf()),
            )
        };
        Task::perform(task, |message| message)
    }

    /// One message is one new run: the human turn becomes the Start values of a
    /// fresh run, and the workflow's chat `End` blocks post the answer back.
    fn send_conversation_message(&mut self) -> Task<Message> {
        if self.run_active() {
            return Task::none();
        }
        let Some(start) = self.chat_start() else {
            self.push_error("this workflow has no Start addressed to chat");
            return Task::none();
        };
        let body = self.active_tab_mut().conversation_draft.trim().to_owned();
        let mut values = StartValues::default();
        for input in &start.inputs {
            let attached = self
                .active_tab()
                .conversation_attachments
                .iter()
                .find(|(kind, _)| *kind == input.kind)
                .map(|(_, path)| path.clone());
            match input.kind {
                StartInputKind::Text => {
                    values.text = (!body.is_empty()).then(|| body.clone());
                }
                StartInputKind::File => values.file = attached,
                StartInputKind::Image => values.image = attached,
                StartInputKind::Json => {
                    let Some(path) = attached else {
                        continue;
                    };
                    match std::fs::read_to_string(&path)
                        .ok()
                        .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
                    {
                        Some(parsed) => values.json = Some(parsed),
                        None => {
                            self.push_error(format!("{} is not valid JSON", path.display()));
                            return Task::none();
                        }
                    }
                }
            }
        }
        for input in start.inputs.iter().filter(|input| input.required) {
            let missing = match input.kind {
                StartInputKind::Text => values.text.is_none(),
                StartInputKind::File => values.file.is_none(),
                StartInputKind::Image => values.image.is_none(),
                StartInputKind::Json => values.json.is_none(),
            };
            if missing {
                self.push_error(format!("Start requires the {} input", input.name));
                return Task::none();
            }
        }
        let working_dir = self
            .active_tab()
            .current_path
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_path_buf)
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
        let runner = match Runner::new_with_inputs(
            self.active_tab_mut().workflow.clone(),
            working_dir.clone(),
            values,
        ) {
            Ok(runner) => runner,
            Err(error) => {
                self.push_error(error.to_string());
                return Task::none();
            }
        };
        let Some(store) = self.store.clone() else {
            self.push_error("runtime database is unavailable");
            return Task::none();
        };
        let title = self
            .active_tab()
            .current_path
            .as_ref()
            .and_then(|path| path.file_stem())
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Untitled workflow".to_owned());
        let conversation = match self.active_tab_mut().conversation.clone() {
            Some(existing) => existing,
            None => match store
                .create_conversation(self.active_tab_mut().current_path.clone(), &title)
            {
                Ok(created) => created,
                Err(error) => {
                    self.push_error(format!("could not open a conversation: {error}"));
                    return Task::none();
                }
            },
        };
        let external = crate::external::has_external_nodes(&self.active_tab_mut().workflow);
        let record = match store.create_run_in_conversation(
            conversation.id,
            self.active_tab_mut().current_path.clone(),
            working_dir,
            self.active_tab_mut().workflow.clone(),
            external.then_some(runner.clone()),
        ) {
            Ok(record) => record,
            Err(error) => {
                self.push_error(format!("could not create run record: {error}"));
                return Task::none();
            }
        };
        let turn = ConversationMessage {
            author: crate::task::MessageAuthor::User,
            body: body.clone(),
            timestamp_ms: crate::task::now_ms(),
            run_id: record.id,
            node_id: None,
            attachments: std::mem::take(&mut self.active_tab_mut().conversation_attachments),
        };
        self.active_tab_mut().conversation_draft.clear();
        match store.append_message(conversation.id, conversation.revision, turn) {
            Ok(updated) => self.active_tab_mut().conversation = Some(updated),
            Err(error) => {
                self.push_error(format!("could not record your message: {error}"));
                return Task::none();
            }
        }
        self.begin_driving(self.active_tab, store, record, runner, external)
    }

    fn post_replies_for_run(&mut self, tab_id: TabId, run_id: RunId) {
        let (Some(store), Some(tab)) = (self.store.clone(), self.tabs.get(&tab_id)) else {
            return;
        };
        let runner = store
            .load_run(run_id)
            .ok()
            .and_then(|record| record.external_runner)
            .or_else(|| tab.runner.clone());
        let Some(runner) = runner else { return };
        match store.post_run_replies(run_id, &runner) {
            Ok(0) => {}
            Ok(_) => {
                let conversation_id = tab.conversation.as_ref().map(|record| record.id);
                if let (Some(id), Some(tab)) = (conversation_id, self.tabs.get_mut(&tab_id)) {
                    if let Ok(loaded) = store.load_conversation(id) {
                        tab.conversation = Some(loaded);
                    }
                }
                self.reload_dock_conversations();
            }
            Err(error) => self.push_tab_error(tab_id, format!("could not post the reply: {error}")),
        }
    }

    fn reload_dock_conversations(&mut self) {
        let (Some(store), session_ids) = (self.store.clone(), self.dock_session_ids()) else {
            return;
        };
        if let Ok(conversations) = store.dock_conversations(&session_ids) {
            for tab in self.tabs.values_mut() {
                for (id, session) in &mut tab.dock_sessions {
                    if let Some(record) = conversations.get(id) {
                        session.conversation = Some(record.clone());
                    }
                }
            }
        }
    }

    fn dock_session_ids(&self) -> BTreeSet<AgentSessionId> {
        self.tabs
            .values()
            .flat_map(|tab| tab.workflow.agent_sessions.iter().map(|config| config.id))
            .collect()
    }

    fn advance_run(&mut self, tab_id: TabId) -> Task<Message> {
        let store = self.store.clone();
        let Some(tab) = self.tabs.get_mut(&tab_id) else {
            return Task::none();
        };
        let generation = tab.run_generation;
        let step = match (tab.runner.as_mut(), tab.services.as_ref()) {
            (Some(runner), Some(services)) => runner.next_step(services),
            _ => return Task::none(),
        };
        match step {
            RunStep::Execute(execution) => {
                let node_id = execution.node_id;
                let store = store.clone();
                let (task, handle) = Task::perform(
                    async move {
                        match store {
                            Some(store) => execution.execute(&store).await,
                            None => Err(crate::run::NodeFailure::new("run store is unavailable")),
                        }
                    },
                    move |result| {
                        Message::NodeFinished(tab_id, generation, node_id, result)
                    },
                )
                .abortable();
                if let Some(tab) = self.tabs.get_mut(&tab_id) {
                    tab.run_handle = Some(handle);
                    tab.run_status = AppRunStatus::Running;
                }
                task
            }
            RunStep::WaitForHuman(pending) => {
                if let Some(tab) = self.tabs.get_mut(&tab_id) {
                    tab.pending_human = Some(pending);
                    tab.run_status = AppRunStatus::Waiting;
                    sync_outputs_for_tab(tab);
                }
                Task::none()
            }
            RunStep::WaitForAgents(_) => {
                if let Some(tab) = self.tabs.get_mut(&tab_id) {
                    tab.errors
                        .push("external agent groups require the durable runtime".into());
                    tab.run_status = AppRunStatus::Failed;
                }
                Task::none()
            }
            RunStep::Finished(status) => {
                if let Some(tab) = self.tabs.get_mut(&tab_id) {
                    tab.run_handle = None;
                    tab.pending_human = None;
                    tab.run_status = match status {
                        RunStatus::Failed => AppRunStatus::Failed,
                        RunStatus::Cancelled => AppRunStatus::Cancelled,
                        _ => AppRunStatus::Completed,
                    };
                    sync_outputs_for_tab(tab);
                }
                if let Some(run_id) = self
                    .tabs
                    .get(&tab_id)
                    .and_then(|tab| tab.services.as_ref().map(|s| s.run_id))
                {
                    self.post_replies_for_run(tab_id, run_id);
                }
                Task::none()
            }
        }
    }

    /// Central definition of run roots owned by each open workflow tab.
    pub fn owned_run_roots(&self) -> BTreeMap<TabId, BTreeSet<RunId>> {
        let mut roots: BTreeMap<TabId, BTreeSet<RunId>> = BTreeMap::new();
        for (tab_id, tab) in &self.tabs {
            let set = roots.entry(*tab_id).or_default();
            set.extend(tab.owned_root_runs.iter().copied());
            if let Some(attached) = tab.attached_run {
                set.insert(attached);
            }
            for session in tab.dock_sessions.values() {
                if let Some(run_id) = session.running_run {
                    set.insert(run_id);
                }
                if let Some(run_id) = session.selected_run {
                    set.insert(run_id);
                }
            }
        }
        if let Some(handle) = &self.webhook {
            for run in &self.runtime_runs {
                if let Some(tab_id) = handle.shared().owner(run.id) {
                    roots.entry(tab_id).or_default().insert(run.id);
                }
            }
        }
        roots
    }

    fn expandable_run_ids(&self, roots: &BTreeSet<RunId>) -> BTreeSet<RunId> {
        let mut set = roots.clone();
        let mut queue: Vec<RunId> = roots.iter().copied().collect();
        let mut parents = Vec::new();
        for run in &self.runtime_runs {
            if let Some(parent) = run.parent {
                parents.push((run.id, parent.run_id));
            }
        }
        while let Some(id) = queue.pop() {
            for (child, parent) in &parents {
                if parent == &id && set.insert(*child) {
                    queue.push(*child);
                }
            }
        }
        set
    }

    fn eligible_pump_run_ids(&self) -> BTreeSet<RunId> {
        let mut eligible = BTreeSet::new();
        for roots in self.owned_run_roots().values() {
            for run_id in self.expandable_run_ids(roots) {
                if self.pumps_in_flight.contains(&run_id) {
                    continue;
                }
                let Some(run) = self.runtime_runs.iter().find(|run| run.id == run_id) else {
                    continue;
                };
                if run.lifecycle == crate::store::RunLifecycle::Active
                    && run
                        .external_runner
                        .as_ref()
                        .is_some_and(|runner| runner.pending_human().is_none())
                {
                    eligible.insert(run_id);
                }
            }
        }
        eligible
    }

    fn schedule_pumps(&mut self) -> Vec<Task<Message>> {
        let Some(store) = self.store.clone() else {
            return Vec::new();
        };
        self.eligible_pump_run_ids()
            .into_iter()
            .map(|run_id| {
                self.pumps_in_flight.insert(run_id);
                Self::pump_task(store.clone(), run_id, false)
            })
            .collect()
    }

    fn refresh_runtime(&mut self) -> Task<Message> {
        let Some(store) = self.store.clone() else {
            return Task::none();
        };
        if self.refresh_in_flight {
            return Task::none();
        }
        self.refresh_in_flight = true;
        let owned_roots = self.owned_run_roots();
        let selected_run = self
            .active_tab()
            .selected_run
            .or(self.active_tab().attached_run);
        let session_ids = self.dock_session_ids();
        Task::perform(
            async move {
                let result = tokio::task::spawn_blocking(move || {
                    let snapshot = store.runtime_snapshot(&owned_roots, selected_run)?;
                    let dock_conversations = store.dock_conversations(&session_ids)?;
                    Ok(RuntimeSnapshot {
                        runs: snapshot.runs,
                        owned_runs: snapshot.owned_runs,
                        activity: snapshot.activity,
                        dock_conversations,
                    })
                })
                .await
                .map_err(|error| format!("refresh task failed: {error}"))
                .and_then(
                    |result: Result<RuntimeSnapshot, crate::store::StoreError>| {
                        result.map_err(|error| error.to_string())
                    },
                );
                Message::RuntimeRefreshed(result)
            },
            |message| message,
        )
    }

    fn bind_run_to_tab(&mut self, tab_id: TabId, run: &RunRecord, store: Arc<Store>) {
        let run_id = run.id;
        let dispatcher: Arc<dyn crate::dispatch::ToolDispatcher> = Arc::new(Broker::new(store));
        if let Some(tab) = self.tabs.get_mut(&tab_id) {
            tab.services = Some(RunServices { run_id, dispatcher });
            tab.runner = run.external_runner.clone();
            tab.selected_run = Some(run_id);
            tab.attached_run = Some(run_id);
            tab.owned_root_runs.insert(run_id);
            tab.run_status = match run.lifecycle {
                crate::store::RunLifecycle::Active => AppRunStatus::WaitingForAgent,
                crate::store::RunLifecycle::Cancelled => AppRunStatus::Cancelled,
                crate::store::RunLifecycle::Completed => AppRunStatus::Completed,
                crate::store::RunLifecycle::Failed => AppRunStatus::Failed,
            };
            tab.selected_run = Some(run_id);
        }
        self.bump_canvas();
    }

    fn attach_run(&mut self, run_id: RunId) -> Task<Message> {
        let Some(store) = self.store.clone() else {
            self.push_error("runtime database is unavailable");
            return Task::none();
        };
        let run = match store.load_run(run_id) {
            Ok(run) => run,
            Err(error) => {
                self.push_error(format!("could not attach run: {error}"));
                return Task::none();
            }
        };
        let already_owning = self.tabs.iter().find_map(|(tab_id, tab)| {
            (tab.attached_run == Some(run_id) || tab.owned_root_runs.contains(&run_id))
                .then_some(*tab_id)
        });
        let target = if let Some(existing) = already_owning {
            existing
        } else if let Some(source_path) = run.source_path.as_ref() {
            self.tabs
                .iter()
                .find_map(|(tab_id, tab)| {
                    (tab.current_path.as_ref() == Some(source_path)).then_some(*tab_id)
                })
                .unwrap_or_else(|| self.append_tab(run.workflow.clone(), run.source_path.clone()))
        } else {
            self.append_tab(run.workflow.clone(), run.source_path.clone())
        };
        self.select_tab(target);
        self.bind_run_to_tab(target, &run, store.clone());
        self.page = AppPage::Activity;
        self.modal = None;
        let mut tasks = vec![self.refresh_runtime()];
        if run.lifecycle == crate::store::RunLifecycle::Active
            && run.external_runner.is_some()
            && !self.pumps_in_flight.contains(&run_id)
        {
            self.pumps_in_flight.insert(run_id);
            tasks.push(Self::pump_task(store, run_id, true));
        }
        Task::batch(tasks)
    }

    fn send_chat(&mut self) -> Task<Message> {
        if self.active_tab().chat_send_in_flight || !self.selected_is_attached() {
            return Task::none();
        }
        let tab_id = self.active_tab;
        let (Some(store), Some(run_id), Some(task_id)) = (
            self.store.clone(),
            self.active_tab().selected_run,
            self.active_tab().selected_task,
        ) else {
            return Task::none();
        };
        let body = self.active_tab().chat_draft.clone();
        self.active_tab_mut().chat_send_in_flight = true;
        let sent_body = body.clone();
        Task::perform(
            async move {
                let result = tokio::task::spawn_blocking(move || {
                    crate::task::send_user_message(&store, run_id, task_id, &body)
                })
                .await
                .map_err(|error| format!("chat task failed: {error}"))
                .and_then(|result| result.map(|_| ()).map_err(|error| error.to_string()));
                Message::ChatSent(tab_id, sent_body, result)
            },
            |message| message,
        )
    }

    /// Shared guard + dispatch for thread operations (reply, resolve,
    /// reassign) on a pending, owned review.
    fn review_thread_submission(
        &mut self,
        review_id: ReviewId,
        thread_id: uuid::Uuid,
        submission: ReviewSubmission,
        op: impl FnOnce(&Store, ReviewId, uuid::Uuid) -> Result<(), String> + Send + 'static,
    ) -> Task<Message> {
        if self.active_tab().review_submission.is_some() || !self.selected_is_owned() {
            return Task::none();
        }
        let pending = self.active_tab().runtime_reviews.iter().any(|review| {
            review.id == review_id && review.waiting_for_human()
        });
        if !pending {
            return Task::none();
        }
        let Some(store) = self.store.clone() else {
            return Task::none();
        };
        let tab_id = self.active_tab;
        self.active_tab_mut().review_submission = Some(submission.clone());
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || op(&store, review_id, thread_id))
                    .await
                    .map_err(|error| format!("thread task failed: {error}"))
                    .and_then(|result| result)
            },
            move |result| Message::ReviewFinished(tab_id, submission, result),
        )
    }

    fn review_decision(&mut self, review_id: ReviewId, approved: bool) -> Task<Message> {
        if self.active_tab().review_submission.is_some() || !self.selected_is_owned() {
            return Task::none();
        }
        let tab_id = self.active_tab;
        let (Some(store), Some(run_id), Some(task_id)) = (
            self.store.clone(),
            self.active_tab().selected_run,
            self.active_tab().selected_task,
        ) else {
            return Task::none();
        };
        let human_pending = self.active_tab().runtime_reviews.iter().any(|review| {
            review.id == review_id
                && review.task_id == task_id
                && review.waiting_for_human()
        });
        if !human_pending {
            return Task::none();
        }
        let note = self.active_tab().decision_note.clone();
        let submission = ReviewSubmission::Decision(review_id);
        self.active_tab_mut().review_submission = Some(submission.clone());
        Task::perform(
            async move {
                let dispatcher: Arc<dyn crate::dispatch::ToolDispatcher> =
                    Arc::new(Broker::new(store.clone()));
                let services = RunServices { run_id, dispatcher };
                let runtime = crate::external::ExternalRuntime::new(store, services);
                Message::ReviewFinished(
                    tab_id,
                    submission,
                    runtime
                        .resolve_review(run_id, task_id, review_id, approved, &note)
                        .await
                        .map_err(|error| error.to_string()),
                )
            },
            |message| message,
        )
    }

    fn decide_approval(&mut self, approval_id: uuid::Uuid, approved: bool) -> Task<Message> {
        if self.active_tab().approval_in_flight.is_some() || !self.selected_is_owned() {
            return Task::none();
        }
        let tab_id = self.active_tab;
        let (Some(store), Some(run_id)) = (self.store.clone(), self.active_tab().selected_run)
        else {
            return Task::none();
        };
        self.active_tab_mut().approval_in_flight = Some(approval_id);
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || {
                    store.resolve_approval(run_id, approval_id, approved)
                })
                .await
                .map_err(|error| format!("approval task failed: {error}"))
                .and_then(|result| result.map(|_| ()).map_err(|error| error.to_string()))
            },
            move |result| Message::DecisionFinished(tab_id, approval_id, result),
        )
    }

    fn delegation_plan(
        &self,
    ) -> Result<(RunId, Option<TaskId>, crate::external::DelegateSpec), String> {
        if !self.attached_durable_active() {
            return Err("attach an active durable run before delegating".into());
        }
        let run_id = self
            .active_tab()
            .attached_run
            .ok_or_else(|| "attach an active durable run before delegating".to_owned())?;
        let tab = self.active_tab();
        let run = self.runtime_runs.iter().find(|run| run.id == run_id);
        let is_orchestrator = run.is_some_and(|run| run.workflow.orchestrator_id().is_some());
        let start = match tab.delegate_schedule {
            ScheduleMode::Immediate => StartPolicy::Immediate,
            ScheduleMode::Manual => StartPolicy::Manual,
            ScheduleMode::Scheduled => parse_schedule(&tab.delegate_schedule_text)?,
        };
        let (parent_task_id, agents, reviews) = if is_orchestrator {
            let run = run.ok_or_else(|| "attached run is not loaded".to_owned())?;
            let empty_tasks = Vec::new();
            let tasks = self
                .activity_by_run
                .get(&run_id)
                .map(|activity| activity.tasks.as_slice())
                .unwrap_or(&empty_tasks);
            let checked = tab.delegate_workers.iter().collect::<Vec<_>>();
            if let Some(reason) = crate::orchestrator::orchestrator_delegation_block_reason(
                run,
                tasks,
                checked.len(),
                &tab.delegate_title,
                &tab.delegate_instructions,
            ) {
                return Err(reason);
            }
            let coordinator = crate::orchestrator::coordinator_task(run, tasks)
                .ok_or_else(|| "coordinator task is unavailable".to_owned())?;
            (
                Some(coordinator.id),
                checked.into_iter().cloned().collect::<Vec<_>>(),
                coordinator.reviews.clone(),
            )
        } else {
            (
                None,
                tab.delegate_agents
                    .split(',')
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .map(str::to_owned)
                    .collect::<Vec<_>>(),
                ReviewRequirements {
                    plan: if tab.delegate_plan_review {
                        ReviewMode::Required
                    } else {
                        ReviewMode::Off
                    },
                    diff: if tab.delegate_diff_review {
                        ReviewMode::Required
                    } else {
                        ReviewMode::Off
                    },
                    ..ReviewRequirements::default()
                },
            )
        };
        let spec = crate::external::DelegateSpec {
            title: tab.delegate_title.trim().to_owned(),
            instructions: tab.delegate_instructions.trim().to_owned(),
            agent_ids: agents,
            flow: tab.delegate_flow,
            start,
            reviews,
        };
        Ok((run_id, parent_task_id, spec))
    }

    fn submit_delegation(&mut self) -> Task<Message> {
        let tab_id = self.active_tab;
        let (Some(store), plan) = (self.store.clone(), self.delegation_plan()) else {
            return Task::none();
        };
        let (run_id, parent_task_id, spec) = match plan {
            Ok(plan) => plan,
            Err(reason) => {
                self.push_error(reason);
                return Task::none();
            }
        };
        Task::perform(
            async move {
                let dispatcher: Arc<dyn crate::dispatch::ToolDispatcher> =
                    Arc::new(Broker::new(store.clone()));
                let services = RunServices { run_id, dispatcher };
                let runtime = crate::external::ExternalRuntime::new(store, services);
                Message::DelegationFinished(
                    tab_id,
                    runtime
                        .delegate(run_id, parent_task_id, spec)
                        .await
                        .map(|_| ())
                        .map_err(|error| error.to_string()),
                )
            },
            |message| message,
        )
    }

    /// Section frames and Start/End settings are edit-time configuration: a run
    /// in flight reads the workflow it started with and must not be edited.
    fn edit_section(&mut self, id: SectionId, edit: impl FnOnce(&mut Workflow, SectionId)) {
        if self.run_active() {
            return;
        }
        edit(&mut self.active_tab_mut().workflow, id);
        self.mark_dirty();
    }

    fn edit_node_kind(&mut self, id: NodeId, edit: impl FnOnce(&mut NodeKind)) {
        if self.run_active() {
            return;
        }
        if let Some(node) = self.active_tab_mut().workflow.nodes.get_mut(&id) {
            edit(&mut node.kind);
            self.mark_dirty();
        }
    }

    fn set_decision_mode_checked(&mut self, id: NodeId, mode: DecisionMode) {
        if self.run_active() {
            return;
        }
        let tab_id = self.active_tab;
        let Some(tab) = self.tabs.get(&tab_id) else {
            return;
        };
        let mut candidate = tab.workflow.clone();
        let Some(candidate_node) = candidate.nodes.get_mut(&id) else {
            return;
        };
        let NodeKind::Decision(definition) = &mut candidate_node.kind else {
            return;
        };
        definition.mode = mode;
        if let Some(message) = decision_mode_blocker(&candidate, id) {
            if let Some(tab) = self.tabs.get_mut(&tab_id) {
                tab.field_errors
                    .insert((id, "decision_mode".into()), message.clone());
            }
            self.push_tab_error(tab_id, message);
            return;
        }
        if let Some(node) = self.active_tab_mut().workflow.nodes.get_mut(&id) {
            if let Some(candidate_node) = candidate.nodes.get(&id) {
                node.kind = candidate_node.kind.clone();
            }
        }
        self.clear_draft_error(id, "decision_mode");
        self.mark_dirty();
    }

    /// A new frame is dropped over the centre of the visible canvas.
    fn new_section_rect(&self) -> Rect {
        let viewport = self.active_tab().workflow.viewport;
        let centre = Point {
            x: (450.0 - viewport.x) / viewport.zoom,
            y: (250.0 - viewport.y) / viewport.zoom,
        };
        Rect {
            x: centre.x - crate::model::NODE_WIDTH,
            y: centre.y - crate::model::NODE_HEIGHT,
            width: crate::model::NODE_WIDTH * 2.0,
            height: crate::model::NODE_HEIGHT * 2.0,
        }
    }

    /// Wrap a frame around every block it holds, so a frame that drifted away
    /// from its blocks can be pulled back over them.
    fn section_contents_rect(&self, id: SectionId) -> Option<Rect> {
        const PAD: f32 = 32.0;
        let members = self.active_tab().workflow.section_members(id);
        if members.is_empty() {
            return None;
        }
        let positions: Vec<Point> = members
            .iter()
            .filter_map(|member| self.active_tab().workflow.nodes.get(member))
            .map(|node| node.position)
            .collect();
        let min_x = positions.iter().map(|p| p.x).fold(f32::INFINITY, f32::min);
        let min_y = positions.iter().map(|p| p.y).fold(f32::INFINITY, f32::min);
        let max_x = positions
            .iter()
            .map(|p| p.x + crate::model::NODE_WIDTH)
            .fold(f32::NEG_INFINITY, f32::max);
        let max_y = positions
            .iter()
            .map(|p| p.y + crate::model::NODE_HEIGHT)
            .fold(f32::NEG_INFINITY, f32::max);
        Some(Rect {
            x: min_x - PAD,
            y: min_y - PAD,
            width: max_x - min_x + PAD * 2.0,
            height: max_y - min_y + PAD * 2.0,
        })
    }

    fn delete_selected_section(&mut self) {
        if self.run_active() {
            return;
        }
        let Some(id) = self.active_tab_mut().selected_section.take() else {
            return;
        };
        if self.active_tab_mut().workflow.remove_section(id) {
            self.mark_dirty();
        }
    }

    fn set_start_input_kind(&mut self, id: NodeId, index: usize, kind: StartInputKind) {
        let declared = match self.active_tab_mut().workflow.nodes.get(&id) {
            Some(node) => match &node.kind {
                NodeKind::Start(definition) => definition
                    .inputs
                    .iter()
                    .enumerate()
                    .any(|(at, input)| at != index && input.kind == kind),
                _ => return,
            },
            None => return,
        };
        if declared {
            self.push_error(format!("Start already has a {} input", kind.label()));
            return;
        }
        self.edit_node_kind(id, move |node_kind| {
            if let NodeKind::Start(definition) = node_kind {
                if let Some(input) = definition.inputs.get_mut(index) {
                    input.kind = kind;
                }
            }
        });
    }

    fn delete_selected(&mut self) {
        if self.run_active() {
            return;
        }
        if let Some(edge) = self.active_tab_mut().selected_edge.take() {
            if self.active_tab_mut().workflow.disconnect(&edge) {
                self.mark_dirty();
            }
            return;
        }
        if let Some(id) = self.active_tab().selected_node {
            let session_running = self
                .active_tab()
                .workflow
                .agent_sessions
                .iter()
                .filter(|config| config.agent_node == id)
                .any(|config| {
                    self.active_tab()
                        .dock_sessions
                        .get(&config.id)
                        .and_then(|state| state.running_run)
                        .is_some()
                });
            if session_running {
                self.push_error("cancel the active session turn before removing its agent");
                return;
            }
        }
        if let Some(id) = self.active_tab_mut().selected_node.take() {
            if self.active_tab_mut().workflow.remove_node(id) {
                self.active_tab_mut().chat_contents.remove(&id);
                self.active_tab_mut()
                    .contract_contents
                    .retain(|(node_id, _), _| *node_id != id);
                self.active_tab_mut().output_contents.remove(&id);
                self.active_tab_mut()
                    .inspector_drafts
                    .retain(|(node, _), _| *node != id);
                self.active_tab_mut()
                    .field_errors
                    .retain(|(node, _), _| *node != id);
                {
                    let tab = self.tabs.get_mut(&self.active_tab).expect("tab exists");
                    let surviving: BTreeSet<AgentSessionId> = tab
                        .workflow
                        .agent_sessions
                        .iter()
                        .map(|config| config.id)
                        .collect();
                    tab.dock_sessions.retain(|id, _| surviving.contains(id));
                    if tab
                        .selected_session
                        .is_some_and(|id| !surviving.contains(&id))
                    {
                        tab.selected_session =
                            tab.workflow.agent_sessions.first().map(|config| config.id);
                    }
                }
                if self.active_tab_mut().output_selected == Some(id) {
                    self.active_tab_mut().output_selected = None;
                }
                self.mark_dirty();
            }
            return;
        }
        self.delete_selected_section();
    }

    fn duplicate_selected(&mut self) {
        if self.run_active() {
            return;
        }
        if let Some(id) = self.active_tab_mut().selected_node {
            match self.active_tab_mut().workflow.duplicate_node(id) {
                Ok(new_id) => {
                    if let Some(node) = self.active_tab_mut().workflow.nodes.get(&new_id).cloned() {
                        if matches!(&node.kind, NodeKind::Contract(_)) {
                            self.rebuild_contract_editors(new_id);
                        }
                        if let NodeKind::Chat { text } = node.kind {
                            self.active_tab_mut()
                                .chat_contents
                                .insert(new_id, text_editor::Content::with_text(&text));
                        }
                    }
                    self.active_tab_mut().selected_node = Some(new_id);
                    self.active_tab_mut().selected_edge = None;
                    self.mark_dirty();
                }
                Err(error) => self.push_error(error.to_string()),
            }
        }
    }

    fn library_mutation(&mut self, file: Result<LibraryFile, String>) -> Task<Message> {
        match file {
            Ok(file) => self.save_library_file(file),
            Err(error) => {
                self.push_error(error);
                Task::none()
            }
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AttentionSummary {
    pub human_gates: usize,
    pub approvals: usize,
    pub reviews: usize,
}

impl AttentionSummary {
    pub fn any(&self) -> bool {
        self.human_gates + self.approvals + self.reviews > 0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttentionKind {
    HumanGate,
    Approval,
    Review,
}

impl Forseti {
    pub fn tab_has_active_runs(&self, tab_id: TabId) -> bool {
        let Some(tab) = self.tabs.get(&tab_id) else {
            return false;
        };
        if tab.run_active() && tab.runner.is_some() {
            return true;
        }
        let roots = self
            .owned_run_roots()
            .get(&tab_id)
            .cloned()
            .unwrap_or_default();
        let candidates = self
            .owned_runs
            .get(&tab_id)
            .map(|set| self.expandable_run_ids(set))
            .unwrap_or_else(|| self.expandable_run_ids(&roots));
        candidates.into_iter().any(|run_id| {
            self.runtime_runs
                .iter()
                .any(|run| run.id == run_id && run.lifecycle == crate::store::RunLifecycle::Active)
        })
    }

    pub fn owning_tab_for_run(&self, run_id: RunId) -> Option<TabId> {
        for (tab_id, runs) in &self.owned_runs {
            if runs.contains(&run_id) && self.tabs.contains_key(tab_id) {
                return Some(*tab_id);
            }
        }
        for (tab_id, tab) in &self.tabs {
            if tab.attached_run == Some(run_id) || tab.owned_root_runs.contains(&run_id) {
                return Some(*tab_id);
            }
            if tab.dock_sessions.values().any(|session| {
                session.running_run == Some(run_id) || session.selected_run == Some(run_id)
            }) {
                return Some(*tab_id);
            }
        }
        // Ancestor fallback for child runs created since the last refresh.
        {
            let mut cursor = run_id;
            let mut visited = BTreeSet::new();
            while visited.insert(cursor) {
                let parent = self
                    .runtime_runs
                    .iter()
                    .find(|run| run.id == cursor)
                    .and_then(|run| run.parent.map(|p| p.run_id))
                    .or_else(|| {
                        self.store
                            .as_ref()
                            .and_then(|store| store.load_run(cursor).ok())
                            .and_then(|run| run.parent.map(|p| p.run_id))
                    });
                let Some(parent_id) = parent else {
                    break;
                };
                for (candidate_tab, runs) in &self.owned_runs {
                    if runs.contains(&parent_id) && self.tabs.contains_key(candidate_tab) {
                        return Some(*candidate_tab);
                    }
                }
                if let Some((candidate_tab, _)) = self.tabs.iter().find(|(_, tab)| {
                    tab.attached_run == Some(parent_id) || tab.owned_root_runs.contains(&parent_id)
                }) {
                    return Some(*candidate_tab);
                }
                if let Some(tab_id) = self
                    .webhook
                    .as_ref()
                    .and_then(|h| h.shared().owner(parent_id))
                {
                    if self.tabs.contains_key(&tab_id) {
                        return Some(tab_id);
                    }
                }
                cursor = parent_id;
            }
        }
        if let Some(handle) = &self.webhook {
            if let Some(tab_id) = handle.shared().owner(run_id) {
                if self.tabs.contains_key(&tab_id) {
                    return Some(tab_id);
                }
            }
        }
        None
    }

    fn attention_candidate_ids(&self, tab_id: TabId) -> BTreeSet<RunId> {
        let roots = self
            .owned_run_roots()
            .get(&tab_id)
            .cloned()
            .unwrap_or_default();
        let mut candidates = self
            .owned_runs
            .get(&tab_id)
            .cloned()
            .unwrap_or_else(|| self.expandable_run_ids(&roots));
        candidates.extend(roots.iter().copied());
        candidates
    }

    pub fn tab_attention(&self, tab_id: TabId) -> AttentionSummary {
        let Some(tab) = self.tabs.get(&tab_id) else {
            return AttentionSummary::default();
        };
        let candidates = self.attention_candidate_ids(tab_id);
        let mut gate_keys: BTreeSet<(Option<RunId>, NodeId)> = BTreeSet::new();
        let mut approval_ids: BTreeSet<uuid::Uuid> = BTreeSet::new();
        let mut review_ids: BTreeSet<uuid::Uuid> = BTreeSet::new();
        if let Some(pending) = &tab.pending_human {
            gate_keys.insert((tab.attached_run, pending.node_id));
        }
        for run in &self.runtime_runs {
            if !candidates.contains(&run.id) || run.lifecycle != crate::store::RunLifecycle::Active
            {
                continue;
            }
            if let Some(pending) = run
                .external_runner
                .as_ref()
                .and_then(|runner| runner.pending_human())
            {
                gate_keys.insert((Some(run.id), pending.node_id));
            }
            if let Some(activity) = self.activity_by_run.get(&run.id) {
                for approval in &activity.approvals {
                    if approval.status == crate::store::ApprovalStatus::Pending
                        && activity.calls.iter().any(|call| {
                            call.id == approval.call_id
                                && call.status == crate::store::CallStatus::PendingApproval
                        })
                    {
                        approval_ids.insert(approval.id);
                    }
                }
                for review in &activity.reviews {
                    if review.waiting_for_human() && review_is_current(review, &activity.tasks) {
                        review_ids.insert(review.id.0);
                    }
                }
            } else if tab.selected_run == Some(run.id) {
                for pending in &tab.runtime_approvals {
                    if pending.approval.status == crate::store::ApprovalStatus::Pending
                        && pending.call.status == crate::store::CallStatus::PendingApproval
                    {
                        approval_ids.insert(pending.approval.id);
                    }
                }
                for review in &tab.runtime_reviews {
                    if review.waiting_for_human() && review_is_current(review, &tab.runtime_tasks) {
                        review_ids.insert(review.id.0);
                    }
                }
            }
        }
        AttentionSummary {
            human_gates: gate_keys.len(),
            approvals: approval_ids.len(),
            reviews: review_ids.len(),
        }
    }

    fn route_attention(&mut self, kind: AttentionKind) -> bool {
        let tab_id = self.active_tab;
        let candidates = self.attention_candidate_ids(tab_id);
        match kind {
            AttentionKind::HumanGate => {
                let durable_run = self.runtime_runs.iter().find(|run| {
                    candidates.contains(&run.id)
                        && run.lifecycle == crate::store::RunLifecycle::Active
                        && run
                            .external_runner
                            .as_ref()
                            .and_then(|runner| runner.pending_human())
                            .is_some()
                });
                let run_id = durable_run.map(|run| run.id).or_else(|| {
                    self.active_tab()
                        .attached_run
                        .or(self.active_tab().selected_run)
                });
                let tab = self.active_tab_mut();
                if let Some(run_id) = run_id {
                    tab.selected_run = Some(run_id);
                }
                tab.selected_node = None;
                tab.selected_edge = None;
                tab.selected_review = None;
                tab.design_panel = DesignPanel::Inputs;
                tab.action_notice = None;
                self.page = AppPage::Design;
                true
            }
            AttentionKind::Approval => {
                let mut found_run = None;
                for run in &self.runtime_runs {
                    if !candidates.contains(&run.id)
                        || run.lifecycle != crate::store::RunLifecycle::Active
                    {
                        continue;
                    }
                    let pending = if let Some(activity) = self.activity_by_run.get(&run.id) {
                        activity.approvals.iter().any(|approval| {
                            approval.status == crate::store::ApprovalStatus::Pending
                                && activity.calls.iter().any(|call| {
                                    call.id == approval.call_id
                                        && call.status == crate::store::CallStatus::PendingApproval
                                })
                        })
                    } else {
                        self.active_tab().selected_run == Some(run.id)
                            && self.active_tab().runtime_approvals.iter().any(|pending| {
                                pending.approval.status == crate::store::ApprovalStatus::Pending
                                    && pending.call.status
                                        == crate::store::CallStatus::PendingApproval
                            })
                    };
                    if pending {
                        found_run = Some(run.id);
                        break;
                    }
                }
                let run_id = found_run.or(self.active_tab().selected_run);
                let tab = self.active_tab_mut();
                if let Some(run_id) = run_id {
                    tab.selected_run = Some(run_id);
                }
                tab.selected_review = None;
                tab.design_panel = DesignPanel::Inputs;
                tab.action_notice = None;
                self.page = AppPage::Design;
                found_run.is_some() || run_id.is_some()
            }
            AttentionKind::Review => {
                let mut target = None;
                'outer: for run in &self.runtime_runs {
                    if !candidates.contains(&run.id)
                        || run.lifecycle != crate::store::RunLifecycle::Active
                    {
                        continue;
                    }
                    if let Some(activity) = self.activity_by_run.get(&run.id) {
                        for review in &activity.reviews {
                            if review.waiting_for_human()
                                && review_is_current(review, &activity.tasks)
                            {
                                target = Some((run.id, review.task_id, review.id));
                                break 'outer;
                            }
                        }
                    } else if self.active_tab().selected_run == Some(run.id) {
                        for review in &self.active_tab().runtime_reviews {
                            if review.waiting_for_human()
                                && review_is_current(review, &self.active_tab().runtime_tasks)
                            {
                                target = Some((run.id, review.task_id, review.id));
                                break 'outer;
                            }
                        }
                    }
                }
                if let Some((run_id, task_id, review_id)) = target {
                    let tab = self.active_tab_mut();
                    tab.selected_run = Some(run_id);
                    tab.selected_task = Some(task_id);
                    tab.selected_review = Some(review_id);
                    tab.review_anchor = None;
                    tab.activity_section = ActivitySection::Reviews;
                    tab.action_notice = None;
                    self.page = AppPage::Activity;
                    return true;
                }
                false
            }
        }
    }

    pub fn agent_command_parts(&self) -> (Option<RunId>, String) {
        let tab = self.active_tab();
        let run_id = tab.selected_run.or(tab.attached_run);
        let selected_agent = tab.selected_task.and_then(|task_id| {
            tab.runtime_tasks
                .iter()
                .find(|task| task.id == task_id)
                .map(|task| task.agent_id.clone())
        });
        let agent_id = selected_agent.unwrap_or_else(|| {
            tab.workflow
                .nodes
                .values()
                .find_map(|node| match &node.kind {
                    NodeKind::Agent(agent) => Some(agent.agent_id.clone()),
                    _ => None,
                })
                .unwrap_or_else(|| "assistant".to_owned())
        });
        (run_id, agent_id)
    }

    pub fn agent_command_text(&self) -> String {
        let (run_id, agent_id) = self.agent_command_parts();
        format!(
            "forseti-mcp --database {} --run-id {} --agent-id {}",
            self.database_path.display(),
            run_id
                .map(|id| id.0.to_string())
                .unwrap_or_else(|| "none".to_owned()),
            agent_id
        )
    }

    fn schedule_notifications(&mut self) -> Vec<Task<Message>> {
        let Some(store) = self.store.clone() else {
            return Vec::new();
        };
        let mut candidates: Vec<(
            TabId,
            RunId,
            crate::model::NotificationSettings,
            String,
            crate::notify::NotificationEvent,
        )> = Vec::new();
        let mut owners = BTreeMap::new();
        for (tab_id, runs) in &self.owned_runs {
            for run_id in runs {
                owners.entry(*run_id).or_insert(*tab_id);
            }
        }
        for (tab_id, roots) in self.owned_run_roots() {
            for run_id in roots {
                owners.entry(run_id).or_insert(tab_id);
            }
        }
        for run in &self.runtime_runs {
            if run.lifecycle != crate::store::RunLifecycle::Active {
                continue;
            }
            let Some(owner) = owners
                .get(&run.id)
                .copied()
                .or_else(|| self.owning_tab_for_run(run.id))
            else {
                continue;
            };
            let settings = run.workflow.notifications.clone();
            if !settings.system
                && settings
                    .webhook_url
                    .as_deref()
                    .is_none_or(|url| url.trim().is_empty())
            {
                continue;
            }
            if let Some(pending) = run
                .external_runner
                .as_ref()
                .and_then(|runner| runner.pending_human())
            {
                let (key, event) = crate::notify::NotificationEvent::for_human_gate(run, pending);
                candidates.push((owner, run.id, settings.clone(), key, event));
            } else if let Some(local) = self.tabs.values().find_map(|tab| {
                (tab.attached_run == Some(run.id))
                    .then(|| tab.pending_human.as_ref())
                    .flatten()
            }) {
                let node_id = local.node_id;
                let run_id_str = run.id.0.to_string();
                candidates.push((
                    owner,
                    run.id,
                    settings.clone(),
                    format!("human:{run_id_str}:{}", node_id.0),
                    crate::notify::NotificationEvent {
                        event: "human_gate".to_owned(),
                        workflow_name: run.workflow.name.clone(),
                        run_id: run_id_str,
                        request_id: node_id.0.to_string(),
                        task_id: None,
                        title: local.title.clone(),
                        instructions: local.instructions.clone(),
                    },
                ));
            }
            if let Some(activity) = self.activity_by_run.get(&run.id) {
                for approval in &activity.approvals {
                    if approval.status != crate::store::ApprovalStatus::Pending {
                        continue;
                    }
                    if let Some(call) = activity.calls.iter().find(|call| {
                        call.id == approval.call_id
                            && call.status == crate::store::CallStatus::PendingApproval
                    }) {
                        let (key, event) =
                            crate::notify::NotificationEvent::for_approval(run, approval, call);
                        candidates.push((owner, run.id, settings.clone(), key, event));
                    }
                }
                for review in &activity.reviews {
                    if review.waiting_for_human() && review_is_current(review, &activity.tasks) {
                        if let Some(task) =
                            activity.tasks.iter().find(|task| task.id == review.task_id)
                        {
                            let (key, event) =
                                crate::notify::NotificationEvent::for_review(run, review, task);
                            candidates.push((owner, run.id, settings.clone(), key, event));
                        }
                    }
                }
            }
        }
        let now = crate::task::now_ms();
        let mut tasks = Vec::new();
        for (_owner, run_id, settings, key, event) in candidates {
            match store.claim_notification(&key, now) {
                Ok(true) => {
                    let request_id = event.request_id.clone();
                    tasks.push(Task::perform(
                        async move { crate::notify::deliver_notification(&settings, &event).await },
                        move |result| Message::NotificationDelivered(run_id, request_id, result),
                    ));
                }
                Ok(false) => {}
                Err(error) => {
                    self.push_tab_error(
                        self.owning_tab_for_run(run_id).unwrap_or(self.active_tab),
                        format!("could not claim notification: {error}"),
                    );
                }
            }
        }
        tasks
    }

    fn save_settings_now(&mut self) -> Task<Message> {
        self.settings = self.settings.clone().sanitize();
        self.settings_next_sequence = self.settings_next_sequence.wrapping_add(1);
        let sequence = self.settings_next_sequence;
        self.settings_save_in_flight = true;
        self.settings_in_flight_seq = sequence;
        self.settings_dirty = false;
        let path = self.settings_path.clone();
        let settings = self.settings.clone();
        Task::perform(
            async move {
                let result = tokio::task::spawn_blocking(move || {
                    crate::settings::save_settings(&path, &settings)
                })
                .await
                .map_err(|error| format!("settings save task failed: {error}"))
                .and_then(|result| result);
                Message::SettingsSaveFinished(sequence, result)
            },
            |message| message,
        )
    }

    fn ensure_tab_dock_conversations(&mut self, tab_id: TabId) {
        let Some(store) = self.store.clone() else {
            return;
        };
        let Some(tab) = self.tabs.get(&tab_id) else {
            return;
        };
        let configs = tab.workflow.agent_sessions.clone();
        let current_path = tab.current_path.clone();
        for config in configs {
            let record =
                store.create_dock_conversation(config.id, current_path.clone(), &config.name);
            match record {
                Ok(conversation) => {
                    if let Some(tab) = self.tabs.get_mut(&tab_id) {
                        let session = tab.dock_sessions.entry(config.id).or_default();
                        session.conversation = Some(conversation);
                        if tab.selected_session.is_none() {
                            tab.selected_session = Some(config.id);
                        }
                    }
                }
                Err(error) => {
                    self.push_tab_error(
                        tab_id,
                        format!("could not open dock conversation: {error}"),
                    );
                }
            }
        }
    }

    fn clear_terminal_dock_runs(&mut self, run_id: RunId) {
        for tab in self.tabs.values_mut() {
            for session in tab.dock_sessions.values_mut() {
                if session.running_run == Some(run_id) {
                    session.running_run = None;
                    session.selected_run = Some(run_id);
                }
            }
        }
        self.reload_dock_conversations();
    }

    fn send_dock_turn(&mut self) -> Task<Message> {
        let tab_id = self.active_tab;
        let Some(session_id) = self.active_tab().selected_session else {
            self.push_error("select a dock session first");
            return Task::none();
        };
        let tab = self.active_tab();
        let Some(config) = tab
            .workflow
            .agent_sessions
            .iter()
            .find(|config| config.id == session_id)
            .cloned()
        else {
            self.push_error("selected dock session does not exist");
            return Task::none();
        };
        let state = tab
            .dock_sessions
            .get(&session_id)
            .cloned()
            .unwrap_or_default();
        if state.draft.trim().is_empty() {
            return Task::none();
        }
        if state.running_run.is_some() {
            self.push_tab_error(tab_id, "this dock session already has a turn running");
            return Task::none();
        }
        let Some(agent_node) = tab.workflow.nodes.get(&config.agent_node).cloned() else {
            self.push_tab_error(tab_id, "dock session agent node no longer exists");
            return Task::none();
        };
        if !matches!(&agent_node.kind, NodeKind::Agent(agent) if agent.mode == AgentMode::Embedded)
        {
            self.push_tab_error(tab_id, "dock sessions require embedded agents");
            return Task::none();
        }
        let Some(store) = self.store.clone() else {
            self.push_tab_error(tab_id, "runtime database is unavailable");
            return Task::none();
        };
        let working_dir = tab
            .current_path
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_path_buf)
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
        let mut synth = Workflow {
            name: format!("{} · {}", tab.workflow.name, config.name),
            policy: tab.workflow.policy.clone(),
            notifications: tab.workflow.notifications.clone(),
            ..Workflow::default()
        };
        synth.nodes.insert(config.agent_node, agent_node);
        let tool_edges: Vec<Edge> = tab
            .workflow
            .edges
            .iter()
            .filter(|edge| {
                edge.to == config.agent_node
                    && edge.to_port == PortId::Tools
                    && tab
                        .workflow
                        .nodes
                        .get(&edge.from)
                        .is_some_and(|node| node.kind.agent_tool().is_some())
            })
            .cloned()
            .collect();
        for edge in &tool_edges {
            if let Some(tool_node) = tab.workflow.nodes.get(&edge.from).cloned() {
                synth.nodes.insert(tool_node.id, tool_node);
            }
        }
        let max_cloned = synth.nodes.keys().map(|id| id.0).max().unwrap_or(0);
        synth.next_node_id = max_cloned + 1;
        let start = synth.add_node(
            NodeKind::Start(crate::model::StartDefinition {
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
            NodeKind::End(crate::model::EndDefinition {
                target: EndTarget::Chat,
            }),
            Point { x: 600.0, y: 0.0 },
            Some("End"),
        );
        if let Err(error) = synth
            .connect(start, PortId::Out, config.agent_node, PortId::In)
            .map_err(|error| error.to_string())
            .and_then(|()| {
                synth
                    .connect(config.agent_node, PortId::Out, end, PortId::In)
                    .map_err(|error| error.to_string())
            })
        {
            self.push_tab_error(tab_id, format!("could not build dock graph: {error}"));
            return Task::none();
        }
        for edge in &tool_edges {
            if synth.nodes.contains_key(&edge.from)
                && synth
                    .connect(edge.from, edge.from_port, config.agent_node, PortId::Tools)
                    .is_err()
            {
                self.push_tab_error(tab_id, "connected tool edge is invalid for dock agent");
                return Task::none();
            }
        }
        if let Err(error) = synth.validate().map_err(|error| error.to_string()) {
            self.push_tab_error(tab_id, format!("dock graph is invalid: {error}"));
            return Task::none();
        }
        if let Err(error) = crate::run::validate_for_run(&synth, &working_dir) {
            self.push_tab_error(tab_id, error);
            return Task::none();
        }
        let conversation = match store.create_dock_conversation(
            session_id,
            tab.current_path.clone(),
            &config.name,
        ) {
            Ok(conversation) => conversation,
            Err(error) => {
                self.push_tab_error(tab_id, format!("could not open dock conversation: {error}"));
                return Task::none();
            }
        };
        let history = complete_conversation_history(&conversation.messages);
        let body = state.draft.trim().to_owned();
        let runner = match Runner::new_with_history(
            synth.clone(),
            working_dir.clone(),
            StartValues {
                text: Some(body.clone()),
                ..StartValues::default()
            },
            history,
        ) {
            Ok(runner) => runner,
            Err(error) => {
                self.push_tab_error(tab_id, error.to_string());
                return Task::none();
            }
        };
        let record = match store.create_run_in_conversation(
            conversation.id,
            tab.current_path.clone(),
            working_dir,
            synth,
            Some(runner),
        ) {
            Ok(record) => record,
            Err(error) => {
                self.push_tab_error(tab_id, format!("could not create session run: {error}"));
                return Task::none();
            }
        };
        let turn = ConversationMessage {
            author: crate::task::MessageAuthor::User,
            body,
            timestamp_ms: crate::task::now_ms(),
            run_id: record.id,
            node_id: None,
            attachments: Vec::new(),
        };
        let updated_conversation =
            match store.append_message(conversation.id, conversation.revision, turn) {
                Ok(updated) => updated,
                Err(error) => {
                    self.push_tab_error(tab_id, format!("could not record dock message: {error}"));
                    return Task::none();
                }
            };
        if let Some(tab) = self.tabs.get_mut(&tab_id) {
            let session = tab.dock_sessions.entry(session_id).or_default();
            session.conversation = Some(updated_conversation);
            session.running_run = Some(record.id);
            session.selected_run = Some(record.id);
            session.draft.clear();
            tab.selected_run = Some(record.id);
            tab.owned_root_runs.insert(record.id);
        }
        self.owned_runs.entry(tab_id).or_default().insert(record.id);
        self.pumps_in_flight.insert(record.id);
        let task = Self::pump_task(store, record.id, true);
        Task::batch([task, self.refresh_runtime()])
    }
}

fn review_is_current(review: &crate::review::ReviewRecord, tasks: &[TaskRecord]) -> bool {
    tasks.iter().any(|task| {
        if task.id != review.task_id {
            return false;
        }
        match review.kind {
            crate::review::ReviewKind::Plan => task.current_plan == Some(review.id),
            crate::review::ReviewKind::Diff => task.current_diff == Some(review.id),
        }
    })
}

fn sync_outputs_for_tab(tab: &mut WorkflowTab) {
    let Some(runner) = tab.runner.as_ref() else {
        return;
    };
    let output_ids: Vec<NodeId> = tab
        .workflow
        .nodes
        .values()
        .filter(|node| matches!(node.kind, NodeKind::CodeOutput { .. }))
        .map(|node| node.id)
        .collect();
    for id in output_ids {
        let text = runner
            .node_run(id)
            .map(|run| {
                run.received
                    .iter()
                    .filter_map(|received| match received.value.as_ref() {
                        Value::Text(text) => Some(text.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default();
        tab.output_contents
            .insert(id, text_editor::Content::with_text(&text));
    }
    if tab.output_selected.is_none() {
        tab.output_selected = tab
            .workflow
            .nodes
            .values()
            .find(|node| is_output(&node.kind))
            .map(|node| node.id);
    }
}

fn apply_activity_to_tab(
    tab_id: TabId,
    runs: &[RunRecord],
    owned: &BTreeMap<TabId, BTreeSet<RunId>>,
    activity: &BTreeMap<RunId, crate::store::RunActivity>,
    app: &mut Forseti,
) {
    let owned_set = owned.get(&tab_id).cloned().unwrap_or_default();
    let mut selected_run = None;
    let mut update = None;
    if let Some(tab) = app.tabs.get_mut(&tab_id) {
        tab.runtime_error = None;
        if tab.selected_run.is_none() {
            tab.selected_run = tab
                .attached_run
                .or_else(|| owned_set.iter().next().copied());
        }
        selected_run = tab.selected_run.or(tab.attached_run);
        if let Some(attached) = tab.attached_run {
            if let Some(run) = runs
                .iter()
                .find(|run| run.id == attached && owned_set.contains(&run.id))
            {
                if run.external_runner.is_some() {
                    if let Some(runner) = run.external_runner.clone() {
                        tab.runner = Some(runner);
                    }
                    tab.run_status = match run.lifecycle {
                        crate::store::RunLifecycle::Completed => AppRunStatus::Completed,
                        crate::store::RunLifecycle::Failed => AppRunStatus::Failed,
                        crate::store::RunLifecycle::Cancelled => AppRunStatus::Cancelled,
                        crate::store::RunLifecycle::Active => AppRunStatus::WaitingForAgent,
                    };
                    if run.lifecycle == crate::store::RunLifecycle::Active {
                        if let Some(act) = activity.get(&run.id) {
                            if act.tasks.iter().any(|task| !task.stage.is_terminal()) {
                                tab.run_status = AppRunStatus::WaitingForAgent;
                            } else {
                                tab.run_status = AppRunStatus::WaitingForTasks;
                            }
                        }
                    }
                }
            }
        }
        update = selected_run.and_then(|run_id| activity.get(&run_id).cloned());
    }
    if let (Some(tab), Some(act)) = (app.tabs.get_mut(&tab_id), update) {
        tab.runtime_tasks = act.tasks;
        tab.runtime_groups = act.groups;
        tab.runtime_approvals = act
            .approvals
            .iter()
            .filter(|approval| approval.status == crate::store::ApprovalStatus::Pending)
            .filter_map(|approval| {
                act.calls
                    .iter()
                    .find(|call| call.id == approval.call_id)
                    .cloned()
                    .map(|call| PendingApprovalView {
                        approval: approval.clone(),
                        call,
                    })
            })
            .collect();
        tab.runtime_calls = act.calls;
        tab.runtime_reviews = act.reviews;
        tab.runtime_audit = act.audit;
        if tab
            .selected_task
            .is_none_or(|id| !tab.runtime_tasks.iter().any(|task| task.id == id))
        {
            tab.selected_task = tab
                .runtime_tasks
                .iter()
                .find(|task| task.stage.is_visible())
                .or_else(|| tab.runtime_tasks.first())
                .map(|task| task.id);
        }
        // Keep the selected review aligned with what the panels display:
        // drop selections that no longer exist or belong to another task,
        // and default to the review the views fall back to (the selected
        // task's latest) so handlers act on what the user sees instead of
        // silently no-oping.
        let selected_task = tab.selected_task;
        tab.selected_review = tab
            .selected_review
            .filter(|id| {
                tab.runtime_reviews
                    .iter()
                    .any(|review| review.id == *id && Some(review.task_id) == selected_task)
            })
            .or_else(|| {
                selected_task.and_then(|task_id| {
                    tab.runtime_reviews
                        .iter()
                        .filter(|review| review.task_id == task_id)
                        .last()
                        .map(|review| review.id)
                })
            });
    }
    let _ = selected_run;
}

fn complete_conversation_history(
    messages: &[ConversationMessage],
) -> Vec<crate::model::AgentMessage> {
    let mut pairs: Vec<(String, String)> = Vec::new();
    let mut pending_user: Option<String> = None;
    for message in messages {
        match message.author {
            crate::task::MessageAuthor::User => {
                pending_user = Some(message.body.clone());
            }
            crate::task::MessageAuthor::Agent => {
                if let Some(user) = pending_user.take() {
                    pairs.push((user, message.body.clone()));
                }
            }
            crate::task::MessageAuthor::Reviewer => {}
        }
    }
    const BUDGET: usize = 64 * 1024;
    let mut used = 0usize;
    let mut kept = Vec::new();
    for (user, assistant) in pairs.iter().rev() {
        let bytes = user.len() + assistant.len();
        if used + bytes > BUDGET {
            break;
        }
        used += bytes;
        kept.push((
            crate::model::AgentMessage {
                role: crate::model::AgentRole::User,
                text: user.clone(),
            },
            crate::model::AgentMessage {
                role: crate::model::AgentRole::Assistant,
                text: assistant.clone(),
            },
        ));
    }
    kept.reverse();
    kept.into_iter()
        .flat_map(|(user, assistant)| [user, assistant])
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPaths {
    pub database: PathBuf,
    pub settings: PathBuf,
    pub library: PathBuf,
}

impl AppPaths {
    pub fn resolve() -> Self {
        let database = directories::ProjectDirs::from("", "", "Forseti")
            .map(|dirs| dirs.data_dir().join("forseti.redb"))
            .unwrap_or_else(|| PathBuf::from("forseti.redb"));
        Self {
            database,
            settings: settings_path(),
            library: library::library_path(),
        }
    }
}

pub fn boot_frontend_with_paths(paths: AppPaths) -> (Forseti, Task<Message>) {
    let (mut app, task) = boot_with_paths(paths);
    if let Some(store) = app.store.clone() {
        let shared = crate::webhook::WebhookShared::new(store);
        for (tab_id, tab) in &app.tabs {
            shared.update(*tab_id, tab.workflow.clone(), tab.current_path.clone());
        }
        match crate::webhook::WebhookHandle::spawn(shared) {
            Ok(handle) => app.webhook = Some(handle),
            Err(error) => app.push_error(format!("webhook listener failed: {error}")),
        }
    }
    (app, task)
}

pub fn library_search_id() -> iced::widget::Id {
    iced::widget::Id::new("library-search")
}

pub fn save_template_name_id() -> iced::widget::Id {
    iced::widget::Id::new("save-template-name")
}

pub fn orchestrator_name_id() -> iced::widget::Id {
    iced::widget::Id::new("orchestrator-name")
}

fn fit_canvas(app: &mut Forseti) {
    let mut min_x = app
        .active_tab()
        .workflow
        .nodes
        .values()
        .map(|node| node.position.x)
        .fold(f32::INFINITY, f32::min);
    let mut min_y = app
        .active_tab()
        .workflow
        .nodes
        .values()
        .map(|node| node.position.y)
        .fold(f32::INFINITY, f32::min);
    let mut max_x = app
        .active_tab()
        .workflow
        .nodes
        .values()
        .map(|node| node.position.x + ui::canvas::NODE_WIDTH)
        .fold(f32::NEG_INFINITY, f32::max);
    let mut max_y = app
        .active_tab()
        .workflow
        .nodes
        .values()
        .map(|node| node.position.y + ui::canvas::NODE_HEIGHT)
        .fold(f32::NEG_INFINITY, f32::max);
    for section in app.active_tab_mut().workflow.sections.values() {
        min_x = min_x.min(section.rect.x);
        min_y = min_y.min(section.rect.y);
        max_x = max_x.max(section.rect.x + section.rect.width);
        max_y = max_y.max(section.rect.y + section.rect.height);
    }
    if !app.active_tab().workflow.nodes.is_empty() || !app.active_tab().workflow.sections.is_empty()
    {
        let width = (max_x - min_x).max(1.0);
        let height = (max_y - min_y).max(1.0);
        let canvas_width = (app.window_size.width
            - ui::style::SIDEBAR_WIDTH
            - ui::style::SHELL_PADDING * 2.0
            - ui::style::INSPECTOR_WIDTH
            - ui::style::PANEL_GAP)
            .max(320.0);
        let canvas_height = (app.window_size.height
            - ui::style::TOOLBAR_HEIGHT
            - ui::style::SHELL_PADDING * 2.0
            - ui::style::PANEL_GAP
            - ui::style::CANVAS_HEADER_HEIGHT
            - 30.0)
            .max(300.0);
        let zoom = ((canvas_width * 0.84) / width)
            .min((canvas_height * 0.84) / height)
            .clamp(0.25, 2.5);
        app.active_tab_mut().workflow.viewport = Viewport {
            x: canvas_width / 2.0 - (min_x + width / 2.0) * zoom,
            y: canvas_height / 2.0 - (min_y + height / 2.0) * zoom,
            zoom,
        };
        app.mark_dirty();
    }
}

pub fn run() -> iced::Result {
    iced::application(
        || boot_frontend_with_paths(AppPaths::resolve()),
        update,
        view,
    )
    .title("Forseti")
    .theme(theme)
    .style(application_style)
    .window(iced::window::Settings {
        size: iced::Size::new(1440.0, 960.0),
        min_size: Some(iced::Size::new(1100.0, 720.0)),
        ..iced::window::Settings::default()
    })
    .subscription(|_| {
        iced::Subscription::batch([
            iced::time::every(std::time::Duration::from_millis(250)).map(|_| Message::RuntimeTick),
            iced::event::listen_with(|event, _status, _window| match event {
                iced::Event::Keyboard(_) | iced::Event::Window(iced::window::Event::Resized(_)) => {
                    Some(Message::GlobalEvent(event))
                }
                _ => None,
            }),
        ])
    })
    .run()
}

fn format_schedule(unix_ms: i64) -> String {
    let Ok(datetime) = time::OffsetDateTime::from_unix_timestamp(unix_ms / 1000) else {
        return String::new();
    };
    datetime
        .format(
            &time::format_description::parse_borrowed::<2>("[year]-[month]-[day] [hour]:[minute]")
                .unwrap_or_default(),
        )
        .unwrap_or_default()
}

fn parse_schedule(value: &str) -> Result<StartPolicy, String> {
    let format =
        time::format_description::parse_borrowed::<2>("[year]-[month]-[day] [hour]:[minute]")
            .map_err(|error| error.to_string())?;
    let value = value.trim();
    let parsed = time::PrimitiveDateTime::parse(value, &format)
        .map_err(|error| format!("schedule must be YYYY-MM-DD HH:MM UTC: {error}"))?;
    Ok(StartPolicy::ScheduledAt(
        parsed.assume_utc().unix_timestamp() * 1000,
    ))
}

fn theme(_: &Forseti) -> iced::Theme {
    iced::Theme::Dark
}

fn application_style(_: &Forseti, _: &iced::Theme) -> iced::theme::Style {
    iced::theme::Style {
        background_color: ui::style::APP_BG,
        text_color: ui::style::TEXT,
    }
}

pub fn settings_path() -> PathBuf {
    directories::ProjectDirs::from("com", "Forseti", "Forseti")
        .map(|dirs| dirs.config_dir().join("settings.json"))
        .unwrap_or_else(|| PathBuf::from("settings.json"))
}

#[allow(clippy::too_many_arguments)]
#[doc(hidden)]
pub fn assemble_app(
    catalog: TemplateCatalog,
    read_only: bool,
    library_error: Option<String>,
    library_path: PathBuf,
    store: Option<Arc<Store>>,
    store_error: Option<String>,
    database_path: PathBuf,
    settings: crate::settings::Settings,
    settings_path: PathBuf,
    settings_warning: Option<String>,
) -> Forseti {
    let settings = settings.sanitize();
    let dock_layout = crate::ui::dock::DockLayoutState::new(&settings.dock);
    let initial_id = TabId(1);
    let mut initial_tab = WorkflowTab::new(Workflow::default(), None);
    initial_tab.errors = store_error.into_iter().chain(settings_warning).collect();
    let mut tabs = BTreeMap::new();
    tabs.insert(initial_id, initial_tab);
    Forseti {
        tabs,
        active_tab: initial_id,
        next_tab_id: 2,
        modal: None,
        page: AppPage::Design,
        sidebar_section: SidebarSection::Blocks,
        settings_section: SettingsSection::Policy,
        settings_error: None,
        library_next_sequence: 0,
        library_write_in_flight: false,
        pending_library_save: None,
        library: catalog,
        library_read_only: read_only,
        library_error,
        library_path,
        library_search: String::new(),
        sidebar_search: String::new(),
        library_category: None,
        save_template_form: None,
        template_save_pending: false,
        confirm_delete_template: None,
        pending_action: None,
        store,
        webhook: None,
        database_path,
        runtime_runs: Vec::new(),
        refresh_in_flight: false,
        pumps_in_flight: BTreeSet::new(),
        owned_runs: BTreeMap::new(),
        activity_by_run: BTreeMap::new(),
        canvas_revision: 0,
        window_size: iced::Size::new(1440.0, 960.0),
        settings,
        settings_path,
        settings_next_sequence: 0,
        settings_save_in_flight: false,
        settings_in_flight_seq: 0,
        settings_dirty: false,
        dock_layout,
        orchestrator_form: None,
    }
}

#[cfg(not(test))]
pub fn boot() -> (Forseti, Task<Message>) {
    boot_with_paths(AppPaths::resolve())
}

pub fn boot_with_paths(paths: AppPaths) -> (Forseti, Task<Message>) {
    let path = paths.library;
    let (catalog, read_only, error) = match library::load_library(&path) {
        Ok(file) => (TemplateCatalog::new(file), false, None),
        Err(error) => (TemplateCatalog::read_only(), true, Some(error.to_string())),
    };
    let database_path = paths.database;
    let (store, store_error) = match Store::open(&database_path) {
        Ok(store) => (Some(store), None),
        Err(error) => (
            None,
            Some(format!("could not open runtime database: {error}")),
        ),
    };
    let settings_path = paths.settings;
    let (settings, settings_warning) = crate::settings::load_settings(&settings_path);
    let app = assemble_app(
        catalog,
        read_only,
        error,
        path,
        store,
        store_error,
        database_path,
        settings,
        settings_path,
        settings_warning,
    );
    (app, Task::none())
}

#[cfg(test)]
pub fn boot() -> (Forseti, Task<Message>) {
    // Never read the developer's real settings, library, or redb database in unit tests.
    let dir = std::env::temp_dir().join(format!("forseti-unit-boot-{}", uuid::Uuid::new_v4()));
    let database_path = dir.join("runtime.redb");
    let store = Store::open(&database_path).ok();
    let app = assemble_app(
        TemplateCatalog::new(LibraryFile::default()),
        false,
        None,
        dir.join("library.json"),
        store,
        None,
        database_path,
        crate::settings::Settings::default(),
        dir.join("settings.json"),
        None,
    );
    (app, Task::none())
}

fn decision_mode_blocker(workflow: &Workflow, id: NodeId) -> Option<String> {
    let node = workflow.nodes.get(&id)?;
    let NodeKind::Decision(definition) = &node.kind else {
        return None;
    };
    if definition.mode == DecisionMode::Logic && definition.options.len() != 2 {
        return Some("decision logic mode requires exactly two options".into());
    }
    for edge in workflow
        .edges
        .iter()
        .filter(|edge| edge.to == id && edge.to_port != PortId::Tools)
    {
        let Some(source) = workflow.nodes.get(&edge.from) else {
            return Some(format!(
                "Decision input edge references missing source node {}",
                edge.from.0
            ));
        };
        let Some(source_port) = source.kind.output_port(edge.from_port) else {
            return Some(format!(
                "Decision input edge uses missing source output port {:?}",
                edge.from_port
            ));
        };
        let Some(target_port) = node.kind.input_port(edge.to_port) else {
            return Some(format!(
                "Decision mode does not support incoming port {:?}",
                edge.to_port
            ));
        };
        if !source_port.data_type.is_compatible(target_port.data_type) {
            let mode_label = match definition.mode {
                DecisionMode::Rules => "Rules",
                DecisionMode::Model => "Model",
                DecisionMode::Logic => "Logic",
            };
            return Some(format!(
                "cannot switch Decision to {mode_label} mode with a {} input edge; {mode_label} requires {}",
                source_port.data_type.label(),
                target_port.data_type.label()
            ));
        }
    }
    for edge in workflow
        .edges
        .iter()
        .filter(|edge| edge.from == id && edge.from_port != PortId::Tools)
    {
        if edge.from_port == PortId::Decision && definition.mode != DecisionMode::Logic {
            return Some(
                "cannot switch Decision to Rules/Model mode while a Decision output edge is connected"
                    .into(),
            );
        }
        if node.kind.output_port(edge.from_port).is_none() {
            return Some(format!(
                "cannot switch Decision mode while output port {:?} is connected",
                edge.from_port
            ));
        }
    }
    crate::decision::validate_kind(&node.kind).err()
}

fn stage_timeout_mut(kind: &mut NodeKind) -> Option<&mut u64> {
    match kind {
        NodeKind::CodeStage(stage) => Some(&mut stage.timeout_secs),
        NodeKind::Container(container) => Some(&mut container.timeout_secs),
        NodeKind::HttpRequest(request) => Some(&mut request.timeout_secs),
        NodeKind::RestOutput(request) => Some(&mut request.timeout_secs),
        NodeKind::Decision(definition) => Some(&mut definition.model.timeout_secs),
        NodeKind::GithubPr(pull_request) => Some(&mut pull_request.timeout_secs),
        NodeKind::Git(git) => Some(&mut git.timeout_secs),
        NodeKind::JiraIssue(issue) => Some(&mut issue.timeout_secs),
        _ => None,
    }
}

fn stage_max_bytes_mut(kind: &mut NodeKind) -> Option<&mut u64> {
    match kind {
        NodeKind::FileRead { max_bytes, .. } => Some(max_bytes),
        NodeKind::FileCheck { max_bytes, .. } => Some(max_bytes),
        _ => None,
    }
}

fn stage_working_dir_mut(kind: &mut NodeKind) -> Option<&mut Option<PathBuf>> {
    match kind {
        NodeKind::CodeStage(stage) => Some(&mut stage.working_dir),
        NodeKind::GithubPr(pull_request) => Some(&mut pull_request.working_dir),
        NodeKind::Git(git) => Some(&mut git.working_dir),
        _ => None,
    }
}

fn unique_target_model_id(agent: &crate::model::AgentDefinition, base: &str) -> String {
    let mut candidate = base.to_owned();
    let mut suffix = 2;
    while candidate == agent.efficient_model
        || candidate == agent.capable_model
        || agent
            .model_targets
            .iter()
            .any(|target| target.model_id == candidate)
    {
        candidate = format!("{base}-{suffix}");
        suffix += 1;
    }
    candidate
}

fn request_delete_selected(app: &mut Forseti) -> Task<Message> {
    if app.run_active() || app.modal.is_some() {
        return Task::none();
    }
    if app.active_tab().selected_edge.is_some() {
        app.delete_selected();
        return Task::none();
    }
    if let Some(id) = app.active_tab().selected_node {
        let incident = app.active_tab().workflow.incident_edges(id).len();
        let sessions = app
            .active_tab()
            .workflow
            .agent_sessions
            .iter()
            .filter(|config| config.agent_node == id)
            .count();
        let session_running = app
            .active_tab()
            .workflow
            .agent_sessions
            .iter()
            .filter(|config| config.agent_node == id)
            .any(|config| {
                app.active_tab()
                    .dock_sessions
                    .get(&config.id)
                    .and_then(|state| state.running_run)
                    .is_some()
            });
        if session_running {
            app.push_error("cancel the active session turn before removing its agent");
            return Task::none();
        }
        if incident > 0 || sessions > 0 {
            app.modal = Some(ModalKind::DeleteSelection);
            return Task::none();
        }
    }
    app.delete_selected();
    Task::none()
}

fn close_active_surface(app: &mut Forseti) -> Task<Message> {
    match app.modal {
        None => {
            if app.page == AppPage::Activity {
                app.page = AppPage::Design;
            } else {
                app.active_tab_mut().selected_edge = None;
                app.bump_canvas();
            }
            Task::none()
        }
        Some(ModalKind::Discard) => {
            if let Some(PendingAction::CloseTab(tab_id)) = app.pending_action.take() {
                if let Some(tab) = app.tabs.get_mut(&tab_id) {
                    tab.save_intent = None;
                }
            }
            app.modal = None;
            Task::none()
        }
        Some(ModalKind::Library) => {
            app.confirm_delete_template = None;
            app.modal = None;
            Task::none()
        }
        Some(ModalKind::DeleteTemplate) => {
            app.confirm_delete_template = None;
            app.modal = Some(ModalKind::Library);
            Task::none()
        }
        Some(ModalKind::SaveTemplate) => {
            app.save_template_form = None;
            app.template_save_pending = false;
            app.modal = None;
            Task::none()
        }
        Some(ModalKind::DeleteSelection) => {
            app.modal = None;
            Task::none()
        }
        Some(ModalKind::NewWorkflow) => {
            app.modal = None;
            Task::none()
        }
        Some(ModalKind::Settings) => {
            close_settings(app);
            Task::none()
        }
        Some(ModalKind::Orchestrator) => {
            app.orchestrator_form = None;
            app.modal = None;
            Task::none()
        }
    }
}

fn global_key_shortcut(
    app: &mut Forseti,
    key: iced::keyboard::Key,
    modifiers: iced::keyboard::Modifiers,
) -> Task<Message> {
    use iced::keyboard::{Key, key::Named};
    if key == Key::Named(Named::Escape) {
        return close_active_surface(app);
    }
    if app.modal.is_some() || !(modifiers.command() || modifiers.control()) {
        return Task::none();
    }
    let shift = modifiers.shift();
    match key {
        Key::Character(value) if value.as_str().eq_ignore_ascii_case("s") => {
            if shift {
                app.request_save_as()
            } else if !app.run_active() && !app.active_tab().workflow_save_in_flight {
                app.request_save(app.active_tab, None)
            } else {
                Task::none()
            }
        }
        Key::Character(value) if value.as_str().eq_ignore_ascii_case("o") && !shift => {
            app.request_open()
        }
        Key::Character(value) if value.as_str().eq_ignore_ascii_case("n") && !shift => {
            app.modal = Some(ModalKind::NewWorkflow);
            Task::none()
        }
        Key::Named(Named::Enter) if !shift => {
            if app.page == AppPage::Design && !app.run_active() {
                app.start_run(app.active_tab)
            } else {
                Task::none()
            }
        }
        Key::Character(value) if !shift && app.page == AppPage::Design => {
            match value.as_str() {
                "1" => app.active_tab_mut().design_panel = DesignPanel::Configure,
                "2" => app.active_tab_mut().design_panel = DesignPanel::Inputs,
                "3" => app.active_tab_mut().design_panel = DesignPanel::Results,
                _ => {}
            }
            Task::none()
        }
        _ => Task::none(),
    }
}

fn load_settings_drafts(app: &mut Forseti) {
    let tab = app.active_tab();
    let policy = tab.workflow.policy.clone();
    let notifications = tab.workflow.notifications.clone();
    let defaults = (
        policy.default_effect,
        policy
            .max_calls_per_run
            .map(|value| value.to_string())
            .unwrap_or_default(),
        policy.max_tasks_per_run.to_string(),
        policy.max_delegation_depth.to_string(),
        policy.rules.iter().map(PolicyRuleDraft::from).collect(),
        notifications.system,
        notifications.webhook_url.is_some(),
        notifications.webhook_url.unwrap_or_default(),
        notifications.webhook_token_env.unwrap_or_default(),
    );
    let tab = app.active_tab_mut();
    tab.policy_default_effect = defaults.0;
    tab.policy_max_calls = defaults.1;
    tab.policy_max_tasks = defaults.2;
    tab.policy_depth = defaults.3;
    tab.policy_rules = defaults.4;
    tab.notifications_system = defaults.5;
    tab.notifications_webhook_enabled = defaults.6;
    tab.notifications_webhook_url = defaults.7;
    tab.notifications_webhook_token_env = defaults.8;
    app.settings_error = None;
}

fn close_settings(app: &mut Forseti) {
    if app.modal == Some(ModalKind::Settings) {
        app.modal = None;
    }
    app.settings_error = None;
}

fn rule_position_label(draft: &PolicyRuleDraft, index: usize) -> String {
    if draft.id.trim().is_empty() {
        format!("Rule {}", index + 1)
    } else {
        format!("Rule '{}'", draft.id.trim())
    }
}

fn policy_validation_message(error: &str, drafts: &[PolicyRuleDraft]) -> String {
    let position = drafts
        .iter()
        .position(|draft| {
            let id = draft.id.trim();
            !id.is_empty() && error.contains(id)
        })
        .or_else(|| {
            if error.contains("policy rule id") {
                drafts.iter().position(|draft| draft.id.trim().is_empty())
            } else {
                None
            }
        });
    match position {
        Some(index) => format!("{}: {error}", rule_position_label(&drafts[index], index)),
        None => format!("Policy validation failed: {error}"),
    }
}

fn confirm_policy(app: &mut Forseti) {
    let tab = app.active_tab();
    let max_calls = if tab.policy_max_calls.trim().is_empty() {
        None
    } else {
        match tab.policy_max_calls.trim().parse::<u32>() {
            Ok(value) => Some(value),
            Err(_) => {
                app.settings_error = Some(
                    "Maximum tool calls per run must be a positive whole number or blank.".into(),
                );
                return;
            }
        }
    };
    let max_tasks = match tab.policy_max_tasks.trim().parse::<u32>() {
        Ok(value) if value > 0 => value,
        _ => {
            app.settings_error =
                Some("Maximum tasks per run must be a positive nonzero integer.".into());
            return;
        }
    };
    let max_delegation_depth = match tab.policy_depth.trim().parse::<u32>() {
        Ok(value) if value > 0 => value,
        _ => {
            app.settings_error =
                Some("Maximum nested delegation depth must be a positive nonzero integer.".into());
            return;
        }
    };

    let drafts = tab.policy_rules.clone();
    let mut rules = Vec::with_capacity(drafts.len());
    for (index, draft) in drafts.iter().enumerate() {
        let rule = match draft.to_policy_rule() {
            Ok(rule) => rule,
            Err(error) => {
                app.settings_error =
                    Some(format!("{}: {error}", rule_position_label(draft, index)));
                return;
            }
        };
        if !rule.argument_schema.is_object() {
            app.settings_error = Some(format!(
                "{}: argument schema must be a JSON object",
                rule_position_label(draft, index)
            ));
            return;
        }
        if let Err(error) = jsonschema::validator_for(&rule.argument_schema) {
            app.settings_error = Some(format!(
                "{}: invalid argument schema: {error}",
                rule_position_label(draft, index)
            ));
            return;
        }
        rules.push(rule);
    }

    let policy = crate::model::WorkflowPolicy {
        default_effect: tab.policy_default_effect,
        max_calls_per_run: max_calls,
        max_tasks_per_run: max_tasks,
        max_delegation_depth,
        rules,
    };
    let mut candidate = tab.workflow.clone();
    candidate.policy = policy.clone();
    if let Err(error) = candidate.validate() {
        app.settings_error = Some(policy_validation_message(&error.to_string(), &drafts));
        return;
    }

    app.active_tab_mut().workflow.policy = policy;
    close_settings(app);
    app.mark_dirty();
}

fn confirm_notifications(app: &mut Forseti) {
    if app.run_active() {
        return;
    }
    let tab = app.active_tab();
    let url = tab.notifications_webhook_url.trim().to_owned();
    if tab.notifications_webhook_enabled {
        if url.is_empty() {
            app.settings_error = Some(
                "Webhook notification URL is required when webhook delivery is enabled.".into(),
            );
            return;
        }
        match reqwest::Url::parse(&url) {
            Ok(parsed)
                if matches!(parsed.scheme(), "http" | "https") && parsed.host_str().is_some() => {}
            _ => {
                app.settings_error =
                    Some("Webhook notification URL must be a valid http(s) URL.".into());
                return;
            }
        }
    }
    let token_env = tab.notifications_webhook_token_env.trim();
    let notifications = crate::model::NotificationSettings {
        system: tab.notifications_system,
        webhook_url: tab.notifications_webhook_enabled.then(|| url.clone()),
        webhook_token_env: (!token_env.is_empty()).then(|| token_env.to_owned()),
    };
    app.active_tab_mut().workflow.notifications = notifications;
    close_settings(app);
    app.mark_dirty();
}

pub fn update(app: &mut Forseti, message: Message) -> Task<Message> {
    match message {
        Message::CanvasSelectNode(id) => {
            app.active_tab_mut().selected_node = Some(id);
            app.active_tab_mut().selected_edge = None;
            app.active_tab_mut().design_panel = DesignPanel::Configure;
            app.initialize_drafts(id);
            app.bump_canvas();
            Task::none()
        }
        Message::CanvasSelectEdge(edge) => {
            app.active_tab_mut().selected_edge = Some(edge);
            app.active_tab_mut().selected_node = None;
            app.bump_canvas();
            Task::none()
        }
        Message::CanvasClearSelection => {
            app.active_tab_mut().selected_node = None;
            app.active_tab_mut().selected_edge = None;
            app.active_tab_mut().selected_section = None;
            app.bump_canvas();
            Task::none()
        }
        Message::CanvasMoveNode(id, position) => {
            if app.run_active() {
                return Task::none();
            }
            if let Some(node) = app.active_tab_mut().workflow.nodes.get_mut(&id) {
                node.position = position;
                app.mark_dirty();
            }
            Task::none()
        }
        Message::CanvasSetViewport(viewport) => {
            if app.run_active() || app.active_tab_mut().workflow.viewport == viewport {
                return Task::none();
            }
            app.active_tab_mut().workflow.viewport = viewport;
            app.mark_dirty();
            Task::none()
        }
        Message::CanvasConnect {
            from,
            from_port,
            to,
            to_port,
        } => {
            if app.run_active() {
                return Task::none();
            }
            match app
                .active_tab_mut()
                .workflow
                .connect(from, from_port, to, to_port)
            {
                Ok(()) => app.mark_dirty(),
                Err(error) => app.push_error(error.to_string()),
            }
            Task::none()
        }
        Message::CanvasDeleteSelected => request_delete_selected(app),
        Message::CancelDeleteSelection => {
            if app.modal == Some(ModalKind::DeleteSelection) {
                app.modal = None;
            }
            Task::none()
        }
        Message::ConfirmDeleteSelection => {
            if app.modal == Some(ModalKind::DeleteSelection) {
                app.modal = None;
                app.delete_selected();
            }
            Task::none()
        }
        Message::CloseActiveSurface => close_active_surface(app),
        Message::GlobalEvent(event) => match event {
            iced::Event::Window(iced::window::Event::Resized(size)) => {
                app.window_size = size;
                Task::none()
            }
            iced::Event::Keyboard(iced::keyboard::Event::KeyPressed {
                key,
                modifiers,
                repeat: false,
                ..
            }) => global_key_shortcut(app, key, modifiers),
            _ => Task::none(),
        },
        Message::CanvasEscape => {
            app.active_tab_mut().selected_edge = None;
            app.bump_canvas();
            Task::none()
        }
        Message::AddSection => {
            if app.run_active() {
                return Task::none();
            }
            let rect = app.new_section_rect();
            let id = app.active_tab_mut().workflow.add_section("Section", rect);
            app.active_tab_mut().selected_section = Some(id);
            app.active_tab_mut().selected_node = None;
            app.active_tab_mut().selected_edge = None;
            app.mark_dirty();
            Task::none()
        }
        Message::CanvasSelectSection(id) => {
            app.active_tab_mut().selected_section = Some(id);
            app.active_tab_mut().selected_node = None;
            app.active_tab_mut().selected_edge = None;
            Task::none()
        }
        Message::CanvasMoveSection { id, position } => {
            app.edit_section(id, |workflow, id| workflow.move_section(id, position));
            Task::none()
        }
        Message::CanvasResizeSection { id, rect } => {
            app.edit_section(id, |workflow, id| workflow.set_section_rect(id, rect));
            Task::none()
        }
        Message::SetSectionName(id, name) => {
            app.edit_section(id, |workflow, id| workflow.set_section_name(id, &name));
            Task::none()
        }
        Message::FitSectionToContents(id) => {
            let rect = app.section_contents_rect(id);
            if let Some(rect) = rect {
                app.edit_section(id, |workflow, id| workflow.set_section_rect(id, rect));
            }
            Task::none()
        }
        Message::DeleteSelectedSection => {
            app.delete_selected_section();
            Task::none()
        }
        Message::SetStartSource(id, source) => {
            app.edit_node_kind(id, move |kind| {
                if let NodeKind::Start(definition) = kind {
                    definition.source = source;
                }
            });
            Task::none()
        }
        Message::AddStartInput(id) => {
            let used = match app.active_tab_mut().workflow.nodes.get(&id) {
                Some(node) => match &node.kind {
                    NodeKind::Start(definition) => definition
                        .inputs
                        .iter()
                        .map(|input| input.kind)
                        .collect::<Vec<_>>(),
                    _ => return Task::none(),
                },
                None => return Task::none(),
            };
            let Some(kind) = StartInputKind::ALL
                .into_iter()
                .find(|kind| !used.contains(kind))
            else {
                app.push_error("Start takes one input of each kind");
                return Task::none();
            };
            app.edit_node_kind(id, move |node_kind| {
                if let NodeKind::Start(definition) = node_kind {
                    definition.inputs.push(StartInput {
                        kind,
                        name: kind.default_name().to_owned(),
                        required: false,
                    });
                }
            });
            Task::none()
        }
        Message::RemoveStartInput(id, index) => {
            app.edit_node_kind(id, move |kind| {
                if let NodeKind::Start(definition) = kind {
                    if index < definition.inputs.len() {
                        definition.inputs.remove(index);
                    }
                }
            });
            Task::none()
        }
        Message::SetStartInputName(id, index, name) => {
            app.edit_node_kind(id, move |kind| {
                if let NodeKind::Start(definition) = kind {
                    if let Some(input) = definition.inputs.get_mut(index) {
                        input.name = name;
                    }
                }
            });
            Task::none()
        }
        Message::SetStartInputKind(id, index, kind) => {
            app.set_start_input_kind(id, index, kind);
            Task::none()
        }
        Message::SetStartInputRequired(id, index, required) => {
            app.edit_node_kind(id, move |kind| {
                if let NodeKind::Start(definition) = kind {
                    if let Some(input) = definition.inputs.get_mut(index) {
                        input.required = required;
                    }
                }
            });
            Task::none()
        }
        Message::SetEndTarget(id, target) => {
            app.edit_node_kind(id, move |kind| {
                if let NodeKind::End(definition) = kind {
                    definition.target = target;
                }
            });
            Task::none()
        }
        Message::CanvasFit => {
            fit_canvas(app);
            Task::none()
        }
        Message::CanvasZoomIn | Message::CanvasZoomOut => {
            let factor = if matches!(message, Message::CanvasZoomIn) {
                1.2
            } else {
                1.0 / 1.2
            };
            let viewport = &mut app.active_tab_mut().workflow.viewport;
            let old = viewport.zoom;
            viewport.zoom = (old * factor).clamp(0.25, 2.5);
            let ratio = viewport.zoom / old;
            viewport.x = 450.0 - (450.0 - viewport.x) * ratio;
            viewport.y = 250.0 - (250.0 - viewport.y) * ratio;
            app.mark_dirty();
            Task::none()
        }
        Message::AddTemplate(id) => {
            if app.run_active() {
                return Task::none();
            }
            if let Some(template) = app.library.get(&id).cloned() {
                app.add_node_from_kind(template.blueprint.kind, &template.name);
            }
            app.active_tab_mut().design_panel = DesignPanel::Configure;
            Task::none()
        }
        Message::DuplicateSelected => {
            app.duplicate_selected();
            Task::none()
        }
        Message::DisconnectEdge(edge) => {
            if !app.run_active() && app.active_tab_mut().workflow.disconnect(&edge) {
                app.mark_dirty();
            }
            Task::none()
        }
        Message::NewTab => {
            app.new_tab();
            app.page = AppPage::Design;
            app.active_tab_mut().design_panel = DesignPanel::Configure;
            Task::none()
        }
        Message::OpenNewWorkflow => {
            app.modal = Some(ModalKind::NewWorkflow);
            Task::none()
        }
        Message::CloseNewWorkflow => {
            if app.modal == Some(ModalKind::NewWorkflow) {
                app.modal = None;
            }
            Task::none()
        }
        Message::CreateBlankWorkflow => {
            app.new_tab();
            app.page = AppPage::Design;
            app.active_tab_mut().design_panel = DesignPanel::Configure;
            app.modal = None;
            Task::none()
        }
        Message::CreateAgentStarter => {
            let id = app.append_tab(Workflow::agent_starter(), None);
            app.select_tab(id);
            let agent_id = app
                .active_tab()
                .workflow
                .nodes
                .values()
                .find(|node| matches!(node.kind, NodeKind::Agent(_)))
                .map(|node| node.id);
            app.active_tab_mut().selected_node = agent_id;
            app.active_tab_mut().selected_edge = None;
            app.active_tab_mut().design_panel = DesignPanel::Configure;
            if let Some(agent_id) = agent_id {
                app.initialize_drafts(agent_id);
            }
            app.mark_tab_dirty(id);
            app.page = AppPage::Design;
            app.modal = None;
            fit_canvas(app);
            Task::none()
        }
        Message::SelectDesignPanel(panel) => {
            app.active_tab_mut().design_panel = panel;
            Task::none()
        }
        Message::SelectSidebarSection(section) => {
            app.sidebar_section = section;
            Task::none()
        }
        Message::SidebarSearch(value) => {
            app.sidebar_search = value;
            Task::none()
        }
        Message::RenameWorkflow(name) => {
            app.active_tab_mut().workflow.name = name;
            app.mark_dirty();
            Task::none()
        }
        Message::SelectTab(tab_id) => {
            app.active_tab_mut().action_notice = None;
            app.select_tab(tab_id);
            app.active_tab_mut().action_notice = None;
            Task::none()
        }
        Message::SelectWorkflowTab(tab_id) => {
            app.active_tab_mut().action_notice = None;
            app.select_tab(tab_id);
            app.active_tab_mut().action_notice = None;
            app.page = AppPage::Design;
            Task::none()
        }
        Message::ReviewFirstIssue => {
            if let Some(node_id) = app
                .active_tab()
                .field_errors
                .keys()
                .next()
                .map(|(id, _)| *id)
            {
                let tab = app.active_tab_mut();
                tab.selected_node = Some(node_id);
                tab.selected_edge = None;
                tab.design_panel = DesignPanel::Configure;
            }
            app.page = AppPage::Design;
            Task::none()
        }
        Message::CloseTab(tab_id) => {
            if !app.tabs.contains_key(&tab_id) {
                return Task::none();
            }
            app.select_tab(tab_id);
            if app.tab_has_active_runs(tab_id) {
                app.push_tab_error(tab_id, "cancel active runs before closing this tab");
                return Task::none();
            }
            if app
                .tabs
                .get(&tab_id)
                .is_some_and(|tab| tab.workflow_save_in_flight)
            {
                app.push_tab_error(tab_id, "cannot close this tab while a save is in flight");
                return Task::none();
            }
            if app.tabs.get(&tab_id).is_some_and(|tab| tab.dirty) {
                app.pending_action = Some(PendingAction::CloseTab(tab_id));
                app.modal = Some(ModalKind::Discard);
                Task::none()
            } else {
                app.close_tab_now(tab_id);
                Task::none()
            }
        }
        Message::OpenWorkflow => app.request_open(),
        Message::SaveWorkflow => {
            if app.run_active() || app.active_tab().workflow_save_in_flight {
                return Task::none();
            }
            app.request_save(app.active_tab, None)
        }
        Message::SaveWorkflowAs => app.request_save_as(),
        Message::OpenDialogFinished(path, revision) => match path {
            Some(path) => Task::perform(
                async move {
                    let result = tokio::task::spawn_blocking({
                        let path = path.clone();
                        move || files::load_workflow(&path)
                    })
                    .await
                    .map_err(|error| format!("open task failed: {error}"))
                    .and_then(|result| result.map_err(|error| error.to_string()));
                    Message::WorkflowLoaded(path, revision, result)
                },
                |message| message,
            ),
            None => Task::none(),
        },
        Message::SaveDialogFinished(tab_id, path) => {
            if !app.tabs.contains_key(&tab_id) {
                return Task::none();
            }
            match path {
                Some(path) => {
                    let path = files::with_workflow_extension(path);
                    if app.path_owned_by_other_tab(tab_id, &path) {
                        if let Some(tab) = app.tabs.get_mut(&tab_id) {
                            tab.save_intent = None;
                        }
                        app.push_tab_error(tab_id, "another workflow tab already owns that file");
                        if app.modal == Some(ModalKind::Discard) {
                            app.modal = None;
                            app.pending_action = None;
                        }
                        return Task::none();
                    }
                    let intent = app.tabs.get(&tab_id).and_then(|tab| tab.save_intent);
                    app.save_workflow_to(tab_id, path, intent)
                }
                None => {
                    if let Some(intent) = app
                        .tabs
                        .get_mut(&tab_id)
                        .and_then(|tab| tab.save_intent.take())
                    {
                        app.pending_action = Some(intent);
                        app.modal = Some(ModalKind::Discard);
                    }
                    Task::none()
                }
            }
        }
        Message::WorkflowLoaded(path, _revision, result) => {
            match result {
                Ok(workflow) => {
                    let canonical =
                        |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
                    let target_path = canonical(&path);
                    let existing = app.tabs.iter().find_map(|(tab_id, tab)| {
                        tab.current_path
                            .as_deref()
                            .filter(|existing| canonical(existing) == target_path)
                            .map(|_| *tab_id)
                    });
                    let target = match existing {
                        Some(existing) => existing,
                        None => app.append_tab(workflow, Some(path)),
                    };
                    app.select_tab(target);
                }
                Err(error) => {
                    app.push_error(format!("could not open {}: {error}", path.display()));
                }
            }
            Task::none()
        }
        Message::WorkflowSaved(tab_id, path, revision, result) => {
            let Some(tab) = app.tabs.get_mut(&tab_id) else {
                return Task::none();
            };
            tab.workflow_save_in_flight = false;
            tab.workflow_save_path = None;
            match result {
                Ok(()) => {
                    if revision == tab.workflow_revision {
                        tab.current_path = Some(path);
                        tab.dirty = false;
                    }
                    let next = tab.pending_workflow_save.take();
                    let intent = if next.is_none() {
                        tab.save_intent.take()
                    } else {
                        None
                    };
                    if let Some(next) = next {
                        return app.start_workflow_write(tab_id, next);
                    }
                    app.sync_tab_webhook(tab_id);
                    if let Some(intent) = intent {
                        return app.perform_pending(intent);
                    }
                }
                Err(error) => {
                    tab.pending_workflow_save = None;
                    tab.save_intent = None;
                    app.push_tab_error(
                        tab_id,
                        format!("could not save {}: {error}", path.display()),
                    );
                    if app.pending_action == Some(PendingAction::CloseTab(tab_id)) {
                        app.pending_action = None;
                        app.modal = None;
                    }
                }
            }
            Task::none()
        }
        Message::ConfirmDiscard => {
            if let Some(action) = app.pending_action.take() {
                app.modal = None;
                return app.perform_pending(action);
            }
            app.modal = None;
            Task::none()
        }
        Message::ConfirmDiscardSave => {
            let action = app.pending_action.take();
            app.modal = None;
            if let Some(action @ PendingAction::CloseTab(tab_id)) = action {
                return app.request_save(tab_id, Some(action));
            }
            Task::none()
        }
        Message::CancelDiscard => {
            if let Some(PendingAction::CloseTab(tab_id)) = app.pending_action.take() {
                if let Some(tab) = app.tabs.get_mut(&tab_id) {
                    tab.save_intent = None;
                }
            }
            app.modal = None;
            Task::none()
        }
        Message::ConversationDraft(value) => {
            app.active_tab_mut().conversation_draft = value;
            Task::none()
        }
        Message::ConversationAttach(kind) => app.request_attachment(app.active_tab, kind),
        Message::ConversationAttachFinished(tab_id, kind, Some(path)) => {
            if let Some(tab) = app.tabs.get_mut(&tab_id) {
                if !tab.run_active() {
                    tab.conversation_attachments
                        .retain(|(existing, _)| *existing != kind);
                    tab.conversation_attachments.push((kind, path));
                }
            }
            Task::none()
        }
        Message::ConversationAttachFinished(_, _, None) => Task::none(),
        Message::ConversationRemoveAttachment(kind) => {
            app.active_tab_mut()
                .conversation_attachments
                .retain(|(existing, _)| *existing != kind);
            Task::none()
        }
        Message::SendConversationMessage => app.send_conversation_message(),
        Message::NewConversation => {
            app.active_tab_mut().conversation = None;
            app.active_tab_mut().conversation_draft.clear();
            app.active_tab_mut().conversation_attachments.clear();
            Task::none()
        }
        Message::SetNodeTitle(id, title) => {
            if !app.run_active() {
                if let Some(node) = app.active_tab_mut().workflow.nodes.get_mut(&id) {
                    node.title = title;
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::ChatEdited(id, action) => {
            if app.run_active() {
                return Task::none();
            }
            if let Some(content) = app.active_tab_mut().chat_contents.get_mut(&id) {
                content.perform(action);
                let text = content.text();
                if let Some(NodeKind::Chat { text: node_text }) = app
                    .active_tab_mut()
                    .workflow
                    .nodes
                    .get_mut(&id)
                    .map(|node| &mut node.kind)
                {
                    *node_text = text;
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::ContractEdited(id, index, action) => {
            if app.run_active() {
                return Task::none();
            }
            let text = {
                let tab = app.active_tab_mut();
                let Some(content) = tab.contract_contents.get_mut(&(id, index)) else {
                    return Task::none();
                };
                content.perform(action);
                content.text()
            };
            if let Some(NodeKind::Contract(contract)) = app
                .active_tab_mut()
                .workflow
                .nodes
                .get_mut(&id)
                .map(|node| &mut node.kind)
            {
                if let Some(crate::model::ContractSection::Static(section_text)) =
                    contract.sections.get_mut(index)
                {
                    *section_text = text;
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::SetContractSectionText(id, index, value) => {
            if !app.run_active() {
                let changed = if let Some(NodeKind::Contract(contract)) = app
                    .active_tab_mut()
                    .workflow
                    .nodes
                    .get_mut(&id)
                    .map(|node| &mut node.kind)
                {
                    if let Some(crate::model::ContractSection::Static(text)) =
                        contract.sections.get_mut(index)
                    {
                        *text = value.clone();
                        true
                    } else {
                        false
                    }
                } else {
                    false
                };
                if changed {
                    if let Some(content) = app
                        .active_tab_mut()
                        .contract_contents
                        .get_mut(&(id, index))
                    {
                        *content = text_editor::Content::with_text(&value);
                    }
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::SetNodePathString(id, field, value) => {
            if !app.run_active() {
                if let Some(node) = app.active_tab_mut().workflow.nodes.get_mut(&id) {
                    match (&mut node.kind, field) {
                        (NodeKind::Image { path }, PathField::Image)
                        | (NodeKind::Media { path }, PathField::Media)
                        | (NodeKind::Scope { root: path, .. }, PathField::ScopeRoot) => {
                            *path = PathBuf::from(value);
                            app.mark_dirty();
                        }
                        (NodeKind::WorkflowTool(definition), PathField::Workflow) => {
                            definition.path = PathBuf::from(value);
                            app.mark_dirty();
                        }
                        (NodeKind::FileRead { path, .. }, PathField::StagePath)
                        | (NodeKind::FileCheck { path, .. }, PathField::StagePath)
                        | (NodeKind::FileWrite { path }, PathField::StagePath) => {
                            *path = PathBuf::from(value);
                            app.mark_dirty();
                        }
                        (NodeKind::CodeStage(stage), PathField::StageWorkingDirectory) => {
                            stage.working_dir = Some(PathBuf::from(value));
                            app.mark_dirty();
                        }
                        (NodeKind::GithubPr(pull_request), PathField::StageWorkingDirectory) => {
                            pull_request.working_dir = Some(PathBuf::from(value));
                            app.mark_dirty();
                        }
                        (NodeKind::Git(git), PathField::StageWorkingDirectory) => {
                            git.working_dir = Some(PathBuf::from(value));
                            app.mark_dirty();
                        }
                        _ => {}
                    }
                }
            }
            Task::none()
        }
        Message::BrowseNodePath(id, kind) => pick_node_path(app.active_tab, id, kind),
        Message::BrowseFinished(tab_id, id, kind, path) => {
            let Some(path) = path else {
                return Task::none();
            };
            let mut changed = false;
            if let Some(tab) = app.tabs.get_mut(&tab_id) {
                if !tab.run_active() {
                    if let Some(node) = tab.workflow.nodes.get_mut(&id) {
                        match (&mut node.kind, kind) {
                            (NodeKind::Image { path: slot }, BrowseKind::Image)
                            | (NodeKind::Media { path: slot }, BrowseKind::Media)
                            | (
                                NodeKind::Scope { root: slot, .. },
                                BrowseKind::ScopeFile | BrowseKind::ScopeDirectory,
                            ) => *slot = path,
                            (NodeKind::Tool(tool), BrowseKind::WorkingDirectory) => {
                                tool.working_dir = Some(path)
                            }
                            (NodeKind::CodeStage(stage), BrowseKind::WorkingDirectory) => {
                                stage.working_dir = Some(path)
                            }
                            (NodeKind::GithubPr(pull_request), BrowseKind::WorkingDirectory) => {
                                pull_request.working_dir = Some(path)
                            }
                            (NodeKind::Git(git), BrowseKind::WorkingDirectory) => {
                                git.working_dir = Some(path)
                            }
                            (NodeKind::FileRead { path: slot, .. }, BrowseKind::StageFile)
                            | (NodeKind::FileCheck { path: slot, .. }, BrowseKind::StageFile)
                            | (NodeKind::FileWrite { path: slot }, BrowseKind::StageFile) => {
                                *slot = path
                            }
                            (NodeKind::WorkflowTool(definition), BrowseKind::Workflow) => {
                                definition.path = path
                            }
                            _ => {}
                        }
                        changed = true;
                    }
                }
            }
            if changed {
                app.mark_tab_dirty(tab_id);
            }
            Task::none()
        }
        Message::SetAgentField(id, field, value) => {
            if !app.run_active() {
                let mut dirty = false;
                {
                    let tab = app.active_tab_mut();
                    if let Some(NodeKind::Agent(agent)) =
                        tab.workflow.nodes.get_mut(&id).map(|node| &mut node.kind)
                    {
                        match field {
                            AgentField::BaseUrl => agent.base_url = value,
                            AgentField::ApiKeyEnv => agent.api_key_env = value,
                            AgentField::EfficientModel => agent.efficient_model = value,
                            AgentField::CapableModel => agent.capable_model = value,
                            AgentField::SystemPrompt => agent.system_prompt = value,
                            AgentField::AcpCommand => {
                                if let Some(acp) = &mut agent.acp {
                                    acp.command = value;
                                }
                            }
                            AgentField::AcpArgs => {
                                if let Some(acp) = &mut agent.acp {
                                    acp.args =
                                        value.split_whitespace().map(str::to_owned).collect();
                                    tab.inspector_drafts.insert((id, "acp_args".into()), value);
                                }
                            }
                            AgentField::AcpTimeout => {
                                tab.inspector_drafts
                                    .insert((id, "acp_timeout".into()), value.clone());
                                if let (Ok(timeout), Some(acp)) =
                                    (value.trim().parse::<u64>(), &mut agent.acp)
                                    && timeout > 0
                                {
                                    acp.timeout_secs = timeout;
                                }
                            }
                        }
                        dirty = true;
                    }
                }
                if dirty {
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::SetAgentAcpEnabled(id, enabled) => {
            if !app.run_active() {
                let mode =
                    app.active_tab()
                        .workflow
                        .nodes
                        .get(&id)
                        .and_then(|node| match &node.kind {
                            NodeKind::Agent(agent) => Some(agent.mode),
                            _ => None,
                        });
                if enabled && mode != Some(AgentMode::Embedded) {
                    app.push_error("ACP transport requires an embedded agent");
                    return Task::none();
                }
                let mut dirty = false;
                if let Some(tab) = app.tabs.get_mut(&app.active_tab)
                    && let Some(NodeKind::Agent(agent)) =
                        tab.workflow.nodes.get_mut(&id).map(|node| &mut node.kind)
                {
                    if enabled {
                        agent
                            .acp
                            .get_or_insert_with(crate::model::AcpConfig::default);
                        agent.route.enabled = false;
                    } else {
                        agent.acp = None;
                    }
                    tab.inspector_drafts.remove(&(id, "acp_args".into()));
                    tab.inspector_drafts.remove(&(id, "acp_timeout".into()));
                    dirty = true;
                }
                if dirty {
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::SetAgentAcpAutoApprove(id, auto_approve) => {
            if !app.run_active() {
                let mut dirty = false;
                if let Some(tab) = app.tabs.get_mut(&app.active_tab)
                    && let Some(NodeKind::Agent(agent)) =
                        tab.workflow.nodes.get_mut(&id).map(|node| &mut node.kind)
                    && let Some(acp) = &mut agent.acp
                {
                    acp.auto_approve = auto_approve;
                    dirty = true;
                }
                if dirty {
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::SetAgentAcpValiPreset(id) => {
            if !app.run_active() {
                let mut dirty = false;
                if let Some(tab) = app.tabs.get_mut(&app.active_tab)
                    && let Some(NodeKind::Agent(agent)) =
                        tab.workflow.nodes.get_mut(&id).map(|node| &mut node.kind)
                {
                    let mut acp = agent.acp.clone().unwrap_or_default();
                    acp.command = "vali".to_owned();
                    acp.args = vec!["acp".to_owned(), "--bot".to_owned(), agent.agent_id.clone()];
                    let args_text = acp.args.join(" ");
                    agent.acp = Some(acp);
                    agent.route.enabled = false;
                    tab.inspector_drafts
                        .insert((id, "acp_args".into()), args_text);
                    dirty = true;
                }
                if dirty {
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::SetAgentAcpVibePreset(id) => {
            if !app.run_active() {
                let mut dirty = false;
                if let Some(tab) = app.tabs.get_mut(&app.active_tab)
                    && let Some(NodeKind::Agent(agent)) =
                        tab.workflow.nodes.get_mut(&id).map(|node| &mut node.kind)
                    && agent.mode == AgentMode::Embedded
                {
                    let acp = crate::model::AcpConfig::vibe();
                    agent.acp = Some(acp);
                    agent.route.enabled = false;
                    tab.inspector_drafts
                        .insert((id, "acp_args".into()), String::new());
                    dirty = true;
                }
                if dirty {
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::SetToolField(id, field, value) => {
            if app.run_active() {
                return Task::none();
            }
            let tab_id = app.active_tab;
            let mut dirty = false;
            if let Some(tab) = app.tabs.get_mut(&tab_id) {
                let Some(kind) = tab.workflow.nodes.get_mut(&id).map(|node| &mut node.kind) else {
                    return Task::none();
                };
                match (kind, field) {
                    (kind, ToolField::Name) => {
                        tab.inspector_drafts
                            .insert((id, "name".into()), value.clone());
                        let name = match kind {
                            NodeKind::Tool(tool) => Some(&mut tool.name),
                            NodeKind::WorkflowTool(definition) => Some(&mut definition.name),
                            _ => None,
                        };
                        if let Some(name) = name {
                            if regex::Regex::new(r"^[A-Za-z0-9_-]{1,64}$")
                                .expect("tool name regex")
                                .is_match(&value)
                            {
                                *name = value;
                                tab.field_errors.remove(&(id, "name".into()));
                                dirty = true;
                            } else {
                                tab.field_errors.insert(
                                    (id, "name".into()),
                                    "tool name must match ^[A-Za-z0-9_-]{1,64}$".into(),
                                );
                            }
                        }
                    }
                    (kind, ToolField::Description) => {
                        let description = match kind {
                            NodeKind::Tool(tool) => Some(&mut tool.description),
                            NodeKind::WorkflowTool(definition) => Some(&mut definition.description),
                            _ => None,
                        };
                        if let Some(description) = description {
                            *description = value;
                            dirty = true;
                        }
                    }
                    (NodeKind::Tool(tool), ToolField::Program) => {
                        tool.program = value;
                        dirty = true;
                    }
                    (NodeKind::Tool(tool), ToolField::Schema) => {
                        tab.inspector_drafts
                            .insert((id, "schema".into()), value.clone());
                        match serde_json::from_str::<serde_json::Value>(&value) {
                            Ok(schema)
                                if schema.is_object()
                                    && jsonschema::validator_for(&schema).is_ok() =>
                            {
                                tool.parameters = schema;
                                tab.field_errors.remove(&(id, "schema".into()));
                                dirty = true;
                            }
                            Ok(_) => {
                                tab.field_errors.insert(
                                    (id, "schema".into()),
                                    "schema must be a valid JSON Schema object".into(),
                                );
                            }
                            Err(error) => {
                                tab.field_errors.insert(
                                    (id, "schema".into()),
                                    format!("invalid JSON: {error}"),
                                );
                            }
                        }
                    }
                    (NodeKind::Tool(tool), ToolField::Timeout) => {
                        tab.inspector_drafts
                            .insert((id, "timeout".into()), value.clone());
                        match value.trim().parse::<u64>() {
                            Ok(seconds) if (1..=300).contains(&seconds) => {
                                tool.timeout_secs = seconds;
                                tab.field_errors.remove(&(id, "timeout".into()));
                                dirty = true;
                            }
                            _ => {
                                tab.field_errors.insert(
                                    (id, "timeout".into()),
                                    "timeout must be between 1 and 300 seconds".into(),
                                );
                            }
                        }
                    }
                    _ => {}
                }
            }
            if dirty {
                app.mark_tab_dirty(tab_id);
            }
            Task::none()
        }
        Message::SetToolArg(id, index, value) => {
            if !app.run_active() {
                if let Some(NodeKind::Tool(tool)) = app
                    .active_tab_mut()
                    .workflow
                    .nodes
                    .get_mut(&id)
                    .map(|node| &mut node.kind)
                {
                    if let Some(arg) = tool.args.get_mut(index) {
                        *arg = value;
                        app.mark_dirty();
                    }
                }
            }
            Task::none()
        }
        Message::AddToolArg(id) => {
            if !app.run_active() {
                if let Some(NodeKind::Tool(tool)) = app
                    .active_tab_mut()
                    .workflow
                    .nodes
                    .get_mut(&id)
                    .map(|node| &mut node.kind)
                {
                    tool.args.push(String::new());
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::RemoveToolArg(id, index) => {
            if !app.run_active() {
                if let Some(NodeKind::Tool(tool)) = app
                    .active_tab_mut()
                    .workflow
                    .nodes
                    .get_mut(&id)
                    .map(|node| &mut node.kind)
                {
                    if index < tool.args.len() {
                        tool.args.remove(index);
                        app.mark_dirty();
                    }
                }
            }
            Task::none()
        }
        Message::SetScopeLimit(id, limit, value) => {
            if !app.run_active() {
                let key = match limit {
                    ScopeLimit::MaxFileBytes => "max_file_bytes",
                    ScopeLimit::MaxTotalBytes => "max_total_bytes",
                };
                app.active_tab_mut()
                    .inspector_drafts
                    .insert((id, key.into()), value.clone());
                match value.trim().parse::<u64>() {
                    Ok(parsed) if parsed > 0 => {
                        if let Some(NodeKind::Scope {
                            max_file_bytes,
                            max_total_bytes,
                            ..
                        }) = app
                            .active_tab_mut()
                            .workflow
                            .nodes
                            .get_mut(&id)
                            .map(|node| &mut node.kind)
                        {
                            match limit {
                                ScopeLimit::MaxFileBytes => *max_file_bytes = parsed,
                                ScopeLimit::MaxTotalBytes => *max_total_bytes = parsed,
                            }
                            app.clear_draft_error(id, key);
                            app.mark_dirty();
                        }
                    }
                    _ => app.set_draft_error(id, key, "byte limit must be greater than zero"),
                }
            }
            Task::none()
        }
        Message::SetPredicateKind(id, kind) => {
            if !app.run_active() {
                if let Some(NodeKind::Conditional { predicate }) = app
                    .active_tab_mut()
                    .workflow
                    .nodes
                    .get_mut(&id)
                    .map(|node| &mut node.kind)
                {
                    let existing = match predicate {
                        Predicate::Contains(value)
                        | Predicate::Equals(value)
                        | Predicate::Matches(value) => value.clone(),
                        _ => String::new(),
                    };
                    *predicate = match kind {
                        PredicateKind::Contains => Predicate::Contains(existing),
                        PredicateKind::Equals => Predicate::Equals(existing),
                        PredicateKind::Matches => Predicate::Matches(existing),
                        PredicateKind::IsEmpty => Predicate::IsEmpty,
                        PredicateKind::IsTrue => Predicate::IsTrue,
                    };
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::SetConditionalPattern(id, value) => {
            if !app.run_active() {
                if let Some(NodeKind::Conditional { predicate }) = app
                    .active_tab_mut()
                    .workflow
                    .nodes
                    .get_mut(&id)
                    .map(|node| &mut node.kind)
                {
                    match predicate {
                        Predicate::Contains(pattern)
                        | Predicate::Equals(pattern)
                        | Predicate::Matches(pattern) => {
                            *pattern = value;
                            app.mark_dirty();
                        }
                        _ => {}
                    }
                }
            }
            Task::none()
        }
        Message::SetGateInstructions(id, value) => {
            if !app.run_active() {
                if let Some(NodeKind::HumanGate { instructions, .. }) = app
                    .active_tab_mut()
                    .workflow
                    .nodes
                    .get_mut(&id)
                    .map(|node| &mut node.kind)
                {
                    *instructions = value;
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::AddGateParameter(id) => {
            if !app.run_active() {
                if let Some(NodeKind::HumanGate { parameters, .. }) = app
                    .active_tab_mut()
                    .workflow
                    .nodes
                    .get_mut(&id)
                    .map(|node| &mut node.kind)
                {
                    parameters.push(HumanGateParameter {
                        name: String::new(),
                        prompt: String::new(),
                        required: true,
                    });
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::RemoveGateParameter(id, index) => {
            if !app.run_active() {
                if let Some(NodeKind::HumanGate { parameters, .. }) = app
                    .active_tab_mut()
                    .workflow
                    .nodes
                    .get_mut(&id)
                    .map(|node| &mut node.kind)
                {
                    if index < parameters.len() {
                        parameters.remove(index);
                        app.mark_dirty();
                    }
                }
            }
            Task::none()
        }
        Message::SetGateParameter(id, index, field, value) => {
            if !app.run_active() {
                if let Some(NodeKind::HumanGate { parameters, .. }) = app
                    .active_tab_mut()
                    .workflow
                    .nodes
                    .get_mut(&id)
                    .map(|node| &mut node.kind)
                {
                    if let Some(parameter) = parameters.get_mut(index) {
                        match field {
                            GateParameterField::Name => parameter.name = value,
                            GateParameterField::Prompt => parameter.prompt = value,
                        }
                        app.mark_dirty();
                    }
                }
            }
            Task::none()
        }
        Message::SetGateParameterRequired(id, index, required) => {
            if !app.run_active() {
                if let Some(NodeKind::HumanGate { parameters, .. }) = app
                    .active_tab_mut()
                    .workflow
                    .nodes
                    .get_mut(&id)
                    .map(|node| &mut node.kind)
                {
                    if let Some(parameter) = parameters.get_mut(index) {
                        parameter.required = required;
                        app.mark_dirty();
                    }
                }
            }
            Task::none()
        }
        Message::SetDecisionMode(id, mode) => {
            app.set_decision_mode_checked(id, mode);
            Task::none()
        }
        Message::SetDecisionLogicOperation(id, operation) => {
            if !app.run_active() {
                app.edit_node_kind(id, move |kind| {
                    if let NodeKind::Decision(definition) = kind {
                        definition.logic_operation = operation;
                    }
                });
            }
            Task::none()
        }
        Message::SetDecisionProvider(id, provider) => {
            if !app.run_active() {
                app.edit_node_kind(id, move |kind| {
                    if let NodeKind::Decision(definition) = kind {
                        definition.model.provider = provider;
                    }
                });
            }
            Task::none()
        }
        Message::AddDecisionOption(id) => {
            if app.run_active() {
                return Task::none();
            }
            let (at_max, new_id, logic_locked) = {
                let Some(node) = app.active_tab_mut().workflow.nodes.get(&id) else {
                    return Task::none();
                };
                let NodeKind::Decision(definition) = &node.kind else {
                    return Task::none();
                };
                let logic_locked = definition.mode == DecisionMode::Logic;
                let at_max = logic_locked || definition.options.len() >= MAX_DECISION_OPTIONS;
                let new_id = if at_max {
                    None
                } else {
                    let mut number = 1;
                    Some(loop {
                        let candidate = format!("option{number}");
                        if !definition
                            .options
                            .iter()
                            .any(|option| option.id.eq_ignore_ascii_case(&candidate))
                        {
                            break candidate;
                        }
                        number += 1;
                    })
                };
                (at_max, new_id, logic_locked)
            };
            if at_max {
                app.push_error(if logic_locked {
                    "A decision logic gate takes exactly two options"
                } else {
                    "A decision takes at most 6 options"
                });
                return Task::none();
            }
            let new_id = new_id.expect("option id checked above");
            app.edit_node_kind(id, move |kind| {
                if let NodeKind::Decision(definition) = kind {
                    definition.options.push(DecisionOption {
                        id: new_id,
                        description: String::new(),
                    });
                }
            });
            Task::none()
        }
        Message::RemoveDecisionOption(id, index) => {
            if !app.run_active() {
                if !app
                    .active_tab_mut()
                    .workflow
                    .remove_decision_option(id, index)
                {
                    app.push_error("A decision needs at least two options");
                }
                app.mark_dirty();
            }
            Task::none()
        }
        Message::SetDecisionOption(id, index, field, value) => {
            if app.run_active() {
                return Task::none();
            }
            match field {
                DecisionOptionField::Id => {
                    app.active_tab_mut()
                        .workflow
                        .rename_decision_option(id, index, value);
                    app.mark_dirty();
                }
                DecisionOptionField::Description => {
                    app.edit_node_kind(id, move |kind| {
                        if let NodeKind::Decision(definition) = kind
                            && let Some(option) = definition.options.get_mut(index)
                        {
                            option.description = value;
                        }
                    });
                }
            }
            Task::none()
        }
        Message::AddDecisionRule(id) => {
            if !app.run_active() {
                app.edit_node_kind(id, |kind| {
                    if let NodeKind::Decision(definition) = kind {
                        let option = definition.options.first().map(|option| option.id.clone());
                        if let Some(option) = option {
                            definition.rules.push(DecisionRule {
                                predicate: Predicate::Contains(String::new()),
                                option,
                            });
                        }
                    }
                });
            }
            Task::none()
        }
        Message::RemoveDecisionRule(id, index) => {
            if !app.run_active() {
                app.edit_node_kind(id, move |kind| {
                    if let NodeKind::Decision(definition) = kind
                        && index < definition.rules.len()
                    {
                        definition.rules.remove(index);
                    }
                });
            }
            Task::none()
        }
        Message::SetDecisionRuleKind(id, index, kind) => {
            if !app.run_active() {
                if let Some(NodeKind::Decision(definition)) = app
                    .active_tab_mut()
                    .workflow
                    .nodes
                    .get_mut(&id)
                    .map(|node| &mut node.kind)
                    && let Some(rule) = definition.rules.get_mut(index)
                {
                    let existing = match &rule.predicate {
                        Predicate::Contains(value)
                        | Predicate::Equals(value)
                        | Predicate::Matches(value) => value.clone(),
                        _ => String::new(),
                    };
                    rule.predicate = match kind {
                        PredicateKind::Contains => Predicate::Contains(existing),
                        PredicateKind::Equals => Predicate::Equals(existing),
                        PredicateKind::Matches => Predicate::Matches(existing),
                        PredicateKind::IsEmpty => Predicate::IsEmpty,
                        PredicateKind::IsTrue => Predicate::IsTrue,
                    };
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::SetDecisionRulePattern(id, index, value) => {
            if !app.run_active() {
                if let Some(NodeKind::Decision(definition)) = app
                    .active_tab_mut()
                    .workflow
                    .nodes
                    .get_mut(&id)
                    .map(|node| &mut node.kind)
                    && let Some(rule) = definition.rules.get_mut(index)
                {
                    match &mut rule.predicate {
                        Predicate::Contains(pattern)
                        | Predicate::Equals(pattern)
                        | Predicate::Matches(pattern) => {
                            *pattern = value;
                            app.mark_dirty();
                        }
                        _ => {}
                    }
                }
            }
            Task::none()
        }
        Message::SetDecisionRuleOption(id, index, value) => {
            if !app.run_active() {
                if let Some(NodeKind::Decision(definition)) = app
                    .active_tab_mut()
                    .workflow
                    .nodes
                    .get_mut(&id)
                    .map(|node| &mut node.kind)
                    && let Some(rule) = definition.rules.get_mut(index)
                {
                    rule.option = value;
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::SetDecisionFallback(id, value) => {
            if !app.run_active() {
                if let Some(NodeKind::Decision(definition)) = app
                    .active_tab_mut()
                    .workflow
                    .nodes
                    .get_mut(&id)
                    .map(|node| &mut node.kind)
                {
                    definition.fallback = value;
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::SetHumanAnswer(id, name, value) => {
            let run_id = app
                .visible_pending_human()
                .map(|(run_id, _)| run_id)
                .or(app.active_tab().selected_run)
                .or(app.active_tab().attached_run);
            if let Some(run_id) = run_id {
                app.active_tab_mut()
                    .human_answers
                    .entry((run_id, id))
                    .or_default()
                    .insert(name, value);
            }
            Task::none()
        }
        Message::SetStageField(id, field, value) => {
            if app.run_active() {
                return Task::none();
            }
            let Some(kind) = app
                .active_tab_mut()
                .workflow
                .nodes
                .get_mut(&id)
                .map(|node| &mut node.kind)
            else {
                return Task::none();
            };
            if field == StageField::WorkingDirectory {
                let directory = value.trim().to_owned();
                let Some(slot) = stage_working_dir_mut(kind) else {
                    return Task::none();
                };
                *slot = (!directory.is_empty()).then(|| PathBuf::from(directory));
                app.mark_dirty();
                return Task::none();
            }
            if field == StageField::Timeout || field == StageField::MaxBytes {
                let tab_id = app.active_tab;
                let mut dirty = false;
                if let Some(tab) = app.tabs.get_mut(&tab_id) {
                    if let Some(kind) = tab.workflow.nodes.get_mut(&id).map(|node| &mut node.kind) {
                        if field == StageField::Timeout {
                            if let Some(slot) = stage_timeout_mut(kind) {
                                tab.inspector_drafts
                                    .insert((id, "timeout".into()), value.clone());
                                match value.trim().parse::<u64>() {
                                    Ok(seconds) if (1..=300).contains(&seconds) => {
                                        *slot = seconds;
                                        tab.field_errors.remove(&(id, "timeout".into()));
                                        dirty = true;
                                    }
                                    _ => {
                                        tab.field_errors.insert(
                                            (id, "timeout".into()),
                                            "timeout must be between 1 and 300 seconds".into(),
                                        );
                                    }
                                }
                            }
                        } else if let Some(slot) = stage_max_bytes_mut(kind) {
                            tab.inspector_drafts
                                .insert((id, "max_bytes".into()), value.clone());
                            match value.trim().parse::<u64>() {
                                Ok(limit) if limit > 0 => {
                                    *slot = limit;
                                    tab.field_errors.remove(&(id, "max_bytes".into()));
                                    dirty = true;
                                }
                                _ => {
                                    tab.field_errors.insert(
                                        (id, "max_bytes".into()),
                                        "byte limit must be greater than zero".into(),
                                    );
                                }
                            }
                        }
                    }
                }
                if dirty {
                    app.mark_tab_dirty(tab_id);
                }
                return Task::none();
            }
            match (kind, field) {
                (NodeKind::CodeStage(stage), StageField::Program) => stage.program = value,
                (NodeKind::Container(container), StageField::ContainerImage) => {
                    container.image = value
                }
                (NodeKind::Container(container), StageField::ContainerCommand) => {
                    container.command = value
                }
                (NodeKind::Container(container), StageField::ContainerWorkspace) => {
                    container.workspace = PathBuf::from(value)
                }
                (NodeKind::WebhookTrigger(definition), StageField::WebhookPath) => {
                    definition.path = value
                }
                (NodeKind::WebhookTrigger(definition), StageField::WebhookTokenEnv) => {
                    definition.token_env = value
                }
                (NodeKind::FileRead { path, .. }, StageField::Path)
                | (NodeKind::FileCheck { path, .. }, StageField::Path)
                | (NodeKind::FileWrite { path }, StageField::Path) => {
                    *path = PathBuf::from(value);
                    app.mark_dirty();
                    return Task::none();
                }
                (NodeKind::HttpRequest(request), StageField::Url)
                | (NodeKind::RestOutput(request), StageField::Url) => request.url = value,
                (NodeKind::HttpRequest(request), StageField::Body)
                | (NodeKind::RestOutput(request), StageField::Body) => request.body = value,
                (NodeKind::GithubPr(pull_request), StageField::Body) => pull_request.body = value,
                (NodeKind::JsonExtract { pointer }, StageField::Pointer) => *pointer = value,
                (NodeKind::Env { name }, StageField::EnvName) => *name = value,
                (NodeKind::FileCheck { predicate, .. }, StageField::PredicatePattern) => {
                    match predicate {
                        FilePredicate::Contains(pattern) | FilePredicate::Matches(pattern) => {
                            *pattern = value
                        }
                        _ => return Task::none(),
                    }
                    app.mark_dirty();
                    return Task::none();
                }
                (NodeKind::GithubPr(pull_request), StageField::GhPath) => {
                    pull_request.gh_path = value
                }
                (NodeKind::GithubPr(pull_request), StageField::GitPath) => {
                    pull_request.git_path = value
                }
                (NodeKind::GithubPr(pull_request), StageField::Repo) => pull_request.repo = value,
                (NodeKind::GithubPr(pull_request), StageField::Reference) => {
                    pull_request.reference = value
                }
                (NodeKind::GithubPr(pull_request), StageField::Title) => pull_request.title = value,
                (NodeKind::GithubPr(pull_request), StageField::Base) => pull_request.base = value,
                (NodeKind::GithubPr(pull_request), StageField::Head) => pull_request.head = value,
                (NodeKind::Git(git), StageField::GitPath) => git.git_path = value,
                (NodeKind::Git(git), StageField::GitMessage) => git.message = value,
                (NodeKind::Git(git), StageField::GitRemote) => git.remote = value,
                (NodeKind::Git(git), StageField::GitBranch) => git.branch = value,
                (NodeKind::JiraIssue(issue), StageField::Project) => issue.project = value,
                (NodeKind::JiraIssue(issue), StageField::IssueKey) => issue.issue_key = value,
                (NodeKind::JiraIssue(issue), StageField::IssueType) => issue.issue_type = value,
                (NodeKind::JiraIssue(issue), StageField::Summary) => issue.summary = value,
                (NodeKind::JiraIssue(issue), StageField::Description) => issue.description = value,
                (NodeKind::JiraIssue(issue), StageField::Email) => issue.email = value,
                (NodeKind::JiraIssue(issue), StageField::TokenEnv) => issue.token_env = value,
                (NodeKind::JiraIssue(issue), StageField::BaseUrl) => issue.base_url = value,
                (NodeKind::Decision(definition), StageField::DecisionEndpoint) => {
                    definition.model.endpoint = value
                }
                (NodeKind::Decision(definition), StageField::DecisionApiKeyEnv) => {
                    definition.model.api_key_env = value
                }
                (NodeKind::Decision(definition), StageField::DecisionModel) => {
                    definition.model.model = value
                }
                (NodeKind::Decision(definition), StageField::DecisionInstructions) => {
                    definition.model.instructions = value
                }
                _ => return Task::none(),
            }
            app.mark_dirty();
            Task::none()
        }
        Message::SetHttpMethod(id, method) => {
            if !app.run_active() {
                if let Some(NodeKind::HttpRequest(request) | NodeKind::RestOutput(request)) = app
                    .active_tab_mut()
                    .workflow
                    .nodes
                    .get_mut(&id)
                    .map(|node| &mut node.kind)
                {
                    request.method = method;
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::SetFilePredicateKind(id, kind) => {
            if !app.run_active() {
                if let Some(NodeKind::FileCheck { predicate, .. }) = app
                    .active_tab_mut()
                    .workflow
                    .nodes
                    .get_mut(&id)
                    .map(|node| &mut node.kind)
                {
                    let existing = match predicate {
                        FilePredicate::Contains(value) | FilePredicate::Matches(value) => {
                            value.clone()
                        }
                        _ => String::new(),
                    };
                    *predicate = match kind {
                        FilePredicateKind::Exists => FilePredicate::Exists,
                        FilePredicateKind::NotExists => FilePredicate::NotExists,
                        FilePredicateKind::Contains => FilePredicate::Contains(existing),
                        FilePredicateKind::Matches => FilePredicate::Matches(existing),
                        FilePredicateKind::IsEmpty => FilePredicate::IsEmpty,
                    };
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::AddCodeArg(id) => {
            if !app.run_active() {
                if let Some(NodeKind::CodeStage(stage)) = app
                    .active_tab_mut()
                    .workflow
                    .nodes
                    .get_mut(&id)
                    .map(|node| &mut node.kind)
                {
                    stage.args.push(String::new());
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::RemoveCodeArg(id, index) => {
            if !app.run_active() {
                if let Some(NodeKind::CodeStage(stage)) = app
                    .active_tab_mut()
                    .workflow
                    .nodes
                    .get_mut(&id)
                    .map(|node| &mut node.kind)
                {
                    if index < stage.args.len() {
                        stage.args.remove(index);
                        app.mark_dirty();
                    }
                }
            }
            Task::none()
        }
        Message::SetCodeArg(id, index, value) => {
            if !app.run_active() {
                if let Some(NodeKind::CodeStage(stage)) = app
                    .active_tab_mut()
                    .workflow
                    .nodes
                    .get_mut(&id)
                    .map(|node| &mut node.kind)
                {
                    if let Some(arg) = stage.args.get_mut(index) {
                        *arg = value;
                        app.mark_dirty();
                    }
                }
            }
            Task::none()
        }
        Message::AddContainerArg(id) => {
            if !app.run_active() {
                if let Some(NodeKind::Container(container)) = app
                    .active_tab_mut()
                    .workflow
                    .nodes
                    .get_mut(&id)
                    .map(|node| &mut node.kind)
                {
                    container.args.push(String::new());
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::RemoveContainerArg(id, index) => {
            if !app.run_active() {
                if let Some(NodeKind::Container(container)) = app
                    .active_tab_mut()
                    .workflow
                    .nodes
                    .get_mut(&id)
                    .map(|node| &mut node.kind)
                {
                    if index < container.args.len() {
                        container.args.remove(index);
                        app.mark_dirty();
                    }
                }
            }
            Task::none()
        }
        Message::SetContainerArg(id, index, value) => {
            if !app.run_active() {
                if let Some(NodeKind::Container(container)) = app
                    .active_tab_mut()
                    .workflow
                    .nodes
                    .get_mut(&id)
                    .map(|node| &mut node.kind)
                {
                    if let Some(arg) = container.args.get_mut(index) {
                        *arg = value;
                        app.mark_dirty();
                    }
                }
            }
            Task::none()
        }
        Message::AddContractSection(id, section) => {
            if !app.run_active() {
                let changed = if let Some(NodeKind::Contract(contract)) = app
                    .active_tab_mut()
                    .workflow
                    .nodes
                    .get_mut(&id)
                    .map(|node| &mut node.kind)
                {
                    contract.sections.push(section);
                    true
                } else {
                    false
                };
                if changed {
                    app.rebuild_contract_editors(id);
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::RemoveContractSection(id, index) => {
            if !app.run_active() {
                let changed = if let Some(NodeKind::Contract(contract)) = app
                    .active_tab_mut()
                    .workflow
                    .nodes
                    .get_mut(&id)
                    .map(|node| &mut node.kind)
                {
                    if index < contract.sections.len() {
                        contract.sections.remove(index);
                        true
                    } else {
                        false
                    }
                } else {
                    false
                };
                if changed {
                    app.rebuild_contract_editors(id);
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::MoveContractSectionUp(id, index) => {
            if !app.run_active() {
                let changed = if let Some(NodeKind::Contract(contract)) = app
                    .active_tab_mut()
                    .workflow
                    .nodes
                    .get_mut(&id)
                    .map(|node| &mut node.kind)
                {
                    if index > 0 && index < contract.sections.len() {
                        contract.sections.swap(index - 1, index);
                        true
                    } else {
                        false
                    }
                } else {
                    false
                };
                if changed {
                    app.rebuild_contract_editors(id);
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::MoveContractSectionDown(id, index) => {
            if !app.run_active() {
                let changed = if let Some(NodeKind::Contract(contract)) = app
                    .active_tab_mut()
                    .workflow
                    .nodes
                    .get_mut(&id)
                    .map(|node| &mut node.kind)
                {
                    if index + 1 < contract.sections.len() {
                        contract.sections.swap(index, index + 1);
                        true
                    } else {
                        false
                    }
                } else {
                    false
                };
                if changed {
                    app.rebuild_contract_editors(id);
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::SetContractSectionKind(id, index, kind) => {
            if !app.run_active() {
                let changed = if let Some(NodeKind::Contract(contract)) = app
                    .active_tab_mut()
                    .workflow
                    .nodes
                    .get_mut(&id)
                    .map(|node| &mut node.kind)
                {
                    let Some(section) = contract.sections.get_mut(index) else {
                        return Task::none();
                    };
                    let text = contract_section_text(section);
                    *section = match kind {
                        ContractSectionKind::Static => {
                            crate::model::ContractSection::Static(text)
                        }
                        ContractSectionKind::Skill => {
                            crate::model::ContractSection::Skill(PathBuf::from(text))
                        }
                        ContractSectionKind::Input => crate::model::ContractSection::Input,
                    };
                    true
                } else {
                    false
                };
                if changed {
                    app.rebuild_contract_editors(id);
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::SetContractSkill(id, index, value) => {
            if !app.run_active() {
                let changed = if let Some(NodeKind::Contract(contract)) = app
                    .active_tab_mut()
                    .workflow
                    .nodes
                    .get_mut(&id)
                    .map(|node| &mut node.kind)
                {
                    if let Some(crate::model::ContractSection::Skill(path)) =
                        contract.sections.get_mut(index)
                    {
                        *path = PathBuf::from(value.clone());
                        true
                    } else {
                        false
                    }
                } else {
                    false
                };
                if changed {
                    if let Some(content) = app
                        .active_tab_mut()
                        .contract_contents
                        .get_mut(&(id, index))
                    {
                        *content = text_editor::Content::with_text(&value);
                    }
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::SetContractPlanReview(id, mode) => {
            if !app.run_active() {
                if let Some(NodeKind::Contract(contract)) = app
                    .active_tab_mut()
                    .workflow
                    .nodes
                    .get_mut(&id)
                    .map(|node| &mut node.kind)
                {
                    contract.reviews.plan = mode;
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::SetContractDiffReview(id, mode) => {
            if !app.run_active() {
                if let Some(NodeKind::Contract(contract)) = app
                    .active_tab_mut()
                    .workflow
                    .nodes
                    .get_mut(&id)
                    .map(|node| &mut node.kind)
                {
                    contract.reviews.diff = mode;
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::SetContractReviewer(id, reviewer) => {
            if !app.run_active() {
                if let Some(NodeKind::Contract(contract)) = app
                    .active_tab_mut()
                    .workflow
                    .nodes
                    .get_mut(&id)
                    .map(|node| &mut node.kind)
                {
                    contract.reviews.reviewer = reviewer;
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::SetContractReviewerAgent(id, value) => {
            if !app.run_active() {
                if let Some(NodeKind::Contract(contract)) = app
                    .active_tab_mut()
                    .workflow
                    .nodes
                    .get_mut(&id)
                    .map(|node| &mut node.kind)
                {
                    contract.reviews.reviewer_agent_id = Some(value);
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::AddAgentSkill(id) => {
            if !app.run_active() {
                if let Some(NodeKind::Agent(agent)) = app
                    .active_tab_mut()
                    .workflow
                    .nodes
                    .get_mut(&id)
                    .map(|node| &mut node.kind)
                {
                    agent.skills.push(PathBuf::new());
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::RemoveAgentSkill(id, index) => {
            if !app.run_active() {
                if let Some(NodeKind::Agent(agent)) = app
                    .active_tab_mut()
                    .workflow
                    .nodes
                    .get_mut(&id)
                    .map(|node| &mut node.kind)
                {
                    if index < agent.skills.len() {
                        agent.skills.remove(index);
                        app.mark_dirty();
                    }
                }
            }
            Task::none()
        }
        Message::SetAgentSkill(id, index, value) => {
            if !app.run_active() {
                if let Some(NodeKind::Agent(agent)) = app
                    .active_tab_mut()
                    .workflow
                    .nodes
                    .get_mut(&id)
                    .map(|node| &mut node.kind)
                {
                    if let Some(skill) = agent.skills.get_mut(index) {
                        *skill = PathBuf::from(value);
                        app.mark_dirty();
                    }
                }
            }
            Task::none()
        }
        Message::AddHttpHeader(id) => {
            if !app.run_active() {
                if let Some(NodeKind::HttpRequest(request) | NodeKind::RestOutput(request)) = app
                    .active_tab_mut()
                    .workflow
                    .nodes
                    .get_mut(&id)
                    .map(|node| &mut node.kind)
                {
                    request.headers.push(crate::model::HttpHeader {
                        name: String::new(),
                        value: String::new(),
                    });
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::RemoveHttpHeader(id, index) => {
            if !app.run_active() {
                if let Some(NodeKind::HttpRequest(request) | NodeKind::RestOutput(request)) = app
                    .active_tab_mut()
                    .workflow
                    .nodes
                    .get_mut(&id)
                    .map(|node| &mut node.kind)
                {
                    if index < request.headers.len() {
                        request.headers.remove(index);
                        app.mark_dirty();
                    }
                }
            }
            Task::none()
        }
        Message::SetHttpHeader(id, index, field, value) => {
            if !app.run_active() {
                if let Some(NodeKind::HttpRequest(request) | NodeKind::RestOutput(request)) = app
                    .active_tab_mut()
                    .workflow
                    .nodes
                    .get_mut(&id)
                    .map(|node| &mut node.kind)
                {
                    if let Some(header) = request.headers.get_mut(index) {
                        match field {
                            HttpHeaderField::Name => header.name = value,
                            HttpHeaderField::Value => header.value = value,
                        }
                        app.mark_dirty();
                    }
                }
            }
            Task::none()
        }
        Message::SetGithubPrAction(id, action) => {
            if !app.run_active() {
                if let Some(NodeKind::GithubPr(pull_request)) = app
                    .active_tab_mut()
                    .workflow
                    .nodes
                    .get_mut(&id)
                    .map(|node| &mut node.kind)
                {
                    pull_request.action = action;
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::SetGitAction(id, action) => {
            if !app.run_active() {
                if let Some(NodeKind::Git(git)) = app
                    .active_tab_mut()
                    .workflow
                    .nodes
                    .get_mut(&id)
                    .map(|node| &mut node.kind)
                {
                    git.action = action;
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::SetGithubPrDraft(id, draft) => {
            if !app.run_active() {
                if let Some(NodeKind::GithubPr(pull_request)) = app
                    .active_tab_mut()
                    .workflow
                    .nodes
                    .get_mut(&id)
                    .map(|node| &mut node.kind)
                {
                    pull_request.draft = draft;
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::SetJiraAction(id, action) => {
            if !app.run_active() {
                if let Some(NodeKind::JiraIssue(issue)) = app
                    .active_tab_mut()
                    .workflow
                    .nodes
                    .get_mut(&id)
                    .map(|node| &mut node.kind)
                {
                    issue.action = action;
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::SetCodeLanguage(id, value) => {
            if !app.run_active() {
                if let Some(NodeKind::CodeOutput { language }) = app
                    .active_tab_mut()
                    .workflow
                    .nodes
                    .get_mut(&id)
                    .map(|node| &mut node.kind)
                {
                    *language = value;
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::SetLogicOperation(id, operation) => {
            if !app.run_active() {
                if let Some(NodeKind::Logic { operation: current }) = app
                    .active_tab_mut()
                    .workflow
                    .nodes
                    .get_mut(&id)
                    .map(|node| &mut node.kind)
                {
                    *current = operation;
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::OpenLibrary => {
            app.modal = Some(ModalKind::Library);
            return iced::widget::operation::focus(library_search_id());
        }
        Message::OpenLibraryCategory(category) => {
            app.library_category = category;
            app.modal = Some(ModalKind::Library);
            return iced::widget::operation::focus(library_search_id());
        }
        Message::CloseLibrary => {
            if app.modal == Some(ModalKind::Library) {
                app.modal = None;
            }
            app.confirm_delete_template = None;
            Task::none()
        }
        Message::LibrarySearch(search) => {
            app.library_search = search;
            Task::none()
        }
        Message::LibraryCategory(category) => {
            app.library_category = category;
            Task::none()
        }
        Message::LibraryAdd(id) => {
            if !app.run_active() {
                if let Some(template) = app.library.get(&id).cloned() {
                    app.add_node_from_kind(template.blueprint.kind, &template.name);
                    app.modal = None;
                    app.page = AppPage::Design;
                    app.active_tab_mut().design_panel = DesignPanel::Configure;
                }
            }
            Task::none()
        }
        Message::LibraryPin(id) => {
            if app.library_read_only {
                return Task::none();
            }
            let file = app
                .library_catalog_for_mutation()
                .pin(&id)
                .map_err(|error| error.to_string());
            app.library_mutation(file)
        }
        Message::LibraryUnpin(id) => {
            if app.library_read_only {
                return Task::none();
            }
            let file = app
                .library_catalog_for_mutation()
                .unpin(&id)
                .map_err(|error| error.to_string());
            app.library_mutation(file)
        }
        Message::LibraryDuplicate(id) => {
            if app.library_read_only {
                return Task::none();
            }
            let file = app
                .library_catalog_for_mutation()
                .duplicate(&id)
                .map(|(file, _)| file)
                .map_err(|error| error.to_string());
            app.library_mutation(file)
        }
        Message::LibraryDeleteRequest(id) => {
            if !app.library_read_only && id.as_str().starts_with("user:") {
                app.confirm_delete_template = Some(id);
                app.modal = Some(ModalKind::DeleteTemplate);
            }
            Task::none()
        }
        Message::LibraryDeleteConfirm => {
            if let Some(id) = app.confirm_delete_template.take() {
                let file = app
                    .library_catalog_for_mutation()
                    .delete(&id)
                    .map_err(|error| error.to_string());
                app.modal = Some(ModalKind::Library);
                return app.library_mutation(file);
            }
            Task::none()
        }
        Message::LibraryDeleteCancel => {
            app.confirm_delete_template = None;
            if app.modal == Some(ModalKind::DeleteTemplate) {
                app.modal = Some(ModalKind::Library);
            }
            Task::none()
        }
        Message::LibrarySaveFinished(file, sequence, result) => {
            app.library_write_in_flight = false;
            let pending_sequence = app.pending_library_save.as_ref().map(|next| next.sequence);
            match result {
                Ok(()) if pending_sequence == Some(sequence) => {
                    app.pending_library_save = None;
                    app.commit_library(file);
                    app.library_error = None;
                    if app.template_save_pending {
                        app.template_save_pending = false;
                        app.save_template_form = None;
                        if app.modal == Some(ModalKind::SaveTemplate) {
                            app.modal = None;
                        }
                    }
                }
                Ok(()) => {}
                Err(error) => {
                    if pending_sequence == Some(sequence) {
                        app.pending_library_save = None;
                    }
                    app.template_save_pending = false;
                    app.push_error(format!("could not save library: {error}"));
                }
            }
            if let Some(next) = app
                .pending_library_save
                .clone()
                .filter(|next| next.sequence > sequence)
            {
                return app.start_library_write(next);
            }
            Task::none()
        }
        Message::OpenSaveTemplate => {
            if app.run_active() || app.library_read_only {
                return Task::none();
            }
            let title = app.selected_node_value().map(|node| node.title.clone());
            if let Some(name) = title {
                app.save_template_form = Some(SaveTemplateForm {
                    name,
                    description: String::new(),
                });
                app.modal = Some(ModalKind::SaveTemplate);
                return iced::widget::operation::focus(save_template_name_id());
            }
            Task::none()
        }
        Message::SaveTemplateName(name) => {
            if let Some(form) = &mut app.save_template_form {
                form.name = name;
            }
            Task::none()
        }
        Message::SaveTemplateDescription(description) => {
            if let Some(form) = &mut app.save_template_form {
                form.description = description;
            }
            Task::none()
        }
        Message::ConfirmSaveTemplate => {
            let Some(form) = app.save_template_form.clone() else {
                return Task::none();
            };
            let Some(node) = app.active_tab_mut().selected_node_value().cloned() else {
                return Task::none();
            };
            match app.library_catalog_for_mutation().create(
                &form.name,
                &form.description,
                crate::model::NodeBlueprint::new(node.kind),
            ) {
                Ok((file, _)) => {
                    app.template_save_pending = true;
                    app.save_library_file(file)
                }
                Err(error) => {
                    app.push_error(error.to_string());
                    Task::none()
                }
            }
        }
        Message::CancelSaveTemplate => {
            app.save_template_form = None;
            app.template_save_pending = false;
            if app.modal == Some(ModalKind::SaveTemplate) {
                app.modal = None;
            }
            Task::none()
        }
        Message::StartRun => app.start_run(app.active_tab),
        Message::CancelRun => {
            let tab_id = app.active_tab;
            let target_run = app
                .active_tab()
                .selected_run
                .or(app.active_tab().attached_run);
            let owns_target =
                target_run.is_some_and(|run_id| app.owning_tab_for_run(run_id) == Some(tab_id));
            if !owns_target {
                app.push_error("select an owned run before cancelling it");
                return Task::none();
            }
            if let (Some(store), Some(run_id)) = (app.store.clone(), target_run) {
                if app
                    .runtime_runs
                    .iter()
                    .find(|run| run.id == run_id)
                    .is_some_and(|run| run.external_runner.is_some())
                {
                    app.pumps_in_flight.insert(run_id);
                    return Task::perform(
                        async move {
                            let dispatcher: Arc<dyn crate::dispatch::ToolDispatcher> =
                                Arc::new(Broker::new(store.clone()));
                            let services = RunServices { run_id, dispatcher };
                            let runtime = crate::external::ExternalRuntime::new(store, services);
                            let result = runtime
                                .cancel(run_id)
                                .await
                                .map(|_| ())
                                .map_err(|error| error.to_string());
                            Message::PumpFinished(run_id, result)
                        },
                        |message| message,
                    );
                }
            }
            if let Some(handle) = app.active_tab_mut().run_handle.take() {
                handle.abort();
            }
            app.active_tab_mut().run_generation =
                app.active_tab_mut().run_generation.wrapping_add(1);
            app.active_tab_mut().run_status = AppRunStatus::Cancelled;
            app.active_tab_mut().pending_human = None;
            if let Some(runner) = app.active_tab_mut().runner.as_mut() {
                runner.cancel();
            }
            if let Some(tab) = app.tabs.get_mut(&app.active_tab) {
                sync_outputs_for_tab(tab);
            }
            app.bump_canvas();
            Task::none()
        }
        Message::NodeFinished(tab_id, generation, id, result) => {
            let valid = app
                .tabs
                .get(&tab_id)
                .is_some_and(|tab| tab.run_generation == generation && tab.run_active());
            if !valid {
                return Task::none();
            }
            if let Some(tab) = app.tabs.get_mut(&tab_id) {
                tab.run_handle = None;
                if let Some(runner) = tab.runner.as_mut() {
                    runner.complete(id, result);
                }
            }
            app.bump_canvas();
            if let Some(tab) = app.tabs.get_mut(&tab_id) {
                sync_outputs_for_tab(tab);
            }
            let advance = app.advance_run(tab_id);
            let notifications = app.schedule_notifications();
            Task::batch(
                std::iter::once(advance)
                    .chain(notifications)
                    .collect::<Vec<_>>(),
            )
        }
        Message::HumanDecision(approved) => {
            let tab_id = app.active_tab;
            if app.active_tab().human_decision_in_flight.is_some() {
                return Task::none();
            }
            let Some((run_id, pending)) = app
                .visible_pending_human()
                .map(|(run_id, pending)| (run_id, pending.clone()))
            else {
                return Task::none();
            };
            let answers = app
                .active_tab()
                .human_answers
                .get(&(run_id, pending.node_id))
                .cloned()
                .unwrap_or_default();
            if approved {
                if let Some(missing) = pending.parameters.iter().find(|parameter| {
                    parameter.required
                        && answers
                            .get(&parameter.name)
                            .is_none_or(|value| value.trim().is_empty())
                }) {
                    app.push_error(format!(
                        "human gate requires an answer for {}",
                        missing.name
                    ));
                    return Task::none();
                }
            }
            let durable = app.runtime_runs.iter().any(|run| {
                run.id == run_id
                    && run.lifecycle == crate::store::RunLifecycle::Active
                    && run
                        .external_runner
                        .as_ref()
                        .and_then(|runner| runner.pending_human())
                        .is_some_and(|gate| gate.node_id == pending.node_id)
            });
            if let (true, Some(store)) = (durable, app.store.clone()) {
                let node_id = pending.node_id;
                app.active_tab_mut().human_decision_in_flight = Some((run_id, node_id));
                app.pumps_in_flight.insert(run_id);
                let dispatcher: Arc<dyn crate::dispatch::ToolDispatcher> =
                    Arc::new(Broker::new(store.clone()));
                return Task::perform(
                    async move {
                        let services = RunServices { run_id, dispatcher };
                        let runtime = crate::external::ExternalRuntime::new(store, services);
                        let result = runtime
                            .resolve_human(run_id, node_id, approved, answers)
                            .await
                            .map(|_| ())
                            .map_err(|error| error.to_string());
                        Message::HumanDecisionFinished(tab_id, run_id, node_id, result)
                    },
                    |message| message,
                );
            }
            let Some(tab) = app.tabs.get_mut(&tab_id) else {
                return Task::none();
            };
            let Some(local_pending) = tab.pending_human.take() else {
                return Task::none();
            };
            let resolved = tab.runner.as_mut().is_some_and(|runner| {
                runner.resolve_human(local_pending.node_id, approved, answers)
            });
            if resolved {
                tab.human_answers.remove(&(run_id, local_pending.node_id));
                tab.run_status = AppRunStatus::Running;
                sync_outputs_for_tab(tab);
                app.bump_canvas();
                let advance = app.advance_run(tab_id);
                let notifications = app.schedule_notifications();
                Task::batch(
                    std::iter::once(advance)
                        .chain(notifications)
                        .collect::<Vec<_>>(),
                )
            } else {
                Task::none()
            }
        }
        Message::HumanDecisionFinished(tab_id, run_id, node_id, result) => {
            if let Some(tab) = app.tabs.get_mut(&tab_id) {
                if tab.human_decision_in_flight == Some((run_id, node_id)) {
                    tab.human_decision_in_flight = None;
                }
                if result.is_ok() {
                    tab.human_answers.remove(&(run_id, node_id));
                }
            }
            pump_finished(app, run_id, result)
        }
        Message::OpenActivity => {
            app.page = AppPage::Activity;
            app.modal = None;
            app.refresh_runtime()
        }
        Message::CloseActivity => {
            app.page = AppPage::Design;
            Task::none()
        }
        Message::SelectActivitySection(section) => {
            let tab = app.active_tab_mut();
            tab.activity_section = section;
            tab.action_notice = None;
            Task::none()
        }
        Message::OpenAttention(tab_id, kind) => {
            if !app.tabs.contains_key(&tab_id) {
                return Task::none();
            }
            app.active_tab_mut().action_notice = None;
            app.select_tab(tab_id);
            app.route_attention(kind);
            app.refresh_runtime()
        }
        Message::CopyAgentCommand => {
            let command = app.agent_command_text();
            app.active_tab_mut().action_notice = Some("Agent command copied".to_owned());
            iced::clipboard::write(command)
        }
        Message::CopyReviewArtifact(review_id) => {
            if let Some(review) = app
                .active_tab()
                .runtime_reviews
                .iter()
                .find(|review| review.id == review_id)
            {
                let text = review.artifact_text().to_owned();
                app.active_tab_mut().action_notice = Some("Review artifact copied".to_owned());
                return iced::clipboard::write(text);
            }
            Task::none()
        }
        Message::RuntimeTick => {
            let mut tasks = app.schedule_pumps();
            if app.settings_dirty && !app.settings_save_in_flight {
                tasks.push(app.save_settings_now());
            }
            tasks.push(app.refresh_runtime());
            Task::batch(tasks)
        }
        Message::PumpFinished(run_id, result) => pump_finished(app, run_id, result),
        Message::RuntimeRefreshed(result) => {
            app.refresh_in_flight = false;
            match result {
                Ok(snapshot) => {
                    app.runtime_runs = snapshot.runs;
                    app.owned_runs = snapshot.owned_runs;
                    app.activity_by_run = snapshot.activity;
                    let runs = app.runtime_runs.clone();
                    let owned = app.owned_runs.clone();
                    let activity = app.activity_by_run.clone();
                    let tab_ids: Vec<TabId> = app.tabs.keys().copied().collect();
                    for tab_id in tab_ids {
                        apply_activity_to_tab(tab_id, &runs, &owned, &activity, app);
                    }
                    for tab in app.tabs.values_mut() {
                        for config in &tab.workflow.agent_sessions {
                            let session = tab.dock_sessions.entry(config.id).or_default();
                            if let Some(conversation) = snapshot.dock_conversations.get(&config.id)
                            {
                                session.conversation = Some(conversation.clone());
                            }
                            let conversation_id = session.conversation.as_ref().map(|c| c.id);
                            let mut session_runs: Vec<&RunRecord> = runs
                                .iter()
                                .filter(|run| {
                                    conversation_id.is_some() && run.conversation == conversation_id
                                })
                                .collect();
                            session_runs.sort_by_key(|run| std::cmp::Reverse(run.created_at_ms));
                            session.running_run = session_runs
                                .iter()
                                .find(|run| run.lifecycle == crate::store::RunLifecycle::Active)
                                .map(|run| run.id);
                            if session.selected_run.is_none() {
                                session.selected_run = session_runs.first().map(|run| run.id);
                            }
                            if tab.selected_session.is_none() {
                                tab.selected_session = Some(config.id);
                            }
                        }
                    }
                    let notifications = app.schedule_notifications();
                    Task::batch(notifications)
                }
                Err(error) => {
                    app.active_tab_mut().runtime_error = Some(error);
                    Task::none()
                }
            }
        }
        Message::SelectRun(run_id) => {
            app.active_tab_mut().selected_run = Some(run_id);
            app.active_tab_mut().selected_task = None;
            app.active_tab_mut().selected_review = None;
            app.active_tab_mut().action_notice = None;
            app.refresh_runtime()
        }
        Message::SelectTask(task_id) => {
            app.active_tab_mut().selected_task = Some(task_id);
            let task_group = app
                .active_tab()
                .runtime_tasks
                .iter()
                .find(|task| task.id == task_id)
                .map(|task| task.group_id);
            app.active_tab_mut().selected_group = task_group;
            app.active_tab_mut().selected_review = app
                .active_tab()
                .runtime_reviews
                .iter()
                .find(|review| review.task_id == task_id)
                .map(|review| review.id);
            app.refresh_runtime()
        }
        Message::SelectGroup(group_id) => {
            app.active_tab_mut().selected_group = Some(group_id);
            Task::none()
        }
        Message::AttachRun(run_id) => app.attach_run(run_id),
        Message::StartDeferredGroup(group_id) => {
            if !app.selected_is_attached() {
                app.push_error("select the attached run before starting a group");
                return Task::none();
            }
            let (Some(store), Some(run_id)) = (app.store.clone(), app.active_tab().selected_run)
            else {
                return Task::none();
            };
            let parent = app
                .active_tab()
                .runtime_groups
                .iter()
                .find(|group| group.id == group_id)
                .and_then(|group| group.parent_task_id);
            Task::perform(
                async move {
                    let dispatcher: Arc<dyn crate::dispatch::ToolDispatcher> =
                        Arc::new(Broker::new(store.clone()));
                    let services = RunServices { run_id, dispatcher };
                    let runtime = crate::external::ExternalRuntime::new(store, services);
                    let _ = runtime.start_group(run_id, parent, group_id).await;
                    Message::RuntimeTick
                },
                |message| message,
            )
        }
        Message::CancelRuntimeRun(run_id) => {
            let Some(store) = app.store.clone() else {
                return Task::none();
            };
            Task::perform(
                async move {
                    let dispatcher: Arc<dyn crate::dispatch::ToolDispatcher> =
                        Arc::new(Broker::new(store.clone()));
                    let services = RunServices { run_id, dispatcher };
                    let runtime = crate::external::ExternalRuntime::new(store, services);
                    let result = runtime
                        .cancel(run_id)
                        .await
                        .map(|_| ())
                        .map_err(|error| error.to_string());
                    Message::PumpFinished(run_id, result)
                },
                |message| message,
            )
        }
        Message::ChatDraft(value) => {
            app.active_tab_mut().chat_draft = value;
            Task::none()
        }
        Message::SendChat => app.send_chat(),
        Message::ChatSent(tab_id, body, result) => {
            if let Some(tab) = app.tabs.get_mut(&tab_id) {
                tab.chat_send_in_flight = false;
                match result {
                    Ok(()) => tab.chat_draft.clear(),
                    Err(error) => {
                        tab.chat_draft = body;
                        tab.errors.push(error);
                    }
                }
            }
            app.refresh_runtime()
        }
        Message::CommentDraft(value) => {
            app.active_tab_mut().comment_draft = value;
            Task::none()
        }
        Message::DecisionNote(value) => {
            app.active_tab_mut().decision_note = value;
            Task::none()
        }
        Message::SelectReview(review_id) => {
            app.active_tab_mut().selected_review = Some(review_id);
            app.active_tab_mut().review_anchor = None;
            app.active_tab_mut().selected_thread = None;
            app.active_tab_mut().action_notice = None;
            Task::none()
        }
        Message::SetReviewAnchor(anchor) => {
            app.active_tab_mut().review_anchor = Some(anchor);
            Task::none()
        }
        Message::AddReviewComment => {
            if app.active_tab().review_submission.is_some() {
                return Task::none();
            }
            let Some(store) = app.store.clone() else {
                return Task::none();
            };
            let Some(review_id) = app.active_tab().selected_review else {
                app.push_error("select a review version before commenting");
                return Task::none();
            };
            let pending_owned = app.active_tab().runtime_reviews.iter().any(|review| {
                review.id == review_id && review.waiting_for_human()
            }) && app.selected_is_owned();
            if !pending_owned {
                return Task::none();
            }
            let Some(anchor) = app.active_tab().review_anchor.clone() else {
                app.push_error("select a plan line or diff line before commenting");
                return Task::none();
            };
            let body = app.active_tab().comment_draft.clone();
            if body.trim().is_empty() {
                return Task::none();
            }
            let tab_id = app.active_tab;
            let submission = ReviewSubmission::Comment {
                review_id,
                body: body.clone(),
            };
            app.active_tab_mut().review_submission = Some(submission.clone());
            Task::perform(
                async move {
                    tokio::task::spawn_blocking(move || {
                        crate::review::add_comment(&store, review_id, anchor, &body)
                    })
                    .await
                    .map_err(|error| format!("comment task failed: {error}"))
                    .and_then(|result| result.map(|_| ()).map_err(|error| error.to_string()))
                },
                move |result| Message::ReviewFinished(tab_id, submission, result),
            )
        }
        Message::ReplyDraft(value) => {
            app.active_tab_mut().reply_draft = value;
            Task::none()
        }
        Message::ReassignDraft(value) => {
            app.active_tab_mut().reassign_draft = value;
            Task::none()
        }
        Message::SelectThread(thread_id) => {
            app.active_tab_mut().selected_thread = Some(thread_id);
            Task::none()
        }
        Message::ReplyToThread {
            review_id,
            thread_id,
        } => {
            let body = app.active_tab().reply_draft.clone();
            if body.trim().is_empty() {
                return Task::none();
            }
            let submission = ReviewSubmission::Reply {
                review_id,
                thread_id,
                body: body.clone(),
            };
            app.review_thread_submission(
                review_id,
                thread_id,
                submission,
                move |store, rid, tid| {
                    crate::review::reply_thread(
                        store,
                        rid,
                        tid,
                        crate::task::MessageAuthor::User,
                        &body,
                    )
                    .map(|_| ())
                    .map_err(|error| error.to_string())
                },
            )
        }
        Message::ResolveThread {
            review_id,
            thread_id,
        } => {
            let submission = ReviewSubmission::Resolve {
                review_id,
                thread_id,
            };
            app.review_thread_submission(review_id, thread_id, submission, |store, rid, tid| {
                crate::review::resolve_thread(store, rid, tid)
                    .map(|_| ())
                    .map_err(|error| error.to_string())
            })
        }
        Message::ReassignThread {
            review_id,
            thread_id,
        } => {
            let agent_id = app.active_tab().reassign_draft.clone();
            if agent_id.trim().is_empty() {
                return Task::none();
            }
            let submission = ReviewSubmission::Reassign {
                review_id,
                thread_id,
                agent_id: agent_id.clone(),
            };
            app.review_thread_submission(
                review_id,
                thread_id,
                submission,
                move |store, rid, tid| {
                    crate::review::reassign_thread(store, rid, tid, &agent_id)
                        .map(|_| ())
                        .map_err(|error| error.to_string())
                },
            )
        }
        Message::ReviewDecision(review_id, approved) => app.review_decision(review_id, approved),
        Message::ReviewFinished(tab_id, submission, result) => {
            if let Some(tab) = app.tabs.get_mut(&tab_id) {
                if tab.review_submission.as_ref() == Some(&submission) {
                    tab.review_submission = None;
                    match (&submission, &result) {
                        (ReviewSubmission::Decision(_), Ok(())) => tab.decision_note.clear(),
                        (ReviewSubmission::Comment { .. }, Ok(())) => {
                            tab.comment_draft.clear();
                            tab.review_anchor = None;
                        }
                        (ReviewSubmission::Comment { body, .. }, Err(_)) => {
                            tab.comment_draft = body.clone()
                        }
                        (ReviewSubmission::Decision(_), Err(_)) => {}
                        (ReviewSubmission::Reply { .. }, Ok(())) => tab.reply_draft.clear(),
                        (ReviewSubmission::Reply { body, .. }, Err(_)) => {
                            tab.reply_draft = body.clone()
                        }
                        (ReviewSubmission::Resolve { .. }, _) => {}
                        (ReviewSubmission::Reassign { .. }, Ok(())) => tab.reassign_draft.clear(),
                        (ReviewSubmission::Reassign { agent_id, .. }, Err(_)) => {
                            tab.reassign_draft = agent_id.clone()
                        }
                    }
                }
                if let Err(error) = result {
                    tab.errors.push(error);
                }
            }
            app.refresh_runtime()
        }
        Message::ApproveCall(id) => app.decide_approval(id, true),
        Message::RejectCall(id) => app.decide_approval(id, false),
        Message::DecisionFinished(tab_id, approval_id, result) => {
            if let Some(tab) = app.tabs.get_mut(&tab_id) {
                if tab.approval_in_flight == Some(approval_id) {
                    tab.approval_in_flight = None;
                }
                if let Err(error) = result {
                    tab.errors.push(error);
                }
            }
            app.refresh_runtime()
        }
        Message::DelegateTitle(value) => {
            app.active_tab_mut().delegate_title = value;
            Task::none()
        }
        Message::DelegateInstructions(value) => {
            app.active_tab_mut().delegate_instructions = value;
            Task::none()
        }
        Message::DelegateAgents(value) => {
            app.active_tab_mut().delegate_agents = value;
            Task::none()
        }
        Message::DelegateFlow(flow) => {
            app.active_tab_mut().delegate_flow = flow;
            Task::none()
        }
        Message::DelegateSchedule(mode) => {
            app.active_tab_mut().delegate_schedule = mode;
            Task::none()
        }
        Message::DelegateScheduleText(value) => {
            app.active_tab_mut().delegate_schedule_text = value;
            Task::none()
        }
        Message::DelegatePlanReview(value) => {
            app.active_tab_mut().delegate_plan_review = value;
            Task::none()
        }
        Message::DelegateDiffReview(value) => {
            app.active_tab_mut().delegate_diff_review = value;
            Task::none()
        }
        Message::DelegateWorker(worker, checked) => {
            if checked {
                app.active_tab_mut().delegate_workers.insert(worker);
            } else {
                app.active_tab_mut().delegate_workers.remove(&worker);
            }
            Task::none()
        }
        Message::SubmitDelegation => app.submit_delegation(),
        Message::DelegationFinished(tab_id, result) => {
            if let Some(tab) = app.tabs.get_mut(&tab_id) {
                match result {
                    Ok(()) => {
                        tab.delegate_title.clear();
                        tab.delegate_instructions.clear();
                        tab.delegate_agents.clear();
                    }
                    Err(error) => tab.errors.push(error),
                }
            }
            app.refresh_runtime()
        }
        Message::OpenSettings(section) => {
            load_settings_drafts(app);
            app.settings_section = section;
            app.settings_error = None;
            app.modal = Some(ModalKind::Settings);
            Task::none()
        }
        Message::SelectSettingsSection(section) => {
            app.settings_section = section;
            app.settings_error = None;
            Task::none()
        }
        Message::CloseSettings => {
            close_settings(app);
            Task::none()
        }
        Message::PolicyDefaultEffect(value) => {
            app.active_tab_mut().policy_default_effect = value;
            Task::none()
        }
        Message::PolicyMaxCalls(value) => {
            app.active_tab_mut().policy_max_calls = value;
            Task::none()
        }
        Message::PolicyMaxTasks(value) => {
            app.active_tab_mut().policy_max_tasks = value;
            Task::none()
        }
        Message::PolicyDepth(value) => {
            app.active_tab_mut().policy_depth = value;
            Task::none()
        }
        Message::PolicyAddRule => {
            app.active_tab_mut()
                .policy_rules
                .push(PolicyRuleDraft::default());
            app.settings_error = None;
            Task::none()
        }
        Message::PolicyRemoveRule(index) => {
            if index < app.active_tab().policy_rules.len() {
                app.active_tab_mut().policy_rules.remove(index);
            }
            Task::none()
        }
        Message::PolicyRuleText(index, field, value) => {
            if let Some(rule) = app.active_tab_mut().policy_rules.get_mut(index) {
                match field {
                    PolicyRuleField::Id => rule.id = value,
                    PolicyRuleField::Agents => rule.agent_ids = value,
                    PolicyRuleField::Tools => rule.tool_names = value,
                    PolicyRuleField::Schema => rule.argument_schema = value,
                }
            }
            Task::none()
        }
        Message::PolicyRuleEffect(index, effect) => {
            if let Some(rule) = app.active_tab_mut().policy_rules.get_mut(index) {
                rule.effect = effect;
            }
            Task::none()
        }
        Message::ConfirmPolicy => {
            confirm_policy(app);
            Task::none()
        }
        Message::SetAgentMode(id, mode) => {
            if !app.run_active() {
                let has_acp = app
                    .active_tab()
                    .workflow
                    .nodes
                    .get(&id)
                    .and_then(|node| match &node.kind {
                        NodeKind::Agent(agent) => agent.acp.as_ref(),
                        _ => None,
                    })
                    .is_some();
                if has_acp && mode != AgentMode::Embedded {
                    app.push_error("disable ACP before switching away from embedded agents");
                    return Task::none();
                }
                let referenced = app
                    .active_tab()
                    .workflow
                    .agent_sessions
                    .iter()
                    .any(|session| session.agent_node == id);
                if referenced && mode != AgentMode::Embedded {
                    app.push_error("dock sessions require embedded agents");
                    return Task::none();
                }
                let mut changed = false;
                if let Some(tab) = app.tabs.get_mut(&app.active_tab) {
                    if let Some(NodeKind::Agent(agent)) =
                        tab.workflow.nodes.get_mut(&id).map(|node| &mut node.kind)
                    {
                        agent.mode = mode;
                        if mode == AgentMode::Embedded {
                            agent.start = StartPolicy::Immediate;
                            agent.reviews = ReviewRequirements::default();
                        } else {
                            agent.route.enabled = false;
                        }
                        changed = true;
                    }
                }
                if changed {
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::SetReviewer(id, reviewer) => {
            let managed = app.active_tab().workflow.contract_reviews(id).is_some()
                && matches!(
                    app.active_tab().workflow.nodes.get(&id).map(|node| &node.kind),
                    Some(NodeKind::Agent(_) | NodeKind::AgentGroup(_))
                );
            if !app.run_active() && !managed {
                if let Some(reviews) = app
                    .active_tab_mut()
                    .workflow
                    .nodes
                    .get_mut(&id)
                    .and_then(|node| review_requirements_mut(&mut node.kind))
                {
                    reviews.reviewer = reviewer;
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::SetReviewerAgent(id, value) => {
            let managed = app.active_tab().workflow.contract_reviews(id).is_some()
                && matches!(
                    app.active_tab().workflow.nodes.get(&id).map(|node| &node.kind),
                    Some(NodeKind::Agent(_) | NodeKind::AgentGroup(_))
                );
            if !app.run_active() && !managed {
                if let Some(reviews) = app
                    .active_tab_mut()
                    .workflow
                    .nodes
                    .get_mut(&id)
                    .and_then(|node| review_requirements_mut(&mut node.kind))
                {
                    reviews.reviewer_agent_id = Some(value);
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::SetAgentRouteEnabled(id, enabled) => {
            if !app.run_active() {
                if let Some(NodeKind::Agent(agent)) = app
                    .active_tab_mut()
                    .workflow
                    .nodes
                    .get_mut(&id)
                    .map(|node| &mut node.kind)
                {
                    agent.route.enabled =
                        enabled && agent.mode == AgentMode::Embedded && agent.acp.is_none();
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::SetAgentRouteStrategy(id, strategy) => {
            if !app.run_active() {
                if let Some(NodeKind::Agent(agent)) = app
                    .active_tab_mut()
                    .workflow
                    .nodes
                    .get_mut(&id)
                    .map(|node| &mut node.kind)
                {
                    agent.route.strategy = strategy;
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::SetModelTargetMode(id, tier, mode) => {
            if !app.run_active() {
                let mut dirty = false;
                {
                    let tab = app.active_tab_mut();
                    if let Some(NodeKind::Agent(agent)) =
                        tab.workflow.nodes.get_mut(&id).map(|node| &mut node.kind)
                        && agent.mode == AgentMode::Embedded
                        && agent.acp.is_none()
                    {
                        agent.model_targets.retain(|target| target.tier != tier);
                        let args_key = format!("model_target_args_{}", tier.key());
                        let timeout_key = format!("model_target_timeout_{}", tier.key());
                        tab.inspector_drafts.remove(&(id, args_key));
                        tab.inspector_drafts.remove(&(id, timeout_key));
                        let transport = match mode {
                            ModelTargetMode::Default => None,
                            ModelTargetMode::Http => {
                                Some(crate::model::ModelTargetTransport::Http {
                                    base_url: agent.base_url.clone(),
                                    api_key_env: agent.api_key_env.clone(),
                                })
                            }
                            ModelTargetMode::Acp => Some(crate::model::ModelTargetTransport::Acp {
                                config: crate::model::AcpConfig::vibe(),
                            }),
                        };
                        if let Some(transport) = transport {
                            let base_name = match (&transport, tier) {
                                (
                                    crate::model::ModelTargetTransport::Http { .. },
                                    crate::model::ModelTargetTier::Efficient,
                                ) => {
                                    format!("{}-http", agent.efficient_model)
                                }
                                (
                                    crate::model::ModelTargetTransport::Http { .. },
                                    crate::model::ModelTargetTier::Capable,
                                ) => {
                                    format!("{}-http", agent.capable_model)
                                }
                                (crate::model::ModelTargetTransport::Acp { .. }, _) => {
                                    "vibe".to_owned()
                                }
                            };
                            let model_id = unique_target_model_id(agent, &base_name);
                            agent.model_targets.push(crate::model::ModelTarget {
                                model_id,
                                tier,
                                transport,
                            });
                            agent.model_targets.sort_by_key(|target| target.tier);
                        }
                        dirty = true;
                    }
                }
                if dirty {
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::SetModelTargetField(id, tier, field, value) => {
            if !app.run_active() {
                let mut dirty = false;
                {
                    let tab = app.active_tab_mut();
                    if let Some(NodeKind::Agent(agent)) =
                        tab.workflow.nodes.get_mut(&id).map(|node| &mut node.kind)
                        && let Some(target) = agent
                            .model_targets
                            .iter_mut()
                            .find(|target| target.tier == tier)
                    {
                        match field {
                            ModelTargetField::ModelId => target.model_id = value,
                            ModelTargetField::HttpBaseUrl => {
                                if let crate::model::ModelTargetTransport::Http {
                                    base_url, ..
                                } = &mut target.transport
                                {
                                    *base_url = value;
                                }
                            }
                            ModelTargetField::HttpApiKeyEnv => {
                                if let crate::model::ModelTargetTransport::Http {
                                    api_key_env,
                                    ..
                                } = &mut target.transport
                                {
                                    *api_key_env = value;
                                }
                            }
                            ModelTargetField::AcpCommand => {
                                if let crate::model::ModelTargetTransport::Acp { config } =
                                    &mut target.transport
                                {
                                    config.command = value;
                                }
                            }
                            ModelTargetField::AcpArgs => {
                                if let crate::model::ModelTargetTransport::Acp { config } =
                                    &mut target.transport
                                {
                                    config.args =
                                        value.split_whitespace().map(str::to_owned).collect();
                                    tab.inspector_drafts.insert(
                                        (id, format!("model_target_args_{}", tier.key())),
                                        value,
                                    );
                                }
                            }
                            ModelTargetField::AcpTimeout => {
                                tab.inspector_drafts.insert(
                                    (id, format!("model_target_timeout_{}", tier.key())),
                                    value.clone(),
                                );
                                if let crate::model::ModelTargetTransport::Acp { config } =
                                    &mut target.transport
                                    && let Ok(timeout) = value.trim().parse::<u64>()
                                    && timeout > 0
                                {
                                    config.timeout_secs = timeout;
                                }
                            }
                        }
                        dirty = true;
                    }
                }
                if dirty {
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::SetAgentId(id, value) => {
            if !app.run_active() {
                if let Some(NodeKind::Agent(agent)) = app
                    .active_tab_mut()
                    .workflow
                    .nodes
                    .get_mut(&id)
                    .map(|node| &mut node.kind)
                {
                    agent.agent_id = value;
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::SetAgentStart(id, start) => {
            if !app.run_active() {
                if let Some(NodeKind::Agent(agent)) = app
                    .active_tab_mut()
                    .workflow
                    .nodes
                    .get_mut(&id)
                    .map(|node| &mut node.kind)
                {
                    agent.start = start;
                    if let StartPolicy::ScheduledAt(ms) = start {
                        app.active_tab_mut()
                            .schedule_drafts
                            .insert(id, format_schedule(ms));
                    }
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::SetAgentSchedule(id, value) => {
            app.active_tab_mut()
                .schedule_drafts
                .insert(id, value.clone());
            match parse_schedule(&value) {
                Ok(start) => {
                    if let Some(NodeKind::Agent(agent)) = app
                        .active_tab_mut()
                        .workflow
                        .nodes
                        .get_mut(&id)
                        .map(|node| &mut node.kind)
                    {
                        agent.start = start;
                        app.clear_draft_error(id, "schedule");
                        app.mark_dirty();
                    }
                }
                Err(error) => app.set_draft_error(id, "schedule", error),
            }
            Task::none()
        }
        Message::SetPlanReview(id, mode) => {
            let managed = app.active_tab().workflow.contract_reviews(id).is_some()
                && matches!(
                    app.active_tab().workflow.nodes.get(&id).map(|node| &node.kind),
                    Some(NodeKind::Agent(_) | NodeKind::AgentGroup(_))
                );
            if !app.run_active() && !managed {
                if let Some(reviews) = app
                    .active_tab_mut()
                    .workflow
                    .nodes
                    .get_mut(&id)
                    .and_then(|node| review_requirements_mut(&mut node.kind))
                {
                    reviews.plan = mode;
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::SetDiffReview(id, mode) => {
            let managed = app.active_tab().workflow.contract_reviews(id).is_some()
                && matches!(
                    app.active_tab().workflow.nodes.get(&id).map(|node| &node.kind),
                    Some(NodeKind::Agent(_) | NodeKind::AgentGroup(_))
                );
            if !app.run_active() && !managed {
                if let Some(reviews) = app
                    .active_tab_mut()
                    .workflow
                    .nodes
                    .get_mut(&id)
                    .and_then(|node| review_requirements_mut(&mut node.kind))
                {
                    reviews.diff = mode;
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::AddGroupMember(id) => {
            if !app.run_active() {
                if let Some(NodeKind::AgentGroup(group)) = app
                    .active_tab_mut()
                    .workflow
                    .nodes
                    .get_mut(&id)
                    .map(|node| &mut node.kind)
                {
                    group.members.push(crate::model::AgentMember {
                        agent_id: "default".into(),
                        instructions: "Complete the assigned work.".into(),
                    });
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::RemoveGroupMember(id, index) => {
            if !app.run_active() {
                if let Some(NodeKind::AgentGroup(group)) = app
                    .active_tab_mut()
                    .workflow
                    .nodes
                    .get_mut(&id)
                    .map(|node| &mut node.kind)
                {
                    if index < group.members.len() {
                        group.members.remove(index);
                        app.mark_dirty();
                    }
                }
            }
            Task::none()
        }
        Message::SetGroupMemberAgent(id, index, value) => {
            if !app.run_active() {
                if let Some(NodeKind::AgentGroup(group)) = app
                    .active_tab_mut()
                    .workflow
                    .nodes
                    .get_mut(&id)
                    .map(|node| &mut node.kind)
                {
                    if let Some(member) = group.members.get_mut(index) {
                        member.agent_id = value;
                        app.mark_dirty();
                    }
                }
            }
            Task::none()
        }
        Message::SetGroupMemberInstructions(id, index, value) => {
            if !app.run_active() {
                if let Some(NodeKind::AgentGroup(group)) = app
                    .active_tab_mut()
                    .workflow
                    .nodes
                    .get_mut(&id)
                    .map(|node| &mut node.kind)
                {
                    if let Some(member) = group.members.get_mut(index) {
                        member.instructions = value;
                        app.mark_dirty();
                    }
                }
            }
            Task::none()
        }
        Message::SetGroupFlow(id, flow) => {
            if !app.run_active() {
                if let Some(NodeKind::AgentGroup(group)) = app
                    .active_tab_mut()
                    .workflow
                    .nodes
                    .get_mut(&id)
                    .map(|node| &mut node.kind)
                {
                    group.flow = flow;
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::SetGroupStart(id, start) => {
            if !app.run_active() {
                if let Some(NodeKind::AgentGroup(group)) = app
                    .active_tab_mut()
                    .workflow
                    .nodes
                    .get_mut(&id)
                    .map(|node| &mut node.kind)
                {
                    group.start = start;
                    if let StartPolicy::ScheduledAt(ms) = start {
                        app.active_tab_mut()
                            .schedule_drafts
                            .insert(id, format_schedule(ms));
                    }
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::SetGroupSchedule(id, value) => {
            app.active_tab_mut()
                .schedule_drafts
                .insert(id, value.clone());
            match parse_schedule(&value) {
                Ok(start) => {
                    if let Some(NodeKind::AgentGroup(group)) = app
                        .active_tab_mut()
                        .workflow
                        .nodes
                        .get_mut(&id)
                        .map(|node| &mut node.kind)
                    {
                        group.start = start;
                        app.clear_draft_error(id, "schedule");
                        app.mark_dirty();
                    }
                }
                Err(error) => app.set_draft_error(id, "schedule", error),
            }
            Task::none()
        }
        Message::SelectOutput(id) => {
            app.active_tab_mut().output_selected = Some(id);
            app.active_tab_mut().design_panel = DesignPanel::Results;
            app.active_tab_mut().action_notice = None;
            Task::none()
        }
        Message::CopyOutput(id) => {
            let text = ui::output::output_copy_text(app, id);
            if text.trim().is_empty() {
                app.active_tab_mut().action_notice = Some("Nothing textual to copy".to_owned());
                Task::none()
            } else {
                app.active_tab_mut().action_notice = Some("Output copied".to_owned());
                iced::clipboard::write(text)
            }
        }
        Message::SaveOutput(id) => save_output(app, app.active_tab, id),
        Message::SaveOutputTo(id, path) => save_output_to(app, app.active_tab, id, path),
        Message::OutputSaved(tab_id, result) => {
            if let (Some(tab), Err(error)) = (app.tabs.get_mut(&tab_id), result) {
                tab.errors.push(error);
            }
            Task::none()
        }
        Message::NotificationsSystem(enabled) => {
            app.active_tab_mut().notifications_system = enabled;
            Task::none()
        }
        Message::NotificationsWebhook(enabled) => {
            app.active_tab_mut().notifications_webhook_enabled = enabled;
            Task::none()
        }
        Message::NotificationsWebhookUrl(value) => {
            app.active_tab_mut().notifications_webhook_url = value;
            Task::none()
        }
        Message::NotificationsWebhookTokenEnv(value) => {
            app.active_tab_mut().notifications_webhook_token_env = value;
            Task::none()
        }
        Message::ConfirmNotifications => {
            confirm_notifications(app);
            Task::none()
        }
        Message::NewOrchestrator => {
            app.orchestrator_form = Some(OrchestratorForm::default());
            app.modal = Some(ModalKind::Orchestrator);
            return iced::widget::operation::focus(orchestrator_name_id());
        }
        Message::CloseOrchestrator => {
            if app.modal == Some(ModalKind::Orchestrator) {
                app.modal = None;
            }
            app.orchestrator_form = None;
            Task::none()
        }
        Message::OrchestratorName(value) => {
            if let Some(form) = &mut app.orchestrator_form {
                form.name = value;
            }
            Task::none()
        }
        Message::OrchestratorCoordinator(value) => {
            if let Some(form) = &mut app.orchestrator_form {
                form.coordinator_id = value;
            }
            Task::none()
        }
        Message::OrchestratorAddWorker => {
            if let Some(form) = &mut app.orchestrator_form {
                if form.workers.len() < 32 {
                    form.workers.push(OrchestratorWorkerRow {
                        agent_id: format!("worker-{}", form.workers.len() + 1),
                        instructions: String::new(),
                    });
                } else {
                    form.error = Some("at most 32 workers are allowed".into());
                }
            }
            Task::none()
        }
        Message::OrchestratorRemoveWorker(index) => {
            if let Some(form) = &mut app.orchestrator_form {
                if form.workers.len() > 1 && index < form.workers.len() {
                    form.workers.remove(index);
                } else {
                    form.error = Some("keep at least one worker".into());
                }
            }
            Task::none()
        }
        Message::OrchestratorWorkerId(index, value) => {
            if let Some(row) = app
                .orchestrator_form
                .as_mut()
                .and_then(|form| form.workers.get_mut(index))
            {
                row.agent_id = value;
            }
            Task::none()
        }
        Message::OrchestratorWorkerInstructions(index, value) => {
            if let Some(row) = app
                .orchestrator_form
                .as_mut()
                .and_then(|form| form.workers.get_mut(index))
            {
                row.instructions = value;
            }
            Task::none()
        }
        Message::OrchestratorPlanReview(value) => {
            if let Some(form) = &mut app.orchestrator_form {
                form.plan_review = value;
            }
            Task::none()
        }
        Message::OrchestratorDiffReview(value) => {
            if let Some(form) = &mut app.orchestrator_form {
                form.diff_review = value;
            }
            Task::none()
        }
        Message::ConfirmOrchestrator => {
            let Some(form) = app.orchestrator_form.clone() else {
                return Task::none();
            };
            let setup = crate::orchestrator::OrchestratorSetup {
                name: form.name,
                coordinator_id: form.coordinator_id,
                workers: form
                    .workers
                    .into_iter()
                    .map(|row| crate::orchestrator::OrchestratorWorkerSpec {
                        agent_id: row.agent_id,
                        instructions: row.instructions,
                    })
                    .collect(),
                plan_review: form.plan_review,
                diff_review: form.diff_review,
            };
            match crate::orchestrator::build_orchestrator_workflow(&setup) {
                Ok(workflow) => {
                    let tab_id = app.append_tab(workflow, None);
                    app.select_tab(tab_id);
                    app.orchestrator_form = None;
                    app.modal = None;
                }
                Err(error) => {
                    if let Some(form) = &mut app.orchestrator_form {
                        form.error = Some(error);
                    }
                }
            }
            Task::none()
        }
        Message::ToggleDock => {
            let visible = !app.settings.dock.visible;
            apply_dock_setting_change(app, move |dock| dock.visible = visible);
            Task::none()
        }
        Message::CloseDock => {
            apply_dock_setting_change(app, |dock| dock.visible = false);
            Task::none()
        }
        Message::DockSideChanged(side) => {
            apply_dock_setting_change(app, move |dock| dock.side = side);
            Task::none()
        }
        Message::DockPresentationChanged(presentation) => {
            apply_dock_setting_change(app, move |dock| dock.presentation = presentation);
            Task::none()
        }
        Message::DockSidebarVisible(visible) => {
            apply_dock_setting_change(app, move |dock| dock.sidebar_visible = visible);
            Task::none()
        }
        Message::DockSidebarSideChanged(side) => {
            apply_dock_setting_change(app, move |dock| dock.sidebar_side = side);
            Task::none()
        }
        Message::DockResized(event) => {
            if app.dock_layout.workspace_split == Some(event.split) {
                let ratio = (1.0 - event.ratio).clamp(0.20, 0.60);
                app.settings.dock.dock_ratio = ratio;
                app.dock_layout.panes.resize(event.split, 1.0 - ratio);
                app.settings_dirty = true;
            } else if app.dock_layout.session_split == Some(event.split) {
                let position = match app.settings.dock.sidebar_side {
                    crate::settings::DockSidebarSide::Left => event.ratio,
                    crate::settings::DockSidebarSide::Right => 1.0 - event.ratio,
                };
                let ratio = position.clamp(0.20, 0.50);
                let position = match app.settings.dock.sidebar_side {
                    crate::settings::DockSidebarSide::Left => ratio,
                    crate::settings::DockSidebarSide::Right => 1.0 - ratio,
                };
                app.settings.dock.sidebar_ratio = ratio;
                app.dock_layout.panes.resize(event.split, position);
                app.settings_dirty = true;
            }
            Task::none()
        }
        Message::DockNewSession(node_id) => {
            let node = app.active_tab().workflow.nodes.get(&node_id).cloned();
            match node.map(|node| node.kind) {
                Some(NodeKind::Agent(agent)) if agent.mode == AgentMode::Embedded => {
                    let id = AgentSessionId(uuid::Uuid::new_v4());
                    let name = app
                        .active_tab()
                        .workflow
                        .nodes
                        .get(&node_id)
                        .map(|node| node.title.clone())
                        .unwrap_or_else(|| "Agent".to_owned());
                    app.active_tab_mut().workflow.agent_sessions.push(
                        crate::model::DockSessionConfig {
                            id,
                            name,
                            agent_node: node_id,
                            view: DockView::Chat,
                        },
                    );
                    app.active_tab_mut()
                        .dock_sessions
                        .insert(id, DockSessionState::default());
                    app.active_tab_mut().selected_session = Some(id);
                    app.mark_dirty();
                    app.ensure_tab_dock_conversations(app.active_tab);
                }
                _ => app.push_error("only embedded agents can be added to the dock"),
            }
            Task::none()
        }
        Message::DockSelectSession(session_id) => {
            let selected_run = app
                .active_tab()
                .workflow
                .agent_sessions
                .iter()
                .any(|config| config.id == session_id);
            if selected_run {
                app.active_tab_mut().selected_session = Some(session_id);
                let run = app
                    .active_tab()
                    .dock_sessions
                    .get(&session_id)
                    .and_then(|state| state.running_run.or(state.selected_run));
                if let Some(run_id) = run {
                    app.active_tab_mut().selected_run = Some(run_id);
                }
                return app.refresh_runtime();
            }
            Task::none()
        }
        Message::DockSessionView(view) => {
            if let Some(session_id) = app.active_tab().selected_session {
                if let Some(config) = app
                    .active_tab_mut()
                    .workflow
                    .agent_sessions
                    .iter_mut()
                    .find(|config| config.id == session_id)
                {
                    config.view = view;
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::DockSessionRename(session_id, name) => {
            if let Some(config) = app
                .active_tab_mut()
                .workflow
                .agent_sessions
                .iter_mut()
                .find(|config| config.id == session_id)
            {
                config.name = name;
                app.mark_dirty();
            }
            Task::none()
        }
        Message::DockMoveSession(session_id, up) => {
            let pos = app
                .active_tab()
                .workflow
                .agent_sessions
                .iter()
                .position(|config| config.id == session_id);
            let len = app.active_tab().workflow.agent_sessions.len();
            if let Some(pos) = pos {
                let other = if up {
                    pos.checked_sub(1)
                } else if pos + 1 < len {
                    Some(pos + 1)
                } else {
                    None
                };
                if let Some(other) = other {
                    app.active_tab_mut()
                        .workflow
                        .agent_sessions
                        .swap(pos, other);
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::DockRemoveSession(session_id) => {
            let running = app
                .active_tab()
                .dock_sessions
                .get(&session_id)
                .and_then(|state| state.running_run)
                .is_some();
            if running {
                app.push_error("cancel the active session turn before removing it");
                return Task::none();
            }
            let sessions = &mut app.active_tab_mut().workflow.agent_sessions;
            sessions.retain(|config| config.id != session_id);
            let next = sessions.first().map(|config| config.id);
            app.active_tab_mut().dock_sessions.remove(&session_id);
            if app.active_tab().selected_session == Some(session_id) {
                app.active_tab_mut().selected_session = next;
            }
            app.mark_dirty();
            Task::none()
        }
        Message::DockConfigureSession(session_id) => {
            let agent_node = app
                .active_tab()
                .workflow
                .agent_sessions
                .iter()
                .find(|config| config.id == session_id)
                .map(|config| config.agent_node);
            if let Some(node_id) = agent_node {
                return update(app, Message::CanvasSelectNode(node_id));
            }
            Task::none()
        }
        Message::DockDraft(value) => {
            if let Some(session_id) = app.active_tab().selected_session {
                app.active_tab_mut()
                    .dock_sessions
                    .entry(session_id)
                    .or_default()
                    .draft = value;
            }
            Task::none()
        }
        Message::DockSendTurn => app.send_dock_turn(),
        Message::SettingsSaveFinished(sequence, result) => {
            if sequence != app.settings_in_flight_seq {
                return Task::none();
            }
            app.settings_save_in_flight = false;
            if let Err(error) = result {
                app.push_error(format!("could not save settings: {error}"));
            }
            Task::none()
        }
        Message::NotificationDelivered(run_id, request_id, result) => {
            if let Err(error) = result {
                if let Some(tab_id) = app.owning_tab_for_run(run_id) {
                    app.push_tab_error(
                        tab_id,
                        format!("notification {request_id} failed: {error}"),
                    );
                } else {
                    app.push_error(format!("notification {request_id} failed: {error}"));
                }
            }
            Task::none()
        }
        Message::DismissError => {
            app.active_tab_mut().errors.clear();
            Task::none()
        }
    }
}

fn pump_finished(app: &mut Forseti, run_id: RunId, result: Result<(), String>) -> Task<Message> {
    app.pumps_in_flight.remove(&run_id);
    let owner_tab = app.owning_tab_for_run(run_id);
    if let Err(error) = &result {
        match owner_tab {
            Some(tab_id) => app.push_tab_error(tab_id, format!("runtime pump failed: {error}")),
            None => app.push_error(format!("runtime pump failed: {error}")),
        }
    }
    if result.is_ok() {
        let terminal = app
            .store
            .as_ref()
            .and_then(|store| store.load_run(run_id).ok())
            .is_some_and(|record| record.lifecycle != crate::store::RunLifecycle::Active);
        if terminal {
            if let Some(tab_id) = owner_tab {
                app.post_replies_for_run(tab_id, run_id);
            }
            app.clear_terminal_dock_runs(run_id);
        }
    }
    app.refresh_runtime()
}

fn apply_dock_setting_change(
    app: &mut Forseti,
    change: impl FnOnce(&mut crate::settings::DockSettings),
) {
    change(&mut app.settings.dock);
    app.settings = app.settings.clone().sanitize();
    if app.dock_layout.needs_rebuild(&app.settings.dock) {
        app.dock_layout.rebuild(&app.settings.dock);
    }
    app.settings_dirty = true;
}

fn pick_node_path(tab_id: TabId, id: NodeId, kind: BrowseKind) -> Task<Message> {
    Task::perform(
        async move {
            let dialog = rfd::AsyncFileDialog::new();
            let handle = match kind {
                BrowseKind::Image => {
                    dialog
                        .add_filter("Images", &["png", "jpg", "jpeg", "gif", "webp"])
                        .pick_file()
                        .await
                }
                BrowseKind::Media | BrowseKind::ScopeFile | BrowseKind::StageFile => {
                    dialog.pick_file().await
                }
                BrowseKind::Workflow => {
                    dialog
                        .add_filter("Forseti workflow", &["json"])
                        .pick_file()
                        .await
                }
                BrowseKind::ScopeDirectory | BrowseKind::WorkingDirectory => {
                    dialog.pick_folder().await
                }
            };
            Message::BrowseFinished(
                tab_id,
                id,
                kind,
                handle.map(|handle| handle.path().to_path_buf()),
            )
        },
        |message| message,
    )
}

fn output_bytes(app: &Forseti, tab_id: TabId, id: NodeId) -> Option<(Vec<u8>, String)> {
    let run = app
        .tab(tab_id)
        .and_then(|tab| tab.runner.as_ref())
        .and_then(|runner| runner.node_run(id))?;
    let value = &run.received.first()?.value;
    Some((value.bytes().to_vec(), value.default_file_name()))
}

async fn write_output_bytes(path: PathBuf, bytes: Vec<u8>) -> Result<(), String> {
    let write_path = path.clone();
    tokio::task::spawn_blocking(move || std::fs::write(&write_path, bytes))
        .await
        .map_err(|error| format!("could not save {}: {error}", path.display()))?
        .map_err(|error| format!("could not save {}: {error}", path.display()))
}

fn save_output_to(app: &Forseti, tab_id: TabId, id: NodeId, path: PathBuf) -> Task<Message> {
    let Some((bytes, _)) = output_bytes(app, tab_id, id) else {
        return Task::none();
    };
    Task::perform(
        async move {
            Message::OutputSaved(
                tab_id,
                write_output_bytes(path.clone(), bytes)
                    .await
                    .map(|()| Some(path)),
            )
        },
        |message| message,
    )
}

fn save_output(app: &Forseti, tab_id: TabId, id: NodeId) -> Task<Message> {
    let Some((bytes, default_name)) = output_bytes(app, tab_id, id) else {
        return Task::none();
    };
    Task::perform(
        async move {
            let handle = rfd::AsyncFileDialog::new()
                .set_file_name(default_name)
                .save_file()
                .await;
            let Some(path) = handle.map(|handle| handle.path().to_path_buf()) else {
                return Message::OutputSaved(tab_id, Ok(None));
            };
            Message::OutputSaved(
                tab_id,
                write_output_bytes(path.clone(), bytes)
                    .await
                    .map(|()| Some(path)),
            )
        },
        |message| message,
    )
}

fn is_output(kind: &NodeKind) -> bool {
    matches!(
        kind,
        NodeKind::TextOutput
            | NodeKind::CodeOutput { .. }
            | NodeKind::ImageOutput
            | NodeKind::MediaOutput
            | NodeKind::RestOutput(_)
            | NodeKind::End(_)
    )
}

pub fn view(app: &Forseti) -> iced::Element<'_, Message> {
    ui::view(app)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::review::ReviewKind;

    #[test]
    fn acp_inspector_handlers_configure_and_guard_embedded_agents() {
        let mut workflow = Workflow::default();
        let embedded = workflow.add_node(
            NodeKind::Agent(crate::model::AgentDefinition {
                agent_id: "helper".into(),
                mode: AgentMode::Embedded,
                ..Default::default()
            }),
            Point::default(),
            Some("Helper"),
        );
        let external = workflow.add_node(
            NodeKind::Agent(crate::model::AgentDefinition {
                agent_id: "ext".into(),
                mode: AgentMode::External,
                ..Default::default()
            }),
            Point { x: 100.0, y: 0.0 },
            Some("External"),
        );
        let mut app = app_for_test(workflow);
        let _ = update(&mut app, Message::SetAgentAcpEnabled(external, true));
        assert!(
            app.active_tab()
                .errors
                .iter()
                .any(|e| e.contains("ACP transport requires an embedded agent"))
        );

        let _ = update(&mut app, Message::SetAgentAcpEnabled(embedded, true));
        assert!(matches!(
            &app.active_tab().workflow.nodes[&embedded].kind,
            NodeKind::Agent(a) if a.acp.is_some()
        ));
        let _ = update(
            &mut app,
            Message::SetAgentField(embedded, AgentField::AcpCommand, "vali".into()),
        );
        let _ = update(
            &mut app,
            Message::SetAgentField(embedded, AgentField::AcpArgs, "acp --bot researcher".into()),
        );
        let _ = update(
            &mut app,
            Message::SetAgentField(embedded, AgentField::AcpTimeout, "90".into()),
        );
        let _ = update(&mut app, Message::SetAgentAcpAutoApprove(embedded, true));
        if let NodeKind::Agent(agent) = &app.active_tab().workflow.nodes[&embedded].kind {
            let acp = agent.acp.as_ref().unwrap();
            assert_eq!(acp.command, "vali");
            assert_eq!(acp.args, vec!["acp", "--bot", "researcher"]);
            assert_eq!(acp.timeout_secs, 90);
            assert!(acp.auto_approve);
        }
        assert!(app.active_tab().workflow.validate().is_ok());

        let _ = update(
            &mut app,
            Message::SetAgentMode(embedded, AgentMode::External),
        );
        assert!(matches!(
            &app.active_tab().workflow.nodes[&embedded].kind,
            NodeKind::Agent(a) if a.mode == AgentMode::Embedded
        ));

        let _ = update(&mut app, Message::SetAgentAcpValiPreset(embedded));
        if let NodeKind::Agent(agent) = &app.active_tab().workflow.nodes[&embedded].kind {
            assert_eq!(agent.acp.as_ref().unwrap().command, "vali");
            assert_eq!(
                agent.acp.as_ref().unwrap().args,
                vec!["acp", "--bot", "helper"]
            );
        }

        let _ = update(&mut app, Message::SetAgentAcpVibePreset(embedded));
        if let NodeKind::Agent(agent) = &app.active_tab().workflow.nodes[&embedded].kind {
            let acp = agent
                .acp
                .as_ref()
                .expect("Vibe ACP preset sets ACP transport");
            assert_eq!(acp.command, "vibe-acp");
            assert!(acp.args.is_empty());
            assert!(!agent.route.enabled);
        }
        assert_eq!(
            app.active_tab()
                .inspector_drafts
                .get(&(embedded, "acp_args".into())),
            Some(&String::new())
        );

        // ACP transport and workflow routing are mutually exclusive even when a
        // stale Enforced click or direct message tries to enable routing.
        let _ = update(&mut app, Message::SetAgentRouteEnabled(embedded, true));
        if let NodeKind::Agent(agent) = &app.active_tab().workflow.nodes[&embedded].kind {
            assert!(agent.acp.is_some());
            assert!(!agent.route.enabled);
        }
        assert!(app.active_tab().workflow.validate().is_ok());

        let _ = update(&mut app, Message::SetAgentAcpEnabled(embedded, false));
        if let NodeKind::Agent(agent) = &app.active_tab().workflow.nodes[&embedded].kind {
            assert!(agent.acp.is_none());
        }
        let _ = update(&mut app, Message::SetAgentRouteEnabled(embedded, true));
        let _ = update(
            &mut app,
            Message::SetAgentMode(embedded, AgentMode::External),
        );
        let _ = update(&mut app, Message::SetAgentRouteEnabled(embedded, true));
        if let NodeKind::Agent(agent) = &app.active_tab().workflow.nodes[&embedded].kind {
            assert!(agent.mode == AgentMode::External);
            assert!(!agent.route.enabled);
        }
        assert!(matches!(
            &app.active_tab().workflow.nodes[&embedded].kind,
            NodeKind::Agent(a) if a.mode == AgentMode::External
        ));
    }

    #[test]
    fn model_target_editor_updates_tiers_and_renders() {
        let mut workflow = Workflow::default();
        let embedded = workflow.add_node(
            NodeKind::Agent(crate::model::AgentDefinition {
                agent_id: "helper".into(),
                mode: AgentMode::Embedded,
                ..Default::default()
            }),
            Point::default(),
            Some("Helper"),
        );
        let external = workflow.add_node(
            NodeKind::Agent(crate::model::AgentDefinition {
                agent_id: "ext".into(),
                mode: AgentMode::External,
                ..Default::default()
            }),
            Point { x: 100.0, y: 0.0 },
            Some("External"),
        );
        let mut app = app_for_test(workflow);
        app.active_tab_mut().selected_node = Some(embedded);
        app.active_tab_mut().design_panel = DesignPanel::Configure;

        // External agents ignore model target mode changes.
        let _ = update(
            &mut app,
            Message::SetModelTargetMode(
                external,
                crate::model::ModelTargetTier::Capable,
                ModelTargetMode::Acp,
            ),
        );

        let _ = update(
            &mut app,
            Message::SetModelTargetMode(
                embedded,
                crate::model::ModelTargetTier::Capable,
                ModelTargetMode::Acp,
            ),
        );
        let _ = update(
            &mut app,
            Message::SetModelTargetField(
                embedded,
                crate::model::ModelTargetTier::Capable,
                ModelTargetField::AcpArgs,
                "acp --flag ".into(),
            ),
        );
        let _ = update(
            &mut app,
            Message::SetModelTargetMode(
                embedded,
                crate::model::ModelTargetTier::Efficient,
                ModelTargetMode::Acp,
            ),
        );
        if let NodeKind::Agent(agent) = &app.active_tab().workflow.nodes[&embedded].kind {
            assert_eq!(agent.model_targets.len(), 2);
            assert_ne!(
                agent.model_targets[0].model_id,
                agent.model_targets[1].model_id
            );
            let capable = agent
                .model_target(crate::model::ModelTargetTier::Capable)
                .unwrap();
            let crate::model::ModelTargetTransport::Acp { config } = &capable.transport else {
                panic!("expected ACP target");
            };
            assert_eq!(config.args, vec!["acp", "--flag"]);
            assert_eq!(config.command, "vibe-acp");
            assert!(agent.acp.is_none(), "node ACP transport stays separate");
        }
        assert_eq!(
            app.active_tab()
                .inspector_drafts
                .get(&(embedded, "model_target_args_capable".into())),
            Some(&"acp --flag ".to_owned())
        );
        assert!(app.active_tab().workflow.validate().is_ok());
        let _ = ui::view(&app);

        // Switch Efficient target to HTTP then inject an invalid URL to confirm
        // model validation remains authoritative.
        let _ = update(
            &mut app,
            Message::SetModelTargetMode(
                embedded,
                crate::model::ModelTargetTier::Efficient,
                ModelTargetMode::Http,
            ),
        );
        let _ = update(
            &mut app,
            Message::SetModelTargetField(
                embedded,
                crate::model::ModelTargetTier::Efficient,
                ModelTargetField::HttpBaseUrl,
                "not-a-url".into(),
            ),
        );
        assert!(app.active_tab().workflow.validate().is_err());

        for tier in [
            crate::model::ModelTargetTier::Efficient,
            crate::model::ModelTargetTier::Capable,
        ] {
            let _ = update(
                &mut app,
                Message::SetModelTargetMode(embedded, tier, ModelTargetMode::Default),
            );
        }
        if let NodeKind::Agent(agent) = &app.active_tab().workflow.nodes[&embedded].kind {
            assert!(agent.model_targets.is_empty());
        }
        assert!(app.active_tab().workflow.validate().is_ok());
        let _ = ui::view(&app);
    }

    fn isolated_test_app() -> Forseti {
        assemble_app(
            TemplateCatalog::new(LibraryFile::default()),
            false,
            None,
            PathBuf::from("/tmp/forseti-test-library.json"),
            None,
            None,
            PathBuf::from("/tmp/forseti-test.redb"),
            crate::settings::Settings::default(),
            PathBuf::from("/tmp/forseti-test-settings.json"),
            None,
        )
    }

    fn app_for_test(workflow: Workflow) -> Forseti {
        let mut app = isolated_test_app();
        app.replace_workflow(workflow, Some(PathBuf::from("/tmp/original.forseti.json")));
        app
    }

    #[test]
    fn contract_editor_sections_reorder_and_policy() {
        let mut workflow = Workflow::default();
        let id = workflow.add_node(
            NodeKind::Contract(crate::model::ContractDefinition {
                sections: vec![
                    crate::model::ContractSection::Static("A".into()),
                    crate::model::ContractSection::Static("B".into()),
                ],
                ..Default::default()
            }),
            Point::default(),
            Some("Contract"),
        );
        let mut app = app_for_test(workflow);
        let _ = update(
            &mut app,
            Message::SetContractSectionText(id, 0, "A edited".into()),
        );
        let _ = update(&mut app, Message::MoveContractSectionDown(id, 0));
        let _ = update(
            &mut app,
            Message::AddContractSection(
                id,
                crate::model::ContractSection::Skill(PathBuf::from("skill.md")),
            ),
        );
        let _ = update(&mut app, Message::SetContractSkill(id, 2, "other.md".into()));
        let _ = update(
            &mut app,
            Message::AddContractSection(id, crate::model::ContractSection::Input),
        );
        let _ = update(&mut app, Message::MoveContractSectionUp(id, 3));
        let _ = update(&mut app, Message::RemoveContractSection(id, 1));
        let _ = update(
            &mut app,
            Message::SetContractPlanReview(id, ReviewMode::Required),
        );
        let _ = update(
            &mut app,
            Message::SetContractDiffReview(id, ReviewMode::Required),
        );
        let _ = update(
            &mut app,
            Message::SetContractReviewer(id, crate::model::ReviewerKind::AgentThenHuman),
        );
        let _ = update(
            &mut app,
            Message::SetContractReviewerAgent(id, "reviewer".into()),
        );

        let NodeKind::Contract(contract) = &app.active_tab().workflow.nodes[&id].kind else {
            panic!("Contract node changed kind");
        };
        assert_eq!(contract.sections.len(), 3);
        assert_eq!(contract.reviews.plan, ReviewMode::Required);
        assert_eq!(contract.reviews.diff, ReviewMode::Required);
        assert_eq!(
            contract.reviews.reviewer,
            crate::model::ReviewerKind::AgentThenHuman
        );
        assert_eq!(contract.reviews.reviewer_agent_id.as_deref(), Some("reviewer"));
        assert_eq!(app.active_tab().contract_contents.len(), 3);
        for (index, section) in contract.sections.iter().enumerate() {
            assert_eq!(
                app.active_tab().contract_contents[&(id, index)].text(),
                contract_section_text(section)
            );
        }
        let _ = ui::view(&app);
    }

    #[test]
    fn failed_open_does_not_replace_current_workflow() {
        let workflow = Workflow::default();
        let mut app = app_for_test(workflow.clone());
        let original = app.active_tab().workflow.clone();
        let revision = app.active_tab().workflow_revision;
        let _ = update(
            &mut app,
            Message::WorkflowLoaded(
                PathBuf::from("/tmp/bad.json"),
                revision,
                Err("invalid".into()),
            ),
        );
        assert_eq!(app.active_tab().workflow, original);
        assert_eq!(app.tabs.len(), 1);
        assert_eq!(
            app.active_tab().current_path,
            Some(PathBuf::from("/tmp/original.forseti.json"))
        );
        assert!(app.active_tab().errors[0].contains("invalid"));
    }

    #[test]
    fn failed_save_retains_dirty_state_and_path() {
        let workflow = Workflow::default();
        let mut app = app_for_test(workflow);
        let tab_id = app.active_tab;
        app.active_tab_mut().dirty = true;
        let path = PathBuf::from("/tmp/does-not-exist/forseti.json");
        let revision = app.active_tab().workflow_revision;
        let _ = update(
            &mut app,
            Message::WorkflowSaved(tab_id, path, revision, Err("permission denied".into())),
        );
        assert!(app.active_tab_mut().dirty);
        assert_eq!(
            app.active_tab_mut().current_path,
            Some(PathBuf::from("/tmp/original.forseti.json"))
        );
    }

    #[test]
    fn failed_pump_completion_surfaces_error_and_keeps_running_state() {
        let mut app = app_for_test(Workflow::default());
        let run_id = RunId(uuid::Uuid::new_v4());
        app.active_tab_mut().attached_run = Some(run_id);
        app.pumps_in_flight.insert(run_id);
        app.refresh_in_flight = true;
        app.active_tab_mut().run_status = AppRunStatus::WaitingForAgent;
        let _ = update(
            &mut app,
            Message::PumpFinished(run_id, Err("injected pump failure".into())),
        );
        assert!(!app.pumps_in_flight.contains(&run_id));
        assert!(app.refresh_in_flight);
        assert_eq!(
            app.active_tab_mut().run_status,
            AppRunStatus::WaitingForAgent
        );
        assert!(
            app.active_tab_mut()
                .errors
                .iter()
                .any(|error| error.contains("injected pump failure"))
        );
    }

    #[test]
    fn stale_workflow_completion_does_not_clear_newer_edits() {
        let mut app = app_for_test(Workflow::default());
        let tab_id = app.active_tab;
        let path = PathBuf::from("/tmp/delayed.forseti.json");
        let revision = app.active_tab().workflow_revision;
        let _ = app.save_workflow_to(tab_id, path.clone(), None);
        assert!(app.active_tab().workflow_save_in_flight);

        app.mark_dirty();
        let queued = app
            .active_tab()
            .pending_workflow_save
            .as_ref()
            .expect("newer revision queued");
        assert_eq!(queued.revision, revision + 1);
        assert_eq!(queued.path, path);

        let _ = update(
            &mut app,
            Message::WorkflowSaved(tab_id, path.clone(), revision, Ok(())),
        );
        assert!(app.active_tab().dirty);
        assert!(
            app.active_tab().workflow_save_in_flight,
            "newer snapshot started"
        );
        assert!(app.active_tab().pending_workflow_save.is_none());
    }

    #[test]
    fn stale_load_does_not_replace_newer_workflow() {
        let mut app = app_for_test(Workflow::default());
        let original_tab = app.active_tab;
        let current = app.active_tab().workflow.clone();
        let revision = app.active_tab().workflow_revision;
        app.mark_dirty();
        let tabs_before = app.tabs.len();
        let _ = update(
            &mut app,
            Message::WorkflowLoaded(
                PathBuf::from("/tmp/stale.forseti.json"),
                revision,
                Ok(Workflow::default()),
            ),
        );
        assert_eq!(app.tabs.len(), tabs_before + 1);
        assert_ne!(app.active_tab, original_tab);
        assert_eq!(app.tab(original_tab).unwrap().workflow, current);
        assert!(app.tab(original_tab).unwrap().dirty);
        assert_eq!(
            app.tab(original_tab).unwrap().current_path,
            Some(PathBuf::from("/tmp/original.forseti.json"))
        );
    }

    #[test]
    fn ordered_library_saves_keep_both_mutations() {
        let mut app = app_for_test(Workflow::default());
        app.library_read_only = false;
        app.library = TemplateCatalog::new(LibraryFile::default());
        let image = TemplateId::new("builtin:image");
        let scope = TemplateId::new("builtin:scope");

        let _ = update(&mut app, Message::LibraryPin(image.clone()));
        assert!(app.library_write_in_flight);
        assert_eq!(app.library_next_sequence, 1);
        let first_file = app.library.pin(&image).expect("first library snapshot");

        let _ = update(&mut app, Message::LibraryPin(scope.clone()));
        assert_eq!(app.library_next_sequence, 2);
        let second_file = app
            .pending_library_save
            .as_ref()
            .expect("second snapshot queued")
            .file
            .clone();

        let _ = update(
            &mut app,
            Message::LibrarySaveFinished(first_file, 1, Ok(())),
        );
        assert!(!app.library.file().favorite_template_ids.contains(&image));
        assert!(app.library_write_in_flight, "second write started");

        let _ = update(
            &mut app,
            Message::LibrarySaveFinished(second_file, 2, Ok(())),
        );
        assert!(
            app.library.file().favorite_template_ids.contains(&image),
            "{:?}",
            app.library.file().favorite_template_ids
        );
        assert!(
            app.library.file().favorite_template_ids.contains(&scope),
            "{:?}",
            app.library.file().favorite_template_ids
        );
    }

    #[test]
    fn decision_mode_changes_are_transactional() {
        let mut workflow = Workflow::default();
        let chat = workflow.add_node(
            NodeKind::Chat {
                text: "text input".into(),
            },
            Point::default(),
            None,
        );
        let decision = workflow.add_node(
            NodeKind::Decision(crate::model::DecisionDefinition::default()),
            Point { x: 200.0, y: 0.0 },
            None,
        );
        let logic = workflow.add_node(
            NodeKind::Logic {
                operation: LogicOperation::And,
            },
            Point { x: 400.0, y: 0.0 },
            None,
        );
        workflow
            .connect(chat, PortId::Out, decision, PortId::In)
            .unwrap();
        let mut app = app_for_test(workflow.clone());
        let original_edges = app.active_tab().workflow.edges.clone();
        let _ = update(
            &mut app,
            Message::SetDecisionMode(decision, DecisionMode::Logic),
        );
        assert!(matches!(
            &app.active_tab().workflow.nodes[&decision].kind,
            NodeKind::Decision(d) if d.mode == DecisionMode::Rules
        ));
        assert_eq!(app.active_tab().workflow.edges, original_edges);
        assert!(!app.active_tab().dirty);
        assert!(app.field_error(decision, "decision_mode").is_some());

        app.active_tab_mut().workflow.disconnect(&original_edges[0]);
        let _ = update(
            &mut app,
            Message::SetDecisionMode(decision, DecisionMode::Logic),
        );
        assert!(matches!(
            &app.active_tab().workflow.nodes[&decision].kind,
            NodeKind::Decision(d) if d.mode == DecisionMode::Logic
        ));
        app.active_tab_mut()
            .workflow
            .connect(decision, PortId::Decision, logic, PortId::In)
            .unwrap();
        let decision_edges = app.active_tab().workflow.edges.clone();
        let _ = update(
            &mut app,
            Message::SetDecisionMode(decision, DecisionMode::Rules),
        );
        assert!(matches!(
            &app.active_tab().workflow.nodes[&decision].kind,
            NodeKind::Decision(d) if d.mode == DecisionMode::Logic
        ));
        assert_eq!(app.active_tab().workflow.edges, decision_edges);

        let mut three = Workflow::default();
        let mut definition = crate::model::DecisionDefinition::default();
        definition.options.push(crate::model::DecisionOption {
            id: "extra".into(),
            description: String::new(),
        });
        let three_id = three.add_node(NodeKind::Decision(definition), Point::default(), None);
        let mut three_app = app_for_test(three);
        let _ = update(
            &mut three_app,
            Message::SetDecisionMode(three_id, DecisionMode::Logic),
        );
        assert!(matches!(
            &three_app.active_tab().workflow.nodes[&three_id].kind,
            NodeKind::Decision(d) if d.mode == DecisionMode::Rules
        ));
    }

    #[test]
    fn start_run_reports_all_field_issues_without_creating_a_run() {
        let root = tempfile::TempDir::new().expect("tempdir");
        let store = Store::open(root.path().join("runtime.redb")).expect("store");
        let mut workflow = Workflow::default();
        let container = workflow.add_node(
            NodeKind::Container(crate::model::ContainerDefinition {
                image: String::new(),
                command: String::new(),
                args: Vec::new(),
                workspace: root.path().to_path_buf(),
                timeout_secs: 0,
            }),
            Point::default(),
            None,
        );
        let http = workflow.add_node(
            NodeKind::HttpRequest(crate::model::HttpRequestDefinition {
                url: "not a url".into(),
                method: crate::model::HttpMethod::Post,
                headers: Vec::new(),
                body: String::new(),
                timeout_secs: 30,
            }),
            Point { x: 200.0, y: 0.0 },
            None,
        );
        let hook = workflow.add_node(
            NodeKind::WebhookTrigger(crate::model::WebhookTriggerDefinition {
                path: "bad path".into(),
                token_env: String::new(),
            }),
            Point { x: 400.0, y: 0.0 },
            None,
        );
        let mut model_decision = crate::model::DecisionDefinition::default();
        model_decision.mode = DecisionMode::Model;
        model_decision.model.endpoint = "bad endpoint".into();
        model_decision.model.model.clear();
        let decision = workflow.add_node(
            NodeKind::Decision(model_decision),
            Point { x: 600.0, y: 0.0 },
            None,
        );
        let mut app = app_for_test(workflow);
        app.store = Some(store.clone());
        app.active_tab_mut().current_path = Some(root.path().join("flow.forseti.json"));
        let _ = app.start_run(app.active_tab);

        let field_errors = &app.active_tab().field_errors;
        for key in ["container_image", "container_command", "timeout"] {
            assert!(
                field_errors.contains_key(&(container, key.to_owned())),
                "{key}: {field_errors:?}"
            );
        }
        assert!(field_errors.contains_key(&(http, "url".into())));
        assert!(field_errors.contains_key(&(hook, "webhook_path".into())));
        assert!(field_errors.contains_key(&(hook, "webhook_token_env".into())));
        assert!(field_errors.contains_key(&(decision, "decision_endpoint".into())));
        assert!(field_errors.contains_key(&(decision, "decision_model".into())));
        assert_eq!(app.active_tab().selected_node, Some(container));
        assert_eq!(app.active_tab().design_panel, DesignPanel::Configure);
        assert_eq!(app.page, AppPage::Design);
        assert!(store.list_runs().unwrap().is_empty());
        assert!(app.active_tab().errors.len() > field_errors.len());
        let _ = update(&mut app, Message::CanvasSelectNode(http));
        assert!(app.field_error(http, "url").is_some());
        app.active_tab_mut().selected_node = Some(http);
        let _ = update(&mut app, Message::ReviewFirstIssue);
        assert_eq!(app.active_tab().selected_node, Some(container));
        assert_eq!(app.active_tab().design_panel, DesignPanel::Configure);
        assert_eq!(app.page, AppPage::Design);
    }

    #[test]
    fn decision_option_removal_rename_and_timeout_editing_rewire_safely() {
        let mut workflow = Workflow::default();
        let mut definition = crate::model::DecisionDefinition::default();
        definition.options.push(crate::model::DecisionOption {
            id: "extra".into(),
            description: String::new(),
        });
        definition.rules.push(crate::model::DecisionRule {
            predicate: Predicate::Contains("middle".into()),
            option: "revise".into(),
        });
        let decision = workflow.add_node(NodeKind::Decision(definition), Point::default(), None);
        let output = workflow.add_node(NodeKind::TextOutput, Point { x: 200.0, y: 0.0 }, None);
        for index in 0..3 {
            workflow
                .connect(decision, PortId::Branch(index), output, PortId::In)
                .unwrap();
        }
        let mut app = app_for_test(workflow);
        let _ = update(&mut app, Message::RemoveDecisionOption(decision, 1));
        let _ = update(
            &mut app,
            Message::SetDecisionOption(decision, 0, DecisionOptionField::Id, "approved".into()),
        );
        let _ = update(
            &mut app,
            Message::SetStageField(decision, StageField::Timeout, "45".into()),
        );
        let _ = update(
            &mut app,
            Message::SetStageField(decision, StageField::Timeout, "0".into()),
        );

        let NodeKind::Decision(current) = &app.active_tab().workflow.nodes[&decision].kind else {
            panic!("decision node");
        };
        assert_eq!(current.options.len(), 2);
        assert_eq!(current.options[0].id, "approved");
        assert_eq!(current.rules.len(), 0);
        assert_eq!(current.fallback, "approved");
        assert_eq!(current.model.timeout_secs, 45);
        assert_eq!(
            app.field_error(decision, "timeout"),
            Some("timeout must be between 1 and 300 seconds")
        );
        let outgoing = app
            .active_tab()
            .workflow
            .edges
            .iter()
            .filter(|edge| edge.from == decision)
            .map(|edge| edge.from_port)
            .collect::<Vec<_>>();
        assert_eq!(outgoing.len(), 2);
        assert!(outgoing.contains(&PortId::Branch(0)));
        assert!(outgoing.contains(&PortId::Branch(1)));
        assert!(!outgoing.contains(&PortId::Branch(2)));
    }

    #[test]
    fn max_branch_decision_rest_output_and_webhook_boundary_views_render() {
        let mut workflow = Workflow::default();
        let mut definition = crate::model::DecisionDefinition::default();
        for index in definition.options.len()..MAX_DECISION_OPTIONS {
            definition.options.push(crate::model::DecisionOption {
                id: format!("branch{index}"),
                description: String::new(),
            });
        }
        let decision = workflow.add_node(NodeKind::Decision(definition), Point::default(), None);
        let hook = workflow.add_node(
            NodeKind::WebhookTrigger(crate::model::WebhookTriggerDefinition {
                path: "/hooks/render".into(),
                token_env: "RENDER_WEBHOOK_TOKEN".into(),
            }),
            Point { x: -200.0, y: 0.0 },
            None,
        );
        let rest = workflow.add_node(
            NodeKind::RestOutput(crate::model::HttpRequestDefinition {
                url: "https://example.test/rest".into(),
                ..crate::model::HttpRequestDefinition::default()
            }),
            Point { x: 400.0, y: 0.0 },
            None,
        );
        workflow
            .connect(hook, PortId::Out, decision, PortId::In)
            .unwrap();
        workflow
            .connect(decision, PortId::Branch(5), rest, PortId::In)
            .unwrap();
        workflow.validate().expect("valid webhook boundary");

        let mut app = app_for_test(workflow);
        for id in [decision, hook, rest] {
            app.active_tab_mut().selected_node = Some(id);
            let _ = ui::view(&app);
        }
    }

    #[test]
    fn save_as_dialog_updates_path_and_clears_dirty_on_matching_completion() {
        let root = tempfile::TempDir::new().expect("tempdir");
        let mut app = app_for_test(Workflow::default());
        let tab_id = app.active_tab;
        app.mark_dirty();
        let revision = app.active_tab().workflow_revision;
        let chosen = root.path().join("save-as-target");
        let expected = crate::files::with_workflow_extension(chosen.clone());
        let _ = update(&mut app, Message::SaveDialogFinished(tab_id, Some(chosen)));
        assert!(app.active_tab().workflow_save_in_flight);
        assert_eq!(app.active_tab().workflow_save_path, Some(expected.clone()));
        let _ = update(
            &mut app,
            Message::WorkflowSaved(tab_id, expected.clone(), revision, Ok(())),
        );
        assert_eq!(app.active_tab().current_path, Some(expected));
        assert!(!app.active_tab().dirty);
    }

    #[test]
    fn cancel_while_waiting_at_gate_clears_pending_human_and_blocks_late_completion() {
        let mut app = app_for_test(Workflow::default());
        let run_id = RunId(uuid::Uuid::new_v4());
        let tab_id = app.active_tab;
        let node_id = NodeId(1);
        {
            let tab = app.active_tab_mut();
            tab.selected_run = Some(run_id);
            tab.owned_root_runs.insert(run_id);
            tab.run_status = AppRunStatus::Waiting;
            tab.run_generation = 7;
            tab.pending_human = Some(PendingHuman {
                node_id,
                title: "Gate".into(),
                instructions: "approve".into(),
                values: Vec::new(),
                parameters: Vec::new(),
            });
        }
        assert_eq!(app.owning_tab_for_run(run_id), Some(tab_id));
        let _ = update(&mut app, Message::CancelRun);
        assert_eq!(app.active_tab().run_status, AppRunStatus::Cancelled);
        assert!(app.active_tab().pending_human.is_none());
        let generation = app.active_tab().run_generation;
        assert_ne!(generation, 7);
        let _ = update(
            &mut app,
            Message::NodeFinished(tab_id, 7, node_id, Ok(crate::run::NodeOutput::empty())),
        );
        assert_eq!(app.active_tab().run_status, AppRunStatus::Cancelled);
        assert!(app.active_tab().pending_human.is_none());
    }

    #[test]
    fn attaching_to_webhook_run_binds_tab_and_new_tab_detaches_view() {
        let root = tempfile::TempDir::new().expect("tempdir");
        let store = Store::open(root.path().join("runtime.redb")).expect("store");
        let mut workflow = Workflow::default();
        let hook = workflow.add_node(
            NodeKind::WebhookTrigger(crate::model::WebhookTriggerDefinition {
                path: "/hooks/attach".into(),
                token_env: "ATTACH_WEBHOOK_TOKEN".into(),
            }),
            Point::default(),
            None,
        );
        let end = workflow.add_node(
            NodeKind::End(crate::model::EndDefinition {
                target: crate::model::EndTarget::Chat,
            }),
            Point { x: 200.0, y: 0.0 },
            None,
        );
        workflow
            .connect(hook, PortId::Out, end, PortId::In)
            .unwrap();
        let runner = Runner::new_with_inputs(
            workflow.clone(),
            root.path().to_path_buf(),
            crate::model::StartValues {
                text: Some("webhook payload".into()),
                ..crate::model::StartValues::default()
            },
        )
        .expect("runner");
        let run = store
            .create_run(None, root.path().to_path_buf(), workflow, Some(runner))
            .expect("run");

        let mut app = app_for_test(Workflow::default());
        app.store = Some(store);
        let initial_tab = app.active_tab;
        let _ = update(&mut app, Message::AttachRun(run.id));
        let attached_tab = app.active_tab;
        assert_ne!(attached_tab, initial_tab);
        assert_eq!(app.active_tab().attached_run, Some(run.id));
        assert_eq!(app.active_tab().selected_run, Some(run.id));
        assert!(app.selected_is_attached());

        let _ = update(&mut app, Message::NewTab);
        assert_ne!(app.active_tab, attached_tab);
        assert_eq!(app.active_tab().attached_run, None);
        assert_eq!(
            app.tabs.get(&attached_tab).unwrap().attached_run,
            Some(run.id)
        );
    }

    #[test]
    fn view_builds_with_every_node_kind_selected() {
        let (mut app, _) = boot();
        app.library_path = PathBuf::from("/tmp/forseti-test-library.json");
        let kinds = vec![
            NodeKind::Chat {
                text: "hello".into(),
            },
            NodeKind::Image {
                path: PathBuf::from("/tmp/image.png"),
            },
            NodeKind::Scope {
                root: PathBuf::from("/tmp"),
                max_file_bytes: 100,
                max_total_bytes: 200,
            },
            NodeKind::Media {
                path: PathBuf::from("/tmp/file.bin"),
            },
            NodeKind::Agent(crate::model::AgentDefinition::default()),
            NodeKind::Tool(crate::model::CommandTool::default()),
            NodeKind::Logic {
                operation: LogicOperation::And,
            },
            NodeKind::Conditional {
                predicate: Predicate::Contains("x".into()),
            },
            NodeKind::HumanGate {
                instructions: "check".into(),
                parameters: vec![crate::model::HumanGateParameter {
                    name: "risk".into(),
                    prompt: "Risk level".into(),
                    required: true,
                }],
            },
            NodeKind::CodeStage(crate::model::CodeStageDefinition {
                program: "/bin/sh".into(),
                args: vec!["-c".into(), "cat".into()],
                working_dir: Some(PathBuf::from("/bin")),
                timeout_secs: 12,
            }),
            NodeKind::FileRead {
                path: PathBuf::from("notes/todo.txt"),
                max_bytes: 4_096,
            },
            NodeKind::FileCheck {
                path: PathBuf::from("notes/todo.txt"),
                max_bytes: 4_096,
                predicate: crate::model::FilePredicate::Matches("^done".into()),
            },
            NodeKind::HttpRequest(crate::model::HttpRequestDefinition {
                url: "https://example.test/hooks/forseti".into(),
                method: crate::model::HttpMethod::Post,
                headers: vec![crate::model::HttpHeader {
                    name: "X-Forseti".into(),
                    value: "1".into(),
                }],
                body: "{\"run\":true}".into(),
                timeout_secs: 45,
            }),
            NodeKind::JsonExtract {
                pointer: "/a/b/0".into(),
            },
            NodeKind::FileWrite {
                path: PathBuf::from("out/report.txt"),
            },
            NodeKind::Env {
                name: "PATH".into(),
            },
            NodeKind::GithubPr(crate::model::GithubPrDefinition {
                action: crate::model::GithubPrAction::Comment,
                gh_path: "/usr/local/bin/gh".into(),
                repo: "owner/repo".into(),
                reference: "17".into(),
                body: "comment body".into(),
                working_dir: Some(PathBuf::from("/tmp")),
                timeout_secs: 60,
                ..crate::model::GithubPrDefinition::default()
            }),
            NodeKind::JiraIssue(crate::model::JiraIssueDefinition {
                action: crate::model::JiraAction::Comment,
                base_url: "https://forseti.atlassian.net".into(),
                email: "ops@example.test".into(),
                token_env: "JIRA_TOKEN".into(),
                issue_key: "PROJ-1".into(),
                description: "comment body".into(),
                timeout_secs: 15,
                ..crate::model::JiraIssueDefinition::default()
            }),
            NodeKind::TextOutput,
            NodeKind::CodeOutput {
                language: "rust".into(),
            },
            NodeKind::ImageOutput,
            NodeKind::MediaOutput,
            NodeKind::Start(crate::model::StartDefinition::default()),
            NodeKind::End(crate::model::EndDefinition::default()),
            NodeKind::WorkflowTool(crate::model::WorkflowToolDefinition::default()),
            NodeKind::Decision(crate::model::DecisionDefinition::default()),
            NodeKind::WebhookTrigger(crate::model::WebhookTriggerDefinition {
                path: "/hooks/view".into(),
                token_env: "VIEW_WEBHOOK_TOKEN".into(),
            }),
            NodeKind::Container(crate::model::ContainerDefinition {
                image: "alpine:3.20".into(),
                command: "cat".into(),
                workspace: PathBuf::from("/tmp"),
                timeout_secs: 30,
                ..crate::model::ContainerDefinition::default()
            }),
            NodeKind::RestOutput(crate::model::HttpRequestDefinition {
                url: "https://example.test/rest".into(),
                method: crate::model::HttpMethod::Post,
                headers: Vec::new(),
                body: "body".into(),
                timeout_secs: 30,
            }),
        ];
        for kind in kinds {
            app.add_node_from_kind(kind.clone(), kind.default_title());
            let _ = ui::view(&app);
        }
        let decision = app
            .active_tab()
            .workflow
            .nodes
            .values()
            .find(|node| matches!(node.kind, NodeKind::Decision(_)))
            .map(|node| node.id)
            .expect("decision node");
        let output = app
            .active_tab()
            .workflow
            .nodes
            .values()
            .find(|node| matches!(node.kind, NodeKind::TextOutput))
            .map(|node| node.id)
            .expect("text output");
        app.active_tab_mut()
            .workflow
            .connect(decision, PortId::Branch(0), output, PortId::In)
            .expect("branch edge");
        app.active_tab_mut()
            .workflow
            .connect(decision, PortId::Response, output, PortId::In)
            .expect("response edge");
        let _ = ui::view(&app);
        app.active_tab_mut().pending_human = Some(PendingHuman {
            node_id: NodeId(1),
            title: "Gate".into(),
            instructions: "decide".into(),
            values: vec![crate::run::ReceivedValue {
                value: std::sync::Arc::new(Value::Text("value".into())),
                source_title: "Chat".into(),
            }],
            parameters: vec![crate::model::HumanGateParameter {
                name: "risk".into(),
                prompt: "Risk level".into(),
                required: true,
            }],
        });
        app.active_tab_mut().run_status = AppRunStatus::Waiting;
        let _ = ui::view(&app);
    }

    #[test]
    fn view_builds_for_section_start_end_and_conversation() {
        let mut workflow = Workflow::default();
        let start = workflow.add_node(
            NodeKind::Start(crate::model::StartDefinition {
                source: StartSource::Chat,
                inputs: vec![
                    crate::model::StartInput {
                        kind: StartInputKind::Text,
                        name: "prompt".into(),
                        required: true,
                    },
                    crate::model::StartInput {
                        kind: StartInputKind::File,
                        name: "document".into(),
                        required: false,
                    },
                ],
            }),
            Point { x: 40.0, y: 40.0 },
            None,
        );
        let end = workflow.add_node(
            NodeKind::End(crate::model::EndDefinition {
                target: EndTarget::Chat,
            }),
            Point { x: 460.0, y: 40.0 },
            None,
        );
        workflow
            .connect(start, PortId::Out, end, PortId::In)
            .expect("connect");
        let section = workflow.add_section(
            "prepare",
            Rect {
                x: 0.0,
                y: 0.0,
                width: 400.0,
                height: 300.0,
            },
        );
        workflow.validate().expect("valid workflow");

        let mut app = app_for_test(workflow);
        app.active_tab_mut().selected_section = Some(section);
        app.active_tab_mut().selected_node = None;
        let _ = ui::view(&app);
        app.active_tab_mut().selected_section = None;
        app.active_tab_mut().selected_node = Some(start);
        let _ = ui::view(&app);
        app.active_tab_mut().selected_node = Some(end);
        let _ = ui::view(&app);

        let run_id = RunId(uuid::Uuid::nil());
        app.active_tab_mut().conversation = Some(ConversationRecord {
            format_version: crate::conversation::CONVERSATION_FORMAT_VERSION,
            id: crate::conversation::ConversationId(1),
            workflow_path: Some(PathBuf::from("/tmp/original.forseti.json")),
            title: "original".into(),
            created_at_ms: 0,
            revision: 2,
            dock_session: None,
            messages: vec![
                ConversationMessage {
                    author: crate::task::MessageAuthor::User,
                    body: "summarise this".into(),
                    timestamp_ms: 1,
                    run_id,
                    node_id: None,
                    attachments: vec![(StartInputKind::File, PathBuf::from("/tmp/document.pdf"))],
                },
                ConversationMessage {
                    author: crate::task::MessageAuthor::Agent,
                    body: "here is the summary".into(),
                    timestamp_ms: 2,
                    run_id,
                    node_id: Some(end),
                    attachments: Vec::new(),
                },
            ],
        });
        app.active_tab_mut().conversation_draft = "next question".into();
        app.active_tab_mut()
            .conversation_attachments
            .push((StartInputKind::File, PathBuf::from("/tmp/document.pdf")));
        let _ = ui::view(&app);
    }

    #[test]
    fn view_builds_readable_image_preview_and_gate_thumbnail() {
        let root = tempfile::tempdir().expect("tempdir");
        let path = root.path().join("preview.png");
        image::RgbaImage::from_pixel(1, 1, image::Rgba([0, 255, 0, 255]))
            .save(&path)
            .expect("png");
        let (mut app, _) = boot();
        app.library_path = PathBuf::from("/tmp/forseti-test-library.json");
        app.add_node_from_kind(NodeKind::Image { path: path.clone() }, "Image");
        let _ = ui::view(&app);
        let bytes = std::fs::read(path).expect("bytes");
        app.active_tab_mut().pending_human = Some(PendingHuman {
            node_id: NodeId(99),
            title: "Image gate".into(),
            instructions: "inspect".into(),
            parameters: Vec::new(),
            values: vec![crate::run::ReceivedValue {
                value: std::sync::Arc::new(Value::Image(crate::model::ImageValue {
                    path: root.path().join("preview.png"),
                    bytes: std::sync::Arc::new(bytes),
                    mime: "image/png".into(),
                })),
                source_title: "Image".into(),
            }],
        });
        app.active_tab_mut().run_status = AppRunStatus::Waiting;
        let _ = ui::view(&app);
    }

    #[test]
    fn view_builds_activity_policy_and_agent_group_editor() {
        let mut workflow = Workflow::default();
        let group = workflow.add_node(
            NodeKind::AgentGroup(crate::model::AgentGroupDefinition {
                members: vec![crate::model::AgentMember {
                    agent_id: "researcher".into(),
                    instructions: "work".into(),
                }],
                ..crate::model::AgentGroupDefinition::default()
            }),
            Point::default(),
            None,
        );
        let mut app = app_for_test(workflow);
        app.active_tab_mut().selected_node = Some(group);
        app.page = AppPage::Activity;
        for section in [
            ActivitySection::Overview,
            ActivitySection::Reviews,
            ActivitySection::Audit,
            ActivitySection::Connection,
        ] {
            app.active_tab_mut().activity_section = section;
            let _ = ui::view(&app);
        }
        app.page = AppPage::Design;
        let _ = update(&mut app, Message::OpenSettings(SettingsSection::Policy));
        let _ = ui::view(&app);
        let _ = update(
            &mut app,
            Message::SelectSettingsSection(SettingsSection::Notifications),
        );
        let _ = ui::view(&app);
        app.modal = None;
    }

    #[test]
    fn unchanged_viewport_does_not_mark_workflow_dirty() {
        let (mut app, _) = boot();
        let viewport = app.active_tab_mut().workflow.viewport;
        assert!(!app.active_tab_mut().dirty);
        let _ = update(&mut app, Message::CanvasSetViewport(viewport));
        assert!(!app.active_tab_mut().dirty);
        let changed = Viewport {
            x: viewport.x + 10.0,
            ..viewport
        };
        let _ = update(&mut app, Message::CanvasSetViewport(changed));
        assert!(app.active_tab_mut().dirty);
    }

    #[test]
    fn cancelling_attached_embedded_run_uses_abort_path() {
        let (mut app, _) = boot();
        let workflow = Workflow::default();
        let run_id = RunId(uuid::Uuid::new_v4());
        app.active_tab_mut().runner =
            Some(Runner::new(workflow, std::env::current_dir().expect("cwd")).expect("runner"));
        app.active_tab_mut().attached_run = Some(run_id);
        app.active_tab_mut().selected_run = Some(run_id);
        app.active_tab_mut().run_status = AppRunStatus::Running;
        let _ = update(&mut app, Message::CancelRun);
        assert_eq!(app.active_tab_mut().run_status, AppRunStatus::Cancelled);
        assert!(app.active_tab_mut().runner.is_some());
    }

    #[test]
    fn refresh_does_not_overwrite_live_embedded_status() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (mut app, _) = boot();
        let store = Store::open(dir.path().join("refresh.redb")).expect("store");
        let mut workflow = Workflow::default();
        let chat = workflow.add_node(
            NodeKind::Chat {
                text: "hello".into(),
            },
            Point::default(),
            None,
        );
        let output = workflow.add_node(NodeKind::TextOutput, Point { x: 200.0, y: 0.0 }, None);
        workflow
            .connect(chat, PortId::Out, output, PortId::In)
            .expect("connect");
        let runner = Runner::new(workflow.clone(), dir.path().to_path_buf()).expect("runner");
        let record = store
            .create_run(None, dir.path().to_path_buf(), workflow, None)
            .expect("run");
        app.store = Some(store);
        app.active_tab_mut().runner = Some(runner);
        app.active_tab_mut().run_status = AppRunStatus::Running;
        app.active_tab_mut().selected_run = Some(record.id);
        let snapshot = RuntimeSnapshot {
            runs: vec![record],
            ..RuntimeSnapshot::default()
        };
        let _ = update(&mut app, Message::RuntimeRefreshed(Ok(snapshot)));
        assert_eq!(app.active_tab_mut().run_status, AppRunStatus::Running);
    }

    #[test]
    fn route_controls_update_persisted_agent_configuration() {
        let mut app = app_for_test(Workflow::default());
        let agent = app.active_tab_mut().workflow.add_node(
            NodeKind::Agent(crate::model::AgentDefinition::default()),
            Point::default(),
            None,
        );
        let _ = update(&mut app, Message::SetAgentRouteEnabled(agent, true));
        let _ = update(
            &mut app,
            Message::SetAgentRouteStrategy(agent, crate::model::RouteStrategy::CapableOnly),
        );
        let NodeKind::Agent(definition) = &app.active_tab_mut().workflow.nodes[&agent].kind else {
            panic!("expected the agent node");
        };
        assert!(definition.route.enabled);
        assert_eq!(
            definition.route.strategy,
            crate::model::RouteStrategy::CapableOnly
        );
        assert!(app.active_tab_mut().dirty);
        let _ = update(&mut app, Message::CanvasSelectNode(agent));
        let _ = ui::view(&app);
    }

    #[test]
    fn orchestrator_mode_disables_route_and_renders_inspector() {
        let mut app = app_for_test(Workflow::default());
        let agent = app.active_tab_mut().workflow.add_node(
            NodeKind::Agent(crate::model::AgentDefinition {
                route: crate::model::AgentRoute {
                    enabled: true,
                    ..crate::model::AgentRoute::default()
                },
                ..crate::model::AgentDefinition::default()
            }),
            Point::default(),
            None,
        );
        let _ = update(
            &mut app,
            Message::SetAgentMode(agent, AgentMode::Orchestrator),
        );
        let NodeKind::Agent(definition) = &app.active_tab_mut().workflow.nodes[&agent].kind else {
            panic!("expected the agent node");
        };
        assert_eq!(definition.mode, AgentMode::Orchestrator);
        assert!(!definition.route.enabled);
        assert!(app.active_tab_mut().dirty);
        let _ = update(&mut app, Message::CanvasSelectNode(agent));
        let _ = ui::view(&app);
    }

    #[test]
    fn start_run_creates_durable_external_record_and_opens_activity() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (mut app, _) = boot();
        app.store = Some(Store::open(dir.path().join("ui.redb")).expect("store"));
        let mut workflow = Workflow::default();
        workflow.policy = crate::model::WorkflowPolicy::legacy_allow();
        let chat = workflow.add_node(
            NodeKind::Chat {
                text: "hello".into(),
            },
            Point::default(),
            None,
        );
        let agent = workflow.add_node(
            NodeKind::Agent(crate::model::AgentDefinition {
                agent_id: "researcher".into(),
                mode: AgentMode::External,
                ..crate::model::AgentDefinition::default()
            }),
            Point { x: 200.0, y: 0.0 },
            None,
        );
        workflow
            .connect(chat, PortId::Out, agent, PortId::In)
            .expect("connect");
        app.replace_workflow(workflow, Some(dir.path().join("workflow.forseti.json")));
        let _ = app.start_run(app.active_tab);
        assert_eq!(app.page, AppPage::Activity);
        assert_eq!(app.modal, None);
        assert_eq!(
            app.active_tab_mut().run_status,
            AppRunStatus::WaitingForAgent
        );
        let runs = app
            .store
            .as_ref()
            .expect("store")
            .list_runs()
            .expect("runs");
        assert_eq!(runs.len(), 1);
        assert!(runs[0].external_runner.is_some());
    }

    #[test]
    fn conversation_turn_requires_its_inputs_and_starts_one_run() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (mut app, _) = boot();
        app.store = Some(Store::open(dir.path().join("ui.redb")).expect("store"));
        let mut workflow = Workflow::default();
        workflow.policy = crate::model::WorkflowPolicy::legacy_allow();
        let start = workflow.add_node(
            NodeKind::Start(crate::model::StartDefinition {
                source: StartSource::Chat,
                inputs: vec![crate::model::StartInput {
                    kind: StartInputKind::Text,
                    name: "prompt".into(),
                    required: true,
                }],
            }),
            Point::default(),
            None,
        );
        let end = workflow.add_node(
            NodeKind::End(crate::model::EndDefinition {
                target: EndTarget::Chat,
            }),
            Point { x: 320.0, y: 0.0 },
            None,
        );
        workflow
            .connect(start, PortId::Out, end, PortId::In)
            .expect("connect");
        app.replace_workflow(workflow, Some(dir.path().join("workflow.forseti.json")));

        let _ = update(&mut app, Message::SendConversationMessage);
        assert!(app.active_tab_mut().conversation.is_none());
        assert!(app.active_tab_mut().errors[0].contains("Start requires the prompt input"));
        assert!(
            app.store
                .as_ref()
                .expect("store")
                .list_runs()
                .expect("runs")
                .is_empty()
        );

        app.active_tab_mut().conversation_draft = "hello".into();
        let _ = update(&mut app, Message::SendConversationMessage);
        assert!(app.active_tab_mut().conversation_draft.is_empty());
        let conversation = app
            .active_tab_mut()
            .conversation
            .clone()
            .expect("conversation");
        assert_eq!(conversation.messages.len(), 1);
        assert_eq!(
            conversation.messages[0].author,
            crate::task::MessageAuthor::User
        );
        assert_eq!(conversation.messages[0].body, "hello");
        assert!(conversation.messages[0].node_id.is_none());
        let runs = app
            .store
            .as_ref()
            .expect("store")
            .list_runs()
            .expect("runs");
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].conversation, Some(conversation.id));
        assert_eq!(conversation.messages[0].run_id, runs[0].id);
        assert_eq!(app.active_tab_mut().selected_run, Some(runs[0].id));
        assert!(app.run_active());
    }

    #[test]
    fn failed_library_save_keeps_prior_catalog() {
        let (mut app, _) = boot();
        let before = app.library.file().clone();
        let file = LibraryFile::default();
        let sequence = app.library_next_sequence;
        let _ = update(
            &mut app,
            Message::LibrarySaveFinished(file, sequence, Err("disk full".into())),
        );
        assert_eq!(app.library.file(), &before);
        assert!(
            app.active_tab_mut()
                .errors
                .last()
                .is_some_and(|error| error.contains("disk full"))
        );
    }

    #[tokio::test]
    async fn end_child_gate_is_visible_and_view_builds() {
        let dir = tempfile::tempdir().unwrap();
        let mut child = Workflow::default();
        let input = child.add_node(
            NodeKind::Start(crate::model::StartDefinition::default()),
            Point::default(),
            None,
        );
        let gate = child.add_node(
            NodeKind::HumanGate {
                instructions: "release the result".into(),
                parameters: Vec::new(),
            },
            Point { x: 160.0, y: 0.0 },
            None,
        );
        let output = child.add_node(
            NodeKind::End(crate::model::EndDefinition::default()),
            Point { x: 320.0, y: 0.0 },
            None,
        );
        child.connect(input, PortId::Out, gate, PortId::In).unwrap();
        child
            .connect(gate, PortId::Approved, output, PortId::In)
            .unwrap();
        let store = crate::store::Store::open(dir.path().join("runtime.redb")).unwrap();
        let parent = store
            .create_run(None, dir.path().to_path_buf(), Workflow::default(), None)
            .unwrap();
        let runner = Runner::new_callable(
            child.clone(),
            dir.path().to_path_buf(),
            StartValues {
                text: Some("release this".to_owned()),
                ..StartValues::default()
            },
        )
        .unwrap();
        let child_run = store
            .create_workflow_run(
                crate::store::WorkflowCallParent {
                    run_id: parent.id,
                    task_id: None,
                    call_id: uuid::Uuid::new_v4(),
                },
                dir.path().join("child.forseti.json"),
                dir.path().to_path_buf(),
                child.clone(),
                runner,
            )
            .unwrap();
        let child_id = child_run.id;
        let runtime = crate::external::ExternalRuntime::new(
            store.clone(),
            crate::dispatch::RunServices {
                run_id: child_id,
                dispatcher: std::sync::Arc::new(crate::broker::Broker::new(store.clone())),
            },
        );
        let mut gated = None;
        for _ in 0..200 {
            runtime.pump(child_id).await.unwrap();
            let record = store.load_run(child_id).unwrap();
            if record
                .external_runner
                .as_ref()
                .is_some_and(|runner| runner.pending_human().is_some())
            {
                gated = Some(record);
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let record = gated.expect("child run waits at its human gate");

        let mut app = app_for_test(child);
        app.store = Some(store);
        app.runtime_runs = vec![record];
        app.active_tab_mut().selected_run = Some(child_id);
        let (pending_run, pending) = app.visible_pending_human().expect("durable child gate");
        assert_eq!(pending_run, child_id);
        assert_eq!(pending.node_id, gate);
        let _ = ui::view(&app);
    }

    #[test]
    fn stage_inspector_edits_reach_the_model() {
        let mut workflow = Workflow::default();
        let code = workflow.add_node(
            NodeKind::CodeStage(crate::model::CodeStageDefinition::default()),
            Point::default(),
            None,
        );
        let read = workflow.add_node(
            NodeKind::FileRead {
                path: PathBuf::new(),
                max_bytes: crate::model::DEFAULT_STAGE_MAX_BYTES,
            },
            Point { x: 0.0, y: 100.0 },
            None,
        );
        let check = workflow.add_node(
            NodeKind::FileCheck {
                path: PathBuf::new(),
                max_bytes: 1_024,
                predicate: crate::model::FilePredicate::Exists,
            },
            Point { x: 0.0, y: 200.0 },
            None,
        );
        let request = workflow.add_node(
            NodeKind::HttpRequest(crate::model::HttpRequestDefinition::default()),
            Point { x: 0.0, y: 300.0 },
            None,
        );
        let rest = workflow.add_node(
            NodeKind::RestOutput(crate::model::HttpRequestDefinition::default()),
            Point { x: 0.0, y: 350.0 },
            None,
        );
        let pull_request = workflow.add_node(
            NodeKind::GithubPr(crate::model::GithubPrDefinition::default()),
            Point { x: 0.0, y: 400.0 },
            None,
        );
        let issue = workflow.add_node(
            NodeKind::JiraIssue(crate::model::JiraIssueDefinition::default()),
            Point { x: 0.0, y: 500.0 },
            None,
        );
        let agent = workflow.add_node(
            NodeKind::Agent(crate::model::AgentDefinition::default()),
            Point { x: 0.0, y: 600.0 },
            None,
        );
        let gate = workflow.add_node(
            NodeKind::HumanGate {
                instructions: "check".into(),
                parameters: Vec::new(),
            },
            Point { x: 0.0, y: 700.0 },
            None,
        );
        let mut app = app_for_test(workflow);
        for message in [
            Message::SetStageField(code, StageField::Program, "/bin/cat".into()),
            Message::AddCodeArg(code),
            Message::SetCodeArg(code, 0, "-n".into()),
            Message::SetStageField(code, StageField::WorkingDirectory, "/tmp".into()),
            Message::SetStageField(code, StageField::Timeout, "45".into()),
            Message::SetNodePathString(read, PathField::StagePath, "notes/in.txt".into()),
            Message::SetStageField(read, StageField::MaxBytes, "4096".into()),
            Message::SetNodePathString(check, PathField::StagePath, "notes/done.txt".into()),
            Message::SetFilePredicateKind(check, FilePredicateKind::Matches),
            Message::SetStageField(check, StageField::PredicatePattern, "^done".into()),
            Message::SetStageField(request, StageField::Url, "https://example.test/hook".into()),
            Message::SetHttpMethod(request, HttpMethod::Post),
            Message::AddHttpHeader(request),
            Message::SetHttpHeader(request, 0, HttpHeaderField::Name, "X-Forseti".to_owned()),
            Message::SetHttpHeader(request, 0, HttpHeaderField::Value, "1".into()),
            Message::SetStageField(request, StageField::Body, "{\"run\":true}".into()),
            Message::SetStageField(rest, StageField::Url, "https://example.test/rest".into()),
            Message::SetHttpMethod(rest, HttpMethod::Put),
            Message::AddHttpHeader(rest),
            Message::SetHttpHeader(rest, 0, HttpHeaderField::Name, "X-Rest".to_owned()),
            Message::SetHttpHeader(rest, 0, HttpHeaderField::Value, "yes".into()),
            Message::SetStageField(rest, StageField::Body, "rest body".into()),
            Message::SetStageField(rest, StageField::Timeout, "45".into()),
            Message::SetGithubPrAction(pull_request, GithubPrAction::Comment),
            Message::SetStageField(pull_request, StageField::Repo, "owner/repo".into()),
            Message::SetStageField(pull_request, StageField::Reference, "17".into()),
            Message::SetGithubPrDraft(pull_request, true),
            Message::SetJiraAction(issue, JiraAction::Get),
            Message::SetStageField(
                issue,
                StageField::BaseUrl,
                "https://jira.example.test".into(),
            ),
            Message::SetStageField(issue, StageField::IssueKey, "PROJ-1".into()),
            Message::SetStageField(issue, StageField::TokenEnv, "JIRA_TOKEN".into()),
            Message::AddAgentSkill(agent),
            Message::SetAgentSkill(agent, 0, "skills/alpha.md".into()),
            Message::AddGateParameter(gate),
            Message::SetGateParameter(gate, 0, GateParameterField::Name, "risk".into()),
            Message::SetGateParameter(gate, 0, GateParameterField::Prompt, "Risk level".into()),
            Message::SetGateParameterRequired(gate, 0, false),
        ] {
            let _ = update(&mut app, message);
        }
        let _ = update(
            &mut app,
            Message::SetStageField(code, StageField::Timeout, "0".into()),
        );

        let NodeKind::CodeStage(stage) = &app.active_tab_mut().workflow.nodes[&code].kind else {
            panic!("expected the code stage to survive");
        };
        assert_eq!(stage.program, "/bin/cat");
        assert_eq!(stage.args, ["-n"]);
        assert_eq!(stage.working_dir, Some(PathBuf::from("/tmp")));
        assert_eq!(
            stage.timeout_secs, 45,
            "an out of range timeout keeps the value"
        );
        assert_eq!(
            app.active_tab_mut()
                .field_errors
                .get(&(code, "timeout".to_owned()))
                .map(String::as_str),
            Some("timeout must be between 1 and 300 seconds")
        );

        let NodeKind::FileRead { path, max_bytes } =
            &app.active_tab_mut().workflow.nodes[&read].kind
        else {
            panic!("expected the file read stage");
        };
        assert_eq!(path, &PathBuf::from("notes/in.txt"));
        assert_eq!(*max_bytes, 4_096);

        let NodeKind::FileCheck {
            path, predicate, ..
        } = &app.active_tab_mut().workflow.nodes[&check].kind
        else {
            panic!("expected the file check stage");
        };
        assert_eq!(path, &PathBuf::from("notes/done.txt"));
        assert_eq!(
            predicate,
            &crate::model::FilePredicate::Matches("^done".into())
        );

        let NodeKind::HttpRequest(http) = &app.active_tab_mut().workflow.nodes[&request].kind
        else {
            panic!("expected the http stage");
        };
        assert_eq!(http.url, "https://example.test/hook");
        assert_eq!(http.method, HttpMethod::Post);
        assert_eq!(http.body, "{\"run\":true}");
        assert_eq!(
            http.headers
                .iter()
                .map(|header| (header.name.as_str(), header.value.as_str()))
                .collect::<Vec<_>>(),
            vec![("X-Forseti", "1")]
        );

        let NodeKind::RestOutput(rest_definition) =
            &app.active_tab_mut().workflow.nodes[&rest].kind
        else {
            panic!("expected the REST output");
        };
        assert_eq!(rest_definition.url, "https://example.test/rest");
        assert_eq!(rest_definition.method, HttpMethod::Put);
        assert_eq!(rest_definition.body, "rest body");
        assert_eq!(rest_definition.timeout_secs, 45);
        assert_eq!(
            rest_definition
                .headers
                .iter()
                .map(|header| (header.name.as_str(), header.value.as_str()))
                .collect::<Vec<_>>(),
            vec![("X-Rest", "yes")]
        );

        let NodeKind::GithubPr(pull) = &app.active_tab_mut().workflow.nodes[&pull_request].kind
        else {
            panic!("expected the github stage");
        };
        assert_eq!(pull.action, GithubPrAction::Comment);
        assert_eq!(pull.repo, "owner/repo");
        assert_eq!(pull.reference, "17");
        assert!(pull.draft);

        let NodeKind::JiraIssue(jira) = &app.active_tab_mut().workflow.nodes[&issue].kind else {
            panic!("expected the jira stage");
        };
        assert_eq!(jira.action, JiraAction::Get);
        assert_eq!(jira.base_url, "https://jira.example.test");
        assert_eq!(jira.issue_key, "PROJ-1");
        assert_eq!(jira.token_env, "JIRA_TOKEN");

        let NodeKind::Agent(definition) = &app.active_tab_mut().workflow.nodes[&agent].kind else {
            panic!("expected the agent node");
        };
        assert_eq!(definition.skills, [PathBuf::from("skills/alpha.md")]);

        let NodeKind::HumanGate { parameters, .. } =
            &app.active_tab_mut().workflow.nodes[&gate].kind
        else {
            panic!("expected the human gate");
        };
        assert_eq!(
            parameters,
            &[crate::model::HumanGateParameter {
                name: "risk".into(),
                prompt: "Risk level".into(),
                required: false,
            }]
        );

        for id in [
            code,
            read,
            check,
            request,
            rest,
            pull_request,
            issue,
            agent,
            gate,
        ] {
            let _ = update(&mut app, Message::CanvasSelectNode(id));
            let _ = ui::view(&app);
        }

        let run_id = RunId(uuid::Uuid::new_v4());
        app.active_tab_mut().selected_run = Some(run_id);
        let _ = update(
            &mut app,
            Message::SetHumanAnswer(gate, "risk".into(), "high".into()),
        );
        assert_eq!(
            app.active_tab().human_answers[&(run_id, gate)]["risk"],
            "high"
        );
    }

    #[tokio::test]
    async fn orchestrator_composer_submits_checked_workers_under_coordinator_and_blocks_reviews() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Store::open(dir.path().join("orch-composer.redb")).expect("store");
        let setup = crate::orchestrator::OrchestratorSetup {
            name: "Composer Orchestrator".into(),
            coordinator_id: "coord-main".into(),
            workers: vec![
                crate::orchestrator::OrchestratorWorkerSpec {
                    agent_id: "alpha".into(),
                    instructions: "research alpha".into(),
                },
                crate::orchestrator::OrchestratorWorkerSpec {
                    agent_id: "beta".into(),
                    instructions: "write beta".into(),
                },
            ],
            plan_review: false,
            diff_review: false,
        };
        let workflow = crate::orchestrator::build_orchestrator_workflow(&setup).expect("workflow");
        let runner = Runner::new(workflow.clone(), dir.path().to_path_buf()).expect("runner");
        let run = store
            .create_run(
                None,
                dir.path().to_path_buf(),
                workflow.clone(),
                Some(runner),
            )
            .expect("run");
        let coord_node = workflow.orchestrator_id().expect("coordinator node");
        let mut coord_task = crate::task::TaskRecord::new(
            crate::model::GroupId(uuid::Uuid::new_v4()),
            run.id,
            Some(coord_node),
            None,
            0,
            "coord-main".into(),
            "Coordinator".into(),
            "Coordinate".into(),
            Vec::new(),
            Vec::new(),
            Default::default(),
        );
        coord_task.stage = crate::task::TaskStage::Active;
        let mut decoy = coord_task.clone();
        decoy.id = crate::model::TaskId(uuid::Uuid::new_v4());
        decoy.node_id = None;
        decoy.agent_id = "alpha".into();
        store
            .insert_task(&coord_task)
            .expect("insert coordinator task");

        let mut app = app_for_test(workflow);
        app.store = Some(store.clone());
        let tab_id = app.active_tab;
        app.tab_mut(tab_id).unwrap().attached_run = Some(run.id);
        app.tab_mut(tab_id).unwrap().selected_run = Some(run.id);
        app.tab_mut(tab_id).unwrap().owned_root_runs.insert(run.id);
        app.tab_mut(tab_id).unwrap().run_status = AppRunStatus::WaitingForAgent;
        app.runtime_runs = vec![run.clone()];
        let activity = || crate::store::RunActivity {
            tasks: vec![coord_task.clone(), decoy.clone()],
            groups: Vec::new(),
            approvals: Vec::new(),
            calls: Vec::new(),
            reviews: Vec::new(),
            audit: Vec::new(),
        };
        app.activity_by_run.insert(run.id, activity());

        // Not yet materialized coordinator: composer refuses submission.
        app.activity_by_run.insert(
            run.id,
            crate::store::RunActivity {
                tasks: vec![decoy.clone()],
                ..activity()
            },
        );
        assert!(app.delegation_plan().is_err());

        app.activity_by_run.insert(run.id, activity());
        let discovered = crate::external::orchestrator_workers(&run).expect("discover workers");
        assert_eq!(discovered.len(), 2);
        for worker in &discovered {
            let _ = update(
                &mut app,
                Message::DelegateWorker(worker.agent_id.clone(), true),
            );
        }
        assert_eq!(app.active_tab().delegate_workers.len(), discovered.len());
        let _ = update(&mut app, Message::DelegateTitle("Research wave".into()));
        let _ = update(
            &mut app,
            Message::DelegateInstructions("Collect findings".into()),
        );
        app.active_tab_mut().delegate_schedule = ScheduleMode::Immediate;

        let (plan_run, parent, spec) = app.delegation_plan().expect("active coordinator plan");
        assert_eq!(plan_run, run.id);
        assert_eq!(parent, Some(coord_task.id));
        assert_eq!(spec.agent_ids, vec!["alpha".to_owned(), "beta".to_owned()]);

        let services = store_services(&store, run.id);
        let runtime = crate::external::ExternalRuntime::new(store.clone(), services);
        let group_id = runtime
            .delegate(plan_run, parent, spec)
            .await
            .expect("delegate via coordinator");
        let group = store.load_group(group_id).expect("group");
        assert_eq!(group.parent_task_id, Some(coord_task.id));
        let groups_before = store.list_groups(run.id).unwrap().len();

        for (stage, expected_text) in [
            (crate::task::TaskStage::WaitingPlanReview, "plan review"),
            (crate::task::TaskStage::WaitingDiffReview, "diff review"),
        ] {
            let mut blocked_tasks = vec![coord_task.clone()];
            blocked_tasks[0].stage = stage;
            app.activity_by_run.insert(
                run.id,
                crate::store::RunActivity {
                    tasks: blocked_tasks,
                    ..activity()
                },
            );
            let reason = app.delegation_plan().expect_err("must block");
            assert!(reason.contains(expected_text), "reason: {reason}");
            let _ = update(&mut app, Message::SubmitDelegation);
            assert_eq!(store.list_groups(run.id).unwrap().len(), groups_before);
        }

        // Non-orchestrator delegation still uses parent-less root with editable reviews.
        let (plain_wf, _, _) = start_gate_end_workflow("Plain flow");
        let plain_app_runner = gate_runner(plain_wf.clone(), &dir.path().to_path_buf());
        let plain_run = store
            .create_run(
                None,
                dir.path().to_path_buf(),
                plain_wf.clone(),
                Some(plain_app_runner),
            )
            .expect("plain run");
        app.active_tab_mut().workflow = plain_wf;
        app.active_tab_mut().attached_run = Some(plain_run.id);
        app.active_tab_mut().selected_run = Some(plain_run.id);
        app.runtime_runs.push(plain_run.clone());
        app.active_tab_mut().delegate_agents = "alpha".into();
        app.active_tab_mut().delegate_plan_review = true;
        let (_, plain_parent, plain_spec) = app.delegation_plan().expect("plain plan");
        assert_eq!(plain_parent, None);
        assert_eq!(plain_spec.reviews.plan, ReviewMode::Required);
    }

    #[test]
    fn dock_layout_matrix_declares_expected_panes_and_resize_clamps() {
        use crate::settings::{DockPresentation, DockSide, DockSidebarSide};
        use crate::ui::dock::{DockLayoutState, DockPane};

        for side in [DockSide::Right, DockSide::Bottom] {
            for presentation in [DockPresentation::Tabs, DockPresentation::Sidebar] {
                for sidebar_side in [DockSidebarSide::Left, DockSidebarSide::Right] {
                    let settings = crate::settings::DockSettings {
                        visible: true,
                        side,
                        presentation,
                        sidebar_side,
                        sidebar_visible: true,
                        ..Default::default()
                    };
                    let layout = DockLayoutState::new(&settings);
                    assert!(layout.has_kind(DockPane::Workflow));
                    assert!(layout.has_kind(DockPane::Agent));
                    assert_eq!(
                        layout.has_kind(DockPane::Sessions),
                        presentation == DockPresentation::Sidebar
                    );
                    assert!(!layout.needs_rebuild(&settings));
                    let mut ratio_only = settings.clone();
                    ratio_only.dock_ratio = 0.45;
                    assert!(!layout.needs_rebuild(&ratio_only));
                    let mut flipped_side = settings.clone();
                    flipped_side.side = match side {
                        DockSide::Right => DockSide::Bottom,
                        DockSide::Bottom => DockSide::Right,
                    };
                    assert!(layout.needs_rebuild(&flipped_side));

                    // Compose the pane-grid view to exercise its pane closure.
                    let mut app = isolated_test_app();
                    app.settings.dock = settings.clone();
                    app.dock_layout = DockLayoutState::new(&app.settings.dock);
                    let _ = ui::view(&app);
                }
            }
        }

        let hidden_sidebar = crate::settings::DockSettings {
            visible: true,
            presentation: DockPresentation::Sidebar,
            sidebar_visible: false,
            ..Default::default()
        };
        let layout = DockLayoutState::new(&hidden_sidebar);
        assert!(layout.has_kind(DockPane::Agent));
        assert!(!layout.has_kind(DockPane::Sessions));

        let mut app = isolated_test_app();
        app.settings.dock.visible = true;
        app.settings.dock.presentation = DockPresentation::Sidebar;
        app.settings.dock.sidebar_visible = true;
        app.dock_layout = DockLayoutState::new(&app.settings.dock);
        let ws = app.dock_layout.workspace_split.expect("workspace split");
        let session = app.dock_layout.session_split.expect("session split");
        for (split, ratio, expected) in [
            (ws, 0.95, 0.20),
            (ws, 0.05, 0.60),
            (session, 0.95, 0.50),
            (session, 0.01, 0.20),
        ] {
            app.settings_dirty = false;
            let _ = update(
                &mut app,
                Message::DockResized(iced::widget::pane_grid::ResizeEvent { split, ratio }),
            );
            if split == ws {
                assert!((app.settings.dock.dock_ratio - expected).abs() < 1e-5);
            } else {
                assert!((app.settings.dock.sidebar_ratio - expected).abs() < 1e-5);
            }
            assert!(app.settings_dirty);
        }
    }

    #[test]
    fn dock_resized_maps_positions_for_each_sidebar_side() {
        use crate::settings::{DockPresentation, DockSidebarSide};
        use crate::ui::dock::DockLayoutState;

        let mut settings = crate::settings::Settings::default();
        settings.dock.visible = true;
        settings.dock.presentation = DockPresentation::Sidebar;
        settings.dock.sidebar_side = DockSidebarSide::Right;
        settings.dock.dock_ratio = 0.30;
        settings.dock.sidebar_ratio = 0.25;
        let mut app = isolated_test_app();
        app.settings = settings.clone();
        app.dock_layout = DockLayoutState::new(&settings.dock);
        let ws = app.dock_layout.workspace_split.unwrap();
        let session = app.dock_layout.session_split.unwrap();

        // Outer split position 0.70 leaves 30% on the right/bottom dock pane.
        let _ = update(
            &mut app,
            Message::DockResized(iced::widget::pane_grid::ResizeEvent {
                split: ws,
                ratio: 0.70,
            }),
        );
        assert!((app.settings.dock.dock_ratio - 0.30).abs() < 1e-5);

        // Right sidebar: Sessions occupies b (1 - position); position 0.70 -> sidebar 30%.
        let _ = update(
            &mut app,
            Message::DockResized(iced::widget::pane_grid::ResizeEvent {
                split: session,
                ratio: 0.70,
            }),
        );
        assert!((app.settings.dock.sidebar_ratio - 0.30).abs() < 1e-5);

        // Left sidebar: Sessions occupies a; position 0.25 -> sidebar 25%.
        app.settings.dock.sidebar_side = DockSidebarSide::Left;
        app.dock_layout = DockLayoutState::new(&app.settings.dock);
        let session_left = app.dock_layout.session_split.unwrap();
        let _ = update(
            &mut app,
            Message::DockResized(iced::widget::pane_grid::ResizeEvent {
                split: session_left,
                ratio: 0.25,
            }),
        );
        assert!((app.settings.dock.sidebar_ratio - 0.25).abs() < 1e-5);
        assert!(!app.dock_layout.needs_rebuild(&app.settings.dock));
    }

    #[test]
    fn dock_session_lifecycle_rename_reorder_remove_and_guards() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Store::open(dir.path().join("dock.redb")).expect("store");
        let mut workflow = Workflow::default();
        workflow.policy = crate::model::WorkflowPolicy::legacy_allow();
        let embedded = workflow.add_node(
            NodeKind::Agent(crate::model::AgentDefinition {
                agent_id: "embedded-one".into(),
                mode: AgentMode::Embedded,
                ..Default::default()
            }),
            Point::default(),
            Some("Helper"),
        );
        let external = workflow.add_node(
            NodeKind::Agent(crate::model::AgentDefinition {
                agent_id: "external-one".into(),
                mode: AgentMode::External,
                ..Default::default()
            }),
            Point { x: 200.0, y: 0.0 },
            Some("External"),
        );
        let mut app = app_for_test(workflow);
        app.store = Some(store.clone());

        let _ = update(&mut app, Message::ToggleDock);
        assert!(app.settings.dock.visible);

        let _ = update(&mut app, Message::DockNewSession(external));
        assert!(app.active_tab().workflow.agent_sessions.is_empty());
        assert!(
            app.active_tab()
                .errors
                .iter()
                .any(|e| e.contains("only embedded agents"))
        );

        let _ = update(&mut app, Message::DockNewSession(embedded));
        assert_eq!(app.active_tab().workflow.agent_sessions.len(), 1);
        assert!(app.active_tab().dirty);
        let first = app.active_tab().workflow.agent_sessions[0].id;
        let first_conv = app.tab(app.active_tab).unwrap().dock_sessions[&first]
            .conversation
            .as_ref()
            .map(|c| c.id)
            .expect("lazy dock conversation");

        let _ = update(
            &mut app,
            Message::DockSessionRename(first, "Primary".into()),
        );
        assert_eq!(app.active_tab().workflow.agent_sessions[0].name, "Primary");
        let _ = update(&mut app, Message::DockSessionView(DockView::Terminal));
        assert_eq!(
            app.active_tab().workflow.agent_sessions[0].view,
            DockView::Terminal
        );
        let _ = update(&mut app, Message::DockSessionView(DockView::Chat));
        assert_eq!(
            app.active_tab().workflow.agent_sessions[0].view,
            DockView::Chat
        );

        let _ = update(&mut app, Message::DockNewSession(embedded));
        let second = app.active_tab().workflow.agent_sessions[1].id;
        let _ = update(&mut app, Message::DockMoveSession(second, true));
        assert_eq!(app.active_tab().workflow.agent_sessions[0].id, second);
        assert_eq!(app.active_tab().workflow.agent_sessions[1].id, first);
        let _ = update(&mut app, Message::DockMoveSession(second, false));
        assert_eq!(app.active_tab().workflow.agent_sessions[0].id, first);

        // Removing session keeps its durable conversation and runs.
        let _ = update(&mut app, Message::DockRemoveSession(first));
        assert_eq!(app.active_tab().workflow.agent_sessions.len(), 1);
        assert_eq!(app.active_tab().workflow.agent_sessions[0].id, second);
        assert!(store.load_conversation(first_conv).is_ok());

        // Active turn blocks removal, node deletion, and non-embedded mode switch.
        let active_run = RunId(uuid::Uuid::new_v4());
        app.active_tab_mut()
            .dock_sessions
            .get_mut(&second)
            .unwrap()
            .running_run = Some(active_run);
        let _ = update(&mut app, Message::DockRemoveSession(second));
        assert_eq!(app.active_tab().workflow.agent_sessions.len(), 1);
        assert!(
            app.active_tab()
                .errors
                .iter()
                .any(|e| e.contains("cancel the active session turn before removing it"))
        );

        app.active_tab_mut().selected_node = Some(embedded);
        app.active_tab_mut().selected_edge = None;
        let _ = update(&mut app, Message::CanvasDeleteSelected);
        assert!(app.active_tab().workflow.nodes.contains_key(&embedded));

        let _ = update(
            &mut app,
            Message::SetAgentMode(embedded, AgentMode::External),
        );
        let NodeKind::Agent(agent) = &app.active_tab().workflow.nodes[&embedded].kind else {
            panic!("agent");
        };
        assert_eq!(agent.mode, AgentMode::Embedded);

        app.active_tab_mut()
            .dock_sessions
            .get_mut(&second)
            .unwrap()
            .running_run = None;
        let _ = update(&mut app, Message::DockRemoveSession(second));
        assert!(app.active_tab().workflow.agent_sessions.is_empty());

        // Workflow::remove_node cleans up referencing session configs.
        let _ = update(&mut app, Message::DockNewSession(embedded));
        assert_eq!(app.active_tab().workflow.agent_sessions.len(), 1);
        app.active_tab_mut().workflow.remove_node(embedded);
        assert!(app.active_tab().workflow.agent_sessions.is_empty());
    }

    #[test]
    fn dock_settings_save_completion_ignores_stale_and_keeps_on_screen_on_error() {
        let mut app = isolated_test_app();
        app.settings.dock.dock_ratio = 0.44;
        app.settings.dock.visible = true;
        app.settings_in_flight_seq = 7;
        app.settings_save_in_flight = true;

        let _ = update(&mut app, Message::SettingsSaveFinished(6, Ok(())));
        assert!(
            app.settings_save_in_flight,
            "stale completion must not clear newer in-flight save"
        );

        let _ = update(
            &mut app,
            Message::SettingsSaveFinished(7, Err("disk full".into())),
        );
        assert!(!app.settings_save_in_flight);
        assert_eq!(app.settings.dock.dock_ratio, 0.44);
        assert!(app.settings.dock.visible);
        assert!(
            app.active_tab()
                .errors
                .iter()
                .any(|e| e.contains("could not save settings: disk full"))
        );
    }

    #[tokio::test]
    async fn dock_pump_finished_posts_exactly_one_reply_and_keeps_selected_run() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Store::open(dir.path().join("dock-reply.redb")).expect("store");
        let mut workflow = Workflow::default();
        workflow.policy = crate::model::WorkflowPolicy::legacy_allow();
        let start = workflow.add_node(
            NodeKind::Start(crate::model::StartDefinition {
                source: crate::model::StartSource::Chat,
                inputs: vec![crate::model::StartInput {
                    kind: StartInputKind::Text,
                    name: "input".into(),
                    required: true,
                }],
            }),
            Point::default(),
            Some("Start"),
        );
        let end = workflow.add_node(
            NodeKind::End(crate::model::EndDefinition {
                target: crate::model::EndTarget::Chat,
            }),
            Point { x: 200.0, y: 0.0 },
            Some("End"),
        );
        workflow
            .connect(start, PortId::Out, end, PortId::In)
            .unwrap();

        let session_id = crate::model::AgentSessionId(uuid::Uuid::new_v4());
        let conversation = store
            .create_dock_conversation(session_id, None, "Session")
            .expect("conversation");
        let runner = Runner::new_with_inputs(
            workflow.clone(),
            dir.path().to_path_buf(),
            crate::model::StartValues {
                text: Some("reply body".into()),
                ..Default::default()
            },
        )
        .unwrap();
        let run = store
            .create_run_in_conversation(
                conversation.id,
                None,
                dir.path().to_path_buf(),
                workflow.clone(),
                Some(runner),
            )
            .expect("run");
        let services = store_services(&store, run.id);
        let runtime = crate::external::ExternalRuntime::new(store.clone(), services);
        let result = runtime.pump(run.id).await.expect("pump");
        assert_eq!(
            result,
            crate::external::PumpResult::Finished(crate::store::RunLifecycle::Completed)
        );

        let mut app = app_for_test(workflow);
        app.store = Some(store.clone());
        app.active_tab_mut().workflow.agent_sessions = vec![crate::model::DockSessionConfig {
            id: session_id,
            name: "Session".into(),
            agent_node: start,
            view: DockView::Chat,
        }];
        app.active_tab_mut().dock_sessions.insert(
            session_id,
            DockSessionState {
                conversation: Some(conversation.clone()),
                running_run: Some(run.id),
                selected_run: Some(run.id),
                draft: String::new(),
            },
        );
        app.tab_mut(app.active_tab)
            .unwrap()
            .owned_root_runs
            .insert(run.id);

        let _ = update(&mut app, Message::PumpFinished(run.id, Ok(())));
        let state = &app.active_tab().dock_sessions[&session_id];
        assert_eq!(state.running_run, None);
        assert_eq!(state.selected_run, Some(run.id));
        let conv = state.conversation.as_ref().expect("conversation loaded");
        assert_eq!(
            conv.messages
                .iter()
                .filter(|m| m.author == crate::task::MessageAuthor::Agent)
                .count(),
            1
        );

        // Duplicate completion/refresh posts no second assistant message.
        let _ = update(&mut app, Message::PumpFinished(run.id, Ok(())));
        let conv = store.load_conversation(conversation.id).unwrap();
        assert_eq!(
            conv.messages
                .iter()
                .filter(|m| m.author == crate::task::MessageAuthor::Agent)
                .count(),
            1
        );
    }

    #[test]
    fn dock_turn_refuses_empty_and_concurrent_sends_without_creating_runs() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Store::open(dir.path().join("dock-refuse.redb")).expect("store");
        let mut workflow = Workflow::default();
        let embedded = workflow.add_node(
            NodeKind::Agent(crate::model::AgentDefinition {
                agent_id: "embed".into(),
                mode: AgentMode::Embedded,
                ..Default::default()
            }),
            Point::default(),
            Some("Embedded"),
        );
        let session_id = crate::model::AgentSessionId(uuid::Uuid::new_v4());
        workflow.agent_sessions = vec![crate::model::DockSessionConfig {
            id: session_id,
            name: "Embedded".into(),
            agent_node: embedded,
            view: DockView::Chat,
        }];
        let mut app = app_for_test(workflow);
        app.store = Some(store.clone());
        app.active_tab_mut().selected_session = Some(session_id);
        app.active_tab_mut()
            .dock_sessions
            .insert(session_id, DockSessionState::default());

        let _ = app.send_dock_turn();
        assert!(store.list_runs().unwrap().is_empty());

        app.active_tab_mut()
            .dock_sessions
            .get_mut(&session_id)
            .unwrap()
            .draft = "hello".into();
        app.active_tab_mut()
            .dock_sessions
            .get_mut(&session_id)
            .unwrap()
            .running_run = Some(RunId(uuid::Uuid::new_v4()));
        let _ = app.send_dock_turn();
        assert!(store.list_runs().unwrap().is_empty());
        assert!(
            app.active_tab()
                .errors
                .iter()
                .any(|e| e.contains("already has a turn running"))
        );
    }

    #[test]
    fn inbound_child_run_resolves_to_declaring_root_tab() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Store::open(dir.path().join("child-own.redb")).expect("store");
        let parent = store
            .create_run(None, dir.path().to_path_buf(), Workflow::default(), None)
            .unwrap();
        let child_wf = Workflow::default();
        let child_runner = Runner::new(child_wf.clone(), dir.path().to_path_buf()).unwrap();
        let child = store
            .create_workflow_run(
                crate::store::WorkflowCallParent {
                    run_id: parent.id,
                    task_id: None,
                    call_id: uuid::Uuid::new_v4(),
                },
                dir.path().join("wf.json"),
                dir.path().to_path_buf(),
                child_wf,
                child_runner,
            )
            .unwrap();

        let mut app = isolated_test_app();
        app.store = Some(store);
        let tab_id = app.active_tab;
        app.tab_mut(tab_id)
            .unwrap()
            .owned_root_runs
            .insert(parent.id);
        // Neither owned_runs nor runtime_runs contains the child yet (pre-refresh).
        assert_eq!(app.owning_tab_for_run(child.id), Some(tab_id));
    }

    fn start_gate_end_workflow(name: &str) -> (Workflow, NodeId, NodeId) {
        let mut workflow = Workflow::default();
        workflow.name = name.into();
        let start = workflow.add_node(
            NodeKind::Start(crate::model::StartDefinition {
                source: crate::model::StartSource::Chat,
                inputs: vec![crate::model::StartInput {
                    kind: StartInputKind::Text,
                    name: "input".into(),
                    required: true,
                }],
            }),
            Point::default(),
            None,
        );
        let gate = workflow.add_node(
            NodeKind::HumanGate {
                instructions: "Approve to continue".into(),
                parameters: Vec::new(),
            },
            Point { x: 220.0, y: 0.0 },
            Some("Approve"),
        );
        let end = workflow.add_node(
            NodeKind::End(crate::model::EndDefinition {
                target: crate::model::EndTarget::Chat,
            }),
            Point { x: 440.0, y: 0.0 },
            None,
        );
        workflow
            .connect(start, PortId::Out, gate, PortId::In)
            .expect("start->gate");
        workflow
            .connect(gate, PortId::Approved, end, PortId::In)
            .expect("gate->end");
        (workflow, start, gate)
    }

    fn gate_runner(workflow: Workflow, dir: &std::path::Path) -> Runner {
        Runner::new_with_history(
            workflow,
            dir.to_path_buf(),
            crate::model::StartValues {
                text: Some("hello".into()),
                ..Default::default()
            },
            Vec::new(),
        )
        .expect("gate runner")
    }

    fn start_output() -> crate::run::NodeOutput {
        let mut emitted = BTreeMap::new();
        emitted.insert(
            PortId::Out,
            vec![std::sync::Arc::new(crate::model::Value::Text(
                "hello".into(),
            ))],
        );
        crate::run::NodeOutput {
            emitted,
            ..Default::default()
        }
    }

    fn store_services(store: &Arc<Store>, run_id: RunId) -> RunServices {
        RunServices {
            run_id,
            dispatcher: Arc::new(Broker::new(store.clone())),
        }
    }

    #[test]
    fn switching_tabs_preserves_edits_runs_and_attention() {
        let mut app = isolated_test_app();
        let tab_a = app.active_tab;
        app.active_tab_mut().workflow.name = "Alpha".into();
        app.mark_dirty();
        let tab_b = app.new_tab();
        app.active_tab_mut().workflow.name = "Beta".into();
        app.mark_dirty();
        assert_ne!(tab_a, tab_b);

        let run_a = RunId(uuid::Uuid::new_v4());
        let run_b = RunId(uuid::Uuid::new_v4());
        app.tab_mut(tab_a).unwrap().chat_draft = "draft in alpha".into();
        app.tab_mut(tab_a).unwrap().selected_run = Some(run_a);
        app.tab_mut(tab_a).unwrap().run_status = AppRunStatus::Running;
        app.tab_mut(tab_a).unwrap().pending_human = Some(crate::run::PendingHuman {
            node_id: NodeId(3),
            title: "A gate".into(),
            instructions: "A instructions".into(),
            values: Vec::new(),
            parameters: Vec::new(),
        });

        app.select_tab(tab_b);
        app.tab_mut(tab_b).unwrap().conversation_draft = "draft in beta".into();
        app.tab_mut(tab_b).unwrap().selected_run = Some(run_b);
        assert!(
            !app.tab_attention(tab_a).any()
                || app.tab(tab_a).unwrap().run_status == AppRunStatus::Running
        );
        assert!(app.tab_attention(tab_a).any());

        app.select_tab(tab_a);
        assert_eq!(app.active_tab().workflow.name, "Alpha");
        assert_eq!(app.active_tab().chat_draft, "draft in alpha");
        assert_eq!(app.active_tab().selected_run, Some(run_a));
        assert!(app.tab_attention(tab_a).any());
        app.select_tab(tab_b);
        assert_eq!(app.active_tab().workflow.name, "Beta");
        assert_eq!(app.active_tab().conversation_draft, "draft in beta");
        assert_eq!(app.active_tab().selected_run, Some(run_b));
        assert!(!app.tab_attention(tab_b).any());
        assert!(app.tab(tab_a).unwrap().dirty && app.tab(tab_b).unwrap().dirty);
    }

    #[test]
    fn background_node_completion_advances_only_its_owner() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Store::open(dir.path().join("bg.redb")).expect("store");
        let (wf_a, _, _) = start_gate_end_workflow("Owner A");
        let (wf_b, start_b, _) = start_gate_end_workflow("Owner B");
        let mut app = app_for_test(wf_a.clone());
        let tab_a = app.active_tab;
        app.tab_mut(tab_a).unwrap().runner =
            Some(gate_runner(wf_a.clone(), &dir.path().to_path_buf()));
        app.tab_mut(tab_a).unwrap().run_status = AppRunStatus::Waiting;
        app.mark_dirty();

        let tab_b = app.new_tab();
        let tab_b = tab_b;
        let generation = 42;
        let services_b = store_services(&store, RunId(uuid::Uuid::new_v4()));
        let mut runner_b = gate_runner(wf_b, &dir.path().to_path_buf());
        assert!(matches!(
            runner_b.next_step(&services_b),
            crate::run::RunStep::Execute(_)
        ));
        app.tab_mut(tab_b).unwrap().runner = Some(runner_b);
        app.tab_mut(tab_b).unwrap().run_generation = generation;
        app.tab_mut(tab_b).unwrap().run_status = AppRunStatus::Running;
        app.tab_mut(tab_b).unwrap().services = Some(services_b);
        app.select_tab(tab_a);

        let a_workflow_before = serde_json::to_string(&app.tab(tab_a).unwrap().workflow).unwrap();
        let a_status_before = app.tab(tab_a).unwrap().run_status;

        let _ = update(
            &mut app,
            Message::NodeFinished(tab_b, generation, start_b, Ok(start_output())),
        );

        assert!(
            app.tab(tab_b).unwrap().pending_human.is_some(),
            "status={:?} runner={:?}",
            app.tab(tab_b).unwrap().run_status,
            app.tab(tab_b).unwrap().runner
        );
        assert_eq!(app.tab(tab_b).unwrap().run_status, AppRunStatus::Waiting);
        assert_eq!(
            serde_json::to_string(&app.tab(tab_a).unwrap().workflow).unwrap(),
            a_workflow_before
        );
        assert_eq!(app.tab(tab_a).unwrap().run_status, a_status_before);
        assert!(app.tab(tab_a).unwrap().pending_human.is_none());
        assert!(app.tab(tab_a).unwrap().dirty);
        assert_eq!(app.active_tab, tab_a);

        let _ = update(
            &mut app,
            Message::NodeFinished(
                tab_b,
                generation + 99,
                NodeId(999),
                Ok(crate::run::NodeOutput::default()),
            ),
        );
        assert_eq!(app.tab(tab_b).unwrap().run_status, AppRunStatus::Waiting);
    }

    #[test]
    fn slow_pump_does_not_starve_another_tab() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Store::open(dir.path().join("pumps.redb")).expect("store");
        let workflow = Workflow::default();
        let runner_a = Runner::new(workflow.clone(), dir.path().to_path_buf()).expect("runner a");
        let runner_b = Runner::new(workflow.clone(), dir.path().to_path_buf()).expect("runner b");
        let run_a = store
            .create_run(
                None,
                dir.path().to_path_buf(),
                workflow.clone(),
                Some(runner_a),
            )
            .expect("run a");
        let run_b = store
            .create_run(None, dir.path().to_path_buf(), workflow, Some(runner_b))
            .expect("run b");

        let mut app = isolated_test_app();
        app.store = Some(store.clone());
        let tab_a = app.active_tab;
        app.tab_mut(tab_a).unwrap().owned_root_runs.insert(run_a.id);
        let tab_b = app.new_tab();
        app.tab_mut(tab_b).unwrap().owned_root_runs.insert(run_b.id);
        app.runtime_runs = vec![run_a.clone(), run_b.clone()];
        app.pumps_in_flight.insert(run_a.id);

        let eligible = app.eligible_pump_run_ids();
        assert!(!eligible.contains(&run_a.id));
        assert!(eligible.contains(&run_b.id));

        let started = app.schedule_pumps();
        assert_eq!(started.len(), 1);
        assert!(app.pumps_in_flight.contains(&run_a.id));
        assert!(app.pumps_in_flight.contains(&run_b.id));

        let _ = update(&mut app, Message::PumpFinished(run_a.id, Ok(())));
        assert!(!app.pumps_in_flight.contains(&run_a.id));
        assert!(
            app.pumps_in_flight.contains(&run_b.id),
            "A completion must not clear B pump"
        );
        assert!(
            app.refresh_in_flight,
            "refresh registry is independent of pump registry"
        );
    }

    #[test]
    fn dirty_close_and_background_save_are_tab_scoped() {
        let mut app = isolated_test_app();
        let tab_a = app.active_tab;
        app.active_tab_mut().workflow.name = "A stays dirty".into();
        app.mark_dirty();
        let tab_b = app.new_tab();
        app.active_tab_mut().workflow.name = "B dirty".into();
        app.mark_dirty();

        app.select_tab(tab_a);
        let _ = update(&mut app, Message::CloseTab(tab_b));
        assert_eq!(app.modal, Some(ModalKind::Discard));
        assert_eq!(app.pending_action, Some(PendingAction::CloseTab(tab_b)));
        let _ = update(&mut app, Message::CancelDiscard);
        assert_eq!(app.modal, None);
        assert!(app.tabs.contains_key(&tab_b));
        assert!(app.tab(tab_b).unwrap().dirty);

        // Background save completion for B while A is active touches only B.
        app.tab_mut(tab_b).unwrap().workflow_save_in_flight = true;
        let rev_b = app.tab(tab_b).unwrap().workflow_revision;
        let path_b = PathBuf::from("/tmp/b-only-save.forseti.json");
        let a_name = app.tab(tab_a).unwrap().workflow.name.clone();
        let _ = update(
            &mut app,
            Message::WorkflowSaved(tab_b, path_b.clone(), rev_b, Ok(())),
        );
        assert!(!app.tab(tab_b).unwrap().dirty);
        assert_eq!(app.tab(tab_b).unwrap().current_path.as_ref(), Some(&path_b));
        assert!(app.tab(tab_a).unwrap().dirty);
        assert_eq!(app.tab(tab_a).unwrap().workflow.name, a_name);

        // Close B cleanly, then verify late completions for closed B are ignored.
        let _ = update(&mut app, Message::CloseTab(tab_b));
        assert!(!app.tabs.contains_key(&tab_b));
        let a_workflow = serde_json::to_string(&app.tab(tab_a).unwrap().workflow).unwrap();
        let _ = update(
            &mut app,
            Message::WorkflowSaved(
                tab_b,
                PathBuf::from("/tmp/late.forseti.json"),
                rev_b + 1,
                Ok(()),
            ),
        );
        let _ = update(
            &mut app,
            Message::NodeFinished(tab_b, 1, NodeId(1), Ok(crate::run::NodeOutput::default())),
        );
        assert_eq!(app.tabs.len(), 1);
        assert_eq!(
            serde_json::to_string(&app.tab(tab_a).unwrap().workflow).unwrap(),
            a_workflow
        );
        assert!(app.tab(tab_a).unwrap().dirty);
    }

    #[test]
    fn attaching_run_does_not_replace_dirty_editor() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Store::open(dir.path().join("attach.redb")).expect("store");
        let mut wf_one = Workflow::default();
        wf_one.name = "Unsaved run one".into();
        let runner_one = Runner::new(wf_one.clone(), dir.path().to_path_buf()).unwrap();
        let run_one = store
            .create_run(None, dir.path().to_path_buf(), wf_one, Some(runner_one))
            .expect("run one");
        let mut wf_two = Workflow::default();
        wf_two.name = "Unsaved run two".into();
        let runner_two = Runner::new(wf_two.clone(), dir.path().to_path_buf()).unwrap();
        let run_two = store
            .create_run(None, dir.path().to_path_buf(), wf_two, Some(runner_two))
            .expect("run two");

        let mut app = app_for_test(Workflow::default());
        app.store = Some(store);
        let original_tab = app.active_tab;
        app.active_tab_mut().workflow.name = "Precious dirty editor".into();
        app.mark_dirty();
        let original_workflow = app.active_tab().workflow.clone();

        let _ = app.attach_run(run_one.id);
        let first_attach_tab = app.active_tab;
        assert_ne!(first_attach_tab, original_tab);
        let _ = app.attach_run(run_two.id);
        let second_attach_tab = app.active_tab;
        assert_ne!(second_attach_tab, original_tab);
        assert_ne!(second_attach_tab, first_attach_tab);

        assert_eq!(app.tabs.len(), 3);
        assert_eq!(app.tab(original_tab).unwrap().workflow, original_workflow);
        assert!(app.tab(original_tab).unwrap().dirty);
        assert_eq!(
            app.tab(original_tab).unwrap().current_path,
            Some(PathBuf::from("/tmp/original.forseti.json"))
        );
    }

    #[test]
    fn attention_filters_current_requests_for_each_root() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Store::open(dir.path().join("attention.redb")).expect("store");
        let root_wf = Workflow::default();
        let (child_wf, _, _) = start_gate_end_workflow("Nested gate child");
        let mut runner_gate = gate_runner(child_wf.clone(), &dir.path().to_path_buf());
        let services = store_services(&store, RunId(uuid::Uuid::new_v4()));
        let start_step = runner_gate.next_step(&services);
        let crate::run::RunStep::Execute(exec) = start_step else {
            panic!("expected start execute, got other step");
        };
        runner_gate.complete(exec.node_id, Ok(start_output()));
        let gate_step = runner_gate.next_step(&services);
        assert!(matches!(gate_step, crate::run::RunStep::WaitForHuman(_)));
        assert!(runner_gate.pending_human().is_some());

        let root_a = store
            .create_run(
                None,
                dir.path().to_path_buf(),
                root_wf.clone(),
                Some(Runner::new(root_wf.clone(), dir.path().to_path_buf()).unwrap()),
            )
            .expect("root a");
        let child_runner_run = store
            .create_run(None, dir.path().to_path_buf(), child_wf, Some(runner_gate))
            .expect("child run");
        let mut root_a_rec = root_a.clone();
        let mut child_rec = child_runner_run;
        child_rec.parent = Some(crate::store::WorkflowCallParent {
            run_id: root_a.id,
            task_id: None,
            call_id: uuid::Uuid::new_v4(),
        });

        let mut wf_b = Workflow::default();
        wf_b.name = "Run B".into();
        let root_b = store
            .create_run(
                None,
                dir.path().to_path_buf(),
                wf_b.clone(),
                Some(Runner::new(wf_b.clone(), dir.path().to_path_buf()).unwrap()),
            )
            .expect("root b");
        root_a_rec.workflow.name = "Run A".into();

        let mut app = isolated_test_app();
        let tab_a = app.active_tab;
        let duplicate_local_gate = child_rec
            .external_runner
            .as_ref()
            .and_then(|runner| runner.pending_human())
            .cloned();
        app.tab_mut(tab_a).unwrap().pending_human = duplicate_local_gate;
        app.tab_mut(tab_a).unwrap().attached_run = Some(child_rec.id);
        app.tab_mut(tab_a)
            .unwrap()
            .owned_root_runs
            .insert(root_a.id);
        let tab_b = app.new_tab();
        app.tab_mut(tab_b)
            .unwrap()
            .owned_root_runs
            .insert(root_b.id);
        app.owned_runs
            .insert(tab_a, BTreeSet::from([root_a.id, child_rec.id]));
        app.owned_runs.insert(tab_b, BTreeSet::from([root_b.id]));
        let child_run_id = child_rec.id;
        app.runtime_runs = vec![root_a_rec, child_rec, root_b.clone()];

        assert_eq!(
            app.tab_attention(tab_a).human_gates,
            1,
            "nested human gate marks root A"
        );
        assert_eq!(app.tab_attention(tab_b).human_gates, 0);

        let call_id = uuid::Uuid::new_v4();
        let approval_id = uuid::Uuid::new_v4();
        let call = crate::store::CallRecord {
            format_version: 1,
            id: call_id,
            run_id: root_b.id,
            task_id: None,
            node_id: None,
            agent_id: "w".into(),
            tool: crate::model::AgentTool::Command(crate::model::CommandTool::default()),
            arguments: serde_json::json!({}),
            matched_rule_ids: Vec::new(),
            status: crate::store::CallStatus::Succeeded,
            owner_id: None,
            heartbeat_at_ms: None,
            result: None,
        };
        let approval = crate::store::ApprovalRecord {
            format_version: 1,
            revision: 1,
            id: approval_id,
            run_id: root_b.id,
            call_id,
            status: crate::store::ApprovalStatus::Pending,
            created_at_ms: 1,
            resolved_at_ms: None,
        };
        let mut task = crate::task::TaskRecord::new(
            crate::model::GroupId(uuid::Uuid::new_v4()),
            root_b.id,
            None,
            None,
            0,
            "w".into(),
            "T".into(),
            "I".into(),
            Vec::new(),
            Vec::new(),
            Default::default(),
        );
        task.stage = crate::task::TaskStage::Active;
        let old_plan_id = crate::review::ReviewId(uuid::Uuid::new_v4());
        let current_plan_id = crate::review::ReviewId(uuid::Uuid::new_v4());
        let current_diff_id = crate::review::ReviewId(uuid::Uuid::new_v4());
        let review_task_id = task.id;
        let review = |id: crate::review::ReviewId,
                      kind: crate::review::ReviewKind,
                      status: crate::review::ReviewStatus| {
            crate::review::ReviewRecord {
                format_version: 1,
                revision: 1,
                id,
                task_id: review_task_id,
                kind,
                version: 1,
                content: crate::review::ReviewContent::Plan { text: "p".into() },
                status,
                overall_note: String::new(),
                reviewer: crate::model::ReviewerKind::Human,
                reviewer_agent_id: None,
                agent_review: None,
                threads: Vec::new(),
                comments: Vec::new(),
            }
        };
        task.current_plan = Some(current_plan_id);
        let activity = crate::store::RunActivity {
            tasks: vec![task.clone()],
            groups: Vec::new(),
            approvals: vec![approval.clone(), approval.clone()],
            calls: vec![call.clone()],
            reviews: vec![review(
                old_plan_id,
                crate::review::ReviewKind::Plan,
                crate::review::ReviewStatus::Pending,
            )],
            audit: Vec::new(),
        };
        app.activity_by_run.insert(root_b.id, activity);
        assert_eq!(
            app.tab_attention(tab_b).approvals,
            0,
            "approval with non-pending call is not actionable"
        );
        assert_eq!(
            app.tab_attention(tab_b).reviews,
            0,
            "superseded review id is not current"
        );

        if let Some(entry) = app.activity_by_run.get_mut(&root_b.id) {
            entry.calls[0].status = crate::store::CallStatus::PendingApproval;
        }
        assert_eq!(
            app.tab_attention(tab_b).approvals,
            1,
            "pending approval on pending call is actionable"
        );
        assert_eq!(
            app.tab_attention(tab_a).approvals,
            0,
            "approval belongs only to B"
        );

        task.current_diff = Some(current_diff_id);
        if let Some(entry) = app.activity_by_run.get_mut(&root_b.id) {
            entry.tasks = vec![task];
            entry.reviews = vec![
                review(
                    current_plan_id,
                    crate::review::ReviewKind::Plan,
                    crate::review::ReviewStatus::Pending,
                ),
                review(
                    current_plan_id,
                    crate::review::ReviewKind::Plan,
                    crate::review::ReviewStatus::Pending,
                ),
                review(
                    current_diff_id,
                    crate::review::ReviewKind::Diff,
                    crate::review::ReviewStatus::Pending,
                ),
            ];
        }
        assert_eq!(
            app.tab_attention(tab_b).reviews,
            2,
            "current plan and diff reviews are counted"
        );
        assert_eq!(app.tab_attention(tab_a).reviews, 0);

        // Approval and review routing choose the exact visible pending records.
        let _ = update(
            &mut app,
            Message::OpenAttention(tab_b, AttentionKind::Approval),
        );
        assert_eq!(app.active_tab, tab_b);
        assert_eq!(app.page, AppPage::Design);
        assert_eq!(app.active_tab().design_panel, DesignPanel::Inputs);
        assert_eq!(app.active_tab().selected_run, Some(root_b.id));

        let _ = update(
            &mut app,
            Message::OpenAttention(tab_b, AttentionKind::Review),
        );
        assert_eq!(app.active_tab, tab_b);
        assert_eq!(app.page, AppPage::Activity);
        assert_eq!(app.active_tab().activity_section, ActivitySection::Reviews);
        assert_eq!(app.active_tab().selected_run, Some(root_b.id));
        assert_eq!(app.active_tab().selected_task, Some(review_task_id));
        assert_eq!(app.active_tab().selected_review, Some(current_plan_id));

        // Approved current review is no longer actionable.
        if let Some(entry) = app.activity_by_run.get_mut(&root_b.id) {
            for review in &mut entry.reviews {
                review.status = crate::review::ReviewStatus::Approved;
            }
            for approval in &mut entry.approvals {
                approval.status = crate::store::ApprovalStatus::Approved;
            }
        }
        let flags_b = app.tab_attention(tab_b);
        assert_eq!(flags_b.approvals, 0);
        assert_eq!(flags_b.reviews, 0);
        assert_eq!(app.tab_attention(tab_a).human_gates, 1);

        // Gate routing switches back to its workflow's Inputs without selecting
        // the child workflow's node in the root inspector.
        app.tab_mut(tab_a).unwrap().selected_node = Some(NodeId(999_999));
        let _ = update(
            &mut app,
            Message::OpenAttention(tab_a, AttentionKind::HumanGate),
        );
        assert_eq!(app.active_tab, tab_a);
        assert_eq!(app.page, AppPage::Design);
        assert_eq!(app.active_tab().design_panel, DesignPanel::Inputs);
        assert_eq!(app.active_tab().selected_run, Some(child_run_id));
        assert_eq!(app.active_tab().selected_node, None);
    }

    #[test]
    fn agent_starter_flow_creates_dirty_configured_default_deny_workflow() {
        let mut app = isolated_test_app();
        let original_tab = app.active_tab;
        let _ = update(&mut app, Message::OpenNewWorkflow);
        assert_eq!(app.modal, Some(ModalKind::NewWorkflow));
        let _ = update(&mut app, Message::CreateAgentStarter);

        assert_eq!(app.modal, None);
        assert_eq!(app.page, AppPage::Design);
        assert_ne!(app.active_tab, original_tab);
        assert!(app.tabs.contains_key(&original_tab));
        let tab = app.active_tab();
        assert_eq!(tab.workflow.name, "Agent assistant");
        assert_eq!(tab.workflow.nodes.len(), 3);
        assert_eq!(tab.workflow.edges.len(), 2);
        assert!(tab.dirty);
        assert_eq!(tab.design_panel, DesignPanel::Configure);
        assert_eq!(tab.workflow.policy, crate::model::WorkflowPolicy::default());
        let agent = tab
            .workflow
            .nodes
            .values()
            .find(|node| matches!(node.kind, NodeKind::Agent(_)))
            .expect("starter agent");
        assert_eq!(tab.selected_node, Some(agent.id));
        assert_eq!(agent.position, Point { x: 280.0, y: 0.0 },);
        let dir = tempfile::tempdir().unwrap();
        crate::run::validate_for_run(&tab.workflow, dir.path()).expect("starter validates");

        app.window_size = iced::Size::new(1100.0, 720.0);
        let _ = update(&mut app, Message::CanvasFit);
        let viewport = app.active_tab().workflow.viewport;
        let fitted_canvas_width = 1100.0
            - ui::style::SIDEBAR_WIDTH
            - ui::style::SHELL_PADDING * 2.0
            - ui::style::INSPECTOR_WIDTH
            - ui::style::PANEL_GAP;
        for node in app.active_tab().workflow.nodes.values() {
            let left = node.position.x * viewport.zoom + viewport.x;
            let right = (node.position.x + ui::canvas::NODE_WIDTH) * viewport.zoom + viewport.x;
            assert!(left >= 0.0, "fitted node starts inside canvas: {left}");
            assert!(
                right <= fitted_canvas_width,
                "fitted node ends inside {fitted_canvas_width} canvas: {right}"
            );
        }

        let _ = update(&mut app, Message::RenameWorkflow("   ".to_owned()));
        assert_eq!(app.active_tab().workflow.name, "   ");
        assert!(app.active_tab().dirty);
        let _ = ui::view(&app);
    }

    #[test]
    fn library_and_design_navigation_reveal_expected_surfaces() {
        let mut app = isolated_test_app();
        let _ = update(
            &mut app,
            Message::OpenLibraryCategory(Some("Input".to_owned())),
        );
        assert_eq!(app.modal, Some(ModalKind::Library));
        assert_eq!(app.library_category.as_deref(), Some("Input"));
        let _ = update(
            &mut app,
            Message::OpenLibraryCategory(Some("Output".to_owned())),
        );
        assert_eq!(app.library_category.as_deref(), Some("Output"));

        let template_id = app
            .library
            .all()
            .next()
            .expect("built-in template")
            .id
            .clone();
        let _ = update(&mut app, Message::LibraryAdd(template_id));
        assert_eq!(app.modal, None);
        assert_eq!(app.page, AppPage::Design);
        assert_eq!(app.active_tab().design_panel, DesignPanel::Configure);
        assert!(app.active_tab().selected_node.is_some());

        let output = app.active_tab_mut().workflow.add_node(
            NodeKind::TextOutput,
            Point { x: 400.0, y: 0.0 },
            None,
        );
        let _ = update(&mut app, Message::SelectOutput(output));
        assert_eq!(app.active_tab().output_selected, Some(output));
        assert_eq!(app.active_tab().design_panel, DesignPanel::Results);
        let _ = update(&mut app, Message::OpenLibraryCategory(Some("Input".into())));
        assert_eq!(app.library_category.as_deref(), Some("Input"));
        assert_eq!(app.modal, Some(ModalKind::Library));
    }

    #[test]
    fn policy_rule_drafts_round_trip_and_apply_atomically() {
        let rule = crate::model::PolicyRule {
            id: "sensitive-write".into(),
            agent_ids: vec!["writer".into(), "reviewer".into()],
            tool_names: vec!["shell".into()],
            argument_schema: serde_json::json!({"type": "object"}),
            effect: crate::model::RuleEffect::RequireApproval,
        };
        let draft = PolicyRuleDraft::from(&rule);
        assert_eq!(draft.agent_ids, "writer, reviewer");
        assert_eq!(draft.tool_names, "shell");
        assert_eq!(draft.to_policy_rule().unwrap(), rule);
        let mut comma_draft = PolicyRuleDraft {
            id: " select ".into(),
            agent_ids: " a, b , ,c".into(),
            tool_names: " one, , two ".into(),
            argument_schema: "  ".into(),
            effect: crate::model::RuleEffect::Deny,
        };
        let converted = comma_draft.to_policy_rule().unwrap();
        assert_eq!(converted.agent_ids, vec!["a", "b", "c"]);
        assert_eq!(converted.tool_names, vec!["one", "two"]);
        assert_eq!(
            converted.argument_schema,
            serde_json::json!({"type":"object"})
        );
        comma_draft.argument_schema = "[]".into();
        assert!(comma_draft.to_policy_rule().is_ok());
        assert_eq!(
            PolicyRuleDraft::default().effect,
            crate::model::RuleEffect::RequireApproval
        );

        let mut app = app_for_test(Workflow::default());
        let original_policy = app.active_tab().workflow.policy.clone();
        let _ = update(&mut app, Message::OpenSettings(SettingsSection::Policy));
        let _ = update(&mut app, Message::PolicyAddRule);
        assert_eq!(app.active_tab().policy_rules.len(), 1);
        for (field, value) in [
            (PolicyRuleField::Id, "rule-one"),
            (PolicyRuleField::Agents, "assistant, reviewer"),
            (PolicyRuleField::Tools, "shell, read_file"),
        ] {
            let _ = update(
                &mut app,
                Message::PolicyRuleText(0, field, value.to_owned()),
            );
        }
        let _ = update(
            &mut app,
            Message::PolicyRuleEffect(0, crate::model::RuleEffect::RequireApproval),
        );
        let _ = update(&mut app, Message::ConfirmPolicy);
        assert_eq!(app.modal, None);
        assert!(app.settings_error.is_none());
        assert!(app.active_tab().dirty);
        assert_eq!(app.active_tab().workflow.policy.rules.len(), 1);
        assert_eq!(
            app.active_tab().workflow.policy.rules[0].agent_ids,
            vec!["assistant", "reviewer"]
        );
        assert_ne!(
            app.active_tab().workflow.policy,
            original_policy,
            "valid Apply updates policy"
        );

        let applied_policy = app.active_tab().workflow.policy.clone();
        let error_count = app.active_tab().errors.len();
        let _ = update(&mut app, Message::OpenSettings(SettingsSection::Policy));
        let _ = update(
            &mut app,
            Message::PolicyRuleText(0, PolicyRuleField::Schema, "{".into()),
        );
        let _ = update(&mut app, Message::ConfirmPolicy);
        assert_eq!(app.modal, Some(ModalKind::Settings));
        assert!(
            app.settings_error
                .as_deref()
                .is_some_and(|e| e.contains("rule-one"))
        );
        assert_eq!(app.active_tab().workflow.policy, applied_policy);
        assert_eq!(app.active_tab().errors.len(), error_count);

        // Duplicate IDs and zero limits remain local to Settings as well.
        let _ = update(&mut app, Message::OpenSettings(SettingsSection::Policy));
        let _ = update(&mut app, Message::PolicyAddRule);
        let _ = update(
            &mut app,
            Message::PolicyRuleText(1, PolicyRuleField::Id, "rule-one".into()),
        );
        let _ = update(&mut app, Message::ConfirmPolicy);
        assert_eq!(app.modal, Some(ModalKind::Settings));
        assert!(
            app.settings_error
                .as_deref()
                .is_some_and(|e| e.contains("rule-one"))
        );
        assert_eq!(app.active_tab().workflow.policy, applied_policy);
        assert_eq!(app.active_tab().errors.len(), error_count);

        for (tasks, depth) in [("0", "4"), ("64", "0")] {
            let _ = update(&mut app, Message::OpenSettings(SettingsSection::Policy));
            let _ = update(&mut app, Message::PolicyMaxTasks(tasks.into()));
            let _ = update(&mut app, Message::PolicyDepth(depth.into()));
            let _ = update(&mut app, Message::ConfirmPolicy);
            assert_eq!(app.modal, Some(ModalKind::Settings));
            assert!(app.settings_error.is_some());
            assert_eq!(app.active_tab().workflow.policy, applied_policy);
            assert_eq!(app.active_tab().errors.len(), error_count);
        }

        // Switching sections and cancelling preserve workflow state.
        let _ = update(&mut app, Message::PolicyMaxTasks("12".into()));
        let _ = update(
            &mut app,
            Message::SelectSettingsSection(SettingsSection::Notifications),
        );
        assert_eq!(app.active_tab().policy_max_tasks, "12");
        assert!(app.settings_error.is_none());
        let _ = update(&mut app, Message::CloseSettings);
        assert_eq!(app.active_tab().workflow.policy, applied_policy);
    }

    #[test]
    fn settings_notifications_validate_locally_and_preserve_disabled_token() {
        let mut app = app_for_test(Workflow::default());
        let original = app.active_tab().workflow.notifications.clone();
        let errors_before = app.active_tab().errors.len();
        let _ = update(
            &mut app,
            Message::OpenSettings(SettingsSection::Notifications),
        );
        let _ = update(&mut app, Message::NotificationsWebhook(true));
        let _ = update(
            &mut app,
            Message::NotificationsWebhookTokenEnv("Forseti_TEST_TOKEN".into()),
        );
        for url in ["", "not a url", "ftp://example.com/hook"] {
            let _ = update(&mut app, Message::NotificationsWebhookUrl(url.into()));
            let _ = update(&mut app, Message::ConfirmNotifications);
            assert_eq!(app.modal, Some(ModalKind::Settings));
            assert!(app.settings_error.is_some());
            assert_eq!(app.active_tab().workflow.notifications, original);
            assert_eq!(app.active_tab().errors.len(), errors_before);
        }

        let _ = update(&mut app, Message::NotificationsWebhook(false));
        let _ = update(&mut app, Message::ConfirmNotifications);
        assert_eq!(app.modal, None);
        assert!(app.settings_error.is_none());
        assert_eq!(app.active_tab().workflow.notifications.webhook_url, None);
        assert_eq!(
            app.active_tab()
                .workflow
                .notifications
                .webhook_token_env
                .as_deref(),
            Some("Forseti_TEST_TOKEN")
        );

        let _ = update(
            &mut app,
            Message::OpenSettings(SettingsSection::Notifications),
        );
        let _ = update(&mut app, Message::NotificationsWebhook(true));
        let _ = update(
            &mut app,
            Message::NotificationsWebhookUrl("https://example.com/notify".into()),
        );
        let _ = update(&mut app, Message::ConfirmNotifications);
        assert_eq!(app.modal, None);
        assert_eq!(
            app.active_tab()
                .workflow
                .notifications
                .webhook_url
                .as_deref(),
            Some("https://example.com/notify")
        );
    }

    fn owned_pending_review_app() -> (Forseti, ReviewId, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path().join("pending.redb")).unwrap();
        let mut app = isolated_test_app();
        app.store = Some(store);
        let run_id = RunId(uuid::Uuid::new_v4());
        let task_id = TaskId(uuid::Uuid::new_v4());
        let review_id = ReviewId(uuid::Uuid::new_v4());
        app.active_tab_mut().selected_run = Some(run_id);
        app.active_tab_mut().attached_run = Some(run_id);
        app.active_tab_mut().selected_task = Some(task_id);
        app.active_tab_mut().selected_review = Some(review_id);
        app.active_tab_mut().runtime_reviews = vec![ReviewRecord {
            format_version: 1,
            revision: 1,
            id: review_id,
            task_id,
            kind: ReviewKind::Plan,
            version: 1,
            content: crate::review::ReviewContent::Plan {
                text: "plan".into(),
            },
            status: crate::review::ReviewStatus::Pending,
            overall_note: String::new(),
            reviewer: crate::model::ReviewerKind::Human,
            reviewer_agent_id: None,
            agent_review: None,
            threads: Vec::new(),
            comments: Vec::new(),
        }];
        (app, review_id, dir)
    }

    #[test]
    fn chat_approval_and_review_submissions_ignore_duplicates_and_restore_drafts() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = isolated_test_app();
        app.store = Some(Store::open(dir.path().join("chat.redb")).unwrap());
        let run_id = RunId(uuid::Uuid::new_v4());
        app.active_tab_mut().selected_run = Some(run_id);
        app.active_tab_mut().attached_run = Some(run_id);
        app.active_tab_mut().selected_task = Some(TaskId(uuid::Uuid::new_v4()));
        let tab_id = app.active_tab;
        app.active_tab_mut().chat_draft = "follow-up draft".into();
        let _ = update(&mut app, Message::SendChat);
        assert!(app.active_tab().chat_send_in_flight);
        assert_eq!(app.active_tab().chat_draft, "follow-up draft");
        let _ = update(&mut app, Message::SendChat);
        let _ = update(
            &mut app,
            Message::ChatSent(tab_id, "follow-up draft".into(), Err("send failed".into())),
        );
        assert!(!app.active_tab().chat_send_in_flight);
        assert_eq!(app.active_tab().chat_draft, "follow-up draft");
        assert!(app.active_tab().errors.iter().any(|e| e == "send failed"));
        let _ = update(&mut app, Message::SendChat);
        let _ = update(
            &mut app,
            Message::ChatSent(tab_id, "ignored body".into(), Ok(())),
        );
        assert!(!app.active_tab().chat_send_in_flight);
        assert!(app.active_tab().chat_draft.is_empty());

        let approval_a = uuid::Uuid::new_v4();
        let approval_b = uuid::Uuid::new_v4();
        let _ = update(&mut app, Message::ApproveCall(approval_a));
        assert_eq!(app.active_tab().approval_in_flight, Some(approval_a));
        let _ = update(&mut app, Message::RejectCall(approval_b));
        assert_eq!(app.active_tab().approval_in_flight, Some(approval_a));
        let _ = update(
            &mut app,
            Message::DecisionFinished(tab_id, approval_b, Ok(())),
        );
        assert_eq!(app.active_tab().approval_in_flight, Some(approval_a));
        let _ = update(
            &mut app,
            Message::DecisionFinished(tab_id, approval_a, Err("denied".into())),
        );
        assert_eq!(app.active_tab().approval_in_flight, None);

        let (mut app, review_id, _dir) = owned_pending_review_app();
        let tab_id = app.active_tab;
        app.active_tab_mut().comment_draft = "anchored comment".into();
        app.active_tab_mut().decision_note = "decision rationale".into();
        app.active_tab_mut().review_anchor = Some(ReviewAnchor::PlanLine { line: 1 });
        let _ = update(&mut app, Message::AddReviewComment);
        let comment_submission = ReviewSubmission::Comment {
            review_id,
            body: "anchored comment".into(),
        };
        assert_eq!(
            app.active_tab().review_submission,
            Some(comment_submission.clone())
        );
        assert_eq!(app.active_tab().comment_draft, "anchored comment");
        let _ = update(&mut app, Message::ReviewDecision(review_id, true));
        let _ = update(&mut app, Message::AddReviewComment);
        assert_eq!(
            app.active_tab().review_submission,
            Some(comment_submission.clone())
        );
        let _ = update(
            &mut app,
            Message::ReviewFinished(
                tab_id,
                comment_submission.clone(),
                Err("comment failed".into()),
            ),
        );
        assert_eq!(app.active_tab().review_submission, None);
        assert_eq!(app.active_tab().comment_draft, "anchored comment");
        assert_eq!(app.active_tab().decision_note, "decision rationale");
        assert_eq!(
            app.active_tab().review_anchor,
            Some(ReviewAnchor::PlanLine { line: 1 })
        );

        let _ = update(&mut app, Message::AddReviewComment);
        let _ = update(
            &mut app,
            Message::ReviewFinished(tab_id, comment_submission, Ok(())),
        );
        assert_eq!(app.active_tab().review_submission, None);
        assert!(app.active_tab().comment_draft.is_empty());
        assert_eq!(app.active_tab().review_anchor, None);
        assert_eq!(app.active_tab().decision_note, "decision rationale");

        // Decision notes and failure retention are independent of comment text.
        let _ = update(&mut app, Message::CommentDraft("keep this comment".into()));
        let _ = update(&mut app, Message::ReviewDecision(review_id, true));
        assert_eq!(
            app.active_tab().review_submission,
            Some(ReviewSubmission::Decision(review_id))
        );
        let _ = update(
            &mut app,
            Message::ReviewFinished(
                tab_id,
                ReviewSubmission::Decision(review_id),
                Err("decision failed".into()),
            ),
        );
        assert_eq!(app.active_tab().decision_note, "decision rationale");
        assert_eq!(app.active_tab().comment_draft, "keep this comment");
        let _ = update(&mut app, Message::ReviewDecision(review_id, false));
        let _ = update(
            &mut app,
            Message::ReviewFinished(tab_id, ReviewSubmission::Decision(review_id), Ok(())),
        );
        assert!(app.active_tab().decision_note.is_empty());
        assert_eq!(app.active_tab().comment_draft, "keep this comment");
    }

    #[test]
    fn review_thread_messages_guard_and_restore_drafts() {
        let (mut app, review_id, _dir) = owned_pending_review_app();
        let thread_id = uuid::Uuid::new_v4();
        app.active_tab_mut().runtime_reviews[0]
            .threads
            .push(crate::review::ReviewThread {
                id: thread_id,
                anchor: ReviewAnchor::PlanLine { line: 1 },
                anchor_text: "plan".into(),
                agent_id: "agent-1".into(),
                status: crate::review::ThreadStatus::Open,
                messages: Vec::new(),
                created_at_ms: 0,
            });
        let tab_id = app.active_tab;

        // replies require a non-empty draft
        let _ = update(
            &mut app,
            Message::ReplyToThread {
                review_id,
                thread_id,
            },
        );
        assert_eq!(app.active_tab().review_submission, None);

        app.active_tab_mut().reply_draft = "follow up".into();
        let _ = update(
            &mut app,
            Message::ReplyToThread {
                review_id,
                thread_id,
            },
        );
        assert_eq!(
            app.active_tab().review_submission,
            Some(ReviewSubmission::Reply {
                review_id,
                thread_id,
                body: "follow up".into()
            })
        );

        // duplicate submissions are ignored while one is in flight
        let _ = update(
            &mut app,
            Message::ResolveThread {
                review_id,
                thread_id,
            },
        );
        assert!(matches!(
            app.active_tab().review_submission,
            Some(ReviewSubmission::Reply { .. })
        ));

        // failure restores the draft and records the error
        let _ = update(
            &mut app,
            Message::ReviewFinished(
                tab_id,
                ReviewSubmission::Reply {
                    review_id,
                    thread_id,
                    body: "follow up".into(),
                },
                Err("reply failed".into()),
            ),
        );
        assert_eq!(app.active_tab().review_submission, None);
        assert_eq!(app.active_tab().reply_draft, "follow up");
        assert!(app.active_tab().errors.iter().any(|e| e == "reply failed"));

        // success clears the draft
        let _ = update(
            &mut app,
            Message::ReplyToThread {
                review_id,
                thread_id,
            },
        );
        let _ = update(
            &mut app,
            Message::ReviewFinished(
                tab_id,
                ReviewSubmission::Reply {
                    review_id,
                    thread_id,
                    body: "follow up".into(),
                },
                Ok(()),
            ),
        );
        assert!(app.active_tab().reply_draft.is_empty());

        // reassign flows through the same guard and clears its draft on success
        app.active_tab_mut().reassign_draft = "agent-2".into();
        let _ = update(
            &mut app,
            Message::ReassignThread {
                review_id,
                thread_id,
            },
        );
        assert_eq!(
            app.active_tab().review_submission,
            Some(ReviewSubmission::Reassign {
                review_id,
                thread_id,
                agent_id: "agent-2".into()
            })
        );
        let _ = update(
            &mut app,
            Message::ReviewFinished(
                tab_id,
                ReviewSubmission::Reassign {
                    review_id,
                    thread_id,
                    agent_id: "agent-2".into(),
                },
                Ok(()),
            ),
        );
        assert!(app.active_tab().reassign_draft.is_empty());

        let _ = update(
            &mut app,
            Message::ResolveThread {
                review_id,
                thread_id,
            },
        );
        assert_eq!(
            app.active_tab().review_submission,
            Some(ReviewSubmission::Resolve {
                review_id,
                thread_id
            })
        );
    }

    #[test]
    fn activity_refresh_aligns_selected_review_with_the_displayed_review() {
        let mut app = isolated_test_app();
        let tab_id = app.active_tab;
        let run_id = RunId(uuid::Uuid::new_v4());
        let other_run_task = TaskId(uuid::Uuid::new_v4());
        let mut task = TaskRecord::new(
            crate::model::GroupId(uuid::Uuid::new_v4()),
            run_id,
            None,
            None,
            0,
            "agent-1".to_owned(),
            "task".to_owned(),
            "instructions".to_owned(),
            Vec::new(),
            Vec::new(),
            ReviewRequirements::default(),
        );
        task.stage = crate::task::TaskStage::Active;
        let task_id = task.id;

        let review = |id: ReviewId, task_id: TaskId, version: u64| ReviewRecord {
            format_version: crate::review::REVIEW_FORMAT_VERSION,
            revision: 1,
            id,
            task_id,
            kind: ReviewKind::Plan,
            version,
            content: crate::review::ReviewContent::Plan {
                text: "plan".into(),
            },
            status: crate::review::ReviewStatus::Pending,
            overall_note: String::new(),
            reviewer: crate::model::ReviewerKind::Human,
            reviewer_agent_id: None,
            agent_review: None,
            comments: Vec::new(),
            threads: Vec::new(),
        };
        let v1 = review(ReviewId(uuid::Uuid::new_v4()), task_id, 1);
        let v2 = review(ReviewId(uuid::Uuid::new_v4()), task_id, 2);
        let other = review(ReviewId(uuid::Uuid::new_v4()), other_run_task, 1);
        let v1_id = v1.id;
        let v2_id = v2.id;
        let other_id = other.id;

        let activity = BTreeMap::from([(
            run_id,
            crate::store::RunActivity {
                tasks: vec![task],
                reviews: vec![v1, v2, other],
                ..Default::default()
            },
        )]);
        let apply = |app: &mut Forseti| {
            apply_activity_to_tab(tab_id, &[], &BTreeMap::new(), &activity, app);
        };

        // No explicit selection: defaults to the selected task's latest
        // review — the one the panels display via their fallback.
        {
            let tab = app.active_tab_mut();
            tab.selected_run = Some(run_id);
            tab.selected_task = Some(task_id);
            tab.selected_review = None;
        }
        apply(&mut app);
        assert_eq!(app.active_tab().selected_review, Some(v2_id));

        // A selection belonging to another task is reset to the displayed one.
        app.active_tab_mut().selected_review = Some(other_id);
        apply(&mut app);
        assert_eq!(app.active_tab().selected_review, Some(v2_id));

        // An explicit selection on the selected task is preserved.
        app.active_tab_mut().selected_review = Some(v1_id);
        apply(&mut app);
        assert_eq!(app.active_tab().selected_review, Some(v1_id));
    }

    #[test]
    fn durable_human_gate_ignores_repeats_and_retains_answers_until_success() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path().join("gate.redb")).unwrap();
        let (workflow, _start, gate_node) = start_gate_end_workflow("Durable gate");
        let mut runner = gate_runner(workflow.clone(), dir.path());
        let services = store_services(&store, RunId(uuid::Uuid::new_v4()));
        let crate::run::RunStep::Execute(start_exec) = runner.next_step(&services) else {
            panic!("start execute");
        };
        runner.complete(start_exec.node_id, Ok(start_output()));
        assert!(matches!(
            runner.next_step(&services),
            crate::run::RunStep::WaitForHuman(_)
        ));
        assert!(runner.pending_human().is_some());
        let record = store
            .create_run(None, dir.path().to_path_buf(), workflow, Some(runner))
            .unwrap();
        let run_id = record.id;

        let mut app = isolated_test_app();
        app.store = Some(store);
        app.runtime_runs = vec![record];
        app.active_tab_mut().attached_run = Some(run_id);
        app.active_tab_mut().selected_run = Some(run_id);
        app.active_tab_mut().human_answers.insert(
            (run_id, gate_node),
            BTreeMap::from([("note".into(), "keep me".into())]),
        );

        let tab_id = app.active_tab;
        let _ = update(&mut app, Message::HumanDecision(true));
        assert_eq!(
            app.active_tab().human_decision_in_flight,
            Some((run_id, gate_node))
        );
        assert!(app.pumps_in_flight.contains(&run_id));
        assert!(
            app.active_tab()
                .human_answers
                .contains_key(&(run_id, gate_node))
        );
        let _ = update(&mut app, Message::HumanDecision(false));
        assert_eq!(
            app.active_tab().human_decision_in_flight,
            Some((run_id, gate_node))
        );

        let _ = update(
            &mut app,
            Message::HumanDecisionFinished(
                tab_id,
                run_id,
                gate_node,
                Err("gate unavailable".into()),
            ),
        );
        assert_eq!(app.active_tab().human_decision_in_flight, None);
        assert!(!app.pumps_in_flight.contains(&run_id));
        assert!(
            app.active_tab()
                .human_answers
                .contains_key(&(run_id, gate_node))
        );

        app.active_tab_mut().human_decision_in_flight = Some((run_id, gate_node));
        let _ = update(
            &mut app,
            Message::HumanDecisionFinished(tab_id, run_id, gate_node, Ok(())),
        );
        assert_eq!(app.active_tab().human_decision_in_flight, None);
        assert!(
            !app.active_tab()
                .human_answers
                .contains_key(&(run_id, gate_node))
        );
    }

    fn review_fixture(kind: ReviewKind, content: crate::review::ReviewContent) -> ReviewRecord {
        ReviewRecord {
            format_version: 1,
            revision: 1,
            id: ReviewId(uuid::Uuid::new_v4()),
            task_id: TaskId(uuid::Uuid::new_v4()),
            kind,
            version: 1,
            content,
            status: crate::review::ReviewStatus::Pending,
            overall_note: String::new(),
            reviewer: crate::model::ReviewerKind::Human,
            reviewer_agent_id: None,
            agent_review: None,
            threads: Vec::new(),
            comments: Vec::new(),
        }
    }

    #[test]
    fn review_artifact_caps_report_exact_counts_and_copy_full_source() {
        let plan = (0..503)
            .map(|line| format!("line {line}"))
            .collect::<Vec<_>>()
            .join("\n");
        let plan_review = review_fixture(
            ReviewKind::Plan,
            crate::review::ReviewContent::Plan { text: plan.clone() },
        );
        assert_eq!(
            ui::review::truncation_summary(&plan_review.content).as_deref(),
            Some("Showing 500 of 503 lines")
        );
        assert_eq!(plan_review.artifact_text(), plan);
        assert_eq!(
            ui::review::artifact_counts(&plan_review.content).displayed_lines,
            500
        );

        let files = (0..25)
            .map(|file| crate::review::DiffFile {
                path: PathBuf::from(format!("src/file-{file}.rs")),
                old_path: None,
                binary: false,
                hunks: vec![crate::review::DiffHunk {
                    old_start: 1,
                    new_start: 1,
                    header: "@@ -1 +1 @@".into(),
                    lines: (0..30)
                        .map(|line| crate::review::DiffLine {
                            kind: crate::review::DiffLineKind::Added,
                            old_line: None,
                            new_line: Some(line + 1),
                            text: "added".into(),
                        })
                        .collect(),
                }],
            })
            .collect::<Vec<_>>();
        let raw = (0..900)
            .map(|i| format!("+raw-{i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let diff_review = review_fixture(
            ReviewKind::Diff,
            crate::review::ReviewContent::Diff(crate::review::DiffSnapshot {
                raw: raw.clone(),
                files,
            }),
        );
        assert_eq!(
            ui::review::truncation_summary(&diff_review.content).as_deref(),
            Some("Showing 500 of 750 diff lines in 17 of 25 files")
        );
        assert_eq!(diff_review.artifact_text(), raw);

        let small_files = (0..25)
            .map(|file| crate::review::DiffFile {
                path: PathBuf::from(format!("{file}.txt")),
                old_path: None,
                binary: false,
                hunks: vec![crate::review::DiffHunk {
                    old_start: 1,
                    new_start: 1,
                    header: String::new(),
                    lines: (0..10)
                        .map(|line| crate::review::DiffLine {
                            kind: crate::review::DiffLineKind::Context,
                            old_line: Some(line),
                            new_line: Some(line),
                            text: "x".into(),
                        })
                        .collect(),
                }],
            })
            .collect::<Vec<_>>();
        let file_capped = crate::review::ReviewContent::Diff(crate::review::DiffSnapshot {
            raw: "full".into(),
            files: small_files,
        });
        assert_eq!(
            ui::review::truncation_summary(&file_capped).as_deref(),
            Some("Showing 200 of 250 diff lines in 20 of 25 files")
        );
        assert_eq!(
            ui::review::truncation_summary(&crate::review::ReviewContent::Plan {
                text: "short".into()
            }),
            None
        );
    }

    #[test]
    fn guarded_deletion_preserves_cancel_and_cleans_confirmed_node_state() {
        let mut workflow = Workflow::agent_starter();
        let agent = workflow
            .nodes
            .values()
            .find(|node| matches!(node.kind, NodeKind::Agent(_)))
            .map(|node| node.id)
            .unwrap();
        let session_id = crate::model::AgentSessionId(uuid::Uuid::new_v4());
        workflow.agent_sessions = vec![crate::model::DockSessionConfig {
            id: session_id,
            name: "Agent session".into(),
            agent_node: agent,
            view: DockView::Chat,
        }];
        let mut app = app_for_test(workflow);
        app.active_tab_mut().selected_node = Some(agent);
        app.active_tab_mut().dock_sessions.insert(
            session_id,
            DockSessionState {
                draft: "session draft".into(),
                ..Default::default()
            },
        );
        app.active_tab_mut().selected_session = Some(session_id);
        app.active_tab_mut()
            .inspector_drafts
            .insert((agent, "k".into()), "v".into());
        app.active_tab_mut()
            .field_errors
            .insert((agent, "f".into()), "err".into());
        app.active_tab_mut().output_selected = Some(agent);
        app.active_tab_mut()
            .output_contents
            .insert(agent, text_editor::Content::with_text("cached"));
        let original_node_count = app.active_tab().workflow.nodes.len();
        let original_edge_count = app.active_tab().workflow.edges.len();

        let _ = update(&mut app, Message::CanvasDeleteSelected);
        assert_eq!(app.modal, Some(ModalKind::DeleteSelection));
        let _ = update(&mut app, Message::CancelDeleteSelection);
        assert_eq!(app.modal, None);
        assert_eq!(app.active_tab().workflow.nodes.len(), original_node_count);
        assert_eq!(app.active_tab().workflow.agent_sessions.len(), 1);

        let _ = update(&mut app, Message::CanvasDeleteSelected);
        assert_eq!(app.modal, Some(ModalKind::DeleteSelection));
        let _ = ui::view(&app);
        let _ = update(&mut app, Message::ConfirmDeleteSelection);
        assert_eq!(app.modal, None);
        assert!(!app.active_tab().workflow.nodes.contains_key(&agent));
        assert_eq!(
            app.active_tab().workflow.nodes.len(),
            original_node_count - 1
        );
        assert!(app.active_tab().workflow.edges.len() < original_edge_count);
        assert!(app.active_tab().workflow.agent_sessions.is_empty());
        assert!(!app.active_tab().dock_sessions.contains_key(&session_id));
        assert_eq!(app.active_tab().selected_session, None);
        assert!(
            !app.active_tab()
                .inspector_drafts
                .keys()
                .any(|(id, _)| *id == agent)
        );
        assert!(
            !app.active_tab()
                .field_errors
                .keys()
                .any(|(id, _)| *id == agent)
        );
        assert!(!app.active_tab().output_contents.contains_key(&agent));
        assert_eq!(app.active_tab().output_selected, None);

        // Edges and unconnected session-free nodes delete immediately.
        let mut edge_app = app_for_test(Workflow::agent_starter());
        let edge = edge_app.active_tab().workflow.edges[0];
        edge_app.active_tab_mut().selected_node = None;
        edge_app.active_tab_mut().selected_edge = Some(edge);
        let edge_count = edge_app.active_tab().workflow.edges.len();
        let _ = update(&mut edge_app, Message::CanvasDeleteSelected);
        assert_eq!(edge_app.modal, None);
        assert_eq!(edge_app.active_tab().workflow.edges.len(), edge_count - 1);

        let isolated = app.active_tab_mut().workflow.add_node(
            NodeKind::TextOutput,
            Point { x: 900.0, y: 0.0 },
            None,
        );
        app.active_tab_mut().selected_edge = None;
        app.active_tab_mut().selected_node = Some(isolated);
        let _ = update(&mut app, Message::CanvasDeleteSelected);
        assert_eq!(app.modal, None);
        assert!(!app.active_tab().workflow.nodes.contains_key(&isolated));

        let section = app.active_tab_mut().workflow.add_section(
            "Keep blocks",
            Rect {
                x: -50.0,
                y: -50.0,
                width: 100.0,
                height: 100.0,
            },
        );
        let survivor = app.active_tab_mut().workflow.add_node(
            NodeKind::TextOutput,
            Point {
                x: 1000.0,
                y: 1000.0,
            },
            None,
        );
        app.active_tab_mut().selected_node = None;
        app.active_tab_mut().selected_section = Some(section);
        let nodes_before = app.active_tab().workflow.nodes.len();
        let _ = update(&mut app, Message::CanvasDeleteSelected);
        assert_eq!(app.modal, None);
        assert!(!app.active_tab().workflow.sections.contains_key(&section));
        assert_eq!(app.active_tab().workflow.nodes.len(), nodes_before);
        assert!(app.active_tab().workflow.nodes.contains_key(&survivor));
    }

    #[test]
    fn global_ctrl_and_command_shortcuts_and_escape_surface_cleanup() {
        use iced::keyboard::{Key, Modifiers, key::Named};
        let mut app = isolated_test_app();
        let _ = global_key_shortcut(&mut app, Key::Character("2".into()), Modifiers::CTRL);
        assert_eq!(app.active_tab().design_panel, DesignPanel::Inputs);
        let _ = global_key_shortcut(&mut app, Key::Character("3".into()), Modifiers::CTRL);
        assert_eq!(app.active_tab().design_panel, DesignPanel::Results);
        let command_mod = if cfg!(target_os = "macos") {
            Modifiers::LOGO
        } else {
            Modifiers::CTRL
        };
        let _ = global_key_shortcut(&mut app, Key::Character("1".into()), command_mod);
        assert_eq!(app.active_tab().design_panel, DesignPanel::Configure);

        // Modal surfaces block non-Escape shortcuts and clean up on Escape.
        let _ = global_key_shortcut(&mut app, Key::Character("n".into()), command_mod);
        assert_eq!(app.modal, Some(ModalKind::NewWorkflow));
        let _ = global_key_shortcut(&mut app, Key::Character("2".into()), Modifiers::CTRL);
        assert_eq!(app.active_tab().design_panel, DesignPanel::Configure);
        let _ = global_key_shortcut(&mut app, Key::Named(Named::Escape), Modifiers::NONE);
        assert_eq!(app.modal, None);

        // Full event delivery accepts Ctrl+3 and Escape through GlobalEvent.
        let event = |key: iced::keyboard::Key, code: iced::keyboard::key::Code| {
            iced::Event::Keyboard(iced::keyboard::Event::KeyPressed {
                key: key.clone(),
                modified_key: key,
                physical_key: iced::keyboard::key::Physical::Code(code),
                location: iced::keyboard::Location::Standard,
                modifiers: Modifiers::CTRL,
                text: None,
                repeat: false,
            })
        };
        let _ = update(
            &mut app,
            Message::GlobalEvent(event(
                Key::Character("3".into()),
                iced::keyboard::key::Code::Digit3,
            )),
        );
        assert_eq!(app.active_tab().design_panel, DesignPanel::Results);
        let _ = update(
            &mut app,
            Message::GlobalEvent(iced::Event::Keyboard(iced::keyboard::Event::KeyPressed {
                key: Key::Named(Named::Escape),
                modified_key: Key::Named(Named::Escape),
                physical_key: iced::keyboard::key::Physical::Code(
                    iced::keyboard::key::Code::Escape,
                ),
                location: iced::keyboard::Location::Standard,
                modifiers: Modifiers::NONE,
                text: None,
                repeat: false,
            })),
        );
        assert_eq!(app.active_tab().selected_edge, None);

        app.page = AppPage::Activity;
        let _ = update(&mut app, Message::CloseActiveSurface);
        assert_eq!(app.page, AppPage::Design);
        let _ = update(&mut app, Message::OpenSettings(SettingsSection::Policy));
        app.settings_error = Some("local error".into());
        let _ = update(&mut app, Message::CloseActiveSurface);
        assert_eq!(app.modal, None);
        assert!(app.settings_error.is_none());
    }

    #[test]
    fn redesigned_view_constructs_all_major_surfaces_and_data_states() {
        let mut app = app_for_test(Workflow::agent_starter());
        for panel in [
            DesignPanel::Configure,
            DesignPanel::Inputs,
            DesignPanel::Results,
        ] {
            app.active_tab_mut().design_panel = panel;
            let _ = ui::view(&app);
        }
        let _ = update(&mut app, Message::OpenNewWorkflow);
        let _ = ui::view(&app);
        app.modal = None;

        let connected = app
            .active_tab()
            .workflow
            .nodes
            .keys()
            .find(|id| !app.active_tab().workflow.incident_edges(**id).is_empty())
            .copied()
            .unwrap();
        app.active_tab_mut().selected_node = Some(connected);
        let _ = update(&mut app, Message::CanvasDeleteSelected);
        assert_eq!(app.modal, Some(ModalKind::DeleteSelection));
        let _ = ui::view(&app);
        let _ = update(&mut app, Message::CancelDeleteSelection);

        let _ = update(&mut app, Message::OpenLibrary);
        assert_eq!(app.modal, Some(ModalKind::Library));
        let _ = ui::view(&app);
        app.library_search = "no-template-can-match-this-query".into();
        let _ = ui::view(&app);
        app.library_search.clear();
        app.modal = None;

        let task_id = TaskId(uuid::Uuid::new_v4());
        let run_id = RunId(uuid::Uuid::new_v4());
        let mut review = review_fixture(
            ReviewKind::Plan,
            crate::review::ReviewContent::Plan {
                text: (0..510)
                    .map(|i| format!("line {i}"))
                    .collect::<Vec<_>>()
                    .join("\n"),
            },
        );
        review.task_id = task_id;
        let review_id = review.id;
        app.active_tab_mut().selected_run = Some(run_id);
        app.active_tab_mut().attached_run = Some(run_id);
        app.active_tab_mut().selected_task = Some(task_id);
        app.active_tab_mut().selected_review = Some(review_id);
        app.active_tab_mut().runtime_reviews = vec![review];
        let mut task = crate::task::TaskRecord::new(
            crate::model::GroupId(uuid::Uuid::new_v4()),
            run_id,
            None,
            None,
            0,
            "assistant".into(),
            "Task".into(),
            "Instructions".into(),
            Vec::new(),
            Vec::new(),
            crate::model::ReviewRequirements::default(),
        );
        task.id = task_id;
        app.active_tab_mut().runtime_tasks = vec![task];
        app.active_tab_mut().runtime_audit = vec![crate::store::AuditEvent {
            run_id,
            sequence: 1,
            timestamp_ms: 0,
            task_id: Some(task_id),
            agent_id: Some("assistant".into()),
            call_id: None,
            kind: "test".into(),
            message: "event".into(),
        }];
        app.active_tab_mut().runtime_error = Some("refresh failed".into());
        app.page = AppPage::Activity;
        for section in [
            ActivitySection::Overview,
            ActivitySection::Reviews,
            ActivitySection::Audit,
            ActivitySection::Connection,
        ] {
            app.active_tab_mut().activity_section = section;
            let _ = ui::view(&app);
        }

        let _ = update(&mut app, Message::OpenSettings(SettingsSection::Policy));
        app.settings_error = Some("Rule 'bad': schema error".into());
        let _ = ui::view(&app);
        let _ = update(
            &mut app,
            Message::SelectSettingsSection(SettingsSection::Notifications),
        );
        app.active_tab_mut().notifications_webhook_enabled = true;
        let _ = ui::view(&app);
        app.modal = Some(ModalKind::Orchestrator);
        app.orchestrator_form = Some(OrchestratorForm::default());
        let _ = ui::view(&app);
        app.modal = Some(ModalKind::SaveTemplate);
        app.save_template_form = Some(SaveTemplateForm {
            name: "Block".into(),
            description: String::new(),
        });
        let _ = ui::view(&app);
        app.modal = Some(ModalKind::Discard);
        let _ = ui::view(&app);
    }
}
