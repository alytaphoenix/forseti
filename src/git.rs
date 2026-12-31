use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{
    model::{
        GitAction, GitDefinition, GithubPrAction, GithubPrDefinition, NodeKind, ReviewMode, RunId,
    },
    review::{self, ReviewContent, ReviewId, ReviewKind, ReviewStatus},
    run::{NodeFailure, NodeOutput, ReceivedValue},
    stage::{self, StageContext},
    store::{Store, StoreError},
    tool,
};

/// Durable side-effect state for one Git or GitHub stage in a run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum DeliveryOperation {
    Commit {
        id: uuid::Uuid,
        base_head: String,
        review_ids: Vec<ReviewId>,
        commit: Option<String>,
    },
    Push {
        id: uuid::Uuid,
        commit: String,
        remote: String,
        branch: String,
        review_ids: Vec<ReviewId>,
        completed: bool,
    },
    PullRequestCreate {
        id: uuid::Uuid,
        commit: String,
        head: String,
        base: String,
        review_ids: Vec<ReviewId>,
        url: Option<String>,
    },
    PullRequestComment {
        id: uuid::Uuid,
        completed: bool,
        #[serde(default)]
        payload: String,
        #[serde(default)]
        diagnostics: Vec<String>,
    },
}

fn store_error(error: StoreError) -> NodeFailure {
    NodeFailure::new(error.to_string())
}

fn working_dir(definition_working_dir: Option<&Path>, context: StageContext<'_>) -> PathBuf {
    definition_working_dir
        .map(|dir| stage::resolve_path(dir, context.run_working_dir))
        .unwrap_or_else(|| context.run_working_dir.to_path_buf())
}

fn get_operation(context: StageContext<'_>) -> Result<Option<DeliveryOperation>, NodeFailure> {
    let run = context.store.load_run(context.run_id).map_err(store_error)?;
    Ok(run
        .delivery_operations
        .get(&context.node_id)
        .cloned())
}

fn insert_operation(
    context: StageContext<'_>,
    operation: DeliveryOperation,
) -> Result<(), NodeFailure> {
    let run = context.store.load_run(context.run_id).map_err(store_error)?;
    context
        .store
        .update_run(context.run_id, run.revision, |run| {
            if run.delivery_operations.contains_key(&context.node_id) {
                return Err(StoreError::Conflict);
            }
            run.delivery_operations
                .insert(context.node_id, operation);
            Ok(())
        })
        .map_err(store_error)?;
    Ok(())
}

fn replace_operation(
    context: StageContext<'_>,
    expected: &DeliveryOperation,
    updated: DeliveryOperation,
) -> Result<(), NodeFailure> {
    let run = context.store.load_run(context.run_id).map_err(store_error)?;
    let expected = expected.clone();
    context
        .store
        .update_run(context.run_id, run.revision, |run| {
            let current = run
                .delivery_operations
                .get_mut(&context.node_id)
                .ok_or(StoreError::NotFound)?;
            if current != &expected {
                return Err(StoreError::Conflict);
            }
            *current = updated;
            Ok(())
        })
        .map_err(store_error)?;
    Ok(())
}

/// Current required diff reviews, in stable review-ID order.
pub fn required_diff_reviews(store: &Store, run_id: RunId) -> Result<Vec<ReviewId>, NodeFailure> {
    let tasks = store.list_tasks(run_id).map_err(store_error)?;
    let mut ids = Vec::new();
    for task in tasks {
        if task.reviews.diff != ReviewMode::Required {
            continue;
        }
        let id = task.current_diff.ok_or_else(|| {
            NodeFailure::new(format!(
                "task {} requires diff review but has no current diff",
                task.id.0
            ))
        })?;
        let review = store.load_review(id).map_err(store_error)?;
        if review.kind != ReviewKind::Diff || review.status != ReviewStatus::Approved {
            return Err(NodeFailure::new(format!(
                "diff review {} must be approved before delivery",
                id.0
            )));
        }
        ids.push(id);
    }
    ids.sort_by_key(|id| id.0);
    Ok(ids)
}

fn ensure_same_review_ids(actual: &[ReviewId], required: &[ReviewId]) -> Result<(), NodeFailure> {
    if actual != required {
        return Err(NodeFailure::new(
            "required diff reviews changed; inspect the delivery operation and retry in a new run",
        ));
    }
    Ok(())
}

fn ensure_approved_diff(
    store: &Store,
    cwd: &Path,
    review_ids: &[ReviewId],
) -> Result<(), NodeFailure> {
    let snapshot = review::capture_diff(cwd).map_err(store_error)?;
    for id in review_ids {
        let review = store.load_review(*id).map_err(store_error)?;
        let ReviewContent::Diff(approved) = review.content else {
            return Err(NodeFailure::new(format!(
                "review {} is not a diff review",
                id.0
            )));
        };
        if review.status != ReviewStatus::Approved || approved.raw != snapshot.raw {
            return Err(NodeFailure::new(format!(
                "working tree differs from approved diff review {}; commit is blocked",
                id.0
            )));
        }
    }
    Ok(())
}

fn require_commit_binding(
    context: StageContext<'_>,
    head: &str,
    required: &[ReviewId],
) -> Result<(), NodeFailure> {
    if required.is_empty() {
        return Ok(());
    }
    let run = context.store.load_run(context.run_id).map_err(store_error)?;
    let bound = run.delivery_operations.values().any(|operation| {
        matches!(
            operation,
            DeliveryOperation::Commit {
                commit: Some(commit),
                review_ids,
                ..
            } if commit == head && review_ids.as_slice() == required
        )
    });
    if !bound {
        return Err(NodeFailure::new(
            "push requires a completed Commit for this HEAD with the same approved diff reviews",
        ));
    }
    Ok(())
}

fn require_push_binding(
    context: StageContext<'_>,
    head: &str,
    branch: &str,
    required: &[ReviewId],
) -> Result<(), NodeFailure> {
    if required.is_empty() {
        return Ok(());
    }
    let run = context.store.load_run(context.run_id).map_err(store_error)?;
    let bound = run.delivery_operations.values().any(|operation| {
        matches!(
            operation,
            DeliveryOperation::Push {
                commit,
                branch: pushed_branch,
                review_ids,
                completed: true,
                ..
            } if commit == head
                && pushed_branch == branch
                && review_ids.as_slice() == required
        )
    });
    if !bound {
        return Err(NodeFailure::new(
            "pull request requires a completed Push for this HEAD, branch, and approved diff reviews",
        ));
    }
    Ok(())
}

async fn run_command(
    program: &str,
    args: &[String],
    cwd: &Path,
    timeout_secs: u64,
) -> Result<tool::ProcessOutput, NodeFailure> {
    tool::run_process(program, args, cwd, timeout_secs, Vec::new())
        .await
        .map_err(NodeFailure::new)
}

fn ensure_success(command: &str, output: &tool::ProcessOutput) -> Result<(), NodeFailure> {
    if output.status.success() {
        return Ok(());
    }
    Err(NodeFailure::new(format!(
        "{command} failed: {}; stderr: {}",
        tool::exit_description(&output.status),
        String::from_utf8_lossy(&output.stderr)
    )))
}

async fn run_git(
    definition: &GitDefinition,
    cwd: &Path,
    args: &[String],
) -> Result<tool::ProcessOutput, NodeFailure> {
    run_command(&definition.git_path, args, cwd, definition.timeout_secs).await
}

async fn git_text(
    definition: &GitDefinition,
    cwd: &Path,
    args: &[String],
) -> Result<String, NodeFailure> {
    let output = run_git(definition, cwd, args).await?;
    ensure_success("git", &output)?;
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

async fn git_text_program(
    program: &str,
    timeout_secs: u64,
    cwd: &Path,
    args: &[String],
) -> Result<String, NodeFailure> {
    let output = run_command(program, args, cwd, timeout_secs).await?;
    ensure_success("git", &output)?;
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

async fn current_head(definition: &GitDefinition, cwd: &Path) -> Result<String, NodeFailure> {
    git_text(
        definition,
        cwd,
        &["rev-parse".into(), "HEAD".into()],
    )
    .await
}

async fn current_head_program(
    program: &str,
    timeout_secs: u64,
    cwd: &Path,
) -> Result<String, NodeFailure> {
    git_text_program(
        program,
        timeout_secs,
        cwd,
        &["rev-parse".into(), "HEAD".into()],
    )
    .await
}

async fn current_branch(definition: &GitDefinition, cwd: &Path) -> Result<String, NodeFailure> {
    let branch = git_text(
        definition,
        cwd,
        &[
            "rev-parse".into(),
            "--abbrev-ref".into(),
            "HEAD".into(),
        ],
    )
    .await?;
    if branch.is_empty() || branch == "HEAD" {
        return Err(NodeFailure::new(
            "cannot resolve a Git branch from a detached HEAD",
        ));
    }
    Ok(branch)
}

async fn current_branch_program(
    program: &str,
    timeout_secs: u64,
    cwd: &Path,
) -> Result<String, NodeFailure> {
    let branch = git_text_program(
        program,
        timeout_secs,
        cwd,
        &[
            "rev-parse".into(),
            "--abbrev-ref".into(),
            "HEAD".into(),
        ],
    )
    .await?;
    if branch.is_empty() || branch == "HEAD" {
        return Err(NodeFailure::new(
            "cannot resolve a Git branch from a detached HEAD",
        ));
    }
    Ok(branch)
}

async fn remote_oid(
    definition: &GitDefinition,
    cwd: &Path,
    remote: &str,
    branch: &str,
) -> Result<Option<String>, NodeFailure> {
    let output = run_git(
        definition,
        cwd,
        &[
            "ls-remote".into(),
            remote.into(),
            format!("refs/heads/{branch}"),
        ],
    )
    .await?;
    ensure_success("git ls-remote", &output)?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    Ok(stdout
        .split_whitespace()
        .next()
        .filter(|oid| !oid.is_empty())
        .map(str::to_owned))
}

fn with_stderr(output: &tool::ProcessOutput, mut diagnostics: Vec<String>) -> Vec<String> {
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !stderr.is_empty() {
        diagnostics.push(format!("stderr: {stderr}"));
    }
    diagnostics
}

pub async fn execute(
    definition: &GitDefinition,
    received: &[ReceivedValue],
    context: StageContext<'_>,
) -> Result<NodeOutput, NodeFailure> {
    let label = NodeKind::Git(definition.clone()).default_title();
    let payload = stage::received_text(received, label)?;
    let cwd = working_dir(definition.working_dir.as_deref(), context);
    match definition.action {
        GitAction::Commit => commit(definition, context, payload, &cwd).await,
        GitAction::Push => push(definition, context, payload, &cwd).await,
    }
}

async fn commit(
    definition: &GitDefinition,
    context: StageContext<'_>,
    payload: String,
    cwd: &Path,
) -> Result<NodeOutput, NodeFailure> {
    if let Some(operation) = get_operation(context)? {
        match &operation {
            DeliveryOperation::Commit {
                commit: Some(head),
                ..
            } => {
                return Ok(stage::text_output(
                    payload,
                    vec![format!("commit: {head}")],
                ));
            }
            DeliveryOperation::Commit { .. } => {
                return recover_commit(definition, context, payload, cwd, operation).await;
            }
            _ => {
                return Err(NodeFailure::new(
                    "Git node already has a different delivery operation",
                ));
            }
        }
    }

    let required = required_diff_reviews(context.store, context.run_id)?;
    let base_head = current_head(definition, cwd).await?;
    ensure_approved_diff(context.store, cwd, &required)?;
    let operation = DeliveryOperation::Commit {
        id: uuid::Uuid::new_v4(),
        base_head,
        review_ids: required,
        commit: None,
    };
    insert_operation(context, operation.clone())?;
    perform_commit(definition, context, payload, cwd, operation).await
}

async fn recover_commit(
    definition: &GitDefinition,
    context: StageContext<'_>,
    payload: String,
    cwd: &Path,
    operation: DeliveryOperation,
) -> Result<NodeOutput, NodeFailure> {
    let DeliveryOperation::Commit {
        id,
        base_head,
        review_ids,
        commit,
    } = &operation
    else {
        return Err(NodeFailure::new("invalid Commit delivery operation"));
    };
    if let Some(head) = commit {
        return Ok(stage::text_output(
            payload,
            vec![format!("commit: {head}")],
        ));
    }
    let id = *id;
    let base_head = base_head.clone();
    let review_ids = review_ids.clone();
    let head = current_head(definition, cwd).await?;
    if head != base_head {
        let marker = format!("Forseti-Operation: {id}");
        let parent = git_text(
            definition,
            cwd,
            &["rev-parse".into(), "HEAD^".into()],
        )
        .await;
        let message = git_text(
            definition,
            cwd,
            &[
                "show".into(),
                "-s".into(),
                "--format=%B".into(),
                "HEAD".into(),
            ],
        )
        .await;
        if parent.as_deref() == Ok(base_head.as_str())
            && message.as_deref().is_ok_and(|message| message.contains(&marker))
        {
            let updated = DeliveryOperation::Commit {
                id,
                base_head,
                review_ids,
                commit: Some(head.clone()),
            };
            replace_operation(context, &operation, updated)?;
            return Ok(stage::text_output(
                payload,
                vec![format!("commit: {head}")],
            ));
        }
        return Err(NodeFailure::new(
            "previous Git commit outcome is unknown; inspect HEAD and retry in a new run",
        ));
    }

    let required = required_diff_reviews(context.store, context.run_id)?;
    ensure_same_review_ids(&review_ids, &required)?;
    ensure_approved_diff(context.store, cwd, &required)?;
    perform_commit(definition, context, payload, cwd, operation).await
}

async fn perform_commit(
    definition: &GitDefinition,
    context: StageContext<'_>,
    payload: String,
    cwd: &Path,
    operation: DeliveryOperation,
) -> Result<NodeOutput, NodeFailure> {
    let DeliveryOperation::Commit {
        id,
        base_head,
        review_ids,
        commit: None,
    } = &operation
    else {
        return Err(NodeFailure::new("invalid unfinished Commit operation"));
    };
    let id = *id;
    let base_head = base_head.clone();
    let review_ids = review_ids.clone();

    let add = run_git(
        definition,
        cwd,
        &["add".into(), "--all".into(), "--".into()],
    )
    .await?;
    ensure_success("git add", &add)?;
    let message = format!("{}\n\nForseti-Operation: {id}", definition.message);
    let commit = run_git(
        definition,
        cwd,
        &["commit".into(), "-m".into(), message, "--".into()],
    )
    .await?;
    ensure_success("git commit", &commit)?;
    let head = current_head(definition, cwd).await?;
    let updated = DeliveryOperation::Commit {
        id,
        base_head,
        review_ids,
        commit: Some(head.clone()),
    };
    replace_operation(context, &operation, updated)?;
    let mut diagnostics = vec![format!("commit: {head}")];
    diagnostics = with_stderr(&add, diagnostics);
    diagnostics = with_stderr(&commit, diagnostics);
    Ok(stage::text_output(payload, diagnostics))
}

async fn push(
    definition: &GitDefinition,
    context: StageContext<'_>,
    payload: String,
    cwd: &Path,
) -> Result<NodeOutput, NodeFailure> {
    if let Some(operation) = get_operation(context)? {
        match &operation {
            DeliveryOperation::Push {
                commit,
                completed: true,
                ..
            } => {
                return Ok(stage::text_output(
                    payload,
                    vec![format!("remote OID: {commit}")],
                ));
            }
            DeliveryOperation::Push { .. } => {
                return recover_push(definition, context, payload, cwd, operation).await;
            }
            _ => {
                return Err(NodeFailure::new(
                    "Git node already has a different delivery operation",
                ));
            }
        }
    }

    let required = required_diff_reviews(context.store, context.run_id)?;
    let head = current_head(definition, cwd).await?;
    require_commit_binding(context, &head, &required)?;
    let remote = definition.remote.trim().to_owned();
    let branch = if definition.branch.trim().is_empty() {
        current_branch(definition, cwd).await?
    } else {
        definition.branch.trim().to_owned()
    };
    let operation = DeliveryOperation::Push {
        id: uuid::Uuid::new_v4(),
        commit: head,
        remote,
        branch,
        review_ids: required,
        completed: false,
    };
    insert_operation(context, operation.clone())?;
    perform_push(definition, context, payload, cwd, operation).await
}

async fn recover_push(
    definition: &GitDefinition,
    context: StageContext<'_>,
    payload: String,
    cwd: &Path,
    operation: DeliveryOperation,
) -> Result<NodeOutput, NodeFailure> {
    let DeliveryOperation::Push {
        id,
        commit,
        remote,
        branch,
        review_ids,
        completed,
    } = &operation
    else {
        return Err(NodeFailure::new("invalid Push delivery operation"));
    };
    if *completed {
        return Ok(stage::text_output(
            payload,
            vec![format!("remote OID: {commit}")],
        ));
    }
    if branch.is_empty() || branch == "HEAD" {
        return Err(NodeFailure::new("stored Push operation has no valid branch"));
    }
    let id = *id;
    let commit = commit.clone();
    let remote = remote.clone();
    let branch = branch.clone();
    let review_ids = review_ids.clone();

    match remote_oid(definition, cwd, &remote, &branch).await? {
        Some(oid) if oid == commit => {
            let updated = DeliveryOperation::Push {
                id,
                commit: commit.clone(),
                remote,
                branch,
                review_ids,
                completed: true,
            };
            replace_operation(context, &operation, updated)?;
            return Ok(stage::text_output(
                payload,
                vec![format!("remote OID: {commit}")],
            ));
        }
        Some(_) => {
            return Err(NodeFailure::new(
                "remote branch has an unexpected OID; inspect it before retrying push",
            ));
        }
        None => {}
    }

    let required = required_diff_reviews(context.store, context.run_id)?;
    ensure_same_review_ids(&review_ids, &required)?;
    let head = current_head(definition, cwd).await?;
    if head != commit {
        return Err(NodeFailure::new(
            "HEAD changed after push started; refusing to push a newer commit",
        ));
    }
    require_commit_binding(context, &head, &required)?;
    perform_push(definition, context, payload, cwd, operation).await
}

async fn perform_push(
    definition: &GitDefinition,
    context: StageContext<'_>,
    payload: String,
    cwd: &Path,
    operation: DeliveryOperation,
) -> Result<NodeOutput, NodeFailure> {
    let DeliveryOperation::Push {
        id,
        commit,
        remote,
        branch,
        review_ids,
        completed: false,
    } = &operation
    else {
        return Err(NodeFailure::new("invalid unfinished Push operation"));
    };
    let id = *id;
    let commit = commit.clone();
    let remote = remote.clone();
    let branch = branch.clone();
    let review_ids = review_ids.clone();
    let output = run_git(
        definition,
        cwd,
        &[
            "push".into(),
            remote.clone(),
            format!("{commit}:refs/heads/{branch}"),
        ],
    )
    .await?;
    ensure_success("git push", &output)?;
    let oid = remote_oid(definition, cwd, &remote, &branch)
        .await?
        .ok_or_else(|| NodeFailure::new("git push succeeded but remote branch is missing"))?;
    if oid != commit {
        return Err(NodeFailure::new(
            "remote branch OID does not match the pushed commit; inspect before retrying",
        ));
    }
    let updated = DeliveryOperation::Push {
        id,
        commit: commit.clone(),
        remote,
        branch,
        review_ids,
        completed: true,
    };
    replace_operation(context, &operation, updated)?;
    let diagnostics = with_stderr(&output, vec![format!("remote OID: {oid}")]);
    Ok(stage::text_output(payload, diagnostics))
}

/// `gh` arguments for a GitHub PR stage, in the order the CLI expects.
pub(crate) fn github_args(definition: &GithubPrDefinition, body: &str) -> Vec<String> {
    let mut args: Vec<String> = Vec::new();
    match definition.action {
        GithubPrAction::Create => {
            args.extend([
                "pr".into(),
                "create".into(),
                "--title".into(),
                definition.title.clone(),
            ]);
            args.extend(["--body".into(), body.to_owned()]);
        }
        GithubPrAction::Comment => {
            args.extend([
                "pr".into(),
                "comment".into(),
                definition.reference.clone(),
                "--body".into(),
                body.to_owned(),
            ]);
        }
        GithubPrAction::View => {
            args.push("pr".into());
            args.push("view".into());
            if !definition.reference.trim().is_empty() {
                args.push(definition.reference.clone());
            }
            args.extend([
                "--json".into(),
                "number,title,state,url,headRefName,baseRefName".into(),
            ]);
        }
    }
    if !definition.repo.trim().is_empty() {
        args.extend(["--repo".into(), definition.repo.clone()]);
    }
    if definition.action == GithubPrAction::Create {
        if !definition.base.trim().is_empty() {
            args.extend(["--base".into(), definition.base.clone()]);
        }
        if !definition.head.trim().is_empty() {
            args.extend(["--head".into(), definition.head.clone()]);
        }
        if definition.draft {
            args.push("--draft".into());
        }
    }
    args
}

pub async fn github_pr(
    definition: &GithubPrDefinition,
    received: &[ReceivedValue],
    context: StageContext<'_>,
) -> Result<NodeOutput, NodeFailure> {
    let label = NodeKind::GithubPr(definition.clone()).default_title();
    let input = stage::received_text(received, &label)?;
    let body = if definition.action == GithubPrAction::View || input.is_empty() {
        definition.body.clone()
    } else {
        input
    };
    if definition.action == GithubPrAction::Comment && body.trim().is_empty() {
        return Err(NodeFailure::new("github pr comment requires a body"));
    }
    let cwd = working_dir(definition.working_dir.as_deref(), context);
    match definition.action {
        GithubPrAction::Create => create_pr(definition, context, body, &cwd).await,
        GithubPrAction::Comment => comment_pr(definition, context, body, &cwd).await,
        GithubPrAction::View => {
            let output = run_command(
                &definition.gh_path,
                &github_args(definition, &body),
                &cwd,
                definition.timeout_secs,
            )
            .await?;
            Ok(stage::process_output(output))
        }
    }
}

async fn resolve_pr_head(
    definition: &GithubPrDefinition,
    context: StageContext<'_>,
    cwd: &Path,
    required: &[ReviewId],
) -> Result<(String, String), NodeFailure> {
    let commit = current_head_program(&definition.git_path, definition.timeout_secs, cwd).await?;
    let current_branch = if definition.head.trim().is_empty() || !required.is_empty() {
        Some(
            current_branch_program(&definition.git_path, definition.timeout_secs, cwd).await?,
        )
    } else {
        None
    };
    let head = if definition.head.trim().is_empty() {
        current_branch.clone().ok_or_else(|| {
            NodeFailure::new("cannot resolve pull request head from a detached HEAD")
        })?
    } else {
        definition.head.trim().to_owned()
    };
    if !required.is_empty() {
        if current_branch.as_deref() != Some(head.as_str()) {
            return Err(NodeFailure::new(
                "pull request head must be the current branch with approved diff reviews",
            ));
        }
        require_push_binding(context, &commit, &head, required)?;
    }
    Ok((commit, head))
}

async fn create_pr(
    definition: &GithubPrDefinition,
    context: StageContext<'_>,
    body: String,
    cwd: &Path,
) -> Result<NodeOutput, NodeFailure> {
    if let Some(operation) = get_operation(context)? {
        match &operation {
            DeliveryOperation::PullRequestCreate {
                url: Some(url), ..
            } => return Ok(stage::stage_output(url.clone(), true, Vec::new())),
            DeliveryOperation::PullRequestCreate { .. } => {
                return reconcile_pr_create(definition, context, cwd, operation).await;
            }
            _ => {
                return Err(NodeFailure::new(
                    "GitHub node already has a different delivery operation",
                ));
            }
        }
    }

    let required = required_diff_reviews(context.store, context.run_id)?;
    let (commit, head) = resolve_pr_head(definition, context, cwd, &required).await?;
    let base = definition.base.trim().to_owned();
    let operation = DeliveryOperation::PullRequestCreate {
        id: uuid::Uuid::new_v4(),
        commit,
        head,
        base,
        review_ids: required,
        url: None,
    };
    insert_operation(context, operation.clone())?;
    let DeliveryOperation::PullRequestCreate { id, .. } = &operation else {
        return Err(NodeFailure::new("invalid Pull Request Create operation"));
    };
    let id = *id;
    let marked_body = format!("{body}\n\n<!-- Forseti-Operation: {id} -->");
    let mut args_definition = definition.clone();
    if let DeliveryOperation::PullRequestCreate { head, base, .. } = &operation {
        args_definition.head = head.clone();
        args_definition.base = base.clone();
    }
    let output = run_command(
        &definition.gh_path,
        &github_args(&args_definition, &marked_body),
        cwd,
        definition.timeout_secs,
    )
    .await?;
    if !output.status.success() {
        return Ok(stage::process_output(output));
    }
    let url = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    let updated = DeliveryOperation::PullRequestCreate {
        id,
        commit: match &operation {
            DeliveryOperation::PullRequestCreate { commit, .. } => commit.clone(),
            _ => unreachable!(),
        },
        head: args_definition.head.clone(),
        base: args_definition.base.clone(),
        review_ids: match &operation {
            DeliveryOperation::PullRequestCreate { review_ids, .. } => review_ids.clone(),
            _ => unreachable!(),
        },
        url: Some(url),
    };
    replace_operation(context, &operation, updated)?;
    Ok(stage::process_output(output))
}

#[derive(Debug, Deserialize)]
struct PrCandidate {
    #[serde(default)]
    url: String,
    #[serde(default, rename = "headRefOid")]
    head_ref_oid: String,
    #[serde(default, rename = "baseRefName")]
    base_ref_name: String,
    #[serde(default)]
    body: Option<String>,
}

async fn reconcile_pr_create(
    definition: &GithubPrDefinition,
    context: StageContext<'_>,
    cwd: &Path,
    operation: DeliveryOperation,
) -> Result<NodeOutput, NodeFailure> {
    let DeliveryOperation::PullRequestCreate {
        id,
        commit,
        head,
        base,
        review_ids,
        url,
    } = &operation
    else {
        return Err(NodeFailure::new("invalid Pull Request Create operation"));
    };
    if let Some(url) = url {
        return Ok(stage::stage_output(url.clone(), true, Vec::new()));
    }
    let id = *id;
    let commit = commit.clone();
    let head = head.clone();
    let base = base.clone();
    let review_ids = review_ids.clone();
    let marker = format!("<!-- Forseti-Operation: {id} -->");
    let mut args = vec![
        "pr".into(),
        "list".into(),
        "--head".into(),
        head,
        "--state".into(),
        "all".into(),
        "--limit".into(),
        "100".into(),
        "--json".into(),
        "number,url,headRefOid,baseRefName,body".into(),
    ];
    if !definition.repo.trim().is_empty() {
        args.extend(["--repo".into(), definition.repo.clone()]);
    }
    let output = run_command(
        &definition.gh_path,
        &args,
        cwd,
        definition.timeout_secs,
    )
    .await?;
    ensure_success("gh pr list", &output)?;
    let candidates: Vec<PrCandidate> = serde_json::from_slice(&output.stdout)
        .map_err(|error| NodeFailure::new(format!("could not parse gh pr list: {error}")))?;
    let matching: Vec<PrCandidate> = candidates
        .into_iter()
        .filter(|candidate| {
            candidate
                .body
                .as_deref()
                .unwrap_or_default()
                .contains(&marker)
                && candidate.head_ref_oid == commit
                && (base.is_empty() || candidate.base_ref_name == base)
        })
        .collect();
    if matching.len() != 1 {
        return Err(NodeFailure::new(format!(
            "previous GitHub PR create outcome is unknown for operation {id}; inspect it and retry in a new run"
        )));
    }
    let url = matching[0].url.clone();
    let updated = DeliveryOperation::PullRequestCreate {
        id,
        commit,
        head: args[3].clone(),
        base,
        review_ids,
        url: Some(url.clone()),
    };
    replace_operation(context, &operation, updated)?;
    Ok(stage::stage_output(
        url,
        true,
        vec!["reconciled existing GitHub pull request".into()],
    ))
}

async fn comment_pr(
    definition: &GithubPrDefinition,
    context: StageContext<'_>,
    body: String,
    cwd: &Path,
) -> Result<NodeOutput, NodeFailure> {
    if let Some(operation) = get_operation(context)? {
        match operation {
            DeliveryOperation::PullRequestComment {
                completed: true,
                payload,
                diagnostics,
                ..
            } => {
                return Ok(stage::stage_output(payload, true, diagnostics));
            }
            DeliveryOperation::PullRequestComment { .. } => {
                return Err(NodeFailure::new(
                    "previous GitHub PR comment outcome is unknown; inspect it and retry in a new run",
                ));
            }
            _ => {
                return Err(NodeFailure::new(
                    "GitHub node already has a different delivery operation",
                ));
            }
        }
    }
    let operation = DeliveryOperation::PullRequestComment {
        id: uuid::Uuid::new_v4(),
        completed: false,
        payload: String::new(),
        diagnostics: Vec::new(),
    };
    insert_operation(context, operation.clone())?;
    let output = run_command(
        &definition.gh_path,
        &github_args(definition, &body),
        cwd,
        definition.timeout_secs,
    )
    .await?;
    if output.status.success() {
        let payload = String::from_utf8_lossy(&output.stdout).into_owned();
        let diagnostics = with_stderr(&output, Vec::new());
        let updated = DeliveryOperation::PullRequestComment {
            id: match &operation {
                DeliveryOperation::PullRequestComment { id, .. } => *id,
                _ => unreachable!(),
            },
            completed: true,
            payload,
            diagnostics,
        };
        replace_operation(context, &operation, updated)?;
    }
    Ok(stage::process_output(output))
}
