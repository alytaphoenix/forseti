use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use serde::{Deserialize, Serialize};

use crate::{
    model::{ReviewMode, ReviewRequirements, TaskId},
    store::{RunRecord, Store, StoreError},
    task::{MessageAuthor, TaskMessage, TaskRecord, TaskStage, now_ms},
};

pub const MAX_REVIEW_BYTES: usize = 4 * 1024 * 1024;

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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
    pub comments: Vec<ReviewComment>,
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
    supersede(store, task_id, ReviewKind::Plan)?;
    let required = task.reviews.plan == ReviewMode::Required;
    let mut review = ReviewRecord {
        format_version: 1,
        revision: 1,
        id: ReviewId(uuid::Uuid::new_v4()),
        task_id,
        kind: ReviewKind::Plan,
        version,
        content: ReviewContent::Plan {
            text: plan.to_owned(),
        },
        status: if required {
            ReviewStatus::Pending
        } else {
            ReviewStatus::Approved
        },
        overall_note: String::new(),
        comments: Vec::new(),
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
    supersede(store, task, ReviewKind::Diff)?;
    let required = task_record.reviews.diff == ReviewMode::Required;
    let review = ReviewRecord {
        format_version: 1,
        revision: 1,
        id: ReviewId(uuid::Uuid::new_v4()),
        task_id: task,
        kind: ReviewKind::Diff,
        version,
        content: ReviewContent::Diff(snapshot),
        status: if required {
            ReviewStatus::Pending
        } else {
            ReviewStatus::Approved
        },
        overall_note: String::new(),
        comments: Vec::new(),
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

pub fn add_comment(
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
    let updated = store.update_review(review_id, review.revision, |review| {
        review.comments.push(ReviewComment {
            id: uuid::Uuid::new_v4(),
            anchor,
            body: body.trim().to_owned(),
            created_at_ms: now_ms(),
        });
        Ok(())
    })?;
    let task = store.load_task(updated.task_id)?;
    store.record_event(
        task.run_id,
        Some(task.id),
        Some(task.agent_id),
        None,
        "review_comment",
        body.trim().chars().take(120).collect(),
    )?;
    Ok(updated)
}

pub fn resolve(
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
    if !approved && review.comments.is_empty() && note.trim().is_empty() {
        return Err(StoreError::Invalid(
            "request changes requires a comment or overall note".into(),
        ));
    }
    let mut feedback = note.trim().to_owned();
    for comment in &review.comments {
        if !feedback.is_empty() {
            feedback.push('\n');
        }
        feedback.push_str(&format!("{:?}: {}", comment.anchor, comment.body));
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
            comments: Vec::new(),
        };
        assert_eq!(record.artifact_text(), plan);

        record.kind = ReviewKind::Diff;
        record.content = ReviewContent::Diff(DiffSnapshot {
            raw: raw_diff.to_owned(),
            files: Vec::new(),
        });
        assert_eq!(record.artifact_text(), raw_diff);
    }
}
