use serde::{Deserialize, Serialize};

use crate::{
    model::{
        AgentTool, GroupFlow, GroupId, NodeId, ReviewRequirements, RunId, StartPolicy, TaskId,
    },
    review::{ReviewId, ReviewRecord},
    run::ReceivedValue,
    store::StoreError,
};

pub const TASK_FORMAT_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStage {
    Deferred,
    Active,
    WaitingPlanReview,
    WaitingDiffReview,
    Succeeded,
    Failed,
    Cancelled,
}

impl TaskStage {
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Succeeded | Self::Failed | Self::Cancelled)
    }

    pub fn is_visible(self) -> bool {
        matches!(
            self,
            Self::Active | Self::WaitingPlanReview | Self::WaitingDiffReview
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GroupStatus {
    Deferred,
    Active,
    Completed,
    Failed,
    Cancelled,
}

impl GroupStatus {
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Cancelled)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageAuthor {
    User,
    Agent,
    Reviewer,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskMessage {
    pub author: MessageAuthor,
    pub body: String,
    pub timestamp_ms: u64,
    pub review_id: Option<ReviewId>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TaskRecord {
    pub format_version: u32,
    pub id: TaskId,
    pub group_id: GroupId,
    pub run_id: RunId,
    pub node_id: Option<NodeId>,
    pub parent_task_id: Option<TaskId>,
    pub depth: u32,
    pub agent_id: String,
    pub title: String,
    pub instructions: String,
    pub inputs: Vec<ReceivedValue>,
    pub tools: Vec<AgentTool>,
    pub reviews: ReviewRequirements,
    pub stage: TaskStage,
    pub messages: Vec<TaskMessage>,
    pub current_plan: Option<ReviewId>,
    pub current_diff: Option<ReviewId>,
    pub pending_final_text: Option<String>,
    pub result: Option<String>,
    pub error: Option<String>,
    pub revision: u64,
}

impl TaskRecord {
    pub fn new(
        group_id: GroupId,
        run_id: RunId,
        node_id: Option<NodeId>,
        parent_task_id: Option<TaskId>,
        depth: u32,
        agent_id: String,
        title: String,
        instructions: String,
        inputs: Vec<ReceivedValue>,
        tools: Vec<AgentTool>,
        reviews: ReviewRequirements,
    ) -> Self {
        Self {
            format_version: TASK_FORMAT_VERSION,
            id: TaskId(uuid::Uuid::new_v4()),
            group_id,
            run_id,
            node_id,
            parent_task_id,
            depth,
            agent_id,
            title,
            instructions,
            inputs,
            tools,
            reviews,
            stage: TaskStage::Deferred,
            messages: Vec::new(),
            current_plan: None,
            current_diff: None,
            pending_final_text: None,
            result: None,
            error: None,
            revision: 1,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupRecord {
    pub format_version: u32,
    pub id: GroupId,
    pub run_id: RunId,
    pub node_id: Option<NodeId>,
    pub parent_task_id: Option<TaskId>,
    pub title: String,
    pub member_task_ids: Vec<TaskId>,
    pub flow: GroupFlow,
    pub start: StartPolicy,
    pub status: GroupStatus,
    pub revision: u64,
}

impl GroupRecord {
    pub fn new(
        run_id: RunId,
        node_id: Option<NodeId>,
        parent_task_id: Option<TaskId>,
        title: String,
        flow: GroupFlow,
        start: StartPolicy,
    ) -> Self {
        Self {
            format_version: TASK_FORMAT_VERSION,
            id: GroupId(uuid::Uuid::new_v4()),
            run_id,
            node_id,
            parent_task_id,
            title,
            member_task_ids: Vec::new(),
            flow,
            start,
            status: GroupStatus::Deferred,
            revision: 1,
        }
    }
}

pub fn send_user_message(
    store: &crate::store::Store,
    run_id: RunId,
    task_id: TaskId,
    body: &str,
) -> Result<TaskRecord, StoreError> {
    let body = body.trim();
    if body.is_empty() {
        return Err(StoreError::Invalid("message must not be empty".into()));
    }
    if body.len() > 65_536 {
        return Err(StoreError::Invalid(
            "message exceeds 65536-byte limit".into(),
        ));
    }
    let task = store.load_task(task_id)?;
    if task.run_id != run_id {
        return Err(StoreError::Invalid("task does not belong to run".into()));
    }
    if task.stage.is_terminal() {
        return Err(StoreError::Invalid("task is terminal".into()));
    }
    store.update_task(task_id, task.revision, |task| {
        task.messages.push(TaskMessage {
            author: MessageAuthor::User,
            body: body.to_owned(),
            timestamp_ms: now_ms(),
            review_id: None,
        });
        Ok(())
    })?;
    store.record_event(
        run_id,
        Some(task_id),
        Some(task.agent_id.clone()),
        None,
        "user_message",
        format!("{} chars", body.len()),
    )?;
    store.load_task(task_id)
}

pub fn review_for_task(
    store: &crate::store::Store,
    task: &TaskRecord,
    kind: crate::review::ReviewKind,
) -> Result<Option<ReviewRecord>, StoreError> {
    let id = match kind {
        crate::review::ReviewKind::Plan => task.current_plan,
        crate::review::ReviewKind::Diff => task.current_diff,
    };
    id.map(|id| store.load_review(id)).transpose()
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}
