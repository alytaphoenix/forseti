use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use crate::{
    dispatch::RunServices,
    model::{
        AgentMember, AgentMode, GroupFlow, GroupId, NodeId, NodeKind, ReviewMode,
        ReviewRequirements, ReviewerKind, RunId, StartPolicy, TaskId,
    },
    run::{PendingAgentGroup, RunStatus, RunStep, Runner},
    store::{CallStatus, RunLifecycle, RunRecord, Store, StoreError},
    task::{GroupRecord, GroupStatus, MessageAuthor, TaskMessage, TaskRecord, TaskStage, now_ms},
};

#[derive(Debug, thiserror::Error)]
pub enum ExternalError {
    #[error("{0}")]
    Store(#[from] StoreError),
    #[error("{0}")]
    Invalid(String),
    #[error("revision conflict; refresh and retry")]
    Conflict,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PumpResult {
    WaitingForHuman,
    WaitingForAgents,
    WaitingForTasks,
    InProgress,
    Finished(RunLifecycle),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DelegateSpec {
    pub title: String,
    pub instructions: String,
    pub agent_ids: Vec<String>,
    pub flow: GroupFlow,
    pub start: StartPolicy,
    pub reviews: ReviewRequirements,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct GroupMemberResult {
    pub agent_id: String,
    pub task_id: TaskId,
    pub result: Result<String, String>,
    pub index: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct GroupResult {
    pub group_id: GroupId,
    pub status: GroupStatus,
    pub members: Vec<GroupMemberResult>,
}

pub struct ExternalRuntime {
    pub store: Arc<Store>,
    pub services: RunServices,
    owner_id: uuid::Uuid,
    pump_lock: tokio::sync::Mutex<()>,
}

impl ExternalRuntime {
    pub fn new(store: Arc<Store>, services: RunServices) -> Self {
        Self {
            store,
            services,
            owner_id: uuid::Uuid::new_v4(),
            pump_lock: tokio::sync::Mutex::new(()),
        }
    }

    pub async fn pump(&self, run_id: RunId) -> Result<PumpResult, ExternalError> {
        let _pump_guard = self.pump_lock.lock().await;
        let Some(lease) = self.acquire_lease(run_id)? else {
            let run = self.store.load_run(run_id)?;
            if run.lifecycle != RunLifecycle::Active {
                self.post_terminal_replies(&run)?;
                return Ok(PumpResult::Finished(run.lifecycle));
            }
            return Ok(PumpResult::InProgress);
        };
        let result = self.pump_locked(run_id).await;
        drop(lease);
        result
    }

    async fn pump_locked(&self, run_id: RunId) -> Result<PumpResult, ExternalError> {
        for _ in 0..256 {
            let mut run = self.store.load_run(run_id)?;
            match run.lifecycle {
                RunLifecycle::Active => {}
                other => {
                    self.post_terminal_replies(&run)?;
                    return Ok(PumpResult::Finished(other));
                }
            }
            let Some(mut runner) = run.external_runner.clone() else {
                return Err(ExternalError::Invalid("run has no external runner".into()));
            };
            if runner.reset_stale_nodes(30_000) {
                self.save_runner(&run, runner)?;
                continue;
            }
            if let Some(pending) = runner.pending_agents().cloned() {
                run = self.sync_group(&run, &pending)?;
                if self.advance_groups(run_id)? {
                    continue;
                }
                if let Some(group) = self.store.load_group(pending.group_id).ok() {
                    if group.status.is_terminal() {
                        let results = self
                            .ordered_results(&group)?
                            .into_iter()
                            .map(|member| (member.task_id, member.result))
                            .collect();
                        if !runner.complete_group(pending.node_id, pending.group_id, results) {
                            return Err(ExternalError::Invalid(
                                "runner rejected group completion".into(),
                            ));
                        }
                        self.save_runner(&run, runner)?;
                        continue;
                    }
                }
                return Ok(if group_deferred(&self.store, pending.group_id)? {
                    PumpResult::WaitingForTasks
                } else {
                    PumpResult::WaitingForAgents
                });
            }
            if self.advance_groups(run_id)? {
                continue;
            }
            let step = runner.next_step(&self.services);
            match step {
                RunStep::Execute(execution) => {
                    self.save_runner(&run, runner)?;
                    let id = execution.node_id;
                    let store = self.store.clone();
                    let mut execution = Box::pin(execution.execute(&store));
                    let mut last_renewal = Instant::now();
                    let result = loop {
                        tokio::select! {
                            result = &mut execution => break result,
                            _ = tokio::time::sleep(Duration::from_millis(100)) => {
                                let current = self.store.load_run(run_id)?;
                                if current.lifecycle != RunLifecycle::Active {
                                    self.post_terminal_replies(&current)?;
                                    return Ok(PumpResult::Finished(current.lifecycle));
                                }
                                if current.lease_owner != Some(self.owner_id) || current.lease_until_ms <= now_ms() {
                                    return Err(ExternalError::Conflict);
                                }
                                if last_renewal.elapsed() >= Duration::from_secs(10) {
                                    self.renew_lease(run_id)?;
                                    last_renewal = Instant::now();
                                }
                            }
                        }
                    };
                    let current = self.store.load_run(run_id)?;
                    if current.lifecycle != RunLifecycle::Active {
                        self.post_terminal_replies(&current)?;
                        return Ok(PumpResult::Finished(current.lifecycle));
                    }
                    if current.lease_owner != Some(self.owner_id)
                        || current.lease_until_ms <= now_ms()
                    {
                        return Err(ExternalError::Conflict);
                    }
                    match self.store.update_run(run_id, current.revision, |run| {
                        if run.lifecycle != RunLifecycle::Active
                            || run.lease_owner != Some(self.owner_id)
                            || run.lease_until_ms <= now_ms()
                        {
                            return Err(StoreError::Conflict);
                        }
                        let runner = run
                            .external_runner
                            .as_mut()
                            .ok_or_else(|| StoreError::Invalid("missing runner".into()))?;
                        if !runner.complete(id, result) {
                            return Err(StoreError::Conflict);
                        }
                        Ok(())
                    }) {
                        Ok(_) => {}
                        Err(StoreError::Conflict) => return Err(ExternalError::Conflict),
                        Err(error) => return Err(error.into()),
                    }
                }
                RunStep::WaitForHuman(pending) => {
                    self.save_runner(&run, runner)?;
                    let _ = pending;
                    return Ok(PumpResult::WaitingForHuman);
                }
                RunStep::WaitForAgents(pending) => {
                    run = self.sync_group(&run, &pending)?;
                    self.save_runner(&run, runner)?;
                }
                RunStep::Finished(status) => {
                    let nonterminal = self
                        .store
                        .list_groups(run_id)?
                        .into_iter()
                        .any(|group| !group.status.is_terminal());
                    if nonterminal {
                        return Ok(PumpResult::WaitingForTasks);
                    }
                    let lifecycle = match status {
                        RunStatus::Failed => RunLifecycle::Failed,
                        RunStatus::Cancelled => RunLifecycle::Cancelled,
                        RunStatus::Completed => RunLifecycle::Completed,
                        _ => RunLifecycle::Active,
                    };
                    if lifecycle != RunLifecycle::Active {
                        let terminal = match self.store.update_run(run_id, run.revision, |run| {
                            if run.lifecycle != RunLifecycle::Active
                                || run.lease_owner != Some(self.owner_id)
                                || run.lease_until_ms <= now_ms()
                            {
                                return Err(StoreError::Conflict);
                            }
                            run.lifecycle = lifecycle;
                            Ok(())
                        }) {
                            Ok(run) => run,
                            Err(StoreError::Conflict) => return Err(ExternalError::Conflict),
                            Err(error) => return Err(error.into()),
                        };
                        self.post_terminal_replies(&terminal)?;
                        return Ok(PumpResult::Finished(lifecycle));
                    }
                    return Ok(PumpResult::InProgress);
                }
            }
        }
        let run = self.store.load_run(run_id)?;
        Err(ExternalError::Invalid(format!(
            "pump exceeded 256 transitions at run revision {}",
            run.revision
        )))
    }

    pub async fn complete_task(
        &self,
        task_id: TaskId,
        text: &str,
    ) -> Result<TaskRecord, ExternalError> {
        if text.trim().is_empty() {
            return Err(ExternalError::Invalid(
                "completion must not be empty".into(),
            ));
        }
        if text.len() > 1024 * 1024 {
            return Err(ExternalError::Invalid("completion exceeds 1 MiB".into()));
        }
        let task = self.store.load_task(task_id)?;
        if task.stage == TaskStage::Succeeded {
            if task.result.as_deref() == Some(text) {
                return Ok(task);
            }
            return Err(ExternalError::Invalid(
                "task already completed with different text".into(),
            ));
        }
        if task.stage != TaskStage::Active {
            return Err(ExternalError::Invalid("task is not active".into()));
        }
        if task.reviews.plan == ReviewMode::Required {
            let approved = task
                .current_plan
                .map(|id| self.store.load_review(id))
                .transpose()?
                .is_some_and(|review| review.status == crate::review::ReviewStatus::Approved);
            if !approved {
                return Err(ExternalError::Invalid(
                    "plan review must be approved before completion".into(),
                ));
            }
        }
        if task.reviews.diff == ReviewMode::Required {
            let current = task
                .current_diff
                .map(|id| self.store.load_review(id))
                .transpose()?;
            let approved_raw = match current.as_ref().map(|review| &review.content) {
                Some(crate::review::ReviewContent::Diff(snapshot))
                    if current.as_ref().is_some_and(|review| {
                        review.status == crate::review::ReviewStatus::Approved
                    }) =>
                {
                    Some(snapshot.raw.clone())
                }
                _ => None,
            };
            let run = self.store.load_run(task.run_id)?;
            let latest = crate::review::capture_diff(&run.working_dir)?;
            if approved_raw.as_deref() != Some(latest.raw.as_str()) {
                let mut updated = task.clone();
                updated.pending_final_text = Some(text.to_owned());
                self.store.update_task(task_id, task.revision, |task| {
                    task.pending_final_text = Some(text.to_owned());
                    Ok(())
                })?;
                crate::review::submit_diff(&self.store, task_id, &run)?;
                self.pump(task.run_id).await?;
                return self.store.load_task(task_id).map_err(Into::into);
            }
        }
        let updated = self.store.update_task(task_id, task.revision, |task| {
            task.stage = TaskStage::Succeeded;
            task.result = Some(text.to_owned());
            task.pending_final_text = None;
            task.messages.push(TaskMessage {
                author: MessageAuthor::Agent,
                body: text.to_owned(),
                timestamp_ms: now_ms(),
                review_id: None,
            });
            Ok(())
        })?;
        self.store.record_event(
            updated.run_id,
            Some(updated.id),
            Some(updated.agent_id.clone()),
            None,
            "task_completed",
            format!("{} bytes", text.len()),
        )?;
        self.advance_task_group(updated.group_id)?;
        self.pump(updated.run_id).await?;
        Ok(updated)
    }

    pub async fn fail_task(
        &self,
        task_id: TaskId,
        error: &str,
    ) -> Result<TaskRecord, ExternalError> {
        if error.trim().is_empty() {
            return Err(ExternalError::Invalid("error must not be empty".into()));
        }
        if error.len() > 65_536 {
            return Err(ExternalError::Invalid("error exceeds 65536 bytes".into()));
        }
        let task = self.store.load_task(task_id)?;
        if task.stage.is_terminal() {
            return Err(ExternalError::Invalid("task is terminal".into()));
        }
        let updated = self.store.update_task(task_id, task.revision, |task| {
            task.stage = TaskStage::Failed;
            task.error = Some(error.to_owned());
            task.messages.push(TaskMessage {
                author: MessageAuthor::Agent,
                body: format!("Failed: {error}"),
                timestamp_ms: now_ms(),
                review_id: None,
            });
            Ok(())
        })?;
        self.store.record_event(
            updated.run_id,
            Some(updated.id),
            Some(updated.agent_id.clone()),
            None,
            "task_failed",
            error.to_owned(),
        )?;
        self.advance_task_group(updated.group_id)?;
        self.pump(updated.run_id).await?;
        Ok(updated)
    }

    pub async fn resolve_human(
        &self,
        run_id: RunId,
        node_id: NodeId,
        approved: bool,
        answers: BTreeMap<String, String>,
    ) -> Result<PumpResult, ExternalError> {
        let run = self.store.load_run(run_id)?;
        let updated = self.store.update_run(run_id, run.revision, |run| {
            let runner = run
                .external_runner
                .as_mut()
                .ok_or_else(|| StoreError::Invalid("missing runner".into()))?;
            if !runner.resolve_human(node_id, approved, answers.clone()) {
                return Err(StoreError::Conflict);
            }
            Ok(())
        })?;
        let _ = updated;
        self.pump(run_id).await
    }

    pub async fn resolve_review(
        &self,
        run_id: RunId,
        task_id: TaskId,
        review_id: crate::review::ReviewId,
        approved: bool,
        note: &str,
    ) -> Result<(), ExternalError> {
        let resolution = crate::review::resolve(&self.store, task_id, review_id, approved, note)?;
        if let crate::review::ReviewResolution::Complete(text) = resolution {
            let task = self.store.load_task(task_id)?;
            if task.stage == TaskStage::Active {
                self.complete_task(task_id, &text).await?;
            }
        }
        self.pump(run_id).await?;
        Ok(())
    }

    pub async fn resolve_agent_review(
        &self,
        run_id: RunId,
        task_id: TaskId,
        review_id: crate::review::ReviewId,
        agent_id: &str,
        approved: bool,
        note: &str,
    ) -> Result<(), ExternalError> {
        let task = self.store.load_task(task_id)?;
        if task.run_id != run_id {
            return Err(ExternalError::Invalid("review is not part of this run".into()));
        }
        let resolution = crate::review::resolve_agent(
            &self.store,
            task_id,
            review_id,
            agent_id,
            approved,
            note,
        )?;
        if let crate::review::ReviewResolution::Complete(text) = resolution {
            let task = self.store.load_task(task_id)?;
            if task.stage == TaskStage::Active {
                self.complete_task(task_id, &text).await?;
            }
        }
        self.pump(run_id).await?;
        Ok(())
    }

    pub async fn delegate(
        &self,
        run_id: RunId,
        parent_task_id: Option<TaskId>,
        spec: DelegateSpec,
    ) -> Result<GroupId, ExternalError> {
        if spec.title.trim().is_empty() || spec.instructions.trim().is_empty() {
            return Err(ExternalError::Invalid(
                "title and instructions must not be empty".into(),
            ));
        }
        if spec.agent_ids.is_empty() || spec.agent_ids.len() > 32 {
            return Err(ExternalError::Invalid(
                "delegation requires 1 to 32 agents".into(),
            ));
        }
        let run = self.store.load_run(run_id)?;
        if run.lifecycle != RunLifecycle::Active {
            return Err(ExternalError::Invalid("run is not active".into()));
        }
        let parent = parent_task_id
            .map(|id| self.store.load_task(id))
            .transpose()?;
        if let Some(coordinator_id) = run.workflow.orchestrator_id() {
            let coordinator_agent_id = match &run.workflow.nodes[&coordinator_id].kind {
                NodeKind::Agent(agent) => &agent.agent_id,
                _ => unreachable!("orchestrator node is an Agent"),
            };
            let Some(parent) = &parent else {
                return Err(ExternalError::Invalid(
                    "only the orchestrator may delegate".into(),
                ));
            };
            if parent.run_id != run_id
                || parent.stage != TaskStage::Active
                || parent.agent_id.as_str() != coordinator_agent_id.as_str()
            {
                return Err(ExternalError::Invalid(
                    "only the orchestrator may delegate".into(),
                ));
            }
            if spec
                .agent_ids
                .iter()
                .any(|agent_id| agent_id == coordinator_agent_id)
            {
                return Err(ExternalError::Invalid(
                    "orchestrator cannot be a delegation worker".into(),
                ));
            }
        }
        if let Some(parent) = &parent {
            if parent.run_id != run_id || parent.stage != TaskStage::Active {
                return Err(ExternalError::Invalid("parent task is not active".into()));
            }
        }
        let depth = parent.as_ref().map(|task| task.depth + 1).unwrap_or(0);
        if depth > run.workflow.policy.max_delegation_depth {
            return Err(ExternalError::Invalid(
                "delegation depth limit reached".into(),
            ));
        }
        let reviews = parent
            .as_ref()
            .map(|task| task.reviews.clone())
            .unwrap_or(spec.reviews);
        let catalog = agent_catalog(&run)?;
        let inputs = parent
            .as_ref()
            .map(|task| task.inputs.clone())
            .unwrap_or_default();
        let mut group = GroupRecord::new(
            run_id,
            None,
            parent_task_id,
            spec.title.trim().to_owned(),
            spec.flow,
            spec.start,
        );
        let mut tasks = Vec::new();
        for agent_id in &spec.agent_ids {
            let tools = catalog
                .get(agent_id)
                .ok_or_else(|| {
                    ExternalError::Invalid(format!("unknown external agent: {agent_id}"))
                })?
                .clone();
            let task = TaskRecord::new(
                group.id,
                run_id,
                None,
                parent_task_id,
                depth,
                agent_id.clone(),
                spec.title.trim().to_owned(),
                spec.instructions.trim().to_owned(),
                inputs.clone(),
                tools,
                reviews.clone(),
            );
            group.member_task_ids.push(task.id);
            tasks.push(task);
        }
        let mut inserted = false;
        for _ in 0..16 {
            let current = self.store.load_run(run_id)?;
            match self.store.insert_group_with_tasks(
                run_id,
                current.revision,
                Some(current.workflow.policy.max_tasks_per_run),
                &group,
                &tasks,
            ) {
                Ok(_) => {
                    inserted = true;
                    break;
                }
                Err(StoreError::Conflict) => continue,
                Err(error) => return Err(error.into()),
            }
        }
        if !inserted {
            return Err(ExternalError::Conflict);
        }
        self.store.record_event(
            run_id,
            parent_task_id,
            parent.as_ref().map(|task| task.agent_id.clone()),
            None,
            "delegation_created",
            format!("{} members", tasks.len()),
        )?;
        self.pump(run_id).await?;
        Ok(group.id)
    }

    pub async fn start_group(
        &self,
        run_id: RunId,
        parent_task_id: Option<TaskId>,
        group_id: GroupId,
    ) -> Result<(), ExternalError> {
        let group = self.store.load_group(group_id)?;
        if group.run_id != run_id || group.parent_task_id != parent_task_id {
            return Err(ExternalError::Invalid("group is not a direct child".into()));
        }
        if group.status != GroupStatus::Deferred {
            return Err(ExternalError::Invalid("group is not deferred".into()));
        }
        self.store.update_group(group_id, group.revision, |group| {
            group.status = GroupStatus::Active;
            Ok(())
        })?;
        self.activate_members(group_id)?;
        self.store.record_event(
            run_id,
            parent_task_id,
            None,
            None,
            "group_started",
            group_id.0.to_string(),
        )?;
        self.pump(run_id).await?;
        Ok(())
    }

    pub async fn collect_group(
        &self,
        run_id: RunId,
        parent_task_id: Option<TaskId>,
        group_id: GroupId,
        wait: bool,
    ) -> Result<GroupResult, ExternalError> {
        let group = self.store.load_group(group_id)?;
        if group.run_id != run_id || group.parent_task_id != parent_task_id {
            return Err(ExternalError::Invalid("group is not a direct child".into()));
        }
        if wait {
            if let Some(parent_id) = parent_task_id {
                let parent = self.store.load_task(parent_id)?;
                let tasks = self.store.list_tasks(run_id)?;
                if group.member_task_ids.iter().any(|id| {
                    tasks.iter().any(|task| {
                        task.id == *id
                            && task.agent_id == parent.agent_id
                            && !task.stage.is_terminal()
                    })
                }) {
                    return Err(ExternalError::Invalid(
                        "self-assigned children require wait=false".into(),
                    ));
                }
            }
            loop {
                self.pump(run_id).await?;
                let group = self.store.load_group(group_id)?;
                if group.status.is_terminal() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
        }
        let group = self.store.load_group(group_id)?;
        self.store.record_event(
            run_id,
            parent_task_id,
            None,
            None,
            "group_collected",
            format!("{} · {:?}", group_id.0, group.status),
        )?;
        Ok(GroupResult {
            group_id,
            status: group.status,
            members: self.ordered_results(&group)?,
        })
    }

    pub async fn cancel(&self, run_id: RunId) -> Result<(), ExternalError> {
        cancel_tree(&self.store, run_id)
    }

    pub fn recover(&self, run_id: RunId) -> Result<(), ExternalError> {
        let run = self.store.load_run(run_id)?;
        if run.lifecycle != RunLifecycle::Active {
            self.post_terminal_replies(&run)?;
            if run.lifecycle == RunLifecycle::Cancelled {
                match cancel_tree(&self.store, run_id) {
                    Ok(()) => {}
                    Err(ExternalError::Conflict)
                    | Err(ExternalError::Store(StoreError::Conflict)) => {}
                    Err(error) => return Err(error),
                }
            }
            return Ok(());
        }
        let now = now_ms();
        for call in self.store.list_calls(run_id)? {
            if call.status == CallStatus::Running
                && call
                    .heartbeat_at_ms
                    .is_none_or(|heartbeat| now.saturating_sub(heartbeat) > 5_000)
            {
                self.store.update_call(call.id, |call| {
                    if call.status == CallStatus::Running {
                        call.status = CallStatus::Interrupted;
                        call.result = Some(crate::tool::CommandResult {
                            content: "broker stopped while tool was running; outcome is unknown"
                                .into(),
                            is_error: true,
                            duration: Duration::ZERO,
                        });
                    }
                    Ok(())
                })?;
                if matches!(&call.tool, crate::model::AgentTool::Workflow(_)) {
                    let children = self
                        .store
                        .list_runs()?
                        .into_iter()
                        .filter(|record| {
                            record.lifecycle == RunLifecycle::Active
                                && record.parent.is_some_and(|parent| {
                                    parent.run_id == run_id && parent.call_id == call.id
                                })
                        })
                        .map(|record| record.id)
                        .collect::<Vec<_>>();
                    for child_id in children {
                        cancel_tree(&self.store, child_id)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn post_terminal_replies(&self, run: &RunRecord) -> Result<(), ExternalError> {
        if run.lifecycle != RunLifecycle::Active
            && let Some(runner) = run.external_runner.clone()
        {
            self.store.post_run_replies(run.id, &runner)?;
        }
        Ok(())
    }

    fn renew_lease(&self, run_id: RunId) -> Result<(), ExternalError> {
        for _ in 0..4 {
            let run = self.store.load_run(run_id)?;
            if run.lifecycle != RunLifecycle::Active
                || run.lease_owner != Some(self.owner_id)
                || run.lease_until_ms <= now_ms()
            {
                return Err(ExternalError::Conflict);
            }
            match self.store.update_run(run_id, run.revision, |run| {
                if run.lifecycle != RunLifecycle::Active
                    || run.lease_owner != Some(self.owner_id)
                    || run.lease_until_ms <= now_ms()
                {
                    return Err(StoreError::Conflict);
                }
                run.lease_until_ms = now_ms().saturating_add(60_000);
                Ok(())
            }) {
                Ok(_) => return Ok(()),
                Err(StoreError::Conflict) => continue,
                Err(error) => return Err(error.into()),
            }
        }
        Err(ExternalError::Conflict)
    }

    fn save_runner(&self, run: &RunRecord, runner: Runner) -> Result<RunRecord, ExternalError> {
        Ok(self.store.update_run(run.id, run.revision, |record| {
            record.external_runner = Some(runner);
            Ok(())
        })?)
    }

    fn sync_group(
        &self,
        run: &RunRecord,
        pending: &PendingAgentGroup,
    ) -> Result<RunRecord, ExternalError> {
        let mut synced_run = run.clone();
        let mut group = GroupRecord::new(
            run.id,
            Some(pending.node_id),
            None,
            pending.title.clone(),
            pending.flow,
            pending.start,
        );
        group.id = pending.group_id;
        let mut tasks = Vec::new();
        for member in &pending.members {
            let mut task = TaskRecord::new(
                pending.group_id,
                run.id,
                Some(pending.node_id),
                None,
                0,
                member.agent_id.clone(),
                pending.title.clone(),
                member.instructions.clone(),
                member.values.clone(),
                member.tools.clone(),
                member.reviews.clone(),
            );
            task.id = member.task_id;
            group.member_task_ids.push(task.id);
            tasks.push(task);
        }
        let mut inserted = false;
        for _ in 0..16 {
            let current = self.store.load_run(run.id)?;
            match self
                .store
                .insert_group_with_tasks(run.id, current.revision, None, &group, &tasks)
            {
                Ok(updated) => {
                    synced_run = updated;
                    inserted = true;
                    break;
                }
                Err(StoreError::Conflict) => continue,
                Err(error) => return Err(error.into()),
            }
        }
        if !inserted {
            return Err(ExternalError::Conflict);
        }
        self.advance_task_group(group.id)?;
        Ok(synced_run)
    }

    fn activate_members(&self, group_id: GroupId) -> Result<(), ExternalError> {
        let group = self.store.load_group(group_id)?;
        if group.status != GroupStatus::Active {
            return Ok(());
        }
        let tasks = self.store.list_tasks(group.run_id)?;
        let ordered = group
            .member_task_ids
            .iter()
            .filter_map(|id| tasks.iter().find(|task| task.id == *id))
            .collect::<Vec<_>>();
        let active_limit = match group.flow {
            GroupFlow::Parallel => ordered.len(),
            GroupFlow::Sequential => ordered
                .iter()
                .position(|task| !task.stage.is_terminal())
                .map(|index| index + 1)
                .unwrap_or(0),
        };
        for task in ordered.iter().take(active_limit) {
            if task.stage == TaskStage::Deferred {
                self.store.update_task(task.id, task.revision, |task| {
                    task.stage = TaskStage::Active;
                    Ok(())
                })?;
            }
        }
        Ok(())
    }

    fn advance_task_group(&self, group_id: GroupId) -> Result<(), ExternalError> {
        let group = self.store.load_group(group_id)?;
        if group.status == GroupStatus::Deferred {
            return Ok(());
        }
        if group.status == GroupStatus::Active {
            self.activate_members(group_id)?;
        }
        let group = self.store.load_group(group_id)?;
        let tasks = self.store.list_tasks(group.run_id)?;
        let all_terminal = group.member_task_ids.iter().all(|id| {
            tasks
                .iter()
                .find(|task| task.id == *id)
                .is_some_and(|task| task.stage.is_terminal())
        });
        if all_terminal && group.status == GroupStatus::Active {
            let failed = group.member_task_ids.iter().any(|id| {
                tasks
                    .iter()
                    .find(|task| task.id == *id)
                    .is_some_and(|task| task.stage == TaskStage::Failed)
            });
            self.store.update_group(group_id, group.revision, |group| {
                group.status = if failed {
                    GroupStatus::Failed
                } else {
                    GroupStatus::Completed
                };
                Ok(())
            })?;
        }
        Ok(())
    }

    fn advance_groups(&self, run_id: RunId) -> Result<bool, ExternalError> {
        let mut changed = false;
        let now = now_ms();
        for group in self.store.list_groups(run_id)? {
            if group.status == GroupStatus::Deferred {
                let due = match group.start {
                    StartPolicy::Immediate => true,
                    StartPolicy::Manual => false,
                    StartPolicy::ScheduledAt(unix_ms) => unix_ms <= now as i64,
                };
                if due {
                    self.store.update_group(group.id, group.revision, |group| {
                        group.status = GroupStatus::Active;
                        Ok(())
                    })?;
                    self.activate_members(group.id)?;
                    self.store.record_event(
                        run_id,
                        group.parent_task_id,
                        None,
                        None,
                        "group_activated",
                        group.id.0.to_string(),
                    )?;
                    changed = true;
                }
            } else if group.status == GroupStatus::Active {
                self.advance_task_group(group.id)?;
            }
        }
        Ok(changed)
    }

    fn ordered_results(
        &self,
        group: &GroupRecord,
    ) -> Result<Vec<GroupMemberResult>, ExternalError> {
        let tasks = self.store.list_tasks(group.run_id)?;
        group
            .member_task_ids
            .iter()
            .enumerate()
            .map(|(index, id)| {
                let task = tasks
                    .iter()
                    .find(|task| task.id == *id)
                    .ok_or_else(|| ExternalError::Invalid("group task is missing".into()))?;
                Ok(GroupMemberResult {
                    agent_id: task.agent_id.clone(),
                    task_id: task.id,
                    result: if task.stage == TaskStage::Succeeded {
                        Ok(task.result.clone().unwrap_or_default())
                    } else if let Some(error) = &task.error {
                        Err(error.clone())
                    } else {
                        Err(format!("task is {:?}", task.stage))
                    },
                    index,
                })
            })
            .collect()
    }
}

impl ExternalRuntime {
    fn acquire_lease(&self, run_id: RunId) -> Result<Option<PumpLease>, ExternalError> {
        let now = now_ms();
        for _ in 0..16 {
            let run = self.store.load_run(run_id)?;
            if run.lifecycle != RunLifecycle::Active {
                return Ok(None);
            }
            if run
                .lease_owner
                .is_some_and(|owner| owner != self.owner_id && run.lease_until_ms > now)
            {
                return Ok(None);
            }
            match self.store.update_run(run_id, run.revision, |run| {
                let now = now_ms();
                if run
                    .lease_owner
                    .is_some_and(|owner| owner != self.owner_id && run.lease_until_ms > now)
                {
                    return Err(StoreError::Invalid("runtime lease held".into()));
                }
                run.lease_owner = Some(self.owner_id);
                run.lease_until_ms = now + 60_000;
                Ok(())
            }) {
                Ok(_) => {
                    return Ok(Some(PumpLease {
                        store: self.store.clone(),
                        run_id,
                        owner_id: self.owner_id,
                    }));
                }
                Err(StoreError::Invalid(message)) if message.contains("lease held") => {
                    return Ok(None);
                }
                Err(StoreError::Conflict) => continue,
                Err(error) => return Err(error.into()),
            }
        }
        Err(ExternalError::Conflict)
    }
}

pub(crate) fn cancel_tree(store: &Store, run_id: RunId) -> Result<(), ExternalError> {
    cancel_tree_visited(store, run_id, &mut std::collections::BTreeSet::new())
}

fn cancel_tree_visited(
    store: &Store,
    run_id: RunId,
    visited: &mut std::collections::BTreeSet<RunId>,
) -> Result<(), ExternalError> {
    if !visited.insert(run_id) {
        return Ok(());
    }
    let children = store
        .list_runs()?
        .into_iter()
        .filter(|record| record.parent.is_some_and(|parent| parent.run_id == run_id))
        .map(|record| record.id)
        .collect::<Vec<_>>();
    for child_id in children {
        cancel_tree_visited(store, child_id, visited)?;
    }
    let run = store.load_run(run_id)?;
    if run.lifecycle == RunLifecycle::Active {
        store.update_run(run_id, run.revision, |run| {
            if run.lifecycle != RunLifecycle::Active {
                return Ok(());
            }
            run.lifecycle = RunLifecycle::Cancelled;
            if let Some(runner) = run.external_runner.as_mut() {
                runner.cancel();
            }
            Ok(())
        })?;
    }
    for task in store.list_tasks(run_id)? {
        store.update_task(task.id, task.revision, |task| {
            if !task.stage.is_terminal() {
                task.stage = TaskStage::Cancelled;
            }
            Ok(())
        })?;
    }
    for group in store.list_groups(run_id)? {
        store.update_group(group.id, group.revision, |group| {
            if !group.status.is_terminal() {
                group.status = GroupStatus::Cancelled;
            }
            Ok(())
        })?;
    }
    for call in store.list_calls(run_id)? {
        if matches!(
            call.status,
            CallStatus::PendingApproval | CallStatus::Approved | CallStatus::Running
        ) {
            store.update_call(call.id, |call| {
                if matches!(
                    call.status,
                    CallStatus::PendingApproval | CallStatus::Approved | CallStatus::Running
                ) {
                    call.status = CallStatus::Cancelled;
                }
                Ok(())
            })?;
        }
    }
    for approval in store.list_approvals(run_id)? {
        store.update_approval(approval.id, approval.revision, |approval| {
            if approval.status == crate::store::ApprovalStatus::Pending {
                approval.status = crate::store::ApprovalStatus::Cancelled;
                approval.resolved_at_ms = Some(now_ms());
            }
            Ok(())
        })?;
    }
    Ok(())
}

#[derive(Debug)]
struct PumpLease {
    store: Arc<Store>,
    run_id: RunId,
    owner_id: uuid::Uuid,
}

impl Drop for PumpLease {
    fn drop(&mut self) {
        for _ in 0..4 {
            let Ok(run) = self.store.load_run(self.run_id) else {
                return;
            };
            if run.lease_owner != Some(self.owner_id) {
                return;
            }
            match self.store.update_run(self.run_id, run.revision, |run| {
                if run.lease_owner == Some(self.owner_id) {
                    run.lease_owner = None;
                    run.lease_until_ms = 0;
                }
                Ok(())
            }) {
                Ok(_) => return,
                Err(StoreError::Conflict) => continue,
                Err(_) => return,
            }
        }
    }
}

fn group_deferred(store: &Store, group_id: GroupId) -> Result<bool, ExternalError> {
    Ok(store.load_group(group_id)?.status == GroupStatus::Deferred)
}

pub fn agent_catalog(
    run: &RunRecord,
) -> Result<std::collections::BTreeMap<String, Vec<crate::model::AgentTool>>, ExternalError> {
    let mut catalog: std::collections::BTreeMap<String, Vec<crate::model::AgentTool>> =
        std::collections::BTreeMap::new();
    let mut external_agents = 0;
    let mut embedded_agents = 0;
    for node in run.workflow.nodes.values() {
        match &node.kind {
            crate::model::NodeKind::Agent(agent) => match agent.mode {
                AgentMode::Embedded => embedded_agents += 1,
                AgentMode::External | AgentMode::Orchestrator => {
                    external_agents += 1;
                    let tools = connected_tools(&run.workflow, node.id);
                    merge_catalog(&mut catalog, &agent.agent_id, tools)?;
                }
            },
            crate::model::NodeKind::AgentGroup(group) => {
                external_agents += 1;
                let tools = connected_tools(&run.workflow, node.id);
                for member in &group.members {
                    merge_catalog(&mut catalog, &member.agent_id, tools.clone())?;
                }
            }
            _ => {}
        }
    }
    if external_agents == 0 {
        return Err(ExternalError::Invalid(
            "external runs require at least one external agent".into(),
        ));
    }
    if embedded_agents > 0 {
        return Err(ExternalError::Invalid(
            "external runs require every Agent node to use External or Orchestrator mode".into(),
        ));
    }
    Ok(catalog)
}

fn merge_catalog(
    catalog: &mut std::collections::BTreeMap<String, Vec<crate::model::AgentTool>>,
    agent_id: &str,
    tools: Vec<crate::model::AgentTool>,
) -> Result<(), ExternalError> {
    let entry = catalog.entry(agent_id.to_owned()).or_default();
    for tool in tools {
        if let Some(existing) = entry
            .iter()
            .find(|candidate| candidate.name() == tool.name())
        {
            if existing != &tool {
                return Err(ExternalError::Invalid(format!(
                    "agent {agent_id} has conflicting tool {}",
                    tool.name()
                )));
            }
        } else {
            entry.push(tool);
        }
    }
    Ok(())
}

pub fn connected_tools(
    workflow: &crate::model::Workflow,
    node_id: NodeId,
) -> Vec<crate::model::AgentTool> {
    let mut tools = workflow
        .edges
        .iter()
        .filter(|edge| edge.to == node_id && edge.to_port == crate::model::PortId::Tools)
        .filter_map(|edge| workflow.nodes.get(&edge.from))
        .filter_map(|node| node.kind.agent_tool())
        .collect::<Vec<_>>();
    tools.sort_by(|left, right| left.name().cmp(&right.name()));
    tools
}

pub fn has_external_nodes(workflow: &crate::model::Workflow) -> bool {
    workflow.nodes.values().any(|node| match &node.kind {
        crate::model::NodeKind::Agent(agent) => {
            matches!(agent.mode, AgentMode::External | AgentMode::Orchestrator)
        }
        crate::model::NodeKind::AgentGroup(_) => true,
        _ => false,
    })
}

pub fn is_orchestrator(run: &RunRecord, agent_id: &str) -> bool {
    let Some(coordinator_id) = run.workflow.orchestrator_id() else {
        return false;
    };
    run.workflow.nodes.get(&coordinator_id).is_some_and(|node| {
        matches!(&node.kind, NodeKind::Agent(agent) if agent.mode == AgentMode::Orchestrator && agent.agent_id == agent_id)
    })
}

pub fn orchestrator_workers(run: &RunRecord) -> Result<Vec<AgentMember>, ExternalError> {
    let coordinator_id = run
        .workflow
        .orchestrator_id()
        .ok_or_else(|| ExternalError::Invalid("workflow has no orchestrator".into()))?;
    let mut workers = Vec::new();
    for node in run.workflow.nodes.values() {
        if node.id == coordinator_id {
            continue;
        }
        match &node.kind {
            NodeKind::Agent(agent) if agent.mode == AgentMode::External => {
                workers.push(AgentMember {
                    agent_id: agent.agent_id.clone(),
                    instructions: agent.system_prompt.clone(),
                });
            }
            NodeKind::AgentGroup(group) => workers.extend(group.members.iter().cloned()),
            _ => {}
        }
    }
    Ok(workers)
}

pub fn validate_external(workflow: &crate::model::Workflow) -> Result<(), String> {
    let external = has_external_nodes(workflow);
    if !external {
        return Ok(());
    }
    agent_catalog(&RunRecord {
        format_version: 1,
        id: RunId(uuid::Uuid::nil()),
        revision: 1,
        source_path: None,
        working_dir: PathBuf::new(),
        workflow: workflow.clone(),
        external_runner: None,
        lifecycle: RunLifecycle::Active,
        reserved_calls: 0,
        next_event_sequence: 1,
        lease_owner: None,
        lease_until_ms: 0,
        parent: None,
        conversation: None,
        delivery_operations: BTreeMap::new(),
        created_at_ms: 0,
        updated_at_ms: 0,
    })
    .map(|catalog| {
        let reserved = BTreeSet::from([
            "forseti_current_tasks",
            "forseti_complete",
            "forseti_fail",
            "forseti_submit_plan",
            "forseti_submit_diff",
            "forseti_reply_thread",
            "forseti_resolve_review",
            "forseti_delegate",
            "forseti_start_tasks",
            "forseti_collect_tasks",
            "forseti_orchestrator_workers",
        ]);
        for tools in catalog.values() {
            for tool in tools {
                if reserved.contains(tool.name()) {
                    return Err(format!("tool {} shadows a control name", tool.name()));
                }
            }
        }
        validate_reviewer_assignments(workflow, &catalog)?;
        Ok(())
     })
    .map_err(|error| error.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{AgentDefinition, CommandTool, NodeKind, Point, PortId, Workflow};

    #[test]
    fn contract_reviewer_must_be_a_separate_external_agent() {
        let mut workflow = crate::model::Workflow::default();
        let contract = workflow.add_node(
            NodeKind::Contract(crate::model::ContractDefinition {
                sections: vec![crate::model::ContractSection::Static("work".into())],
                reviews: ReviewRequirements {
                    plan: ReviewMode::Required,
                    diff: ReviewMode::Off,
                    reviewer: ReviewerKind::AgentThenHuman,
                    reviewer_agent_id: Some("reviewer".into()),
                },
            }),
            crate::model::Point::default(),
            None,
        );
        let target = workflow.add_node(
            NodeKind::Agent(crate::model::AgentDefinition {
                agent_id: "target".into(),
                mode: AgentMode::External,
                ..crate::model::AgentDefinition::default()
            }),
            crate::model::Point::default(),
            None,
        );
        let reviewer = workflow.add_node(
            NodeKind::Agent(crate::model::AgentDefinition {
                agent_id: "reviewer".into(),
                mode: AgentMode::External,
                ..crate::model::AgentDefinition::default()
            }),
            crate::model::Point::default(),
            None,
        );
        workflow.connect(contract, crate::model::PortId::Out, target, crate::model::PortId::In).expect("contract");
        workflow.validate().expect("valid reviewer graph");
        validate_external(&workflow).expect("separate reviewer");

        let mut self_review = workflow.clone();
        if let Some(node) = self_review.nodes.get_mut(&contract) {
            let NodeKind::Contract(definition) = &mut node.kind else { unreachable!() };
            definition.reviews.reviewer_agent_id = Some("target".into());
        }
        assert!(validate_external(&self_review).is_err());

        let mut human = workflow.clone();
        if let Some(node) = human.nodes.get_mut(&contract) {
            let NodeKind::Contract(definition) = &mut node.kind else { unreachable!() };
            definition.reviews.reviewer = ReviewerKind::Human;
            definition.reviews.reviewer_agent_id = Some("retained-unknown".into());
        }
        validate_external(&human).expect("Human ignores retained reviewer ID");
        drop(reviewer);
    }

    #[test]
    fn orchestrator_discovery_control_cannot_be_shadowed() {
        let mut workflow = Workflow::default();
        let tool = workflow.add_node(
            NodeKind::Tool(CommandTool {
                name: "forseti_orchestrator_workers".into(),
                ..CommandTool::default()
            }),
            Point::default(),
            None,
        );
        let agent = workflow.add_node(
            NodeKind::Agent(AgentDefinition {
                agent_id: "researcher".into(),
                mode: AgentMode::External,
                ..AgentDefinition::default()
            }),
            Point::default(),
            None,
        );
        workflow
            .connect(tool, PortId::Tools, agent, PortId::Tools)
            .expect("connect tool");
        assert_eq!(
            validate_external(&workflow).expect_err("reserved control name"),
            "tool forseti_orchestrator_workers shadows a control name"
        );
    }
}

fn validate_reviewer_assignments(
    workflow: &crate::model::Workflow,
    catalog: &BTreeMap<String, Vec<crate::model::AgentTool>>,
) -> Result<(), String> {
    for node in workflow.nodes.values() {
        let (target_id, target_members, own_reviews) = match &node.kind {
            NodeKind::Agent(agent) => (
                node.id,
                BTreeSet::from([agent.agent_id.clone()]),
                agent.reviews.clone(),
            ),
            NodeKind::AgentGroup(group) => (
                node.id,
                group
                    .members
                    .iter()
                    .map(|member| member.agent_id.clone())
                    .collect(),
                group.reviews.clone(),
            ),
            _ => continue,
        };
        let reviews = workflow
            .edges
            .iter()
            .find(|edge| {
                edge.to == node.id
                    && edge.to_port == crate::model::PortId::In
                    && workflow.nodes.get(&edge.from).is_some_and(|source| {
                        matches!(source.kind, NodeKind::Contract(_))
                    })
            })
            .and_then(|edge| workflow.nodes.get(&edge.from))
            .and_then(|source| match &source.kind {
                NodeKind::Contract(definition) => Some(definition.reviews.clone()),
                _ => None,
            })
            .unwrap_or(own_reviews);
        if (reviews.plan == ReviewMode::Off && reviews.diff == ReviewMode::Off)
            || reviews.reviewer == ReviewerKind::Human
        {
            continue;
        }
        let reviewer_id = reviews.reviewer_agent_id.as_deref().unwrap_or("");
        if target_members.contains(reviewer_id) {
            return Err(format!(
                "{}: reviewer agent {reviewer_id} cannot review its own target agent or group",
                node.title
            ));
        }
        let allowed = workflow.nodes.values().any(|candidate| {
            if candidate.id == target_id {
                return false;
            }
            match &candidate.kind {
                NodeKind::Agent(agent) => {
                    matches!(agent.mode, AgentMode::External | AgentMode::Orchestrator)
                        && agent.agent_id == reviewer_id
                }
                NodeKind::AgentGroup(group) => group
                    .members
                    .iter()
                    .any(|member| member.agent_id == reviewer_id),
                _ => false,
            }
        });
        if !allowed || !catalog.contains_key(reviewer_id) {
            return Err(format!(
                "{}: reviewer agent {reviewer_id} is unknown, embedded, or not a separate external agent",
                node.title
            ));
        }
    }
    Ok(())
}

pub fn ensure_review_ready(task: &TaskRecord, store: &Store) -> Result<bool, ExternalError> {
    if task.reviews.plan == ReviewMode::Required {
        let approved = task
            .current_plan
            .map(|id| store.load_review(id))
            .transpose()?
            .is_some_and(|review| review.status == crate::review::ReviewStatus::Approved);
        if !approved {
            return Ok(false);
        }
    }
    Ok(true)
}
