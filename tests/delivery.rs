use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use forseti::{
    broker::Broker,
    dispatch::RunServices,
    external::ExternalRuntime,
    model::{
        AgentDefinition, AgentMode, ContractDefinition, ContractSection, DefaultEffect, GitAction,
        GitDefinition, GithubPrAction, GithubPrDefinition, GroupId, NodeId, NodeKind, Point, PortId,
        ReviewMode, ReviewRequirements, ReviewerKind, RunId, TaskId, Workflow, WorkflowPolicy,
    },
    review::{
        self, ReviewContent, ReviewId, ReviewKind, ReviewRecord, ReviewStatus, REVIEW_FORMAT_VERSION,
    },
    run::{NodeFailure, NodeOutput, Runner},
    sdk::ForsetiClient,
    stage::StageContext,
    store::Store,
    task::{TaskRecord, TaskStage},
};

struct Fixture {
    _work: tempfile::TempDir,
    _remote: tempfile::TempDir,
    _tools: tempfile::TempDir,
    store: Arc<Store>,
    run_id: RunId,
    runtime: ExternalRuntime,
    gh_log: PathBuf,
    gh_env: String,
}

impl Fixture {
    async fn new(mut workflow: Workflow) -> Self {
        let work = tempfile::tempdir().unwrap();
        let remote = tempfile::tempdir().unwrap();
        let tools = tempfile::tempdir().unwrap();
        init_repository(work.path(), remote.path());
        let gh_log = tools.path().join("gh.log");
        std::fs::write(&gh_log, "").unwrap();
        let gh_env = format!(
            "FORSETI_DELIVERY_GH_LOG_{}",
            uuid::Uuid::new_v4().simple()
        );
        let gh_path = tools.path().join("fake-gh");
        write_fake_gh(&gh_path, &gh_env);
        for node in workflow.nodes.values_mut() {
            if let NodeKind::GithubPr(definition) = &mut node.kind {
                definition.gh_path = gh_path.to_string_lossy().into_owned();
            }
        }
        unsafe { std::env::set_var(&gh_env, &gh_log) };

        let store = Store::open(work.path().join("runtime.redb")).unwrap();
        let runner = Runner::new(workflow.clone(), work.path().to_path_buf()).unwrap();
        let record = store
            .create_run(None, work.path().to_path_buf(), workflow, Some(runner))
            .unwrap();
        let broker = Arc::new(Broker::new(store.clone()));
        let runtime = ExternalRuntime::new(
            store.clone(),
            RunServices {
                run_id: record.id,
                dispatcher: broker,
            },
        );
        Self {
            _work: work,
            _remote: remote,
            _tools: tools,
            store,
            run_id: record.id,
            runtime,
            gh_log,
            gh_env,
        }
    }

    fn work(&self) -> &Path {
        self._work.path()
    }

    fn remote(&self) -> &Path {
        self._remote.path()
    }

    async fn client(&self, agent_id: &str) -> ForsetiClient {
        let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_forseti-mcp"));
        command.env("FORSETI_DATABASE", self.store.path());
        command.env("FORSETI_RUN_ID", self.run_id.0.to_string());
        command.env("FORSETI_AGENT_ID", agent_id);
        ForsetiClient::spawn(command).await.unwrap()
    }

    fn gh_log(&self) -> String {
        std::fs::read_to_string(&self.gh_log).unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        unsafe { std::env::remove_var(&self.gh_env) };
    }
}

fn git(dir: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

fn init_repository(work: &Path, remote: &Path) {
    let output = std::process::Command::new("git")
        .arg("init")
        .arg("--bare")
        .arg(remote)
        .output()
        .unwrap();
    assert!(output.status.success());
    git(work, &["init"]);
    git(work, &["config", "user.email", "delivery@example.com"]);
    git(work, &["config", "user.name", "Delivery Test"]);
    std::fs::write(work.join(".gitignore"), "runtime.redb\n").unwrap();
    std::fs::write(work.join("file.txt"), "before\n").unwrap();
    git(work, &["add", ".gitignore", "file.txt"]);
    git(work, &["commit", "-m", "before"]);
    std::fs::write(work.join("file.txt"), "after\n").unwrap();
    git(work, &["remote", "add", "origin", remote.to_str().unwrap()]);
}

fn write_fake_gh(path: &Path, env_name: &str) {
    let script = format!(
        "#!/bin/sh\n\
         printf 'CALL' >> \"${{{env_name}}}\"\n\
         for arg in \"$@\"; do printf ' <%s>' \"$arg\" >> \"${{{env_name}}}\"; done\n\
         printf '\\n' >> \"${{{env_name}}}\"\n\
         if [ \"$1\" = pr ] && [ \"$2\" = create ]; then\n\
           printf 'https://example.test/pr/1\\n'\n\
           exit 0\n\
         fi\n\
         if [ \"$1\" = pr ] && [ \"$2\" = list ]; then\n\
           printf '[]\\n'\n\
           exit 0\n\
         fi\n\
         printf '{{}}\\n'\n"
    );
    std::fs::write(path, script).unwrap();
    let mut permissions = std::fs::metadata(path).unwrap().permissions();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        permissions.set_mode(0o755);
        std::fs::set_permissions(path, permissions).unwrap();
    }
}

fn delivery_workflow() -> Workflow {
    let mut workflow = Workflow::default();
    workflow.policy = WorkflowPolicy {
        default_effect: DefaultEffect::Allow,
        ..WorkflowPolicy::default()
    };
    let chat = workflow.add_node(
        NodeKind::Chat {
            text: "start".into(),
        },
        Point::default(),
        None,
    );
    let contract = workflow.add_node(
        NodeKind::Contract(ContractDefinition {
            sections: vec![
                ContractSection::Input,
                ContractSection::Static("Follow the delivery contract.".into()),
            ],
            reviews: ReviewRequirements {
                plan: ReviewMode::Off,
                diff: ReviewMode::Required,
                reviewer: ReviewerKind::AgentThenHuman,
                reviewer_agent_id: Some("reviewer".into()),
            },
        }),
        Point { x: 100.0, y: 0.0 },
        None,
    );
    let agent = workflow.add_node(
        NodeKind::Agent(AgentDefinition {
            agent_id: "researcher".into(),
            mode: AgentMode::External,
            system_prompt: "work".into(),
            ..AgentDefinition::default()
        }),
        Point { x: 250.0, y: 0.0 },
        None,
    );
    let commit = workflow.add_node(
        NodeKind::Git(GitDefinition {
            action: GitAction::Commit,
            message: "reviewed change".into(),
            ..GitDefinition::default()
        }),
        Point { x: 400.0, y: 0.0 },
        None,
    );
    let push = workflow.add_node(
        NodeKind::Git(GitDefinition {
            action: GitAction::Push,
            ..GitDefinition::default()
        }),
        Point { x: 550.0, y: 0.0 },
        None,
    );
    let pr = workflow.add_node(
        NodeKind::GithubPr(GithubPrDefinition {
            action: GithubPrAction::Create,
            gh_path: String::new(),
            repo: "owner/repo".into(),
            title: "Reviewed change".into(),
            ..GithubPrDefinition::default()
        }),
        Point { x: 700.0, y: 0.0 },
        None,
    );
    let output = workflow.add_node(NodeKind::TextOutput, Point { x: 850.0, y: 0.0 }, None);
    workflow.add_node(
        NodeKind::Agent(AgentDefinition {
            agent_id: "reviewer".into(),
            mode: AgentMode::External,
            system_prompt: "review".into(),
            ..AgentDefinition::default()
        }),
        Point { x: 250.0, y: -150.0 },
        None,
    );
    workflow.connect(chat, PortId::Out, contract, PortId::In).unwrap();
    workflow.connect(contract, PortId::Out, agent, PortId::In).unwrap();
    workflow.connect(agent, PortId::Out, commit, PortId::In).unwrap();
    workflow.connect(commit, PortId::Out, push, PortId::In).unwrap();
    workflow.connect(push, PortId::Out, pr, PortId::In).unwrap();
    workflow.connect(pr, PortId::Out, output, PortId::In).unwrap();
    workflow
}

fn context(fixture: &Fixture, node: NodeId) -> StageContext<'_> {
    StageContext {
        run_id: fixture.run_id,
        node_id: node,
        run_working_dir: fixture.work(),
        store: &fixture.store,
    }
}

async fn execute_git(
    fixture: &Fixture,
    node: NodeId,
    definition: GitDefinition,
) -> Result<NodeOutput, NodeFailure> {
    forseti::git::execute(&definition, &[], context(fixture, node)).await
}

async fn execute_pr(
    fixture: &Fixture,
    node: NodeId,
    definition: GithubPrDefinition,
) -> Result<NodeOutput, NodeFailure> {
    forseti::git::github_pr(&definition, &[], context(fixture, node)).await
}

fn insert_operation(fixture: &Fixture, node: NodeId, operation: forseti::git::DeliveryOperation) {
    let run = fixture.store.load_run(fixture.run_id).unwrap();
    fixture
        .store
        .update_run(fixture.run_id, run.revision, |run| {
            run.delivery_operations.insert(node, operation);
            Ok(())
        })
        .unwrap();
}

fn operation(fixture: &Fixture, node: NodeId) -> forseti::git::DeliveryOperation {
    fixture
        .store
        .load_run(fixture.run_id)
        .unwrap()
        .delivery_operations
        .get(&node)
        .unwrap()
        .clone()
}

fn output_text(output: &NodeOutput) -> String {
    let values = output.emitted.get(&PortId::Out).expect("Out payload");
    assert_eq!(values.len(), 1);
    match values[0].as_ref() {
        forseti::model::Value::Text(text) => text.clone(),
        other => panic!("expected text output, got {other:?}"),
    }
}

fn insert_approved_diff(fixture: &Fixture) -> (TaskId, ReviewId) {
    let task_id = TaskId(uuid::Uuid::new_v4());
    let review_id = ReviewId(uuid::Uuid::new_v4());
    let snapshot = review::capture_diff(fixture.work()).unwrap();
    let review = ReviewRecord {
        format_version: REVIEW_FORMAT_VERSION,
        revision: 1,
        id: review_id,
        task_id,
        kind: ReviewKind::Diff,
        version: 1,
        content: ReviewContent::Diff(snapshot),
        status: ReviewStatus::Approved,
        overall_note: String::new(),
        reviewer: ReviewerKind::Human,
        reviewer_agent_id: None,
        agent_review: None,
        comments: Vec::new(),
        threads: Vec::new(),
    };
    let mut task = TaskRecord::new(
        GroupId(uuid::Uuid::new_v4()),
        fixture.run_id,
        None,
        None,
        0,
        "researcher".into(),
        "delivery task".into(),
        String::new(),
        Vec::new(),
        Vec::new(),
        ReviewRequirements {
            plan: ReviewMode::Off,
            diff: ReviewMode::Required,
            ..ReviewRequirements::default()
        },
    );
    task.stage = TaskStage::Succeeded;
    task.current_diff = Some(review_id);
    fixture.store.insert_task(&task).unwrap();
    fixture.store.insert_review(&review).unwrap();
    (task_id, review_id)
}

fn pr_definition(fixture: &Fixture) -> GithubPrDefinition {
    fixture
        .store
        .load_run(fixture.run_id)
        .unwrap()
        .workflow
        .nodes
        .values()
        .find_map(|node| match &node.kind {
            NodeKind::GithubPr(definition) => Some(definition.clone()),
            _ => None,
        })
        .unwrap()
}

fn write_pr_list_gh(path: &Path, env_name: &str, commit: &str, body: &str) {
    let script = format!(
        "#!/bin/sh\n\
         printf 'CALL' >> \"${{{env_name}}}\"\n\
         for arg in \"$@\"; do printf ' <%s>' \"$arg\" >> \"${{{env_name}}}\"; done\n\
         printf '\\n' >> \"${{{env_name}}}\"\n\
         if [ \"$1\" = pr ] && [ \"$2\" = list ]; then\n\
           printf '%s\\n' '[{{\"number\":1,\"url\":\"https://example.test/pr/1\",\"headRefOid\":\"{commit}\",\"baseRefName\":\"main\",\"body\":\"{body}\"}}]'\n\
           exit 0\n\
         fi\n\
         echo 'unexpected gh invocation' >&2\n\
         exit 8\n"
    );
    std::fs::write(path, script).unwrap();
    let mut permissions = std::fs::metadata(path).unwrap().permissions();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        permissions.set_mode(0o755);
        std::fs::set_permissions(path, permissions).unwrap();
    }
}

fn write_failing_git(path: &Path, command: &str) {
    let script = format!(
        "#!/bin/sh\nif [ \"$1\" = \"{command}\" ]; then\n  echo 'forced {command} failure' >&2\n  exit 9\nfi\nexec git \"$@\"\n"
    );
    std::fs::write(path, script).unwrap();
    let mut permissions = std::fs::metadata(path).unwrap().permissions();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        permissions.set_mode(0o755);
        std::fs::set_permissions(path, permissions).unwrap();
    }
}

async fn task_id(client: &ForsetiClient) -> uuid::Uuid {
    let tasks = client.current_tasks().await.unwrap();
    tasks.structured_content.unwrap()["tasks"][0]["task_id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap()
}

#[tokio::test]
async fn reviewed_agent_commit_push_and_pr_are_ordered() {
    let fixture = Fixture::new(delivery_workflow()).await;
    fixture.runtime.pump(fixture.run_id).await.unwrap();
    let mut target = fixture.client("researcher").await;
    let mut reviewer = fixture.client("reviewer").await;
    let task = task_id(&target).await;

    let completed = target.complete(task, "final result").await.unwrap();
    assert_ne!(completed.is_error, Some(true), "{completed:?}");
    let task_record = fixture.store.load_task(TaskId(task)).unwrap();
    let review_id = task_record.current_diff.unwrap();
    assert_eq!(git(fixture.work(), &["rev-list", "--count", "HEAD"]), "1");
    assert_eq!(fixture.gh_log(), "");

    let agent_approval = reviewer
        .call_tool(
            "forseti_resolve_review",
            serde_json::json!({"review_id": review_id.0, "approved": true}),
        )
        .await
        .unwrap();
    assert_ne!(agent_approval.is_error, Some(true), "{agent_approval:?}");
    assert_eq!(git(fixture.work(), &["rev-list", "--count", "HEAD"]), "1");
    assert_eq!(fixture.gh_log(), "");

    fixture
        .runtime
        .resolve_review(fixture.run_id, TaskId(task), review_id, true, "")
        .await
        .unwrap();

    let head = git(fixture.work(), &["rev-parse", "HEAD"]);
    let branch = git(fixture.work(), &["branch", "--show-current"]);
    assert_eq!(git(fixture.work(), &["rev-list", "--count", "HEAD"]), "2");
    assert_eq!(
        git(fixture.remote(), &["rev-parse", &format!("refs/heads/{branch}")]),
        head
    );
    let message = git(fixture.work(), &["log", "-1", "--format=%B"]);
    assert!(message.contains("reviewed change"), "{message}");
    assert!(message.contains("Forseti-Operation:"), "{message}");
    let gh_log = fixture.gh_log();
    assert!(gh_log.contains("<pr> <create>"), "{gh_log}");
    assert!(gh_log.contains("final result"), "{gh_log}");
    assert!(gh_log.contains("Forseti-Operation:"), "{gh_log}");
    let run = fixture.store.load_run(fixture.run_id).unwrap();
    assert_eq!(run.delivery_operations.len(), 3);
    assert!(run.delivery_operations.values().all(|operation| {
        matches!(
            operation,
            forseti::git::DeliveryOperation::Commit {
                commit: Some(_),
                ..
            } | forseti::git::DeliveryOperation::Push {
                completed: true,
                ..
            } | forseti::git::DeliveryOperation::PullRequestCreate {
                url: Some(_),
                ..
            }
        )
    }));

    target.close().await.unwrap();
    reviewer.close().await.unwrap();
}

#[tokio::test]
async fn post_approval_tampering_blocks_commit() {
    let fixture = Fixture::new(delivery_workflow()).await;
    insert_approved_diff(&fixture);
    std::fs::write(fixture.work().join("file.txt"), "tampered after approval\n").unwrap();
    let node = NodeId(9101);
    let error = execute_git(
        &fixture,
        node,
        GitDefinition {
            message: "must not commit".into(),
            ..GitDefinition::default()
        },
    )
    .await
    .unwrap_err();
    assert!(error.message.contains("differs"), "{error}");
    assert_eq!(git(fixture.work(), &["rev-list", "--count", "HEAD"]), "1");
    assert!(!fixture
        .store
        .load_run(fixture.run_id)
        .unwrap()
        .delivery_operations
        .contains_key(&node));
}

#[tokio::test]
async fn unrelated_head_cannot_be_pushed_as_reviewed_commit() {
    let fixture = Fixture::new(delivery_workflow()).await;
    insert_approved_diff(&fixture);
    let commit_node = NodeId(9201);
    execute_git(
        &fixture,
        commit_node,
        GitDefinition {
            message: "reviewed commit".into(),
            ..GitDefinition::default()
        },
    )
    .await
    .unwrap();
    git(fixture.work(), &["commit", "--allow-empty", "-m", "unrelated"]);
    let push_node = NodeId(9202);
    let error = execute_git(
        &fixture,
        push_node,
        GitDefinition {
            action: GitAction::Push,
            ..GitDefinition::default()
        },
    )
    .await
    .unwrap_err();
    assert!(error.message.contains("push requires"), "{error}");
    assert!(!fixture
        .store
        .load_run(fixture.run_id)
        .unwrap()
        .delivery_operations
        .contains_key(&push_node));
}

#[tokio::test]
async fn nonzero_git_commands_return_errors_without_output() {
    let commit_fixture = Fixture::new(delivery_workflow()).await;
    let failing_add = commit_fixture._tools.path().join("failing-add-git");
    write_failing_git(&failing_add, "add");
    let commit_node = NodeId(9301);
    let error = execute_git(
        &commit_fixture,
        commit_node,
        GitDefinition {
            git_path: failing_add.to_string_lossy().into_owned(),
            message: "failing add".into(),
            ..GitDefinition::default()
        },
    )
    .await
    .unwrap_err();
    assert!(error.message.contains("git add failed"), "{error}");
    assert!(matches!(
        operation(&commit_fixture, commit_node),
        forseti::git::DeliveryOperation::Commit { commit: None, .. }
    ));

    let push_fixture = Fixture::new(delivery_workflow()).await;
    git(push_fixture.work(), &["add", "--all"]);
    git(push_fixture.work(), &["commit", "-m", "before push"]);
    let failing_push = push_fixture._tools.path().join("failing-push-git");
    write_failing_git(&failing_push, "push");
    let push_node = NodeId(9302);
    let error = execute_git(
        &push_fixture,
        push_node,
        GitDefinition {
            action: GitAction::Push,
            git_path: failing_push.to_string_lossy().into_owned(),
            ..GitDefinition::default()
        },
    )
    .await
    .unwrap_err();
    assert!(error.message.contains("git push failed"), "{error}");
    assert!(matches!(
        operation(&push_fixture, push_node),
        forseti::git::DeliveryOperation::Push { completed: false, .. }
    ));
}

#[tokio::test]
async fn detached_head_with_empty_push_branch_fails_before_operation() {
    let fixture = Fixture::new(delivery_workflow()).await;
    git(fixture.work(), &["checkout", "--detach", "HEAD"]);
    let node = NodeId(9401);
    let error = execute_git(
        &fixture,
        node,
        GitDefinition {
            action: GitAction::Push,
            ..GitDefinition::default()
        },
    )
    .await
    .unwrap_err();
    assert!(error.message.contains("detached HEAD"), "{error}");
    assert!(!fixture
        .store
        .load_run(fixture.run_id)
        .unwrap()
        .delivery_operations
        .contains_key(&node));
}

#[tokio::test]
async fn review_off_allows_commit_push_and_pr() {
    let fixture = Fixture::new(delivery_workflow()).await;
    execute_git(
        &fixture,
        NodeId(9501),
        GitDefinition {
            message: "review off".into(),
            ..GitDefinition::default()
        },
    )
    .await
    .unwrap();
    execute_git(
        &fixture,
        NodeId(9502),
        GitDefinition {
            action: GitAction::Push,
            ..GitDefinition::default()
        },
    )
    .await
    .unwrap();
    execute_pr(&fixture, NodeId(9503), pr_definition(&fixture))
        .await
        .unwrap();
    let head = git(fixture.work(), &["rev-parse", "HEAD"]);
    let branch = git(fixture.work(), &["branch", "--show-current"]);
    assert_eq!(
        git(fixture.remote(), &["rev-parse", &format!("refs/heads/{branch}")]),
        head
    );
    assert!(fixture.gh_log().contains("Forseti-Operation:"));
}

#[tokio::test]
async fn started_commit_recovers_existing_commit_without_replaying() {
    let fixture = Fixture::new(delivery_workflow()).await;
    let node = NodeId(9601);
    let id = uuid::Uuid::new_v4();
    let base_head = git(fixture.work(), &["rev-parse", "HEAD"]);
    insert_operation(
        &fixture,
        node,
        forseti::git::DeliveryOperation::Commit {
            id,
            base_head: base_head.clone(),
            review_ids: Vec::new(),
            commit: None,
        },
    );
    git(fixture.work(), &["add", "--all"]);
    git(
        fixture.work(),
        &[
            "commit",
            "-m",
            &format!("recovered commit\n\nForseti-Operation: {id}"),
        ],
    );
    let head = git(fixture.work(), &["rev-parse", "HEAD"]);
    let definition = GitDefinition {
        message: "recovered commit".into(),
        ..GitDefinition::default()
    };
    execute_git(&fixture, node, definition.clone()).await.unwrap();
    assert_eq!(git(fixture.work(), &["rev-list", "--count", "HEAD"]), "2");
    assert!(matches!(
        &operation(&fixture, node),
        forseti::git::DeliveryOperation::Commit {
            commit: Some(commit),
            ..
        } if commit == &head
    ));
    execute_git(&fixture, node, definition).await.unwrap();
    assert_eq!(git(fixture.work(), &["rev-list", "--count", "HEAD"]), "2");
}

#[tokio::test]
async fn started_push_recovers_remote_oid_without_another_push() {
    let fixture = Fixture::new(delivery_workflow()).await;
    git(fixture.work(), &["add", "--all"]);
    git(fixture.work(), &["commit", "-m", "push recovery"]);
    let head = git(fixture.work(), &["rev-parse", "HEAD"]);
    let branch = git(fixture.work(), &["branch", "--show-current"]);
    let refspec = format!("{head}:refs/heads/{branch}");
    git(fixture.work(), &["push", "origin", &refspec]);
    let node = NodeId(9602);
    insert_operation(
        &fixture,
        node,
        forseti::git::DeliveryOperation::Push {
            id: uuid::Uuid::new_v4(),
            commit: head,
            remote: "origin".into(),
            branch: branch.clone(),
            review_ids: Vec::new(),
            completed: false,
        },
    );
    let failing_push = fixture._tools.path().join("recovery-failing-push-git");
    write_failing_git(&failing_push, "push");
    let definition = GitDefinition {
        action: GitAction::Push,
        git_path: failing_push.to_string_lossy().into_owned(),
        ..GitDefinition::default()
    };
    execute_git(&fixture, node, definition.clone()).await.unwrap();
    assert!(matches!(
        operation(&fixture, node),
        forseti::git::DeliveryOperation::Push { completed: true, .. }
    ));
    execute_git(&fixture, node, definition).await.unwrap();
}

#[tokio::test]
async fn started_pr_create_reconciles_marked_candidate_without_create() {
    let fixture = Fixture::new(delivery_workflow()).await;
    let node = NodeId(9603);
    let id = uuid::Uuid::new_v4();
    let commit = git(fixture.work(), &["rev-parse", "HEAD"]);
    let branch = git(fixture.work(), &["branch", "--show-current"]);
    insert_operation(
        &fixture,
        node,
        forseti::git::DeliveryOperation::PullRequestCreate {
            id,
            commit: commit.clone(),
            head: branch,
            base: String::new(),
            review_ids: Vec::new(),
            url: None,
        },
    );
    let gh = fixture._tools.path().join("recovery-gh");
    write_pr_list_gh(
        &gh,
        &fixture.gh_env,
        &commit,
        &format!("<!-- Forseti-Operation: {id} -->"),
    );
    let mut definition = pr_definition(&fixture);
    definition.gh_path = gh.to_string_lossy().into_owned();
    let output = execute_pr(&fixture, node, definition.clone()).await.unwrap();
    assert!(output.diagnostics.iter().any(|line| line.contains("reconciled")));
    assert!(matches!(
        operation(&fixture, node),
        forseti::git::DeliveryOperation::PullRequestCreate { url: Some(_), .. }
    ));
    let log = fixture.gh_log();
    assert!(log.contains("<pr> <list>"), "{log}");
    assert!(!log.contains("<pr> <create>"), "{log}");
    assert_eq!(log.matches("CALL").count(), 1);
    execute_pr(&fixture, node, definition).await.unwrap();
    assert_eq!(fixture.gh_log().matches("CALL").count(), 1);
}

#[tokio::test]
async fn unmarked_pr_candidate_is_not_adopted() {
    let fixture = Fixture::new(delivery_workflow()).await;
    let node = NodeId(9604);
    let id = uuid::Uuid::new_v4();
    let commit = git(fixture.work(), &["rev-parse", "HEAD"]);
    let branch = git(fixture.work(), &["branch", "--show-current"]);
    insert_operation(
        &fixture,
        node,
        forseti::git::DeliveryOperation::PullRequestCreate {
            id,
            commit: commit.clone(),
            head: branch,
            base: String::new(),
            review_ids: Vec::new(),
            url: None,
        },
    );
    let gh = fixture._tools.path().join("unmarked-gh");
    write_pr_list_gh(&gh, &fixture.gh_env, &commit, "unrelated pull request");
    let mut definition = pr_definition(&fixture);
    definition.gh_path = gh.to_string_lossy().into_owned();
    let error = execute_pr(&fixture, node, definition).await.unwrap_err();
    assert!(error.message.contains("unknown"), "{error}");
    assert!(matches!(
        operation(&fixture, node),
        forseti::git::DeliveryOperation::PullRequestCreate { url: None, .. }
    ));
    assert!(!fixture.gh_log().contains("<pr> <create>"));
}

#[tokio::test]
async fn unfinished_comment_is_not_replayed() {
    let fixture = Fixture::new(delivery_workflow()).await;
    let node = NodeId(9605);
    insert_operation(
        &fixture,
        node,
        forseti::git::DeliveryOperation::PullRequestComment {
            id: uuid::Uuid::new_v4(),
            completed: false,
            payload: String::new(),
            diagnostics: Vec::new(),
        },
    );
    let mut definition = pr_definition(&fixture);
    definition.action = GithubPrAction::Comment;
    definition.reference = "1".into();
    definition.body = "comment".into();
    let error = execute_pr(&fixture, node, definition).await.unwrap_err();
    assert!(error.message.contains("comment outcome is unknown"), "{error}");
    assert_eq!(fixture.gh_log(), "");
}

#[tokio::test]
async fn completed_comment_recovers_original_output() {
    let fixture = Fixture::new(delivery_workflow()).await;
    let node = NodeId(9606);
    let mut definition = pr_definition(&fixture);
    definition.action = GithubPrAction::Comment;
    definition.reference = "1".into();
    definition.body = "comment".into();

    let first = execute_pr(&fixture, node, definition.clone()).await.unwrap();
    let recovered = execute_pr(&fixture, node, definition).await.unwrap();
    assert_eq!(output_text(&first), "{}\n");
    assert_eq!(output_text(&recovered), output_text(&first));
    assert_eq!(fixture.gh_log().matches("CALL").count(), 1);
}

#[tokio::test]
async fn pr_create_uses_configured_git_path() {
    let fixture = Fixture::new(delivery_workflow()).await;
    let node = NodeId(9607);
    let log = fixture
        ._tools
        .path()
        .join("custom-git.log")
        .to_string_lossy()
        .into_owned();
    let wrapper = fixture._tools.path().join("custom-git");
    let script = format!(
        "#!/bin/sh\n\
         printf 'CALL' >> \"{log}\"\n\
         for arg in \"$@\"; do printf ' <%s>' \"$arg\" >> \"{log}\"; done\n\
         printf '\\n' >> \"{log}\"\n\
         exec git \"$@\"\n"
    );
    std::fs::write(&wrapper, script).unwrap();
    let mut permissions = std::fs::metadata(&wrapper).unwrap().permissions();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        permissions.set_mode(0o755);
        std::fs::set_permissions(&wrapper, permissions).unwrap();
    }
    let mut definition = pr_definition(&fixture);
    definition.git_path = wrapper.to_string_lossy().into_owned();

    let output = execute_pr(&fixture, node, definition).await.unwrap();
    assert_eq!(output_text(&output), "https://example.test/pr/1\n");
    let log = std::fs::read_to_string(log).unwrap();
    assert!(log.contains("<rev-parse>"), "{log}");
    assert!(log.contains("<HEAD>"), "{log}");
    assert!(fixture.gh_log().contains("<pr> <create>"));
}
