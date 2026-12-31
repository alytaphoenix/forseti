use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use serde::{Deserialize, Serialize};

use crate::{
    model::{ReviewMode, ReviewRequirements, ReviewerKind, TaskId},
    store::{RunRecord, Store, StoreError},
    task::{MessageAuthor, TaskMessage, TaskRecord, TaskStage, now_ms},
};

pub const MAX_REVIEW_BYTES: usize = 4 * 1024 * 1024;
pub const REVIEW_FORMAT_VERSION: u32 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ReviewId(pub uuid::Uuid);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewKind {
    Plan,
    Diff,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewStatus {
    Pending,
    Approved,
    ChangesRequested,
    Superseded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffSide {
    Old,
    New,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum ReviewAnchor {
    PlanLine {
        line: u32,
    },
    DiffFile {
        path: PathBuf,
    },
    DiffLine {
        path: PathBuf,
        side: DiffSide,
        line: u32,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewComment {
    pub id: uuid::Uuid,
    pub anchor: ReviewAnchor,
    pub body: String,
    pub created_at_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThreadStatus {
    Open,
    Answered,
    Resolved,
    Stale,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadMessage {
    pub author: MessageAuthor,
    pub body: String,
    pub timestamp_ms: u64,
}

/// A region-anchored conversation with a connected agent, living in gate
/// state on the review record — never inside the artifact itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewThread {
    pub id: uuid::Uuid,
    pub anchor: ReviewAnchor,
    /// Anchored line text at creation; used to re-anchor across versions.
    pub anchor_text: String,
    /// The agent this thread conversations with; empty means the task's agent.
    pub agent_id: String,
    pub status: ThreadStatus,
    pub messages: Vec<ThreadMessage>,
    pub created_at_ms: u64,
}

impl ReviewThread {
    pub fn effective_agent<'a>(&'a self, task_agent: &'a str) -> &'a str {
        if self.agent_id.is_empty() {
            task_agent
        } else {
            &self.agent_id
        }
    }

    pub fn is_unresolved(&self) -> bool {
        self.status != ThreadStatus::Resolved
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffLineKind {
    Context,
    Added,
    Removed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffLine {
    pub kind: DiffLineKind,
    pub old_line: Option<u32>,
    pub new_line: Option<u32>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffHunk {
    pub old_start: u32,
    pub new_start: u32,
    pub header: String,
    pub lines: Vec<DiffLine>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffFile {
    pub path: PathBuf,
    pub old_path: Option<PathBuf>,
    pub binary: bool,
    pub hunks: Vec<DiffHunk>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffSnapshot {
    pub raw: String,
    pub files: Vec<DiffFile>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewContent {
    Plan { text: String },
    Diff(DiffSnapshot),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentReview {
    pub agent_id: String,
    pub approved: bool,
    pub note: String,
    pub resolved_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewRecord {
    pub format_version: u32,
    pub revision: u64,
    pub id: ReviewId,
    pub task_id: TaskId,
    pub kind: ReviewKind,
    pub version: u64,
    pub content: ReviewContent,
    pub status: ReviewStatus,
    pub overall_note: String,
    #[serde(default)]
    pub reviewer: ReviewerKind,
    #[serde(default)]
    pub reviewer_agent_id: Option<String>,
    #[serde(default)]
    pub agent_review: Option<AgentReview>,
    /// Legacy v1 flat comments, retained so old records still decode; folded
    /// into `threads` by `migrate_legacy_comments` on load.
    #[serde(default)]
    pub comments: Vec<ReviewComment>,
    #[serde(default)]
    pub threads: Vec<ReviewThread>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewResolution {
    Waiting,
    Active,
    Complete(String),
}

impl ReviewRecord {
    pub fn artifact_text(&self) -> &str {
        match &self.content {
            ReviewContent::Plan { text } => text,
            ReviewContent::Diff(snapshot) => &snapshot.raw,
        }
    }

    /// Fold legacy v1 flat comments into threads. Idempotent; called on load.
    pub fn migrate_legacy_comments(&mut self) {
        let legacy = std::mem::take(&mut self.comments);
        if !legacy.is_empty() {
            let status = if self.status == ReviewStatus::Pending {
                ThreadStatus::Open
            } else {
                ThreadStatus::Resolved
            };
            for comment in legacy {
                let anchor_text = anchor_text(&self.content, &comment.anchor);
                self.threads.push(ReviewThread {
                    id: comment.id,
                    anchor: comment.anchor,
                    anchor_text,
                    agent_id: String::new(),
                    status,
                    messages: vec![ThreadMessage {
                        author: MessageAuthor::User,
                        body: comment.body,
                        timestamp_ms: comment.created_at_ms,
                    }],
                    created_at_ms: comment.created_at_ms,
                });
            }
        }
        self.format_version = REVIEW_FORMAT_VERSION;
    }

    pub fn unresolved_threads(&self) -> Vec<&ReviewThread> {
        self.threads
            .iter()
            .filter(|thread| thread.is_unresolved())
            .collect()
    }

    pub fn waiting_for_human(&self) -> bool {
        self.status == ReviewStatus::Pending
            && (self.reviewer == ReviewerKind::Human
                || (self.reviewer == ReviewerKind::AgentThenHuman
                    && self.agent_review.as_ref().is_some_and(|review| review.approved)))
    }
}

/// The text a anchor points at, captured when a thread is opened so the
/// thread can be re-anchored when a new review version supersedes this one.
pub fn anchor_text(content: &ReviewContent, anchor: &ReviewAnchor) -> String {
    match (content, anchor) {
        (ReviewContent::Plan { text }, ReviewAnchor::PlanLine { line }) => text
            .lines()
            .nth(line.saturating_sub(1) as usize)
            .unwrap_or_default()
            .to_owned(),
        (ReviewContent::Diff(_), ReviewAnchor::DiffFile { path }) => path.display().to_string(),
        (ReviewContent::Diff(snapshot), ReviewAnchor::DiffLine { path, side, line }) => snapshot
            .files
            .iter()
            .find(|file| &file.path == path)
            .and_then(|file| {
                file.hunks
                    .iter()
                    .flat_map(|hunk| hunk.lines.iter())
                    .find(|candidate| match side {
                        DiffSide::Old => candidate.old_line == Some(*line),
                        DiffSide::New => candidate.new_line == Some(*line),
                    })
            })
            .map(|candidate| candidate.text.clone())
            .unwrap_or_default(),
        _ => String::new(),
    }
}

/// Best-effort re-anchoring of a thread onto new artifact content, matching
/// by the captured anchor text and preferring the nearest line number.
/// Returns `None` when the anchored content no longer exists.
fn reanchor(content: &ReviewContent, thread: &ReviewThread) -> Option<ReviewAnchor> {
    match (content, &thread.anchor) {
        (ReviewContent::Plan { text }, ReviewAnchor::PlanLine { line }) => {
            let old = line.saturating_sub(1) as usize;
            text.lines()
                .enumerate()
                .filter(|(_, candidate)| *candidate == thread.anchor_text)
                .min_by_key(|(index, _)| index.abs_diff(old))
                .map(|(index, _)| ReviewAnchor::PlanLine {
                    line: index as u32 + 1,
                })
        }
        (ReviewContent::Diff(snapshot), ReviewAnchor::DiffFile { path }) => snapshot
            .files
            .iter()
            .any(|file| &file.path == path)
            .then(|| thread.anchor.clone()),
        (ReviewContent::Diff(snapshot), ReviewAnchor::DiffLine { path, side, line }) => {
            let file = snapshot.files.iter().find(|file| &file.path == path)?;
            file.hunks
                .iter()
                .flat_map(|hunk| hunk.lines.iter())
                .filter(|candidate| {
                    candidate.text == thread.anchor_text
                        && match side {
                            DiffSide::Old => candidate.old_line.is_some(),
                            DiffSide::New => candidate.new_line.is_some(),
                        }
                })
                .min_by_key(|candidate| {
                    let number = match side {
                        DiffSide::Old => candidate.old_line,
                        DiffSide::New => candidate.new_line,
                    };
                    number
                        .map(|number| number.abs_diff(*line))
                        .unwrap_or(u32::MAX)
                })
                .and_then(|candidate| match side {
                    DiffSide::Old => candidate.old_line,
                    DiffSide::New => candidate.new_line,
                })
                .map(|number| ReviewAnchor::DiffLine {
                    path: path.clone(),
                    side: *side,
                    line: number,
                })
        }
        _ => None,
    }
}

/// Carry threads from a superseded review version onto the new content,
/// re-anchoring by text; threads whose anchor disappeared arrive `Stale`.
fn carry_threads(previous: Option<&ReviewRecord>, content: &ReviewContent) -> Vec<ReviewThread> {
    let Some(previous) = previous else {
        return Vec::new();
    };
    previous
        .threads
        .iter()
        .map(|thread| {
            let mut carried = thread.clone();
            match reanchor(content, thread) {
                Some(anchor) => carried.anchor = anchor,
                None => carried.status = ThreadStatus::Stale,
            }
            carried
        })
        .collect()
}

pub fn submit_plan(store: &Store, task_id: TaskId, plan: &str) -> Result<ReviewRecord, StoreError> {
    if plan.trim().is_empty() {
        return Err(StoreError::Invalid("plan must not be empty".into()));
    }
    if plan.len() > 1024 * 1024 {
        return Err(StoreError::Invalid("plan exceeds 1 MiB".into()));
    }
    let task = store.load_task(task_id)?;
    ensure_open(&task)?;
    let version = next_version(store, task_id, ReviewKind::Plan)?;
    let previous = task
        .current_plan
        .map(|id| store.load_review(id))
        .transpose()?;
    supersede(store, task_id, ReviewKind::Plan)?;
    let required = task.reviews.plan == ReviewMode::Required;
    let content = ReviewContent::Plan {
        text: plan.to_owned(),
    };
    let threads = carry_threads(previous.as_ref(), &content);
    let mut review = ReviewRecord {
        format_version: REVIEW_FORMAT_VERSION,
        revision: 1,
        id: ReviewId(uuid::Uuid::new_v4()),
        task_id,
        kind: ReviewKind::Plan,
        version,
        content,
        status: if required {
            ReviewStatus::Pending
        } else {
            ReviewStatus::Approved
        },
        overall_note: String::new(),
        reviewer: task.reviews.reviewer,
        reviewer_agent_id: task.reviews.reviewer_agent_id.clone(),
        agent_review: None,
        comments: Vec::new(),
        threads,
    };
    store.insert_review(&review)?;
    let updated = store.update_task(task_id, task.revision, |task| {
        task.current_plan = Some(review.id);
        task.stage = if required {
            TaskStage::WaitingPlanReview
        } else {
            TaskStage::Active
        };
        task.messages.push(TaskMessage {
            author: MessageAuthor::Agent,
            body: format!("Submitted plan version {version}."),
            timestamp_ms: now_ms(),
            review_id: Some(review.id),
        });
        Ok(())
    })?;
    review.revision = updated.revision;
    store.record_event(
        task.run_id,
        Some(task_id),
        Some(task.agent_id),
        None,
        "review_submitted",
        format!("plan v{version}"),
    )?;
    Ok(review)
}

pub fn submit_diff(
    store: &Store,
    task: TaskId,
    record: &RunRecord,
) -> Result<ReviewRecord, StoreError> {
    let task_record = store.load_task(task)?;
    ensure_open(&task_record)?;
    let snapshot = capture_diff(&record.working_dir)?;
    let version = next_version(store, task, ReviewKind::Diff)?;
    let previous = task_record
        .current_diff
        .map(|id| store.load_review(id))
        .transpose()?;
    supersede(store, task, ReviewKind::Diff)?;
    let required = task_record.reviews.diff == ReviewMode::Required;
    let content = ReviewContent::Diff(snapshot);
    let threads = carry_threads(previous.as_ref(), &content);
    let review = ReviewRecord {
        format_version: REVIEW_FORMAT_VERSION,
        revision: 1,
        id: ReviewId(uuid::Uuid::new_v4()),
        task_id: task,
        kind: ReviewKind::Diff,
        version,
        content,
        status: if required {
            ReviewStatus::Pending
        } else {
            ReviewStatus::Approved
        },
        overall_note: String::new(),
        reviewer: task_record.reviews.reviewer,
        reviewer_agent_id: task_record.reviews.reviewer_agent_id.clone(),
        agent_review: None,
        comments: Vec::new(),
        threads,
    };
    store.insert_review(&review)?;
    store.update_task(task, task_record.revision, |task| {
        task.current_diff = Some(review.id);
        task.stage = if required {
            TaskStage::WaitingDiffReview
        } else {
            TaskStage::Active
        };
        task.messages.push(TaskMessage {
            author: MessageAuthor::Agent,
            body: format!("Submitted diff version {version}."),
            timestamp_ms: now_ms(),
            review_id: Some(review.id),
        });
        Ok(())
    })?;
    store.record_event(
        task_record.run_id,
        Some(task),
        Some(task_record.agent_id),
        None,
        "review_submitted",
        format!("diff v{version}"),
    )?;
    Ok(review)
}

/// Push a user message onto the task so the agent sees it on its next
/// `forseti_current_tasks` poll — the existing task-chat delivery pipe.
fn notify_task(
    store: &Store,
    task: &TaskRecord,
    review_id: ReviewId,
    body: &str,
) -> Result<(), StoreError> {
    store.update_task(task.id, task.revision, |task| {
        task.messages.push(TaskMessage {
            author: MessageAuthor::User,
            body: body.to_owned(),
            timestamp_ms: now_ms(),
            review_id: Some(review_id),
        });
        Ok(())
    })?;
    Ok(())
}

pub fn open_thread(
    store: &Store,
    review_id: ReviewId,
    anchor: ReviewAnchor,
    body: &str,
) -> Result<ReviewRecord, StoreError> {
    if body.trim().is_empty() {
        return Err(StoreError::Invalid("comment must not be empty".into()));
    }
    let review = store.load_review(review_id)?;
    if review.status != ReviewStatus::Pending {
        return Err(StoreError::Invalid("review is not pending".into()));
    }
    validate_anchor(&review, &anchor)?;
    let task = store.load_task(review.task_id)?;
    let text = anchor_text(&review.content, &anchor);
    let body = body.trim().to_owned();
    let updated = store.update_review(review_id, review.revision, |review| {
        review.threads.push(ReviewThread {
            id: uuid::Uuid::new_v4(),
            anchor,
            anchor_text: text,
            agent_id: task.agent_id.clone(),
            status: ThreadStatus::Open,
            messages: vec![ThreadMessage {
                author: MessageAuthor::User,
                body: body.clone(),
                timestamp_ms: now_ms(),
            }],
            created_at_ms: now_ms(),
        });
        Ok(())
    })?;
    notify_task(store, &task, review_id, &body)?;
    store.record_event(
        task.run_id,
        Some(task.id),
        Some(task.agent_id.clone()),
        None,
        "review_thread_opened",
        body.chars().take(120).collect(),
    )?;
    Ok(updated)
}

pub fn reply_thread(
    store: &Store,
    review_id: ReviewId,
    thread_id: uuid::Uuid,
    author: MessageAuthor,
    body: &str,
) -> Result<ReviewRecord, StoreError> {
    if body.trim().is_empty() {
        return Err(StoreError::Invalid("reply must not be empty".into()));
    }
    let review = store.load_review(review_id)?;
    if review.status != ReviewStatus::Pending {
        return Err(StoreError::Invalid("review is not pending".into()));
    }
    let Some(thread) = review.threads.iter().find(|thread| thread.id == thread_id) else {
        return Err(StoreError::Invalid("thread does not exist".into()));
    };
    if thread.status == ThreadStatus::Stale {
        return Err(StoreError::Invalid(
            "thread is stale; re-anchor or resolve it before replying".into(),
        ));
    }
    let body = body.trim().to_owned();
    let is_user = author == MessageAuthor::User;
    let status = match author {
        MessageAuthor::Agent => ThreadStatus::Answered,
        _ => ThreadStatus::Open,
    };
    let updated = store.update_review(review_id, review.revision, |review| {
        let thread = review
            .threads
            .iter_mut()
            .find(|thread| thread.id == thread_id)
            .expect("thread existence checked");
        thread.messages.push(ThreadMessage {
            author,
            body: body.clone(),
            timestamp_ms: now_ms(),
        });
        thread.status = status;
        Ok(())
    })?;
    if is_user {
        let task = store.load_task(updated.task_id)?;
        notify_task(store, &task, review_id, &body)?;
    }
    let task = store.load_task(updated.task_id)?;
    store.record_event(
        task.run_id,
        Some(task.id),
        Some(task.agent_id.clone()),
        None,
        "review_thread_reply",
        body.chars().take(120).collect(),
    )?;
    Ok(updated)
}

pub fn resolve_thread(
    store: &Store,
    review_id: ReviewId,
    thread_id: uuid::Uuid,
) -> Result<ReviewRecord, StoreError> {
    let review = store.load_review(review_id)?;
    if review.status != ReviewStatus::Pending {
        return Err(StoreError::Invalid("review is not pending".into()));
    }
    if !review.threads.iter().any(|thread| thread.id == thread_id) {
        return Err(StoreError::Invalid("thread does not exist".into()));
    }
    let updated = store.update_review(review_id, review.revision, |review| {
        let thread = review
            .threads
            .iter_mut()
            .find(|thread| thread.id == thread_id)
            .expect("thread existence checked");
        thread.status = ThreadStatus::Resolved;
        Ok(())
    })?;
    let task = store.load_task(updated.task_id)?;
    store.record_event(
        task.run_id,
        Some(task.id),
        Some(task.agent_id.clone()),
        None,
        "review_thread_resolved",
        thread_id.to_string(),
    )?;
    Ok(updated)
}

pub fn reassign_thread(
    store: &Store,
    review_id: ReviewId,
    thread_id: uuid::Uuid,
    agent_id: &str,
) -> Result<ReviewRecord, StoreError> {
    if agent_id.trim().is_empty() {
        return Err(StoreError::Invalid("agent id must not be empty".into()));
    }
    let review = store.load_review(review_id)?;
    if review.status != ReviewStatus::Pending {
        return Err(StoreError::Invalid("review is not pending".into()));
    }
    if !review.threads.iter().any(|thread| thread.id == thread_id) {
        return Err(StoreError::Invalid("thread does not exist".into()));
    }
    let agent_id = agent_id.trim().to_owned();
    let updated = store.update_review(review_id, review.revision, |review| {
        let thread = review
            .threads
            .iter_mut()
            .find(|thread| thread.id == thread_id)
            .expect("thread existence checked");
        thread.agent_id = agent_id.clone();
        Ok(())
    })?;
    let task = store.load_task(updated.task_id)?;
    store.record_event(
        task.run_id,
        Some(task.id),
        Some(task.agent_id.clone()),
        None,
        "review_thread_reassigned",
        format!("{thread_id} -> {agent_id}"),
    )?;
    Ok(updated)
}

/// Legacy entry point, now opening a thread; kept for call sites that have
/// not migrated to the thread API yet.
pub fn add_comment(
    store: &Store,
    review_id: ReviewId,
    anchor: ReviewAnchor,
    body: &str,
) -> Result<ReviewRecord, StoreError> {
    open_thread(store, review_id, anchor, body)
}

pub fn resolve(
    store: &Store,
    task_id: TaskId,
    review_id: ReviewId,
    approved: bool,
    note: &str,
) -> Result<ReviewResolution, StoreError> {
    let review = store.load_review(review_id)?;
    if !review.waiting_for_human() {
        return Err(StoreError::Invalid("review is waiting for agent review".into()));
    }
    resolve_final(store, task_id, review_id, approved, note)
}

fn resolve_final(
    store: &Store,
    task_id: TaskId,
    review_id: ReviewId,
    approved: bool,
    note: &str,
) -> Result<ReviewResolution, StoreError> {
    let review = store.load_review(review_id)?;
    let task = store.load_task(task_id)?;
    if review.task_id != task_id || review.status != ReviewStatus::Pending {
        return Err(StoreError::Conflict);
    }
    let current = match review.kind {
        ReviewKind::Plan => task.current_plan,
        ReviewKind::Diff => task.current_diff,
    };
    if current != Some(review_id) {
        return Err(StoreError::Invalid(
            "cannot decide a superseded review version".into(),
        ));
    }
    let unresolved = review.unresolved_threads();
    if approved && !unresolved.is_empty() {
        return Err(StoreError::Invalid(format!(
            "approve blocked: {} unresolved thread(s); resolve or re-anchor them first",
            unresolved.len()
        )));
    }
    if !approved && unresolved.is_empty() && note.trim().is_empty() {
        return Err(StoreError::Invalid(
            "request changes requires a comment or overall note".into(),
        ));
    }
    let mut feedback = note.trim().to_owned();
    for thread in &unresolved {
        if let Some(last) = thread.messages.last() {
            if !feedback.is_empty() {
                feedback.push('\n');
            }
            feedback.push_str(&format!("{:?}: {}", thread.anchor, last.body));
        }
    }
    let new_status = if approved {
        ReviewStatus::Approved
    } else {
        ReviewStatus::ChangesRequested
    };
    store.update_review(review_id, review.revision, |review| {
        review.status = new_status;
        review.overall_note = note.trim().to_owned();
        Ok(())
    })?;
    let completion = if approved {
        task.pending_final_text.clone()
    } else {
        None
    };
    let updated = store.update_task(task_id, task.revision, |task| {
        if approved {
            match review.kind {
                ReviewKind::Plan => task.stage = TaskStage::Active,
                ReviewKind::Diff => {
                    task.stage = if task.pending_final_text.is_some() {
                        TaskStage::Active
                    } else {
                        TaskStage::Active
                    };
                }
            }
        } else {
            task.stage = TaskStage::Active;
            task.pending_final_text = None;
            task.messages.push(TaskMessage {
                author: MessageAuthor::Reviewer,
                body: feedback.clone(),
                timestamp_ms: now_ms(),
                review_id: Some(review_id),
            });
        }
        Ok(())
    })?;
    let _ = updated;
    store.record_event(
        task.run_id,
        Some(task_id),
        Some(task.agent_id.clone()),
        None,
        if approved {
            "review_approved"
        } else {
            "review_changes_requested"
        },
        format!("{:?} v{}", review.kind, review.version),
    )?;
    Ok(if approved {
        if let (ReviewKind::Diff, Some(text)) = (review.kind, completion) {
            ReviewResolution::Complete(text)
        } else {
            ReviewResolution::Active
        }
    } else {
        ReviewResolution::Active
    })
}

pub fn resolve_agent(
    store: &Store,
    task_id: TaskId,
    review_id: ReviewId,
    agent_id: &str,
    approved: bool,
    note: &str,
) -> Result<ReviewResolution, StoreError> {
    let review = store.load_review(review_id)?;
    let task = store.load_task(task_id)?;
    if review.task_id != task_id || review.status != ReviewStatus::Pending {
        return Err(StoreError::Conflict);
    }
    let current = match review.kind {
        ReviewKind::Plan => task.current_plan,
        ReviewKind::Diff => task.current_diff,
    };
    if current != Some(review_id) {
        return Err(StoreError::Invalid(
            "cannot decide a superseded review version".into(),
        ));
    }
    if review.reviewer == ReviewerKind::Human
        || review.reviewer_agent_id.as_deref() != Some(agent_id)
        || review.agent_review.is_some()
    {
        return Err(StoreError::Conflict);
    }
    if approved && !review.unresolved_threads().is_empty() {
        return Err(StoreError::Invalid(format!(
            "approve blocked: {} unresolved thread(s); resolve or re-anchor them first",
            review.unresolved_threads().len()
        )));
    }
    if !approved && note.trim().is_empty() {
        return Err(StoreError::Invalid(
            "request changes requires a non-empty note".into(),
        ));
    }
    let verdict = AgentReview {
        agent_id: agent_id.to_owned(),
        approved,
        note: note.trim().to_owned(),
        resolved_at_ms: now_ms(),
    };
    if approved && review.reviewer == ReviewerKind::AgentThenHuman {
        store.update_review(review_id, review.revision, |review| {
            review.agent_review = Some(verdict);
            Ok(())
        })?;
        store.record_event(
            task.run_id,
            Some(task_id),
            Some(agent_id.to_owned()),
            None,
            "agent_review_approved",
            format!("{:?} v{}", review.kind, review.version),
        )?;
        return Ok(ReviewResolution::Waiting);
    }
    store.update_review(review_id, review.revision, |review| {
        review.agent_review = Some(verdict);
        Ok(())
    })?;
    resolve_final(store, task_id, review_id, approved, note)
}

fn ensure_open(task: &TaskRecord) -> Result<(), StoreError> {
    if task.stage.is_terminal() {
        return Err(StoreError::Invalid("task is terminal".into()));
    }
    Ok(())
}

fn next_version(store: &Store, task: TaskId, kind: ReviewKind) -> Result<u64, StoreError> {
    Ok(store
        .list_reviews(task)?
        .into_iter()
        .filter(|review| review.kind == kind)
        .map(|review| review.version)
        .max()
        .unwrap_or(0)
        + 1)
}

fn supersede(store: &Store, task: TaskId, kind: ReviewKind) -> Result<(), StoreError> {
    for review in store.list_reviews(task)? {
        if review.kind == kind && review.status == ReviewStatus::Pending {
            store.update_review(review.id, review.revision, |review| {
                review.status = ReviewStatus::Superseded;
                Ok(())
            })?;
        }
    }
    Ok(())
}

fn validate_anchor(review: &ReviewRecord, anchor: &ReviewAnchor) -> Result<(), StoreError> {
    match (&review.content, anchor) {
        (ReviewContent::Plan { text }, ReviewAnchor::PlanLine { line }) => {
            let count = text.lines().count().max(1) as u32;
            if *line == 0 || *line > count {
                return Err(StoreError::Invalid("plan line is out of bounds".into()));
            }
        }
        (ReviewContent::Diff(snapshot), ReviewAnchor::DiffFile { path }) => {
            if !snapshot.files.iter().any(|file| &file.path == path) {
                return Err(StoreError::Invalid("diff file does not exist".into()));
            }
        }
        (ReviewContent::Diff(snapshot), ReviewAnchor::DiffLine { path, side, line }) => {
            let file = snapshot
                .files
                .iter()
                .find(|file| &file.path == path)
                .ok_or_else(|| StoreError::Invalid("diff file does not exist".into()))?;
            let exists = file.hunks.iter().any(|hunk| {
                hunk.lines.iter().any(|candidate| match side {
                    DiffSide::Old => candidate.old_line == Some(*line),
                    DiffSide::New => candidate.new_line == Some(*line),
                })
            });
            if !exists {
                return Err(StoreError::Invalid("diff line is out of bounds".into()));
            }
        }
        _ => return Err(StoreError::Invalid("review anchor kind mismatch".into())),
    }
    Ok(())
}

pub fn requirements_for_diff(reviews: ReviewRequirements) -> bool {
    reviews.diff == ReviewMode::Required
}

pub fn capture_diff(cwd: &Path) -> Result<DiffSnapshot, StoreError> {
    let root = git(cwd, &["rev-parse", "--show-toplevel"])?;
    let root = PathBuf::from(String::from_utf8_lossy(&root).trim());
    if !root.is_dir() {
        return Err(StoreError::Invalid(format!(
            "not a git worktree: {}",
            root.display()
        )));
    }
    let tracked = git(
        &root,
        &[
            "-c",
            "core.quotePath=false",
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--binary",
            "HEAD",
            "--",
        ],
    )?;
    let mut raw = tracked;
    let untracked = git(&root, &["ls-files", "--others", "--exclude-standard", "-z"])?;
    let mut paths = untracked
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
        .map(|path| root.join(String::from_utf8_lossy(path).into_owned()))
        .collect::<Vec<_>>();
    paths.sort();
    for path in paths {
        let relative = path
            .strip_prefix(&root)
            .map(Path::to_path_buf)
            .unwrap_or_else(|_| path.clone());
        raw.extend_from_slice(&run_git_allow_one(&root, &relative)?);
    }
    if raw.len() > MAX_REVIEW_BYTES {
        return Err(StoreError::Invalid(
            "diff exceeds 4 MiB review limit".into(),
        ));
    }
    let raw =
        String::from_utf8(raw).map_err(|_| StoreError::Invalid("git diff is not UTF-8".into()))?;
    Ok(DiffSnapshot {
        files: parse_diff(&raw),
        raw,
    })
}

fn run_git_allow_one(root: &Path, path: &Path) -> Result<Vec<u8>, StoreError> {
    let (status, stdout, stderr) = git_output(
        root,
        &[
            "-c",
            "core.quotePath=false",
            "diff",
            "--no-index",
            "--no-ext-diff",
            "--no-textconv",
            "--binary",
            "--",
            "/dev/null",
            path.to_string_lossy().as_ref(),
        ],
    )?;
    if status.success() || status.code() == Some(1) {
        Ok(stdout)
    } else {
        Err(StoreError::Invalid(format!(
            "git diff failed: {}",
            String::from_utf8_lossy(&stderr)
        )))
    }
}

fn git(cwd: &Path, args: &[&str]) -> Result<Vec<u8>, StoreError> {
    let (status, stdout, stderr) = git_output(cwd, args)?;
    if status.success() {
        Ok(stdout)
    } else {
        Err(StoreError::Invalid(format!(
            "git {} failed with exit status {:?}: {}",
            args.join(" "),
            status.code(),
            String::from_utf8_lossy(&stderr).trim()
        )))
    }
}

fn git_output(
    cwd: &Path,
    args: &[&str],
) -> Result<(std::process::ExitStatus, Vec<u8>, Vec<u8>), StoreError> {
    use std::io::Read;
    let mut child = Command::new("git")
        .current_dir(cwd)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| StoreError::Invalid(format!("git is required: {error}")))?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| StoreError::Invalid("git stdout unavailable".into()))?;
    let mut stderr = child
        .stderr
        .take()
        .ok_or_else(|| StoreError::Invalid("git stderr unavailable".into()))?;
    let out_thread = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stdout.read_to_end(&mut bytes);
        bytes
    });
    let err_thread = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stderr.read_to_end(&mut bytes);
        bytes
    });
    let started = std::time::Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() < std::time::Duration::from_secs(30) => {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(StoreError::Invalid("git timed out after 30 seconds".into()));
            }
            Err(error) => {
                let _ = child.kill();
                return Err(StoreError::Invalid(format!("git wait failed: {error}")));
            }
        }
    };
    let stdout = out_thread
        .join()
        .map_err(|_| StoreError::Invalid("git stdout reader failed".into()))?;
    let stderr = err_thread
        .join()
        .map_err(|_| StoreError::Invalid("git stderr reader failed".into()))?;
    Ok((status, stdout, stderr))
}

fn parse_diff(raw: &str) -> Vec<DiffFile> {
    let mut files = Vec::new();
    let mut current: Option<DiffFile> = None;
    let mut hunk: Option<DiffHunk> = None;
    let mut old_line = 0_u32;
    let mut new_line = 0_u32;
    for line in raw.lines() {
        if line.starts_with("diff --git ") {
            if let Some(mut file) = current.take() {
                if let Some(active) = hunk.take() {
                    file.hunks.push(active);
                }
                files.push(file);
            }
            let path = line
                .split(" b/")
                .nth(1)
                .map(PathBuf::from)
                .unwrap_or_default();
            current = Some(DiffFile {
                path,
                old_path: None,
                binary: false,
                hunks: Vec::new(),
            });
            hunk = None;
        } else if let Some(file) = current.as_mut() {
            if let Some(path) = line.strip_prefix("+++ b/") {
                file.path = PathBuf::from(path);
            } else if let Some(path) = line.strip_prefix("--- a/") {
                file.old_path = Some(PathBuf::from(path));
            } else if line.starts_with("Binary files ") {
                file.binary = true;
            } else if line.starts_with("@@ ") {
                if let Some(previous) = hunk.take() {
                    file.hunks.push(previous);
                }
                let (old_start, new_start) = parse_hunk_header(line);
                old_line = old_start;
                new_line = new_start;
                hunk = Some(DiffHunk {
                    old_start,
                    new_start,
                    header: line.to_owned(),
                    lines: Vec::new(),
                });
            } else if let Some(active) = hunk.as_mut() {
                let (kind, text) = if let Some(text) = line.strip_prefix('+') {
                    (DiffLineKind::Added, text)
                } else if let Some(text) = line.strip_prefix('-') {
                    (DiffLineKind::Removed, text)
                } else {
                    (
                        DiffLineKind::Context,
                        line.strip_prefix(' ').unwrap_or(line),
                    )
                };
                let old = matches!(kind, DiffLineKind::Context | DiffLineKind::Removed)
                    .then_some(old_line);
                let new =
                    matches!(kind, DiffLineKind::Context | DiffLineKind::Added).then_some(new_line);
                if old.is_some() {
                    old_line = old_line.saturating_add(1);
                }
                if new.is_some() {
                    new_line = new_line.saturating_add(1);
                }
                active.lines.push(DiffLine {
                    kind,
                    old_line: old,
                    new_line: new,
                    text: text.to_owned(),
                });
            }
        }
    }
    if let Some(mut file) = current {
        if let Some(hunk) = hunk {
            file.hunks.push(hunk);
        }
        files.push(file);
    }
    files
}

fn parse_hunk_header(line: &str) -> (u32, u32) {
    let mut parts = line.split_whitespace();
    let old = parts.nth(1).unwrap_or("-0,0");
    let new = parts.next().unwrap_or("+0,0");
    (start_number(old, '-'), start_number(new, '+'))
}

fn start_number(value: &str, prefix: char) -> u32 {
    value
        .trim_start_matches(prefix)
        .split(',')
        .next()
        .and_then(|value| value.parse().ok())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn review_record_artifact_text_returns_full_plan_or_raw_diff() {
        let plan = "line 1\nline 2\n";
        let raw_diff = "diff --git a/a.rs b/a.rs\n@@ -1 +1 @@\n-old\n+new\n";
        let mut record = ReviewRecord {
            format_version: 1,
            revision: 1,
            id: ReviewId(uuid::Uuid::new_v4()),
            task_id: TaskId(uuid::Uuid::new_v4()),
            kind: ReviewKind::Plan,
            version: 1,
            content: ReviewContent::Plan {
                text: plan.to_owned(),
            },
            status: ReviewStatus::Pending,
            overall_note: String::new(),
            reviewer: ReviewerKind::Human,
            reviewer_agent_id: None,
            agent_review: None,
            comments: Vec::new(),
            threads: Vec::new(),
        };
        assert_eq!(record.artifact_text(), plan);

        record.kind = ReviewKind::Diff;
        record.content = ReviewContent::Diff(DiffSnapshot {
            raw: raw_diff.to_owned(),
            files: Vec::new(),
        });
        assert_eq!(record.artifact_text(), raw_diff);
    }

    fn store_with_task(plan_review: bool) -> (tempfile::TempDir, std::sync::Arc<Store>, TaskId) {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Store::open(dir.path().join("runtime.redb")).expect("store");
        let run = store
            .create_run(
                None,
                dir.path().to_path_buf(),
                crate::model::Workflow::default(),
                None,
            )
            .expect("create run");
        let task = TaskRecord::new(
            crate::model::GroupId(uuid::Uuid::new_v4()),
            run.id,
            None,
            None,
            0,
            "agent-1".to_owned(),
            "task".to_owned(),
            "instructions".to_owned(),
            Vec::new(),
            Vec::new(),
            ReviewRequirements {
                plan: if plan_review {
                    ReviewMode::Required
                } else {
                    ReviewMode::Off
                },
                diff: ReviewMode::Off,
                ..ReviewRequirements::default()
            },
        );
        let task_id = task.id;
        store.insert_task(&task).expect("insert task");
        (dir, store, task_id)
    }

    #[test]
    fn legacy_comments_migrate_into_threads_idempotently() {
        let mut record = ReviewRecord {
            format_version: 1,
            revision: 1,
            id: ReviewId(uuid::Uuid::new_v4()),
            task_id: TaskId(uuid::Uuid::new_v4()),
            kind: ReviewKind::Plan,
            version: 1,
            content: ReviewContent::Plan {
                text: "line 1\nline 2\n".to_owned(),
            },
            status: ReviewStatus::Pending,
            overall_note: String::new(),
            reviewer: ReviewerKind::Human,
            reviewer_agent_id: None,
            agent_review: None,
            comments: vec![ReviewComment {
                id: uuid::Uuid::new_v4(),
                anchor: ReviewAnchor::PlanLine { line: 2 },
                body: "legacy note".to_owned(),
                created_at_ms: 7,
            }],
            threads: Vec::new(),
        };
        record.migrate_legacy_comments();
        assert_eq!(record.format_version, REVIEW_FORMAT_VERSION);
        assert!(record.comments.is_empty());
        assert_eq!(record.threads.len(), 1);
        let thread = &record.threads[0];
        assert_eq!(thread.status, ThreadStatus::Open);
        assert_eq!(thread.anchor_text, "line 2");
        assert_eq!(thread.messages.len(), 1);
        assert_eq!(thread.messages[0].body, "legacy note");
        assert_eq!(thread.messages[0].author, MessageAuthor::User);
        assert_eq!(thread.effective_agent("agent-1"), "agent-1");

        record.migrate_legacy_comments();
        assert_eq!(record.threads.len(), 1, "migration is idempotent");

        let mut approved = ReviewRecord {
            status: ReviewStatus::Approved,
            ..record.clone()
        };
        approved.comments = vec![ReviewComment {
            id: uuid::Uuid::new_v4(),
            anchor: ReviewAnchor::PlanLine { line: 1 },
            body: "closed note".to_owned(),
            created_at_ms: 9,
        }];
        approved.threads = Vec::new();
        approved.migrate_legacy_comments();
        assert_eq!(approved.threads[0].status, ThreadStatus::Resolved);
    }

    #[test]
    fn thread_conversation_blocks_approval_until_resolved() {
        let (_dir, store, task_id) = store_with_task(true);
        let review = submit_plan(&store, task_id, "line 1\nline 2\n").expect("submit plan");
        assert_eq!(review.status, ReviewStatus::Pending);

        let updated = open_thread(
            &store,
            review.id,
            ReviewAnchor::PlanLine { line: 2 },
            "why line 2?",
        )
        .expect("open thread");
        assert_eq!(updated.threads.len(), 1);
        let thread_id = updated.threads[0].id;
        assert_eq!(updated.threads[0].status, ThreadStatus::Open);
        assert_eq!(updated.threads[0].agent_id, "agent-1");
        assert_eq!(updated.threads[0].anchor_text, "line 2");

        // the agent is notified through the existing task-chat pipe
        let task = store.load_task(task_id).expect("task");
        let last = task.messages.last().expect("notification message");
        assert_eq!(last.body, "why line 2?");
        assert_eq!(last.review_id, Some(review.id));
        assert_eq!(last.author, MessageAuthor::User);

        // the agent replies on the thread
        let updated = reply_thread(
            &store,
            review.id,
            thread_id,
            MessageAuthor::Agent,
            "because reasons",
        )
        .expect("agent reply");
        assert_eq!(updated.threads[0].status, ThreadStatus::Answered);

        // approve is blocked while the thread is unresolved
        assert!(resolve(&store, task_id, review.id, true, "").is_err());

        // a human follow-up re-opens the conversation
        let updated = reply_thread(
            &store,
            review.id,
            thread_id,
            MessageAuthor::User,
            "explain more",
        )
        .expect("user reply");
        assert_eq!(updated.threads[0].status, ThreadStatus::Open);
        assert_eq!(updated.threads[0].messages.len(), 3);

        resolve_thread(&store, review.id, thread_id).expect("resolve thread");
        let resolution = resolve(&store, task_id, review.id, true, "").expect("approve");
        assert!(matches!(resolution, ReviewResolution::Active));
    }

    #[test]
    fn changes_requested_feedback_contains_only_unresolved_threads() {
        let (_dir, store, task_id) = store_with_task(true);
        let review = submit_plan(&store, task_id, "a\nb\nc\n").expect("submit");
        let first = open_thread(
            &store,
            review.id,
            ReviewAnchor::PlanLine { line: 1 },
            "first",
        )
        .expect("open first")
        .threads[0]
            .id;
        let _second = open_thread(
            &store,
            review.id,
            ReviewAnchor::PlanLine { line: 2 },
            "second",
        )
        .expect("open second")
        .threads[1]
            .id;
        resolve_thread(&store, review.id, first).expect("resolve first");
        resolve(&store, task_id, review.id, false, "overall").expect("request changes");

        let task = store.load_task(task_id).expect("task");
        let feedback = task
            .messages
            .iter()
            .find(|message| message.author == MessageAuthor::Reviewer)
            .expect("reviewer feedback message");
        assert!(feedback.body.contains("overall"));
        assert!(feedback.body.contains("second"));
        assert!(!feedback.body.contains("first"));
        assert_eq!(feedback.review_id, Some(review.id));
    }

    #[test]
    fn threads_carry_across_versions_and_reanchor_by_text() {
        let (_dir, store, task_id) = store_with_task(true);
        let v1 = submit_plan(&store, task_id, "a\nb\nc\n").expect("v1");
        let opened = open_thread(&store, v1.id, ReviewAnchor::PlanLine { line: 2 }, "about b")
            .expect("open thread");
        let thread_id = opened.threads[0].id;

        let v2 = submit_plan(&store, task_id, "a\nx\nb\nc\n").expect("v2");
        assert_eq!(v2.version, 2);
        assert_eq!(v2.threads.len(), 1);
        assert_eq!(
            v2.threads[0].id, thread_id,
            "thread identity survives versions"
        );
        assert_eq!(v2.threads[0].anchor, ReviewAnchor::PlanLine { line: 3 });
        assert_eq!(v2.threads[0].status, ThreadStatus::Open);
        let old = store.load_review(v1.id).expect("load v1");
        assert_eq!(old.status, ReviewStatus::Superseded);

        // removing the anchored text makes the carried thread stale
        let v3 = submit_plan(&store, task_id, "a\nx\nc\n").expect("v3");
        assert_eq!(v3.threads.len(), 1);
        assert_eq!(v3.threads[0].status, ThreadStatus::Stale);
        assert!(resolve(&store, task_id, v3.id, true, "").is_err());
        assert!(
            reply_thread(&store, v3.id, thread_id, MessageAuthor::User, "hi").is_err(),
            "stale threads reject replies"
        );
    }

    #[test]
    fn diff_threads_reanchor_by_text_and_side() {
        let snapshot = |lines: &[(&str, Option<u32>, Option<u32>)]| DiffSnapshot {
            raw: String::new(),
            files: vec![DiffFile {
                path: PathBuf::from("a.rs"),
                old_path: None,
                binary: false,
                hunks: vec![DiffHunk {
                    old_start: 1,
                    new_start: 1,
                    header: "@@ -1 +1 @@".to_owned(),
                    lines: lines
                        .iter()
                        .map(|(text, old, new)| DiffLine {
                            kind: DiffLineKind::Added,
                            old_line: *old,
                            new_line: *new,
                            text: (*text).to_owned(),
                        })
                        .collect(),
                }],
            }],
        };
        let thread = ReviewThread {
            id: uuid::Uuid::new_v4(),
            anchor: ReviewAnchor::DiffLine {
                path: PathBuf::from("a.rs"),
                side: DiffSide::New,
                line: 5,
            },
            anchor_text: "foo".to_owned(),
            agent_id: "agent-1".to_owned(),
            status: ThreadStatus::Open,
            messages: Vec::new(),
            created_at_ms: 0,
        };
        let content =
            ReviewContent::Diff(snapshot(&[("bar", None, Some(1)), ("foo", None, Some(8))]));
        let anchored = reanchor(&content, &thread).expect("reanchor finds shifted line");
        assert_eq!(
            anchored,
            ReviewAnchor::DiffLine {
                path: PathBuf::from("a.rs"),
                side: DiffSide::New,
                line: 8,
            }
        );
        let gone = ReviewContent::Diff(snapshot(&[("bar", None, Some(1))]));
        assert!(reanchor(&gone, &thread).is_none());
    }

    #[test]
    fn reassign_thread_moves_the_conversation_to_another_agent() {
        let (_dir, store, task_id) = store_with_task(true);
        let review = submit_plan(&store, task_id, "a\nb\n").expect("submit");
        let opened = open_thread(
            &store,
            review.id,
            ReviewAnchor::PlanLine { line: 1 },
            "question",
        )
        .expect("open thread");
        let thread_id = opened.threads[0].id;

        let updated = reassign_thread(&store, review.id, thread_id, "agent-2").expect("reassign");
        assert_eq!(updated.threads[0].agent_id, "agent-2");
        assert_eq!(updated.threads[0].effective_agent("agent-1"), "agent-2");
        assert!(reassign_thread(&store, review.id, thread_id, "  ").is_err());
    }
}
