use std::{
    collections::BTreeMap,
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
        AgentMode, Edge, EndTarget, FilePredicate, GithubPrAction, GroupFlow, GroupId, HttpMethod,
        HumanGateParameter, JiraAction, LogicOperation, NodeId, NodeKind, Point, PortId, Predicate,
        Rect, ReviewMode, ReviewRequirements, RunId, SectionId, StartInput, StartInputKind,
        StartPolicy, StartSource, StartValues, TaskId, Value, Viewport, Workflow,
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
    pub tasks: Vec<TaskRecord>,
    pub groups: Vec<GroupRecord>,
    pub approvals: Vec<PendingApprovalView>,
    pub calls: Vec<CallRecord>,
    pub reviews: Vec<ReviewRecord>,
    pub audit: Vec<crate::store::AuditEvent>,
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
    New,
    Open,
}

#[derive(Debug, Clone)]
pub struct SaveTemplateForm {
    pub name: String,
    pub description: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentField {
    BaseUrl,
    ApiKeyEnv,
    EfficientModel,
    CapableModel,
    SystemPrompt,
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
    DeleteSelected,
    DuplicateSelected,
    DisconnectEdge(Edge),
    NewWorkflow,
    OpenWorkflow,
    SaveWorkflow,
    SaveWorkflowAs,
    OpenDialogFinished(Option<PathBuf>),
    SaveDialogFinished(Option<PathBuf>),
    WorkflowLoaded(PathBuf, Result<Workflow, String>),
    WorkflowSaved(PathBuf, Result<(), String>),
    ConfirmDiscard,
    ConfirmDiscardSave,
    CancelDiscard,
    ConversationDraft(String),
    ConversationAttach(StartInputKind),
    ConversationAttachFinished(StartInputKind, Option<PathBuf>),
    ConversationRemoveAttachment(StartInputKind),
    SendConversationMessage,
    NewConversation,
    SetNodeTitle(NodeId, String),
    ChatEdited(NodeId, text_editor::Action),
    SetNodePathString(NodeId, PathField, String),
    BrowseNodePath(NodeId, BrowseKind),
    BrowseFinished(NodeId, BrowseKind, Option<PathBuf>),
    SetAgentField(NodeId, AgentField, String),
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
    SetHumanAnswer(NodeId, String, String),
    SetStageField(NodeId, StageField, String),
    SetHttpMethod(NodeId, HttpMethod),
    SetFilePredicateKind(NodeId, FilePredicateKind),
    AddCodeArg(NodeId),
    RemoveCodeArg(NodeId, usize),
    SetCodeArg(NodeId, usize, String),
    AddAgentSkill(NodeId),
    RemoveAgentSkill(NodeId, usize),
    SetAgentSkill(NodeId, usize, String),
    AddHttpHeader(NodeId),
    RemoveHttpHeader(NodeId, usize),
    SetHttpHeader(NodeId, usize, HttpHeaderField, String),
    SetGithubPrAction(NodeId, GithubPrAction),
    SetGithubPrDraft(NodeId, bool),
    SetJiraAction(NodeId, JiraAction),
    SetCodeLanguage(NodeId, String),
    SetLogicOperation(NodeId, LogicOperation),
    OpenLibrary,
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
    LibrarySaveFinished(LibraryFile, Result<(), String>),
    OpenSaveTemplate,
    SaveTemplateName(String),
    SaveTemplateDescription(String),
    ConfirmSaveTemplate,
    CancelSaveTemplate,
    StartRun,
    CancelRun,
    NodeFinished(u64, NodeId, Result<NodeOutput, NodeFailure>),
    HumanDecision(bool),
    OpenActivity,
    CloseActivity,
    RuntimeTick,
    PumpFinished,
    RuntimeRefreshed(Result<RuntimeSnapshot, String>),
    SelectRun(RunId),
    SelectTask(TaskId),
    SelectGroup(GroupId),
    AttachRun(RunId),
    StartDeferredGroup(GroupId),
    CancelRuntimeRun(RunId),
    ChatDraft(String),
    SendChat,
    ChatSent(Result<(), String>),
    CommentDraft(String),
    SelectReview(ReviewId),
    SetReviewAnchor(ReviewAnchor),
    AddReviewComment,
    ReviewDecision(ReviewId, bool),
    ReviewFinished(Result<(), String>),
    ApproveCall(uuid::Uuid),
    RejectCall(uuid::Uuid),
    DecisionFinished(Result<(), String>),
    DelegateTitle(String),
    DelegateInstructions(String),
    DelegateAgents(String),
    DelegateFlow(GroupFlow),
    DelegateSchedule(ScheduleMode),
    DelegateScheduleText(String),
    DelegatePlanReview(bool),
    DelegateDiffReview(bool),
    SubmitDelegation,
    DelegationFinished(Result<(), String>),
    OpenPolicy,
    ClosePolicy,
    PolicyDefaultAllow(bool),
    PolicyMaxCalls(String),
    PolicyMaxTasks(String),
    PolicyDepth(String),
    PolicyRules(String),
    ConfirmPolicy,
    SetAgentMode(NodeId, AgentMode),
    SetAgentId(NodeId, String),
    SetAgentStart(NodeId, StartPolicy),
    SetAgentSchedule(NodeId, String),
    SetAgentPlanReview(NodeId, ReviewMode),
    SetAgentDiffReview(NodeId, ReviewMode),
    AddGroupMember(NodeId),
    RemoveGroupMember(NodeId, usize),
    SetGroupMemberAgent(NodeId, usize, String),
    SetGroupMemberInstructions(NodeId, usize, String),
    SetGroupFlow(NodeId, GroupFlow),
    SetGroupStart(NodeId, StartPolicy),
    SetGroupSchedule(NodeId, String),
    SetGroupPlanReview(NodeId, ReviewMode),
    SetGroupDiffReview(NodeId, ReviewMode),
    SelectOutput(NodeId),
    CopyOutput(NodeId),
    SaveOutput(NodeId),
    OutputSaved(Result<Option<PathBuf>, String>),
    DismissError,
}

pub struct Forseti {
    pub workflow: Workflow,
    pub current_path: Option<PathBuf>,
    pub dirty: bool,
    pub selected_node: Option<NodeId>,
    pub selected_edge: Option<Edge>,
    pub selected_section: Option<SectionId>,
    pub library: TemplateCatalog,
    pub library_read_only: bool,
    pub library_error: Option<String>,
    pub library_path: PathBuf,
    pub library_open: bool,
    pub library_search: String,
    pub library_category: Option<String>,
    pub save_template_form: Option<SaveTemplateForm>,
    pub template_save_pending: bool,
    pub confirm_delete_template: Option<TemplateId>,
    pub pending_action: Option<PendingAction>,
    pub confirm_discard: bool,
    pub save_intent: Option<PendingAction>,
    pub runner: Option<Runner>,
    pub store: Option<Arc<Store>>,
    pub services: Option<RunServices>,
    pub database_path: PathBuf,
    pub run_status: AppRunStatus,
    pub pending_human: Option<PendingHuman>,
    pub human_answers: BTreeMap<NodeId, BTreeMap<String, String>>,
    pub run_handle: Option<iced::task::Handle>,
    pub run_generation: u64,
    pub errors: Vec<String>,
    pub field_errors: BTreeMap<(NodeId, String), String>,
    pub inspector_drafts: BTreeMap<(NodeId, String), String>,
    pub schedule_drafts: BTreeMap<NodeId, String>,
    pub chat_contents: BTreeMap<NodeId, text_editor::Content>,
    pub output_contents: BTreeMap<NodeId, text_editor::Content>,
    pub output_selected: Option<NodeId>,
    pub canvas_revision: u64,
    pub activity_open: bool,
    pub selected_run: Option<RunId>,
    pub selected_task: Option<TaskId>,
    pub selected_group: Option<GroupId>,
    pub runtime_runs: Vec<RunRecord>,
    pub runtime_tasks: Vec<TaskRecord>,
    pub runtime_groups: Vec<GroupRecord>,
    pub runtime_approvals: Vec<PendingApprovalView>,
    pub runtime_calls: Vec<CallRecord>,
    pub runtime_reviews: Vec<ReviewRecord>,
    pub runtime_audit: Vec<crate::store::AuditEvent>,
    pub runtime_error: Option<String>,
    pub refresh_in_flight: bool,
    pub attached_run: Option<RunId>,
    pub chat_draft: String,
    pub conversation: Option<ConversationRecord>,
    pub conversation_draft: String,
    pub conversation_attachments: Vec<(StartInputKind, PathBuf)>,
    pub comment_draft: String,
    pub selected_review: Option<ReviewId>,
    pub review_anchor: Option<ReviewAnchor>,
    pub delegate_title: String,
    pub delegate_instructions: String,
    pub delegate_agents: String,
    pub delegate_flow: GroupFlow,
    pub delegate_schedule: ScheduleMode,
    pub delegate_schedule_text: String,
    pub delegate_plan_review: bool,
    pub delegate_diff_review: bool,
    pub policy_open: bool,
    pub policy_default_allow: bool,
    pub policy_max_calls: String,
    pub policy_max_tasks: String,
    pub policy_depth: String,
    pub policy_rules: String,
}

impl Forseti {
    /// The Start block a human can talk to, if this workflow has one.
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

    pub fn selected_is_attached(&self) -> bool {
        self.selected_run.is_some() && self.selected_run == self.attached_run
    }

    pub fn visible_pending_human(&self) -> Option<(RunId, &PendingHuman)> {
        if let Some(pending) = self.durable_pending_human() {
            return Some(pending);
        }
        let pending = self.pending_human.as_ref()?;
        Some((self.attached_run?, pending))
    }

    fn durable_pending_human(&self) -> Option<(RunId, &PendingHuman)> {
        if let Some(run) = self
            .selected_run
            .and_then(|id| self.runtime_runs.iter().find(|record| record.id == id))
            .filter(|run| {
                run.lifecycle == crate::store::RunLifecycle::Active && run.external_runner.is_some()
            })
        {
            if let Some(pending) = run
                .external_runner
                .as_ref()
                .and_then(|runner| runner.pending_human())
            {
                return Some((run.id, pending));
            }
        }
        self.runtime_runs.iter().find_map(|run| {
            if run.lifecycle != crate::store::RunLifecycle::Active {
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
                .attached_run
                .and_then(|id| self.runtime_runs.iter().find(|run| run.id == id))
                .is_some_and(|run| {
                    run.lifecycle == crate::store::RunLifecycle::Active
                        && run.external_runner.is_some()
                })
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

    pub fn selected_node_value(&self) -> Option<&crate::model::Node> {
        self.selected_node
            .and_then(|id| self.workflow.nodes.get(&id))
    }

    pub fn node_run(&self, id: NodeId) -> Option<&crate::run::NodeRun> {
        self.runner.as_ref().and_then(|runner| runner.node_run(id))
    }

    pub fn draft(&self, id: NodeId, key: &str, fallback: impl Into<String>) -> String {
        self.inspector_drafts
            .get(&(id, key.to_owned()))
            .cloned()
            .unwrap_or_else(|| fallback.into())
    }

    pub fn draft_ref(&self, id: NodeId, key: &str) -> Option<&str> {
        self.inspector_drafts
            .get(&(id, key.to_owned()))
            .map(String::as_str)
    }

    pub fn field_error(&self, id: NodeId, key: &str) -> Option<&str> {
        self.field_errors
            .get(&(id, key.to_owned()))
            .map(String::as_str)
    }

    pub fn push_error(&mut self, message: impl Into<String>) {
        self.errors.push(message.into());
    }

    fn bump_canvas(&mut self) {
        self.canvas_revision = self.canvas_revision.wrapping_add(1);
    }

    fn mark_dirty(&mut self) {
        self.dirty = true;
        self.bump_canvas();
    }

    fn replace_workflow(&mut self, workflow: Workflow, path: Option<PathBuf>) {
        self.workflow = workflow;
        self.current_path = path;
        self.dirty = false;
        self.selected_node = None;
        self.selected_edge = None;
        self.selected_section = None;
        self.conversation = None;
        self.conversation_draft.clear();
        self.conversation_attachments.clear();
        self.runner = None;
        self.services = None;
        self.pending_human = None;
        self.human_answers.clear();
        self.run_handle = None;
        self.run_status = AppRunStatus::Idle;
        self.selected_run = None;
        self.selected_task = None;
        self.selected_group = None;
        self.attached_run = None;
        self.runtime_tasks.clear();
        self.runtime_groups.clear();
        self.runtime_reviews.clear();
        self.chat_draft.clear();
        self.comment_draft.clear();
        self.confirm_discard = false;
        self.pending_action = None;
        self.save_intent = None;
        self.output_selected = self
            .workflow
            .nodes
            .values()
            .find(|node| is_output(&node.kind))
            .map(|node| node.id);
        self.inspector_drafts.clear();
        self.schedule_drafts.clear();
        self.field_errors.clear();
        self.chat_contents.clear();
        for node in self.workflow.nodes.values() {
            if let NodeKind::Chat { text } = &node.kind {
                self.chat_contents
                    .insert(node.id, text_editor::Content::with_text(text));
            }
        }
        self.output_contents.clear();
        self.bump_canvas();
    }

    fn add_node_from_kind(&mut self, kind: NodeKind, title: &str) {
        if self.run_active() {
            return;
        }
        let zoom = if self.workflow.viewport.zoom == 0.0 {
            1.0
        } else {
            self.workflow.viewport.zoom
        };
        let position = Point {
            x: (900.0 / 2.0 - self.workflow.viewport.x) / zoom,
            y: (500.0 / 2.0 - self.workflow.viewport.y) / zoom,
        };
        let id = self.workflow.add_node(kind.clone(), position, Some(title));
        if let NodeKind::Chat { text } = kind {
            self.chat_contents
                .insert(id, text_editor::Content::with_text(&text));
        }
        self.selected_node = Some(id);
        self.selected_edge = None;
        self.initialize_drafts(id);
        self.mark_dirty();
    }

    fn initialize_drafts(&mut self, id: NodeId) {
        let Some(node) = self.workflow.nodes.get(&id).cloned() else {
            return;
        };
        self.field_errors.retain(|(node, _), _| *node != id);
        let start = match &node.kind {
            NodeKind::Agent(agent) => Some(agent.start),
            NodeKind::AgentGroup(group) => Some(group.start),
            _ => None,
        };
        if let Some(StartPolicy::ScheduledAt(ms)) = start {
            self.schedule_drafts.insert(id, format_schedule(ms));
        }
        match &node.kind {
            NodeKind::Tool(tool) => {
                self.inspector_drafts
                    .insert((id, "name".into()), tool.name.clone());
                self.inspector_drafts.insert(
                    (id, "schema".into()),
                    serde_json::to_string_pretty(&tool.parameters).unwrap_or_default(),
                );
                self.inspector_drafts
                    .insert((id, "timeout".into()), tool.timeout_secs.to_string());
            }
            NodeKind::WorkflowTool(definition) => {
                self.inspector_drafts
                    .insert((id, "name".into()), definition.name.clone());
            }
            NodeKind::Scope {
                max_file_bytes,
                max_total_bytes,
                ..
            } => {
                self.inspector_drafts
                    .insert((id, "max_file_bytes".into()), max_file_bytes.to_string());
                self.inspector_drafts
                    .insert((id, "max_total_bytes".into()), max_total_bytes.to_string());
            }
            NodeKind::CodeStage(stage) => {
                self.inspector_drafts
                    .insert((id, "timeout".into()), stage.timeout_secs.to_string());
            }
            NodeKind::HttpRequest(request) => {
                self.inspector_drafts
                    .insert((id, "timeout".into()), request.timeout_secs.to_string());
            }
            NodeKind::GithubPr(pull_request) => {
                self.inspector_drafts.insert(
                    (id, "timeout".into()),
                    pull_request.timeout_secs.to_string(),
                );
            }
            NodeKind::JiraIssue(issue) => {
                self.inspector_drafts
                    .insert((id, "timeout".into()), issue.timeout_secs.to_string());
            }
            NodeKind::FileRead { max_bytes, .. } | NodeKind::FileCheck { max_bytes, .. } => {
                self.inspector_drafts
                    .insert((id, "max_bytes".into()), max_bytes.to_string());
            }
            _ => {}
        }
    }

    fn set_draft_error(&mut self, id: NodeId, key: &str, error: impl Into<String>) {
        self.field_errors.insert((id, key.to_owned()), error.into());
    }

    fn clear_draft_error(&mut self, id: NodeId, key: &str) {
        self.field_errors.remove(&(id, key.to_owned()));
    }

    fn save_library_file(&mut self, file: LibraryFile) -> Task<Message> {
        let path = self.library_path.clone();
        let returned = file.clone();
        Task::perform(
            async move {
                let result =
                    tokio::task::spawn_blocking(move || library::save_library(&path, &file))
                        .await
                        .map_err(|error| format!("library save task failed: {error}"))
                        .and_then(|result| result.map_err(|error| error.to_string()));
                Message::LibrarySaveFinished(returned, result)
            },
            |message| message,
        )
    }

    fn commit_library(&mut self, file: LibraryFile) {
        self.library = TemplateCatalog::new(file);
    }

    fn save_workflow_to(&mut self, path: PathBuf, intent: Option<PendingAction>) -> Task<Message> {
        self.save_intent = intent;
        let workflow = self.workflow.clone();
        Task::perform(
            async move {
                let message_path = path.clone();
                let result =
                    tokio::task::spawn_blocking(move || files::save_workflow(&path, &workflow))
                        .await
                        .map_err(|error| format!("save task failed: {error}"))
                        .and_then(|result| result.map_err(|error| error.to_string()));
                Message::WorkflowSaved(message_path, result)
            },
            |message| message,
        )
    }

    fn request_save(&mut self, intent: Option<PendingAction>) -> Task<Message> {
        if let Some(path) = self.current_path.clone() {
            return self.save_workflow_to(path, intent);
        }
        self.save_intent = intent;
        Task::perform(
            async move {
                Message::SaveDialogFinished(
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
        if self.run_active() {
            return Task::none();
        }
        if self.dirty {
            self.pending_action = Some(PendingAction::Open);
            self.confirm_discard = true;
            return Task::none();
        }
        Task::perform(
            async move {
                Message::OpenDialogFinished(
                    rfd::AsyncFileDialog::new()
                        .add_filter("Forseti workflow", &["json"])
                        .pick_file()
                        .await
                        .map(|handle| handle.path().to_path_buf()),
                )
            },
            |message| message,
        )
    }

    fn perform_pending(&mut self, action: PendingAction) -> Task<Message> {
        match action {
            PendingAction::New => {
                self.replace_workflow(Workflow::default(), None);
                Task::none()
            }
            PendingAction::Open => self.request_open(),
        }
    }

    fn start_run(&mut self) -> Task<Message> {
        if self.run_active() {
            return Task::none();
        }
        if let Some((_, message)) = self.field_errors.iter().next() {
            self.push_error(format!(
                "fix invalid configuration before running: {message}"
            ));
            return Task::none();
        }
        let working_dir = self
            .current_path
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_path_buf)
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
        if let Err(message) = crate::run::validate_for_run(&self.workflow, &working_dir) {
            self.push_error(message);
            return Task::none();
        }
        let external = crate::external::has_external_nodes(&self.workflow);
        let runner = match Runner::new(self.workflow.clone(), working_dir) {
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
        let record = match store.create_run(
            self.current_path.clone(),
            runner.run_working_dir().to_path_buf(),
            self.workflow.clone(),
            external.then_some(runner.clone()),
        ) {
            Ok(record) => record,
            Err(error) => {
                self.push_error(format!("could not create run record: {error}"));
                return Task::none();
            }
        };
        self.begin_driving(store, record, runner, external)
    }

    /// Hand a freshly created run record to the app: local runs advance on the
    /// UI thread, runs with external blocks are handed to the durable runtime.
    fn begin_driving(
        &mut self,
        store: Arc<Store>,
        record: RunRecord,
        runner: Runner,
        external: bool,
    ) -> Task<Message> {
        let dispatcher: Arc<dyn crate::dispatch::ToolDispatcher> =
            Arc::new(Broker::new(store.clone()));
        self.services = Some(RunServices {
            run_id: record.id,
            dispatcher: dispatcher.clone(),
        });
        self.run_generation = self.run_generation.wrapping_add(1);
        self.run_status = if external {
            AppRunStatus::WaitingForAgent
        } else {
            AppRunStatus::Running
        };
        self.pending_human = None;
        self.run_handle = None;
        self.runner = Some(runner);
        self.selected_run = Some(record.id);
        self.attached_run = Some(record.id);
        self.output_contents.clear();
        self.errors.clear();
        self.bump_canvas();
        if external {
            self.activity_open = true;
            let runtime = crate::external::ExternalRuntime::new(
                store,
                RunServices {
                    run_id: record.id,
                    dispatcher,
                },
            );
            let run_id = record.id;
            self.refresh_in_flight = true;
            return Task::perform(
                async move {
                    let _ = runtime.pump(run_id).await;
                    Message::PumpFinished
                },
                |message| message,
            );
        }
        self.advance_run()
    }

    /// Pick the file for one declared Start input of this kind.
    fn request_attachment(&self, kind: StartInputKind) -> Task<Message> {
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
        let body = self.conversation_draft.trim().to_owned();
        let mut values = StartValues::default();
        for input in &start.inputs {
            let attached = self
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
            .current_path
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_path_buf)
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
        let runner =
            match Runner::new_with_inputs(self.workflow.clone(), working_dir.clone(), values) {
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
            .current_path
            .as_ref()
            .and_then(|path| path.file_stem())
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Untitled workflow".to_owned());
        let conversation = match self.conversation.clone() {
            Some(existing) => existing,
            None => match store.create_conversation(self.current_path.clone(), &title) {
                Ok(created) => created,
                Err(error) => {
                    self.push_error(format!("could not open a conversation: {error}"));
                    return Task::none();
                }
            },
        };
        let external = crate::external::has_external_nodes(&self.workflow);
        let record = match store.create_run_in_conversation(
            conversation.id,
            self.current_path.clone(),
            working_dir,
            self.workflow.clone(),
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
            attachments: std::mem::take(&mut self.conversation_attachments),
        };
        self.conversation_draft.clear();
        match store.append_message(conversation.id, conversation.revision, turn) {
            Ok(updated) => self.conversation = Some(updated),
            Err(error) => {
                self.push_error(format!("could not record your message: {error}"));
                return Task::none();
            }
        }
        self.begin_driving(store, record, runner, external)
    }

    /// Post the text of every chat `End` block back into the run's conversation.
    fn post_conversation_replies(&mut self) {
        let (Some(store), Some(runner), Some(run_id)) = (
            self.store.clone(),
            self.runner.clone(),
            self.services.as_ref().map(|services| services.run_id),
        ) else {
            return;
        };
        match store.post_run_replies(run_id, &runner) {
            Ok(0) => {}
            Ok(_) => self.reload_conversation(),
            Err(error) => self.push_error(format!("could not post the reply: {error}")),
        }
    }

    /// Reload the open conversation, so an answer posted by another process
    /// (a durable pump, or a sent turn) shows up in the transcript.
    fn reload_conversation(&mut self) {
        let (Some(store), Some(record)) = (self.store.clone(), self.conversation.as_ref()) else {
            return;
        };
        if let Ok(loaded) = store.load_conversation(record.id) {
            self.conversation = Some(loaded);
        }
    }

    fn advance_run(&mut self) -> Task<Message> {
        let generation = self.run_generation;
        let step = match (self.runner.as_mut(), self.services.as_ref()) {
            (Some(runner), Some(services)) => runner.next_step(services),
            _ => return Task::none(),
        };
        match step {
            RunStep::Execute(execution) => {
                let node_id = execution.node_id;
                let (task, handle) =
                    Task::perform(async move { execution.execute().await }, move |result| {
                        Message::NodeFinished(generation, node_id, result)
                    })
                    .abortable();
                self.run_handle = Some(handle);
                self.run_status = AppRunStatus::Running;
                task
            }
            RunStep::WaitForHuman(pending) => {
                self.pending_human = Some(pending);
                self.run_status = AppRunStatus::Waiting;
                self.sync_outputs();
                Task::none()
            }
            RunStep::WaitForAgents(_) => {
                self.push_error("external agent groups require the durable runtime");
                self.run_status = AppRunStatus::Failed;
                Task::none()
            }
            RunStep::Finished(status) => {
                self.run_handle = None;
                self.pending_human = None;
                self.run_status = match status {
                    RunStatus::Failed => AppRunStatus::Failed,
                    RunStatus::Cancelled => AppRunStatus::Cancelled,
                    _ => AppRunStatus::Completed,
                };
                self.post_conversation_replies();
                self.sync_outputs();
                Task::none()
            }
        }
    }

    fn refresh_runtime(&mut self) -> Task<Message> {
        let Some(store) = self.store.clone() else {
            return Task::none();
        };
        if self.refresh_in_flight {
            return Task::none();
        }
        self.refresh_in_flight = true;
        let selected = self.selected_run;
        let selected_task = self.selected_task;
        Task::perform(
            async move {
                let result = tokio::task::spawn_blocking(move || {
                    let runs = store.list_runs()?;
                    let run = selected
                        .or_else(|| runs.first().map(|run| run.id))
                        .ok_or(crate::store::StoreError::NotFound);
                    let run_id = match run {
                        Ok(id) => id,
                        Err(crate::store::StoreError::NotFound) => {
                            return Ok(RuntimeSnapshot {
                                runs,
                                ..RuntimeSnapshot::default()
                            });
                        }
                        Err(error) => return Err(error),
                    };
                    let tasks = store.list_tasks(run_id)?;
                    let groups = store.list_groups(run_id)?;
                    let calls = store.list_calls(run_id)?;
                    let approvals = store
                        .list_approvals(run_id)?
                        .into_iter()
                        .filter(|approval| approval.status == crate::store::ApprovalStatus::Pending)
                        .filter_map(|approval| {
                            calls
                                .iter()
                                .find(|call| call.id == approval.call_id)
                                .cloned()
                                .map(|call| PendingApprovalView { approval, call })
                        })
                        .collect();
                    let reviews = if let Some(task_id) = selected_task {
                        store.list_reviews(task_id)?
                    } else {
                        let mut reviews = Vec::new();
                        for task in &tasks {
                            reviews.extend(store.list_reviews(task.id)?);
                        }
                        reviews
                    };
                    let audit = store.load_audit(run_id, 200)?;
                    Ok(RuntimeSnapshot {
                        runs,
                        tasks,
                        groups,
                        approvals,
                        calls,
                        reviews,
                        audit,
                    })
                })
                .await
                .map_err(|error| format!("refresh task failed: {error}"))
                .and_then(|result| result.map_err(|error| error.to_string()));
                Message::RuntimeRefreshed(result)
            },
            |message| message,
        )
    }

    fn pump_runtime(&mut self, run_id: RunId) -> Task<Message> {
        let Some(store) = self.store.clone() else {
            return Task::none();
        };
        let dispatcher: Arc<dyn crate::dispatch::ToolDispatcher> =
            Arc::new(Broker::new(store.clone()));
        let services = RunServices { run_id, dispatcher };
        self.refresh_in_flight = true;
        Task::perform(
            async move {
                let runtime = crate::external::ExternalRuntime::new(store, services);
                runtime.recover(run_id).ok();
                let _ = runtime.pump(run_id).await;
                Message::PumpFinished
            },
            |message| message,
        )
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
        let runner = run.external_runner.clone();
        self.replace_workflow(run.workflow.clone(), run.source_path.clone());
        let dispatcher: Arc<dyn crate::dispatch::ToolDispatcher> = Arc::new(Broker::new(store));
        self.services = Some(RunServices { run_id, dispatcher });
        self.runner = runner;
        self.selected_run = Some(run_id);
        self.attached_run = Some(run_id);
        self.run_status = match run.lifecycle {
            crate::store::RunLifecycle::Active => AppRunStatus::WaitingForAgent,
            crate::store::RunLifecycle::Cancelled => AppRunStatus::Cancelled,
            crate::store::RunLifecycle::Completed => AppRunStatus::Completed,
            crate::store::RunLifecycle::Failed => AppRunStatus::Failed,
        };
        self.activity_open = true;
        self.refresh_runtime()
    }

    fn send_chat(&mut self) -> Task<Message> {
        if !self.selected_is_attached() {
            return Task::none();
        }
        let (Some(store), Some(run_id), Some(task_id)) =
            (self.store.clone(), self.selected_run, self.selected_task)
        else {
            return Task::none();
        };
        let body = std::mem::take(&mut self.chat_draft);
        Task::perform(
            async move {
                let result = tokio::task::spawn_blocking(move || {
                    crate::task::send_user_message(&store, run_id, task_id, &body)
                })
                .await
                .map_err(|error| format!("chat task failed: {error}"))
                .and_then(|result| result.map(|_| ()).map_err(|error| error.to_string()));
                Message::ChatSent(result)
            },
            |message| message,
        )
    }

    fn review_decision(&mut self, review_id: ReviewId, approved: bool) -> Task<Message> {
        if !self.selected_is_attached() {
            return Task::none();
        }
        let (Some(store), Some(run_id), Some(task_id)) =
            (self.store.clone(), self.selected_run, self.selected_task)
        else {
            return Task::none();
        };
        let services = self.services.clone();
        let note = self.comment_draft.clone();
        Task::perform(
            async move {
                let Some(services) = services else {
                    return Message::ReviewFinished(Err("run services are unavailable".into()));
                };
                let runtime = crate::external::ExternalRuntime::new(store, services);
                Message::ReviewFinished(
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
        if !self.selected_is_attached() {
            return Task::none();
        }
        let (Some(store), Some(run_id)) = (self.store.clone(), self.selected_run) else {
            return Task::none();
        };
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || {
                    store.resolve_approval(run_id, approval_id, approved)
                })
                .await
                .map_err(|error| format!("approval task failed: {error}"))
                .and_then(|result| result.map(|_| ()).map_err(|error| error.to_string()))
            },
            |result| Message::DecisionFinished(result),
        )
    }

    fn submit_delegation(&mut self) -> Task<Message> {
        if !self.attached_durable_active() {
            self.push_error("attach an active durable run before delegating");
            return Task::none();
        }
        let (Some(store), Some(run_id)) = (self.store.clone(), self.attached_run) else {
            return Task::none();
        };
        let agents = self
            .delegate_agents
            .split(',')
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let start = match self.delegate_schedule {
            ScheduleMode::Immediate => Ok(StartPolicy::Immediate),
            ScheduleMode::Manual => Ok(StartPolicy::Manual),
            ScheduleMode::Scheduled => parse_schedule(&self.delegate_schedule_text),
        };
        let start = match start {
            Ok(start) => start,
            Err(error) => {
                self.push_error(error);
                return Task::none();
            }
        };
        let spec = crate::external::DelegateSpec {
            title: self.delegate_title.trim().to_owned(),
            instructions: self.delegate_instructions.trim().to_owned(),
            agent_ids: agents,
            flow: self.delegate_flow,
            start,
            reviews: ReviewRequirements {
                plan: if self.delegate_plan_review {
                    ReviewMode::Required
                } else {
                    ReviewMode::Off
                },
                diff: if self.delegate_diff_review {
                    ReviewMode::Required
                } else {
                    ReviewMode::Off
                },
            },
        };
        let services = self.services.clone();
        Task::perform(
            async move {
                let Some(services) = services else {
                    return Message::DelegationFinished(Err("run services are unavailable".into()));
                };
                let runtime = crate::external::ExternalRuntime::new(store, services);
                Message::DelegationFinished(
                    runtime
                        .delegate(run_id, None, spec)
                        .await
                        .map(|_| ())
                        .map_err(|error| error.to_string()),
                )
            },
            |message| message,
        )
    }

    fn sync_outputs(&mut self) {
        let Some(runner) = &self.runner else { return };
        let output_ids = self
            .workflow
            .nodes
            .values()
            .filter(|node| matches!(node.kind, NodeKind::CodeOutput { .. }))
            .map(|node| node.id)
            .collect::<Vec<_>>();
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
            self.output_contents
                .insert(id, text_editor::Content::with_text(&text));
        }
        if self.output_selected.is_none() {
            self.output_selected = self
                .workflow
                .nodes
                .values()
                .find(|node| is_output(&node.kind))
                .map(|node| node.id);
        }
    }

    /// Section frames and Start/End settings are edit-time configuration: a run
    /// in flight reads the workflow it started with and must not be edited.
    fn edit_section(&mut self, id: SectionId, edit: impl FnOnce(&mut Workflow, SectionId)) {
        if self.run_active() {
            return;
        }
        edit(&mut self.workflow, id);
        self.mark_dirty();
    }

    fn edit_node_kind(&mut self, id: NodeId, edit: impl FnOnce(&mut NodeKind)) {
        if self.run_active() {
            return;
        }
        if let Some(node) = self.workflow.nodes.get_mut(&id) {
            edit(&mut node.kind);
            self.mark_dirty();
        }
    }

    /// A new frame is dropped over the centre of the visible canvas.
    fn new_section_rect(&self) -> Rect {
        let viewport = self.workflow.viewport;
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
        let members = self.workflow.section_members(id);
        if members.is_empty() {
            return None;
        }
        let positions: Vec<Point> = members
            .iter()
            .filter_map(|member| self.workflow.nodes.get(member))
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
        let Some(id) = self.selected_section.take() else {
            return;
        };
        if self.workflow.remove_section(id) {
            self.mark_dirty();
        }
    }

    fn set_start_input_kind(&mut self, id: NodeId, index: usize, kind: StartInputKind) {
        let declared = match self.workflow.nodes.get(&id) {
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
        if let Some(edge) = self.selected_edge.take() {
            if self.workflow.disconnect(&edge) {
                self.mark_dirty();
            }
            return;
        }
        if let Some(id) = self.selected_node.take() {
            if self.workflow.remove_node(id) {
                self.chat_contents.remove(&id);
                self.output_contents.remove(&id);
                self.inspector_drafts.retain(|(node, _), _| *node != id);
                self.field_errors.retain(|(node, _), _| *node != id);
                if self.output_selected == Some(id) {
                    self.output_selected = None;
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
        if let Some(id) = self.selected_node {
            match self.workflow.duplicate_node(id) {
                Ok(new_id) => {
                    if let Some(node) = self.workflow.nodes.get(&new_id).cloned() {
                        if let NodeKind::Chat { text } = node.kind {
                            self.chat_contents
                                .insert(new_id, text_editor::Content::with_text(&text));
                        }
                    }
                    self.selected_node = Some(new_id);
                    self.selected_edge = None;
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

pub fn run() -> iced::Result {
    iced::application(boot, update, view)
        .title("Forseti")
        .theme(theme)
        .style(application_style)
        .window(iced::window::Settings {
            size: iced::Size::new(1440.0, 960.0),
            min_size: Some(iced::Size::new(1100.0, 720.0)),
            ..iced::window::Settings::default()
        })
        .subscription(|_| {
            iced::time::every(std::time::Duration::from_millis(250)).map(|_| Message::RuntimeTick)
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

pub fn boot() -> (Forseti, Task<Message>) {
    let path = library::library_path();
    let (catalog, read_only, error) = match library::load_library(&path) {
        Ok(file) => (TemplateCatalog::new(file), false, None),
        Err(error) => (TemplateCatalog::read_only(), true, Some(error.to_string())),
    };
    let database_path = directories::ProjectDirs::from("", "", "Forseti")
        .map(|dirs| dirs.data_dir().join("forseti.redb"))
        .unwrap_or_else(|| PathBuf::from("forseti.redb"));
    let (store, store_error) = match Store::open(&database_path) {
        Ok(store) => (Some(store), None),
        Err(error) => (
            None,
            Some(format!("could not open runtime database: {error}")),
        ),
    };
    let mut app = Forseti {
        workflow: Workflow::default(),
        current_path: None,
        dirty: false,
        selected_node: None,
        selected_edge: None,
        selected_section: None,
        library: catalog,
        library_read_only: read_only,
        library_error: error,
        library_path: path,
        library_open: false,
        library_search: String::new(),
        library_category: None,
        save_template_form: None,
        template_save_pending: false,
        confirm_delete_template: None,
        pending_action: None,
        confirm_discard: false,
        save_intent: None,
        runner: None,
        store,
        services: None,
        database_path,
        run_status: AppRunStatus::Idle,
        pending_human: None,
        human_answers: BTreeMap::new(),
        run_handle: None,
        run_generation: 0,
        errors: store_error.into_iter().collect(),
        field_errors: BTreeMap::new(),
        inspector_drafts: BTreeMap::new(),
        schedule_drafts: BTreeMap::new(),
        chat_contents: BTreeMap::new(),
        output_contents: BTreeMap::new(),
        output_selected: None,
        canvas_revision: 0,
        activity_open: false,
        selected_run: None,
        selected_task: None,
        selected_group: None,
        runtime_runs: Vec::new(),
        runtime_tasks: Vec::new(),
        runtime_groups: Vec::new(),
        runtime_approvals: Vec::new(),
        runtime_calls: Vec::new(),
        runtime_reviews: Vec::new(),
        runtime_audit: Vec::new(),
        runtime_error: None,
        refresh_in_flight: false,
        attached_run: None,
        chat_draft: String::new(),
        conversation: None,
        conversation_draft: String::new(),
        conversation_attachments: Vec::new(),
        comment_draft: String::new(),
        selected_review: None,
        review_anchor: None,
        delegate_title: String::new(),
        delegate_instructions: String::new(),
        delegate_agents: String::new(),
        delegate_flow: GroupFlow::Sequential,
        delegate_schedule: ScheduleMode::Immediate,
        delegate_schedule_text: String::new(),
        delegate_plan_review: false,
        delegate_diff_review: false,
        policy_open: false,
        policy_default_allow: false,
        policy_max_calls: String::new(),
        policy_max_tasks: "64".into(),
        policy_depth: "4".into(),
        policy_rules: "[]".into(),
    };
    app.replace_workflow(Workflow::default(), None);
    (app, Task::none())
}

fn stage_timeout_mut(kind: &mut NodeKind) -> Option<&mut u64> {
    match kind {
        NodeKind::CodeStage(stage) => Some(&mut stage.timeout_secs),
        NodeKind::HttpRequest(request) => Some(&mut request.timeout_secs),
        NodeKind::GithubPr(pull_request) => Some(&mut pull_request.timeout_secs),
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
        _ => None,
    }
}

pub fn update(app: &mut Forseti, message: Message) -> Task<Message> {
    match message {
        Message::CanvasSelectNode(id) => {
            app.selected_node = Some(id);
            app.selected_edge = None;
            app.initialize_drafts(id);
            app.bump_canvas();
            Task::none()
        }
        Message::CanvasSelectEdge(edge) => {
            app.selected_edge = Some(edge);
            app.selected_node = None;
            app.bump_canvas();
            Task::none()
        }
        Message::CanvasClearSelection => {
            app.selected_node = None;
            app.selected_edge = None;
            app.selected_section = None;
            app.bump_canvas();
            Task::none()
        }
        Message::CanvasMoveNode(id, position) => {
            if app.run_active() {
                return Task::none();
            }
            if let Some(node) = app.workflow.nodes.get_mut(&id) {
                node.position = position;
                app.mark_dirty();
            }
            Task::none()
        }
        Message::CanvasSetViewport(viewport) => {
            if app.run_active() || app.workflow.viewport == viewport {
                return Task::none();
            }
            app.workflow.viewport = viewport;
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
            match app.workflow.connect(from, from_port, to, to_port) {
                Ok(()) => app.mark_dirty(),
                Err(error) => app.push_error(error.to_string()),
            }
            Task::none()
        }
        Message::CanvasDeleteSelected => {
            app.delete_selected();
            Task::none()
        }
        Message::CanvasEscape => {
            app.selected_edge = None;
            app.bump_canvas();
            Task::none()
        }
        Message::AddSection => {
            if app.run_active() {
                return Task::none();
            }
            let rect = app.new_section_rect();
            let id = app.workflow.add_section("Section", rect);
            app.selected_section = Some(id);
            app.selected_node = None;
            app.selected_edge = None;
            app.mark_dirty();
            Task::none()
        }
        Message::CanvasSelectSection(id) => {
            app.selected_section = Some(id);
            app.selected_node = None;
            app.selected_edge = None;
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
            let used = match app.workflow.nodes.get(&id) {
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
            let mut min_x = app
                .workflow
                .nodes
                .values()
                .map(|node| node.position.x)
                .fold(f32::INFINITY, f32::min);
            let mut min_y = app
                .workflow
                .nodes
                .values()
                .map(|node| node.position.y)
                .fold(f32::INFINITY, f32::min);
            let mut max_x = app
                .workflow
                .nodes
                .values()
                .map(|node| node.position.x + ui::canvas::NODE_WIDTH)
                .fold(f32::NEG_INFINITY, f32::max);
            let mut max_y = app
                .workflow
                .nodes
                .values()
                .map(|node| node.position.y + ui::canvas::NODE_HEIGHT)
                .fold(f32::NEG_INFINITY, f32::max);
            for section in app.workflow.sections.values() {
                min_x = min_x.min(section.rect.x);
                min_y = min_y.min(section.rect.y);
                max_x = max_x.max(section.rect.x + section.rect.width);
                max_y = max_y.max(section.rect.y + section.rect.height);
            }
            if !app.workflow.nodes.is_empty() || !app.workflow.sections.is_empty() {
                let width = (max_x - min_x).max(1.0);
                let height = (max_y - min_y).max(1.0);
                let zoom = (800.0 / width).min(450.0 / height).clamp(0.25, 2.5);
                app.workflow.viewport = Viewport {
                    x: 450.0 - (min_x + width / 2.0) * zoom,
                    y: 250.0 - (min_y + height / 2.0) * zoom,
                    zoom,
                };
                app.mark_dirty();
            }
            Task::none()
        }
        Message::CanvasZoomIn | Message::CanvasZoomOut => {
            let factor = if matches!(message, Message::CanvasZoomIn) {
                1.2
            } else {
                1.0 / 1.2
            };
            let viewport = &mut app.workflow.viewport;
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
            Task::none()
        }
        Message::DeleteSelected => {
            app.delete_selected();
            Task::none()
        }
        Message::DuplicateSelected => {
            app.duplicate_selected();
            Task::none()
        }
        Message::DisconnectEdge(edge) => {
            if !app.run_active() && app.workflow.disconnect(&edge) {
                app.mark_dirty();
            }
            Task::none()
        }
        Message::NewWorkflow => {
            if app.run_active() {
                return Task::none();
            }
            if app.dirty {
                app.pending_action = Some(PendingAction::New);
                app.confirm_discard = true;
                Task::none()
            } else {
                app.replace_workflow(Workflow::default(), None);
                Task::none()
            }
        }
        Message::OpenWorkflow => app.request_open(),
        Message::SaveWorkflow => {
            if app.run_active() {
                return Task::none();
            }
            app.request_save(None)
        }
        Message::SaveWorkflowAs => {
            if app.run_active() {
                return Task::none();
            }
            app.save_intent = None;
            Task::perform(
                async move {
                    Message::SaveDialogFinished(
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
        Message::OpenDialogFinished(path) => match path {
            Some(path) => Task::perform(
                async move {
                    let result = tokio::task::spawn_blocking({
                        let path = path.clone();
                        move || files::load_workflow(&path)
                    })
                    .await
                    .map_err(|error| format!("open task failed: {error}"))
                    .and_then(|result| result.map_err(|error| error.to_string()));
                    Message::WorkflowLoaded(path, result)
                },
                |message| message,
            ),
            None => Task::none(),
        },
        Message::SaveDialogFinished(path) => match path {
            Some(path) => {
                app.save_workflow_to(files::with_workflow_extension(path), app.save_intent)
            }
            None => {
                if let Some(intent) = app.save_intent.take() {
                    app.pending_action = Some(intent);
                    app.confirm_discard = true;
                }
                Task::none()
            }
        },
        Message::WorkflowLoaded(path, result) => {
            match result {
                Ok(workflow) => app.replace_workflow(workflow, Some(path)),
                Err(error) => app.push_error(format!("could not open {}: {error}", path.display())),
            }
            Task::none()
        }
        Message::WorkflowSaved(path, result) => {
            match result {
                Ok(()) => {
                    app.current_path = Some(path);
                    app.dirty = false;
                    if let Some(intent) = app.save_intent.take() {
                        return app.perform_pending(intent);
                    }
                }
                Err(error) => {
                    app.push_error(format!("could not save {}: {error}", path.display()));
                    if let Some(intent) = app.save_intent.take() {
                        app.pending_action = Some(intent);
                        app.confirm_discard = true;
                    }
                }
            }
            Task::none()
        }
        Message::ConfirmDiscard => {
            if let Some(action) = app.pending_action.take() {
                app.confirm_discard = false;
                return app.perform_pending(action);
            }
            Task::none()
        }
        Message::ConfirmDiscardSave => {
            let intent = app.pending_action.take();
            app.confirm_discard = false;
            app.request_save(intent)
        }
        Message::CancelDiscard => {
            app.confirm_discard = false;
            app.pending_action = None;
            app.save_intent = None;
            Task::none()
        }
        Message::ConversationDraft(value) => {
            app.conversation_draft = value;
            Task::none()
        }
        Message::ConversationAttach(kind) => app.request_attachment(kind),
        Message::ConversationAttachFinished(kind, Some(path)) => {
            app.conversation_attachments
                .retain(|(existing, _)| *existing != kind);
            app.conversation_attachments.push((kind, path));
            Task::none()
        }
        Message::ConversationAttachFinished(_, None) => Task::none(),
        Message::ConversationRemoveAttachment(kind) => {
            app.conversation_attachments
                .retain(|(existing, _)| *existing != kind);
            Task::none()
        }
        Message::SendConversationMessage => app.send_conversation_message(),
        Message::NewConversation => {
            app.conversation = None;
            app.conversation_draft.clear();
            app.conversation_attachments.clear();
            Task::none()
        }
        Message::SetNodeTitle(id, title) => {
            if !app.run_active() {
                if let Some(node) = app.workflow.nodes.get_mut(&id) {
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
            if let Some(content) = app.chat_contents.get_mut(&id) {
                content.perform(action);
                let text = content.text();
                if let Some(NodeKind::Chat { text: node_text }) =
                    app.workflow.nodes.get_mut(&id).map(|node| &mut node.kind)
                {
                    *node_text = text;
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::SetNodePathString(id, field, value) => {
            if !app.run_active() {
                if let Some(node) = app.workflow.nodes.get_mut(&id) {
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
                        _ => {}
                    }
                }
            }
            Task::none()
        }
        Message::BrowseNodePath(id, kind) => pick_node_path(id, kind),
        Message::BrowseFinished(id, kind, path) => {
            if let Some(path) = path {
                if !app.run_active() {
                    if let Some(node) = app.workflow.nodes.get_mut(&id) {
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
                        app.mark_dirty();
                    }
                }
            }
            Task::none()
        }
        Message::SetAgentField(id, field, value) => {
            if !app.run_active() {
                if let Some(NodeKind::Agent(agent)) =
                    app.workflow.nodes.get_mut(&id).map(|node| &mut node.kind)
                {
                    match field {
                        AgentField::BaseUrl => agent.base_url = value,
                        AgentField::ApiKeyEnv => agent.api_key_env = value,
                        AgentField::EfficientModel => agent.efficient_model = value,
                        AgentField::CapableModel => agent.capable_model = value,
                        AgentField::SystemPrompt => agent.system_prompt = value,
                    }
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::SetToolField(id, field, value) => {
            if app.run_active() {
                return Task::none();
            }
            let Some(kind) = app.workflow.nodes.get_mut(&id).map(|node| &mut node.kind) else {
                return Task::none();
            };
            match (kind, field) {
                (kind, ToolField::Name) => {
                    let name = match kind {
                        NodeKind::Tool(tool) => Some(&mut tool.name),
                        NodeKind::WorkflowTool(definition) => Some(&mut definition.name),
                        _ => None,
                    };
                    let Some(name) = name else {
                        return Task::none();
                    };
                    app.inspector_drafts
                        .insert((id, "name".into()), value.clone());
                    if regex::Regex::new(r"^[A-Za-z0-9_-]{1,64}$")
                        .expect("tool name regex")
                        .is_match(&value)
                    {
                        *name = value;
                        app.clear_draft_error(id, "name");
                        app.mark_dirty();
                    } else {
                        app.set_draft_error(
                            id,
                            "name",
                            "tool name must match ^[A-Za-z0-9_-]{1,64}$",
                        );
                    }
                }
                (kind, ToolField::Description) => {
                    let description = match kind {
                        NodeKind::Tool(tool) => Some(&mut tool.description),
                        NodeKind::WorkflowTool(definition) => Some(&mut definition.description),
                        _ => None,
                    };
                    let Some(description) = description else {
                        return Task::none();
                    };
                    *description = value;
                    app.mark_dirty();
                }
                (NodeKind::Tool(tool), ToolField::Program) => {
                    tool.program = value;
                    app.mark_dirty();
                }
                (NodeKind::Tool(tool), ToolField::Schema) => {
                    app.inspector_drafts
                        .insert((id, "schema".into()), value.clone());
                    match serde_json::from_str::<serde_json::Value>(&value) {
                        Ok(schema)
                            if schema.is_object() && jsonschema::validator_for(&schema).is_ok() =>
                        {
                            tool.parameters = schema;
                            app.clear_draft_error(id, "schema");
                            app.mark_dirty();
                        }
                        Ok(_) => app.set_draft_error(
                            id,
                            "schema",
                            "schema must be a valid JSON Schema object",
                        ),
                        Err(error) => {
                            app.set_draft_error(id, "schema", format!("invalid JSON: {error}"))
                        }
                    }
                }
                (NodeKind::Tool(tool), ToolField::Timeout) => {
                    app.inspector_drafts
                        .insert((id, "timeout".into()), value.clone());
                    match value.trim().parse::<u64>() {
                        Ok(seconds) if (1..=300).contains(&seconds) => {
                            tool.timeout_secs = seconds;
                            app.clear_draft_error(id, "timeout");
                            app.mark_dirty();
                        }
                        _ => app.set_draft_error(
                            id,
                            "timeout",
                            "timeout must be between 1 and 300 seconds",
                        ),
                    }
                }
                _ => {}
            }
            Task::none()
        }
        Message::SetToolArg(id, index, value) => {
            if !app.run_active() {
                if let Some(NodeKind::Tool(tool)) =
                    app.workflow.nodes.get_mut(&id).map(|node| &mut node.kind)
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
                if let Some(NodeKind::Tool(tool)) =
                    app.workflow.nodes.get_mut(&id).map(|node| &mut node.kind)
                {
                    tool.args.push(String::new());
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::RemoveToolArg(id, index) => {
            if !app.run_active() {
                if let Some(NodeKind::Tool(tool)) =
                    app.workflow.nodes.get_mut(&id).map(|node| &mut node.kind)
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
                app.inspector_drafts.insert((id, key.into()), value.clone());
                match value.trim().parse::<u64>() {
                    Ok(parsed) if parsed > 0 => {
                        if let Some(NodeKind::Scope {
                            max_file_bytes,
                            max_total_bytes,
                            ..
                        }) = app.workflow.nodes.get_mut(&id).map(|node| &mut node.kind)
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
                if let Some(NodeKind::Conditional { predicate }) =
                    app.workflow.nodes.get_mut(&id).map(|node| &mut node.kind)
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
                if let Some(NodeKind::Conditional { predicate }) =
                    app.workflow.nodes.get_mut(&id).map(|node| &mut node.kind)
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
                if let Some(NodeKind::HumanGate { instructions, .. }) =
                    app.workflow.nodes.get_mut(&id).map(|node| &mut node.kind)
                {
                    *instructions = value;
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::AddGateParameter(id) => {
            if !app.run_active() {
                if let Some(NodeKind::HumanGate { parameters, .. }) =
                    app.workflow.nodes.get_mut(&id).map(|node| &mut node.kind)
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
                if let Some(NodeKind::HumanGate { parameters, .. }) =
                    app.workflow.nodes.get_mut(&id).map(|node| &mut node.kind)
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
                if let Some(NodeKind::HumanGate { parameters, .. }) =
                    app.workflow.nodes.get_mut(&id).map(|node| &mut node.kind)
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
                if let Some(NodeKind::HumanGate { parameters, .. }) =
                    app.workflow.nodes.get_mut(&id).map(|node| &mut node.kind)
                {
                    if let Some(parameter) = parameters.get_mut(index) {
                        parameter.required = required;
                        app.mark_dirty();
                    }
                }
            }
            Task::none()
        }
        Message::SetHumanAnswer(id, name, value) => {
            app.human_answers.entry(id).or_default().insert(name, value);
            Task::none()
        }
        Message::SetStageField(id, field, value) => {
            if app.run_active() {
                return Task::none();
            }
            let Some(kind) = app.workflow.nodes.get_mut(&id).map(|node| &mut node.kind) else {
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
            if field == StageField::Timeout {
                let Some(slot) = stage_timeout_mut(kind) else {
                    return Task::none();
                };
                app.inspector_drafts
                    .insert((id, "timeout".into()), value.clone());
                match value.trim().parse::<u64>() {
                    Ok(seconds) if (1..=300).contains(&seconds) => {
                        *slot = seconds;
                        app.clear_draft_error(id, "timeout");
                        app.mark_dirty();
                    }
                    _ => app.set_draft_error(
                        id,
                        "timeout",
                        "timeout must be between 1 and 300 seconds",
                    ),
                }
                return Task::none();
            }
            if field == StageField::MaxBytes {
                let Some(slot) = stage_max_bytes_mut(kind) else {
                    return Task::none();
                };
                app.inspector_drafts
                    .insert((id, "max_bytes".into()), value.clone());
                match value.trim().parse::<u64>() {
                    Ok(limit) if limit > 0 => {
                        *slot = limit;
                        app.clear_draft_error(id, "max_bytes");
                        app.mark_dirty();
                    }
                    _ => {
                        app.set_draft_error(id, "max_bytes", "byte limit must be greater than zero")
                    }
                }
                return Task::none();
            }
            match (kind, field) {
                (NodeKind::CodeStage(stage), StageField::Program) => stage.program = value,
                (NodeKind::FileRead { path, .. }, StageField::Path)
                | (NodeKind::FileCheck { path, .. }, StageField::Path)
                | (NodeKind::FileWrite { path }, StageField::Path) => {
                    *path = PathBuf::from(value);
                    app.mark_dirty();
                    return Task::none();
                }
                (NodeKind::HttpRequest(request), StageField::Url) => request.url = value,
                (NodeKind::HttpRequest(request), StageField::Body) => request.body = value,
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
                (NodeKind::GithubPr(pull_request), StageField::Repo) => pull_request.repo = value,
                (NodeKind::GithubPr(pull_request), StageField::Reference) => {
                    pull_request.reference = value
                }
                (NodeKind::GithubPr(pull_request), StageField::Title) => pull_request.title = value,
                (NodeKind::GithubPr(pull_request), StageField::Base) => pull_request.base = value,
                (NodeKind::GithubPr(pull_request), StageField::Head) => pull_request.head = value,
                (NodeKind::JiraIssue(issue), StageField::Project) => issue.project = value,
                (NodeKind::JiraIssue(issue), StageField::IssueKey) => issue.issue_key = value,
                (NodeKind::JiraIssue(issue), StageField::IssueType) => issue.issue_type = value,
                (NodeKind::JiraIssue(issue), StageField::Summary) => issue.summary = value,
                (NodeKind::JiraIssue(issue), StageField::Description) => issue.description = value,
                (NodeKind::JiraIssue(issue), StageField::Email) => issue.email = value,
                (NodeKind::JiraIssue(issue), StageField::TokenEnv) => issue.token_env = value,
                (NodeKind::JiraIssue(issue), StageField::BaseUrl) => issue.base_url = value,
                _ => return Task::none(),
            }
            app.mark_dirty();
            Task::none()
        }
        Message::SetHttpMethod(id, method) => {
            if !app.run_active() {
                if let Some(NodeKind::HttpRequest(request)) =
                    app.workflow.nodes.get_mut(&id).map(|node| &mut node.kind)
                {
                    request.method = method;
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::SetFilePredicateKind(id, kind) => {
            if !app.run_active() {
                if let Some(NodeKind::FileCheck { predicate, .. }) =
                    app.workflow.nodes.get_mut(&id).map(|node| &mut node.kind)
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
                if let Some(NodeKind::CodeStage(stage)) =
                    app.workflow.nodes.get_mut(&id).map(|node| &mut node.kind)
                {
                    stage.args.push(String::new());
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::RemoveCodeArg(id, index) => {
            if !app.run_active() {
                if let Some(NodeKind::CodeStage(stage)) =
                    app.workflow.nodes.get_mut(&id).map(|node| &mut node.kind)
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
                if let Some(NodeKind::CodeStage(stage)) =
                    app.workflow.nodes.get_mut(&id).map(|node| &mut node.kind)
                {
                    if let Some(arg) = stage.args.get_mut(index) {
                        *arg = value;
                        app.mark_dirty();
                    }
                }
            }
            Task::none()
        }
        Message::AddAgentSkill(id) => {
            if !app.run_active() {
                if let Some(NodeKind::Agent(agent)) =
                    app.workflow.nodes.get_mut(&id).map(|node| &mut node.kind)
                {
                    agent.skills.push(PathBuf::new());
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::RemoveAgentSkill(id, index) => {
            if !app.run_active() {
                if let Some(NodeKind::Agent(agent)) =
                    app.workflow.nodes.get_mut(&id).map(|node| &mut node.kind)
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
                if let Some(NodeKind::Agent(agent)) =
                    app.workflow.nodes.get_mut(&id).map(|node| &mut node.kind)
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
                if let Some(NodeKind::HttpRequest(request)) =
                    app.workflow.nodes.get_mut(&id).map(|node| &mut node.kind)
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
                if let Some(NodeKind::HttpRequest(request)) =
                    app.workflow.nodes.get_mut(&id).map(|node| &mut node.kind)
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
                if let Some(NodeKind::HttpRequest(request)) =
                    app.workflow.nodes.get_mut(&id).map(|node| &mut node.kind)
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
                if let Some(NodeKind::GithubPr(pull_request)) =
                    app.workflow.nodes.get_mut(&id).map(|node| &mut node.kind)
                {
                    pull_request.action = action;
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::SetGithubPrDraft(id, draft) => {
            if !app.run_active() {
                if let Some(NodeKind::GithubPr(pull_request)) =
                    app.workflow.nodes.get_mut(&id).map(|node| &mut node.kind)
                {
                    pull_request.draft = draft;
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::SetJiraAction(id, action) => {
            if !app.run_active() {
                if let Some(NodeKind::JiraIssue(issue)) =
                    app.workflow.nodes.get_mut(&id).map(|node| &mut node.kind)
                {
                    issue.action = action;
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::SetCodeLanguage(id, value) => {
            if !app.run_active() {
                if let Some(NodeKind::CodeOutput { language }) =
                    app.workflow.nodes.get_mut(&id).map(|node| &mut node.kind)
                {
                    *language = value;
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::SetLogicOperation(id, operation) => {
            if !app.run_active() {
                if let Some(NodeKind::Logic { operation: current }) =
                    app.workflow.nodes.get_mut(&id).map(|node| &mut node.kind)
                {
                    *current = operation;
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::OpenLibrary => {
            app.library_open = true;
            Task::none()
        }
        Message::CloseLibrary => {
            app.library_open = false;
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
                }
            }
            Task::none()
        }
        Message::LibraryPin(id) => {
            if app.library_read_only {
                return Task::none();
            }
            let file = app.library.pin(&id).map_err(|error| error.to_string());
            app.library_mutation(file)
        }
        Message::LibraryUnpin(id) => {
            if app.library_read_only {
                return Task::none();
            }
            let file = app.library.unpin(&id).map_err(|error| error.to_string());
            app.library_mutation(file)
        }
        Message::LibraryDuplicate(id) => {
            if app.library_read_only {
                return Task::none();
            }
            let file = app
                .library
                .duplicate(&id)
                .map(|(file, _)| file)
                .map_err(|error| error.to_string());
            app.library_mutation(file)
        }
        Message::LibraryDeleteRequest(id) => {
            if !app.library_read_only && id.as_str().starts_with("user:") {
                app.confirm_delete_template = Some(id);
            }
            Task::none()
        }
        Message::LibraryDeleteConfirm => {
            if let Some(id) = app.confirm_delete_template.take() {
                let file = app.library.delete(&id).map_err(|error| error.to_string());
                return app.library_mutation(file);
            }
            Task::none()
        }
        Message::LibraryDeleteCancel => {
            app.confirm_delete_template = None;
            Task::none()
        }
        Message::LibrarySaveFinished(file, result) => {
            match result {
                Ok(()) => {
                    app.commit_library(file);
                    app.library_error = None;
                    if app.template_save_pending {
                        app.template_save_pending = false;
                        app.save_template_form = None;
                    }
                }
                Err(error) => {
                    app.template_save_pending = false;
                    app.push_error(format!("could not save library: {error}"));
                }
            }
            Task::none()
        }
        Message::OpenSaveTemplate => {
            if app.run_active() || app.library_read_only {
                return Task::none();
            }
            if let Some(node) = app.selected_node_value() {
                app.save_template_form = Some(SaveTemplateForm {
                    name: node.title.clone(),
                    description: String::new(),
                });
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
            let Some(node) = app.selected_node_value().cloned() else {
                return Task::none();
            };
            match app.library.create(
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
            Task::none()
        }
        Message::StartRun => app.start_run(),
        Message::CancelRun => {
            if app.selected_run != app.attached_run {
                app.push_error("select the attached run before cancelling it");
                return Task::none();
            }
            if let (Some(store), Some(services), Some(run_id)) =
                (app.store.clone(), app.services.clone(), app.selected_run)
            {
                if app.attached_run == Some(run_id)
                    && app
                        .runtime_runs
                        .iter()
                        .find(|run| run.id == run_id)
                        .is_some_and(|run| run.external_runner.is_some())
                {
                    return Task::perform(
                        async move {
                            let runtime = crate::external::ExternalRuntime::new(store, services);
                            let _ = runtime.cancel(run_id).await;
                            Message::RuntimeTick
                        },
                        |message| message,
                    );
                }
            }
            if let Some(handle) = app.run_handle.take() {
                handle.abort();
            }
            app.run_generation = app.run_generation.wrapping_add(1);
            app.run_status = AppRunStatus::Cancelled;
            app.pending_human = None;
            if let Some(runner) = app.runner.as_mut() {
                runner.cancel();
            }
            app.bump_canvas();
            app.sync_outputs();
            Task::none()
        }
        Message::NodeFinished(generation, id, result) => {
            if generation != app.run_generation || !app.run_active() {
                return Task::none();
            }
            app.run_handle = None;
            if let Some(runner) = app.runner.as_mut() {
                runner.complete(id, result);
            }
            app.bump_canvas();
            app.sync_outputs();
            app.advance_run()
        }
        Message::HumanDecision(approved) => {
            let Some(pending) = app
                .visible_pending_human()
                .map(|(_, pending)| pending.clone())
            else {
                return Task::none();
            };
            let answers = app
                .human_answers
                .get(&pending.node_id)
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
            if let (Some((run_id, node_id)), Some(store)) = (
                app.durable_pending_human()
                    .map(|(run_id, pending)| (run_id, pending.node_id)),
                app.store.clone(),
            ) {
                let dispatcher: Arc<dyn crate::dispatch::ToolDispatcher> =
                    Arc::new(Broker::new(store.clone()));
                return Task::perform(
                    async move {
                        let services = RunServices { run_id, dispatcher };
                        let runtime = crate::external::ExternalRuntime::new(store, services);
                        let _ = runtime
                            .resolve_human(run_id, node_id, approved, answers)
                            .await;
                        Message::RuntimeTick
                    },
                    |message| message,
                );
            }
            let Some(local_pending) = app.pending_human.take() else {
                return Task::none();
            };
            let resolved = app.runner.as_mut().is_some_and(|runner| {
                runner.resolve_human(local_pending.node_id, approved, answers)
            });
            if resolved {
                app.human_answers.remove(&local_pending.node_id);
                app.run_status = AppRunStatus::Running;
                app.bump_canvas();
                app.sync_outputs();
                app.advance_run()
            } else {
                Task::none()
            }
        }
        Message::OpenActivity => {
            app.activity_open = true;
            app.refresh_runtime()
        }
        Message::CloseActivity => {
            app.activity_open = false;
            Task::none()
        }
        Message::RuntimeTick => {
            if app.refresh_in_flight {
                return Task::none();
            }
            let selected = app.attached_run;
            if let Some(run) =
                selected.and_then(|id| app.runtime_runs.iter().find(|run| run.id == id).cloned())
            {
                if run.lifecycle == crate::store::RunLifecycle::Active
                    && run.external_runner.is_some()
                {
                    return app.pump_runtime(run.id);
                }
            }
            app.refresh_runtime()
        }
        Message::PumpFinished => {
            app.refresh_in_flight = false;
            app.reload_conversation();
            app.refresh_runtime()
        }
        Message::RuntimeRefreshed(result) => {
            app.refresh_in_flight = false;
            match result {
                Ok(snapshot) => {
                    app.runtime_error = None;
                    app.runtime_runs = snapshot.runs;
                    app.runtime_tasks = snapshot.tasks;
                    app.runtime_groups = snapshot.groups;
                    app.runtime_approvals = snapshot.approvals;
                    app.runtime_calls = snapshot.calls;
                    app.runtime_reviews = snapshot.reviews;
                    app.runtime_audit = snapshot.audit;
                    if app.selected_run.is_none() {
                        app.selected_run = app.runtime_runs.first().map(|run| run.id);
                    }
                    if let Some(run) = app
                        .selected_run
                        .and_then(|id| app.runtime_runs.iter().find(|run| run.id == id))
                        .cloned()
                    {
                        let attached = app.attached_run == Some(run.id);
                        let durable = attached && run.external_runner.is_some();
                        if durable {
                            if let Some(runner) = run.external_runner.clone() {
                                app.runner = Some(runner);
                            }
                            app.run_status = if run.lifecycle
                                == crate::store::RunLifecycle::Completed
                            {
                                AppRunStatus::Completed
                            } else if run.lifecycle == crate::store::RunLifecycle::Failed {
                                AppRunStatus::Failed
                            } else if run.lifecycle == crate::store::RunLifecycle::Cancelled {
                                AppRunStatus::Cancelled
                            } else if app.runtime_tasks.iter().any(|task| task.stage.is_visible()) {
                                AppRunStatus::WaitingForAgent
                            } else {
                                AppRunStatus::WaitingForTasks
                            };
                        } else if app.runner.is_none() {
                            app.run_status = match run.lifecycle {
                                crate::store::RunLifecycle::Completed => AppRunStatus::Completed,
                                crate::store::RunLifecycle::Failed => AppRunStatus::Failed,
                                crate::store::RunLifecycle::Cancelled => AppRunStatus::Cancelled,
                                crate::store::RunLifecycle::Active => AppRunStatus::Idle,
                            };
                        }
                    }
                    if app
                        .selected_task
                        .is_none_or(|id| !app.runtime_tasks.iter().any(|task| task.id == id))
                    {
                        app.selected_task = app
                            .runtime_tasks
                            .iter()
                            .find(|task| task.stage.is_visible())
                            .map(|task| task.id)
                            .or_else(|| app.runtime_tasks.first().map(|task| task.id));
                    }
                    app.selected_review = app
                        .selected_review
                        .filter(|id| app.runtime_reviews.iter().any(|review| review.id == *id));
                    Task::none()
                }
                Err(error) => {
                    app.runtime_error = Some(error);
                    Task::none()
                }
            }
        }
        Message::SelectRun(run_id) => {
            app.selected_run = Some(run_id);
            app.selected_task = None;
            app.selected_review = None;
            app.refresh_runtime()
        }
        Message::SelectTask(task_id) => {
            app.selected_task = Some(task_id);
            let task_group = app
                .runtime_tasks
                .iter()
                .find(|task| task.id == task_id)
                .map(|task| task.group_id);
            app.selected_group = task_group;
            app.selected_review = app
                .runtime_reviews
                .iter()
                .find(|review| review.task_id == task_id)
                .map(|review| review.id);
            app.refresh_runtime()
        }
        Message::SelectGroup(group_id) => {
            app.selected_group = Some(group_id);
            Task::none()
        }
        Message::AttachRun(run_id) => {
            if app.run_active() && app.attached_run != Some(run_id) {
                app.push_error("cancel the active run before attaching another");
                return Task::none();
            }
            if app.dirty && app.attached_run != Some(run_id) {
                app.push_error("save or discard edits before attaching a durable run");
                return Task::none();
            }
            app.attach_run(run_id)
        }
        Message::StartDeferredGroup(group_id) => {
            if !app.selected_is_attached() {
                app.push_error("select the attached run before starting a group");
                return Task::none();
            }
            let (Some(store), Some(run_id)) = (app.store.clone(), app.selected_run) else {
                return Task::none();
            };
            let parent = app
                .runtime_groups
                .iter()
                .find(|group| group.id == group_id)
                .and_then(|group| group.parent_task_id);
            let services = app.services.clone();
            Task::perform(
                async move {
                    if let Some(services) = services {
                        let runtime = crate::external::ExternalRuntime::new(store, services);
                        let _ = runtime.start_group(run_id, parent, group_id).await;
                    }
                    Message::RuntimeTick
                },
                |message| message,
            )
        }
        Message::CancelRuntimeRun(run_id) => {
            let (Some(store), Some(services)) = (app.store.clone(), app.services.clone()) else {
                return Task::none();
            };
            Task::perform(
                async move {
                    let runtime = crate::external::ExternalRuntime::new(store, services);
                    let _ = runtime.cancel(run_id).await;
                    Message::PumpFinished
                },
                |message| message,
            )
        }
        Message::ChatDraft(value) => {
            app.chat_draft = value;
            Task::none()
        }
        Message::SendChat => app.send_chat(),
        Message::ChatSent(result) => {
            match result {
                Ok(()) => {
                    app.chat_draft.clear();
                }
                Err(error) => app.push_error(error),
            }
            app.refresh_runtime()
        }
        Message::CommentDraft(value) => {
            app.comment_draft = value;
            Task::none()
        }
        Message::SelectReview(review_id) => {
            app.selected_review = Some(review_id);
            app.review_anchor = None;
            Task::none()
        }
        Message::SetReviewAnchor(anchor) => {
            app.review_anchor = Some(anchor);
            Task::none()
        }
        Message::AddReviewComment => {
            let (Some(store), Some(review_id)) = (app.store.clone(), app.selected_review) else {
                return Task::none();
            };
            let Some(anchor) = app.review_anchor.clone() else {
                app.push_error("select a plan line or diff line before commenting");
                return Task::none();
            };
            let body = std::mem::take(&mut app.comment_draft);
            Task::perform(
                async move {
                    tokio::task::spawn_blocking(move || {
                        crate::review::add_comment(&store, review_id, anchor, &body)
                    })
                    .await
                    .map_err(|error| format!("comment task failed: {error}"))
                    .and_then(|result| result.map(|_| ()).map_err(|error| error.to_string()))
                },
                |result| Message::ReviewFinished(result),
            )
        }
        Message::ReviewDecision(review_id, approved) => app.review_decision(review_id, approved),
        Message::ReviewFinished(result) => {
            match result {
                Ok(()) => {
                    app.comment_draft.clear();
                    app.review_anchor = None;
                }
                Err(error) => app.push_error(error),
            }
            app.refresh_runtime()
        }
        Message::ApproveCall(id) => app.decide_approval(id, true),
        Message::RejectCall(id) => app.decide_approval(id, false),
        Message::DecisionFinished(result) => {
            if let Err(error) = result {
                app.push_error(error);
            }
            app.refresh_runtime()
        }
        Message::DelegateTitle(value) => {
            app.delegate_title = value;
            Task::none()
        }
        Message::DelegateInstructions(value) => {
            app.delegate_instructions = value;
            Task::none()
        }
        Message::DelegateAgents(value) => {
            app.delegate_agents = value;
            Task::none()
        }
        Message::DelegateFlow(flow) => {
            app.delegate_flow = flow;
            Task::none()
        }
        Message::DelegateSchedule(mode) => {
            app.delegate_schedule = mode;
            Task::none()
        }
        Message::DelegateScheduleText(value) => {
            app.delegate_schedule_text = value;
            Task::none()
        }
        Message::DelegatePlanReview(value) => {
            app.delegate_plan_review = value;
            Task::none()
        }
        Message::DelegateDiffReview(value) => {
            app.delegate_diff_review = value;
            Task::none()
        }
        Message::SubmitDelegation => app.submit_delegation(),
        Message::DelegationFinished(result) => {
            match result {
                Ok(()) => {
                    app.delegate_title.clear();
                    app.delegate_instructions.clear();
                    app.delegate_agents.clear();
                }
                Err(error) => app.push_error(error),
            }
            app.refresh_runtime()
        }
        Message::OpenPolicy => {
            app.policy_open = true;
            app.policy_default_allow =
                app.workflow.policy.default_effect == crate::model::DefaultEffect::Allow;
            app.policy_max_calls = app
                .workflow
                .policy
                .max_calls_per_run
                .map(|value| value.to_string())
                .unwrap_or_default();
            app.policy_max_tasks = app.workflow.policy.max_tasks_per_run.to_string();
            app.policy_depth = app.workflow.policy.max_delegation_depth.to_string();
            app.policy_rules =
                serde_json::to_string_pretty(&app.workflow.policy.rules).unwrap_or_default();
            Task::none()
        }
        Message::ClosePolicy => {
            app.policy_open = false;
            Task::none()
        }
        Message::PolicyDefaultAllow(value) => {
            app.policy_default_allow = value;
            Task::none()
        }
        Message::PolicyMaxCalls(value) => {
            app.policy_max_calls = value;
            Task::none()
        }
        Message::PolicyMaxTasks(value) => {
            app.policy_max_tasks = value;
            Task::none()
        }
        Message::PolicyDepth(value) => {
            app.policy_depth = value;
            Task::none()
        }
        Message::PolicyRules(value) => {
            app.policy_rules = value;
            Task::none()
        }
        Message::ConfirmPolicy => {
            let max_calls = if app.policy_max_calls.trim().is_empty() {
                None
            } else {
                app.policy_max_calls.trim().parse::<u32>().ok()
            };
            let Some(max_tasks) = app.policy_max_tasks.trim().parse::<u32>().ok() else {
                app.push_error("task limit must be a positive integer");
                return Task::none();
            };
            let Some(depth) = app.policy_depth.trim().parse::<u32>().ok() else {
                app.push_error("delegation depth must be a positive integer");
                return Task::none();
            };
            let rules =
                match serde_json::from_str::<Vec<crate::model::PolicyRule>>(&app.policy_rules) {
                    Ok(rules) => rules,
                    Err(error) => {
                        app.push_error(format!("invalid policy rules: {error}"));
                        return Task::none();
                    }
                };
            let previous = app.workflow.policy.clone();
            app.workflow.policy = crate::model::WorkflowPolicy {
                default_effect: if app.policy_default_allow {
                    crate::model::DefaultEffect::Allow
                } else {
                    crate::model::DefaultEffect::Deny
                },
                max_calls_per_run: max_calls,
                max_tasks_per_run: max_tasks,
                max_delegation_depth: depth,
                rules,
            };
            if let Err(error) = app.workflow.validate() {
                app.workflow.policy = previous;
                app.push_error(error.to_string());
                return Task::none();
            }
            app.policy_open = false;
            app.mark_dirty();
            Task::none()
        }
        Message::SetAgentMode(id, mode) => {
            if !app.run_active() {
                if let Some(NodeKind::Agent(agent)) =
                    app.workflow.nodes.get_mut(&id).map(|node| &mut node.kind)
                {
                    agent.mode = mode;
                    if mode == AgentMode::Embedded {
                        agent.start = StartPolicy::Immediate;
                        agent.reviews = ReviewRequirements::default();
                    }
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::SetAgentId(id, value) => {
            if !app.run_active() {
                if let Some(NodeKind::Agent(agent)) =
                    app.workflow.nodes.get_mut(&id).map(|node| &mut node.kind)
                {
                    agent.agent_id = value;
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::SetAgentStart(id, start) => {
            if !app.run_active() {
                if let Some(NodeKind::Agent(agent)) =
                    app.workflow.nodes.get_mut(&id).map(|node| &mut node.kind)
                {
                    agent.start = start;
                    if let StartPolicy::ScheduledAt(ms) = start {
                        app.schedule_drafts.insert(id, format_schedule(ms));
                    }
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::SetAgentSchedule(id, value) => {
            app.schedule_drafts.insert(id, value.clone());
            match parse_schedule(&value) {
                Ok(start) => {
                    if let Some(NodeKind::Agent(agent)) =
                        app.workflow.nodes.get_mut(&id).map(|node| &mut node.kind)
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
        Message::SetAgentPlanReview(id, mode) => {
            if !app.run_active() {
                if let Some(NodeKind::Agent(agent)) =
                    app.workflow.nodes.get_mut(&id).map(|node| &mut node.kind)
                {
                    agent.reviews.plan = mode;
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::SetAgentDiffReview(id, mode) => {
            if !app.run_active() {
                if let Some(NodeKind::Agent(agent)) =
                    app.workflow.nodes.get_mut(&id).map(|node| &mut node.kind)
                {
                    agent.reviews.diff = mode;
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::AddGroupMember(id) => {
            if !app.run_active() {
                if let Some(NodeKind::AgentGroup(group)) =
                    app.workflow.nodes.get_mut(&id).map(|node| &mut node.kind)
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
                if let Some(NodeKind::AgentGroup(group)) =
                    app.workflow.nodes.get_mut(&id).map(|node| &mut node.kind)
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
                if let Some(NodeKind::AgentGroup(group)) =
                    app.workflow.nodes.get_mut(&id).map(|node| &mut node.kind)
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
                if let Some(NodeKind::AgentGroup(group)) =
                    app.workflow.nodes.get_mut(&id).map(|node| &mut node.kind)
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
                if let Some(NodeKind::AgentGroup(group)) =
                    app.workflow.nodes.get_mut(&id).map(|node| &mut node.kind)
                {
                    group.flow = flow;
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::SetGroupStart(id, start) => {
            if !app.run_active() {
                if let Some(NodeKind::AgentGroup(group)) =
                    app.workflow.nodes.get_mut(&id).map(|node| &mut node.kind)
                {
                    group.start = start;
                    if let StartPolicy::ScheduledAt(ms) = start {
                        app.schedule_drafts.insert(id, format_schedule(ms));
                    }
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::SetGroupSchedule(id, value) => {
            app.schedule_drafts.insert(id, value.clone());
            match parse_schedule(&value) {
                Ok(start) => {
                    if let Some(NodeKind::AgentGroup(group)) =
                        app.workflow.nodes.get_mut(&id).map(|node| &mut node.kind)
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
        Message::SetGroupPlanReview(id, mode) => {
            if !app.run_active() {
                if let Some(NodeKind::AgentGroup(group)) =
                    app.workflow.nodes.get_mut(&id).map(|node| &mut node.kind)
                {
                    group.reviews.plan = mode;
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::SetGroupDiffReview(id, mode) => {
            if !app.run_active() {
                if let Some(NodeKind::AgentGroup(group)) =
                    app.workflow.nodes.get_mut(&id).map(|node| &mut node.kind)
                {
                    group.reviews.diff = mode;
                    app.mark_dirty();
                }
            }
            Task::none()
        }
        Message::SelectOutput(id) => {
            app.output_selected = Some(id);
            Task::none()
        }
        Message::CopyOutput(id) => {
            let text = app
                .node_run(id)
                .map(|run| {
                    run.received
                        .iter()
                        .filter(|received| received.value.is_textual())
                        .map(|received| received.value.text_preview())
                        .collect::<Vec<_>>()
                        .join("\n")
                })
                .unwrap_or_default();
            iced::clipboard::write(text)
        }
        Message::SaveOutput(id) => save_output(app, id),
        Message::OutputSaved(result) => {
            if let Err(error) = result {
                app.push_error(error);
            }
            Task::none()
        }
        Message::DismissError => {
            app.errors.clear();
            Task::none()
        }
    }
}

fn pick_node_path(id: NodeId, kind: BrowseKind) -> Task<Message> {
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
            Message::BrowseFinished(id, kind, handle.map(|handle| handle.path().to_path_buf()))
        },
        |message| message,
    )
}

fn save_output(app: &Forseti, id: NodeId) -> Task<Message> {
    let Some(run) = app.node_run(id) else {
        return Task::none();
    };
    let Some(received) = run.received.first() else {
        return Task::none();
    };
    let value = received.value.clone();
    let bytes = value.bytes().to_vec();
    let default_name = value.default_file_name();
    Task::perform(
        async move {
            let handle = rfd::AsyncFileDialog::new()
                .set_file_name(default_name)
                .save_file()
                .await;
            let Some(path) = handle.map(|handle| handle.path().to_path_buf()) else {
                return Message::OutputSaved(Ok(None));
            };
            match std::fs::write(&path, bytes) {
                Ok(()) => Message::OutputSaved(Ok(Some(path))),
                Err(error) => {
                    Message::OutputSaved(Err(format!("could not save {}: {error}", path.display())))
                }
            }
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
            | NodeKind::End(_)
    )
}

pub fn view(app: &Forseti) -> iced::Element<'_, Message> {
    ui::view(app)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app_for_test(workflow: Workflow) -> Forseti {
        let (mut app, _) = boot();
        app.replace_workflow(workflow, Some(PathBuf::from("/tmp/original.forseti.json")));
        app.library_path = PathBuf::from("/tmp/forseti-test-library.json");
        app.store = None;
        app
    }

    #[test]
    fn failed_open_does_not_replace_current_workflow() {
        let workflow = Workflow::default();
        let mut app = app_for_test(workflow.clone());
        let original = app.workflow.clone();
        let _ = update(
            &mut app,
            Message::WorkflowLoaded(PathBuf::from("/tmp/bad.json"), Err("invalid".into())),
        );
        assert_eq!(app.workflow, original);
        assert_eq!(
            app.current_path,
            Some(PathBuf::from("/tmp/original.forseti.json"))
        );
        assert!(app.errors[0].contains("invalid"));
    }

    #[test]
    fn failed_save_retains_dirty_state_and_path() {
        let workflow = Workflow::default();
        let mut app = app_for_test(workflow);
        app.dirty = true;
        let path = PathBuf::from("/tmp/does-not-exist/forseti.json");
        let _ = update(
            &mut app,
            Message::WorkflowSaved(path, Err("permission denied".into())),
        );
        assert!(app.dirty);
        assert_eq!(
            app.current_path,
            Some(PathBuf::from("/tmp/original.forseti.json"))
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
        ];
        for kind in kinds {
            app.add_node_from_kind(kind.clone(), kind.default_title());
            let _ = ui::view(&app);
        }
        app.pending_human = Some(PendingHuman {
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
        app.run_status = AppRunStatus::Waiting;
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
        app.selected_section = Some(section);
        app.selected_node = None;
        let _ = ui::view(&app);
        app.selected_section = None;
        app.selected_node = Some(start);
        let _ = ui::view(&app);
        app.selected_node = Some(end);
        let _ = ui::view(&app);

        let run_id = RunId(uuid::Uuid::nil());
        app.conversation = Some(ConversationRecord {
            format_version: crate::conversation::CONVERSATION_FORMAT_VERSION,
            id: crate::conversation::ConversationId(1),
            workflow_path: Some(PathBuf::from("/tmp/original.forseti.json")),
            title: "original".into(),
            created_at_ms: 0,
            revision: 2,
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
        app.conversation_draft = "next question".into();
        app.conversation_attachments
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
        app.pending_human = Some(PendingHuman {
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
        app.run_status = AppRunStatus::Waiting;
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
        app.selected_node = Some(group);
        app.activity_open = true;
        let _ = ui::view(&app);
        app.activity_open = false;
        app.policy_open = true;
        let _ = ui::view(&app);
    }

    #[test]
    fn unchanged_viewport_does_not_mark_workflow_dirty() {
        let (mut app, _) = boot();
        let viewport = app.workflow.viewport;
        assert!(!app.dirty);
        let _ = update(&mut app, Message::CanvasSetViewport(viewport));
        assert!(!app.dirty);
        let changed = Viewport {
            x: viewport.x + 10.0,
            ..viewport
        };
        let _ = update(&mut app, Message::CanvasSetViewport(changed));
        assert!(app.dirty);
    }

    #[test]
    fn cancelling_attached_embedded_run_uses_abort_path() {
        let (mut app, _) = boot();
        let workflow = Workflow::default();
        let run_id = RunId(uuid::Uuid::new_v4());
        app.runner =
            Some(Runner::new(workflow, std::env::current_dir().expect("cwd")).expect("runner"));
        app.attached_run = Some(run_id);
        app.selected_run = Some(run_id);
        app.run_status = AppRunStatus::Running;
        let _ = update(&mut app, Message::CancelRun);
        assert_eq!(app.run_status, AppRunStatus::Cancelled);
        assert!(app.runner.is_some());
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
        app.runner = Some(runner);
        app.run_status = AppRunStatus::Running;
        app.selected_run = Some(record.id);
        let snapshot = RuntimeSnapshot {
            runs: vec![record],
            ..RuntimeSnapshot::default()
        };
        let _ = update(&mut app, Message::RuntimeRefreshed(Ok(snapshot)));
        assert_eq!(app.run_status, AppRunStatus::Running);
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
        let _ = app.start_run();
        assert!(app.activity_open);
        assert_eq!(app.run_status, AppRunStatus::WaitingForAgent);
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
        assert!(app.conversation.is_none());
        assert!(app.errors[0].contains("Start requires the prompt input"));
        assert!(
            app.store
                .as_ref()
                .expect("store")
                .list_runs()
                .expect("runs")
                .is_empty()
        );

        app.conversation_draft = "hello".into();
        let _ = update(&mut app, Message::SendConversationMessage);
        assert!(app.conversation_draft.is_empty());
        let conversation = app.conversation.clone().expect("conversation");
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
        assert_eq!(app.selected_run, Some(runs[0].id));
        assert!(app.run_active());
    }

    #[test]
    fn failed_library_save_keeps_prior_catalog() {
        let (mut app, _) = boot();
        let before = app.library.file().clone();
        let file = LibraryFile::default();
        let _ = update(
            &mut app,
            Message::LibrarySaveFinished(file, Err("disk full".into())),
        );
        assert_eq!(app.library.file(), &before);
        assert!(
            app.errors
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
        app.selected_run = Some(child_id);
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

        let NodeKind::CodeStage(stage) = &app.workflow.nodes[&code].kind else {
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
            app.field_errors
                .get(&(code, "timeout".to_owned()))
                .map(String::as_str),
            Some("timeout must be between 1 and 300 seconds")
        );

        let NodeKind::FileRead { path, max_bytes } = &app.workflow.nodes[&read].kind else {
            panic!("expected the file read stage");
        };
        assert_eq!(path, &PathBuf::from("notes/in.txt"));
        assert_eq!(*max_bytes, 4_096);

        let NodeKind::FileCheck {
            path, predicate, ..
        } = &app.workflow.nodes[&check].kind
        else {
            panic!("expected the file check stage");
        };
        assert_eq!(path, &PathBuf::from("notes/done.txt"));
        assert_eq!(
            predicate,
            &crate::model::FilePredicate::Matches("^done".into())
        );

        let NodeKind::HttpRequest(http) = &app.workflow.nodes[&request].kind else {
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

        let NodeKind::GithubPr(pull) = &app.workflow.nodes[&pull_request].kind else {
            panic!("expected the github stage");
        };
        assert_eq!(pull.action, GithubPrAction::Comment);
        assert_eq!(pull.repo, "owner/repo");
        assert_eq!(pull.reference, "17");
        assert!(pull.draft);

        let NodeKind::JiraIssue(jira) = &app.workflow.nodes[&issue].kind else {
            panic!("expected the jira stage");
        };
        assert_eq!(jira.action, JiraAction::Get);
        assert_eq!(jira.base_url, "https://jira.example.test");
        assert_eq!(jira.issue_key, "PROJ-1");
        assert_eq!(jira.token_env, "JIRA_TOKEN");

        let NodeKind::Agent(definition) = &app.workflow.nodes[&agent].kind else {
            panic!("expected the agent node");
        };
        assert_eq!(definition.skills, [PathBuf::from("skills/alpha.md")]);

        let NodeKind::HumanGate { parameters, .. } = &app.workflow.nodes[&gate].kind else {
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

        for id in [code, read, check, request, pull_request, issue, agent, gate] {
            let _ = update(&mut app, Message::CanvasSelectNode(id));
            let _ = ui::view(&app);
        }

        let _ = update(
            &mut app,
            Message::SetHumanAnswer(gate, "risk".into(), "high".into()),
        );
        assert_eq!(app.human_answers[&gate]["risk"], "high");
    }
}
