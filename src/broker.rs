use std::{sync::Arc, time::Duration};

use futures::future::BoxFuture;

use crate::{
    dispatch::{ToolDispatcher, ToolInvocation},
    model::{NodeKind, ReviewMode, RuleEffect},
    policy,
    review::ReviewStatus,
    store::{
        ApprovalRecord, ApprovalStatus, CallRecord, CallStatus, RunLifecycle, Store, StoreError,
    },
    task::{TaskStage, now_ms},
    tool::{self, CommandResult},
};

#[derive(Debug, Clone)]
pub struct Broker {
    store: Arc<Store>,
    owner_id: uuid::Uuid,
}

impl Broker {
    pub fn new(store: Arc<Store>) -> Self {
        Self {
            store,
            owner_id: uuid::Uuid::new_v4(),
        }
    }

    fn denied(&self, content: impl Into<String>) -> CommandResult {
        CommandResult {
            content: content.into(),
            is_error: true,
            duration: Duration::ZERO,
        }
    }

    fn authorize(&self, invocation: &ToolInvocation) -> Result<(), String> {
        let run = self
            .store
            .load_run(invocation.run_id)
            .map_err(|error| error.to_string())?;
        if run.lifecycle != RunLifecycle::Active {
            return Err("run is not active".into());
        }
        if run
            .external_runner
            .as_ref()
            .is_some_and(|runner| runner.pending_human().is_some())
        {
            return Err("run is waiting at a human gate".into());
        }
        if let Some(task_id) = invocation.task_id {
            let task = self
                .store
                .load_task(task_id)
                .map_err(|error| error.to_string())?;
            if task.run_id != invocation.run_id
                || task.agent_id != invocation.agent_id
                || !task.stage.is_visible()
                || task.stage != TaskStage::Active
            {
                return Err("task is not active for this agent".into());
            }
            if !task
                .tools
                .iter()
                .any(|candidate| candidate == &invocation.tool)
            {
                return Err("tool is not authorized for this task".into());
            }
            if task.reviews.plan == ReviewMode::Required {
                let approved = task
                    .current_plan
                    .map(|id| self.store.load_review(id))
                    .transpose()
                    .map_err(|error| error.to_string())?
                    .is_some_and(|review| review.status == ReviewStatus::Approved);
                if !approved {
                    return Err("current plan must be approved before tool use".into());
                }
            }
            if task.reviews.diff == ReviewMode::Required
                && task
                    .current_diff
                    .map(|id| self.store.load_review(id))
                    .transpose()
                    .map_err(|error| error.to_string())?
                    .is_some_and(|review| review.status == ReviewStatus::Pending)
            {
                return Err("diff review is pending".into());
            }
        } else {
            let node_id = invocation
                .node_id
                .ok_or_else(|| "embedded call requires a node id".to_string())?;
            let node = run
                .workflow
                .nodes
                .get(&node_id)
                .ok_or_else(|| "embedded node does not exist".to_string())?;
            let NodeKind::Agent(agent) = &node.kind else {
                return Err("embedded tool call is not from an agent".into());
            };
            if agent.agent_id != invocation.agent_id {
                return Err("embedded agent identity mismatch".into());
            }
            let connected = run.workflow.edges.iter().any(|edge| {
                edge.to == node_id
                    && edge.to_port == crate::model::PortId::Tools
                    && run.workflow.nodes.get(&edge.from).is_some_and(|source| {
                        source
                            .kind
                            .agent_tool()
                            .is_some_and(|tool| tool == invocation.tool)
                    })
            });
            if !connected {
                return Err("tool is not connected to this agent".into());
            }
        }
        Ok(())
    }

    async fn execute(
        &self,
        run_id: crate::model::RunId,
        task_id: Option<crate::model::TaskId>,
        call: CallRecord,
        working_dir: std::path::PathBuf,
    ) -> CommandResult {
        let mut guard = InterruptGuard {
            store: self.store.clone(),
            owner_id: self.owner_id,
            call_id: call.id,
            engaged: true,
        };
        let cancelled_request = |call: &CallRecord| CallRecord {
            status: CallStatus::Cancelled,
            result: Some(CommandResult {
                content: "tool call cancelled".into(),
                is_error: true,
                duration: Duration::ZERO,
            }),
            heartbeat_at_ms: None,
            ..call.clone()
        };
        if call.status == CallStatus::PendingApproval {
            loop {
                tokio::time::sleep(Duration::from_millis(250)).await;
                let run = match self.store.load_run(run_id) {
                    Ok(run) => run,
                    Err(error) => {
                        return self.denied(format!("could not read run: {error}"));
                    }
                };
                if run.lifecycle != RunLifecycle::Active {
                    let _ = self.store.update_call(call.id, |stored| {
                        *stored = cancelled_request(stored);
                        Ok(())
                    });
                    guard.engaged = false;
                    return self.denied("run is not active");
                }
                let approval = match self.store.approval_for_call(call.id) {
                    Ok(approval) => approval,
                    Err(_) => continue,
                };
                match approval.status {
                    ApprovalStatus::Approved => {
                        let invocation = ToolInvocation {
                            run_id,
                            task_id,
                            node_id: call.node_id,
                            agent_id: call.agent_id.clone(),
                            tool: call.tool.clone(),
                            arguments: call.arguments.clone(),
                        };
                        if let Err(error) = self.authorize(&invocation) {
                            let _ = self.store.update_call(call.id, |stored| {
                                stored.status = CallStatus::Denied;
                                stored.result = Some(self.denied(error.clone()));
                                Ok(())
                            });
                            guard.engaged = false;
                            let _ = self.append_audit(
                                run_id,
                                task_id,
                                Some(call.id),
                                Some(call.agent_id.clone()),
                                "tool_denied",
                                error.clone(),
                            );
                            return self.denied(error);
                        }
                        let transitioned = self.store.update_call(call.id, |stored| {
                            if stored.status != CallStatus::Approved {
                                return Err(StoreError::Conflict);
                            }
                            stored.status = CallStatus::Running;
                            stored.owner_id = Some(self.owner_id);
                            stored.heartbeat_at_ms = Some(now_ms());
                            Ok(())
                        });
                        if transitioned.is_ok() {
                            break;
                        }
                    }
                    ApprovalStatus::Rejected | ApprovalStatus::Cancelled => {
                        guard.engaged = false;
                        let stored = self.store.load_call(call.id).ok();
                        return stored
                            .and_then(|call| call.result)
                            .unwrap_or_else(|| self.denied("tool call was rejected"));
                    }
                    ApprovalStatus::Pending => {}
                }
            }
        }
        let run = match self.store.load_run(run_id) {
            Ok(run) => run,
            Err(error) => return self.denied(format!("could not read run: {error}")),
        };
        if run.lifecycle != RunLifecycle::Active {
            let _ = self.store.update_call(call.id, |stored| {
                *stored = cancelled_request(stored);
                Ok(())
            });
            guard.engaged = false;
            return self.denied("run is not active");
        }
        let _ = self.store.update_call(call.id, |stored| {
            stored.status = CallStatus::Running;
            stored.owner_id = Some(self.owner_id);
            stored.heartbeat_at_ms = Some(now_ms());
            Ok(())
        });
        let mut execution = Box::pin(match &call.tool {
            crate::model::AgentTool::Command(command) => futures::future::Either::Left(
                tool::execute_command(command, &call.arguments, &working_dir),
            ),
            crate::model::AgentTool::Workflow(_) => futures::future::Either::Right(
                crate::workflow_tool::execute(
                    self.store.clone(),
                    run.clone(),
                    call.clone(),
                    Arc::new(self.clone()),
                ),
            ),
        });
        let mut heartbeat = tokio::time::interval(Duration::from_secs(1));
        heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let (result, cancelled) = loop {
            tokio::select! {
                result = &mut execution => break (result, false),
                _ = heartbeat.tick() => {
                    let run = match self.store.load_run(run_id) {
                        Ok(run) => run,
                        Err(error) => break (self.denied(format!("could not read run: {error}")), false),
                    };
                    if run.lifecycle != RunLifecycle::Active {
                        let content = if run.lifecycle == RunLifecycle::Cancelled
                            && matches!(call.tool, crate::model::AgentTool::Workflow(_))
                        {
                            "workflow cancelled"
                        } else {
                            "run is not active"
                        };
                        break (self.denied(content), true);
                    }
                    let _ = self.store.update_call(call.id, |stored| {
                        if stored.status == CallStatus::Running {
                            stored.heartbeat_at_ms = Some(now_ms());
                        }
                        Ok(())
                    });
                }
            }
        };
        if cancelled {
            let _ = self.store.update_call(call.id, |stored| {
                *stored = cancelled_request(stored);
                Ok(())
            });
            guard.engaged = false;
            return result;
        }
        let _ = self.store.update_call(call.id, |stored| {
            if stored.status == CallStatus::Running {
                stored.status = if result.is_error {
                    CallStatus::Failed
                } else {
                    CallStatus::Succeeded
                };
                stored.result = Some(result.clone());
                stored.heartbeat_at_ms = None;
            }
            Ok(())
        });
        guard.engaged = false;
        let _ = self.append_audit(
            run_id,
            task_id,
            Some(call.id),
            Some(call.agent_id.clone()),
            if result.is_error {
                "tool_failed"
            } else {
                "tool_succeeded"
            },
            format!("{} completed in {:?}", call.tool.name(), result.duration),
        );
        result
    }

    fn append_audit(
        &self,
        run_id: crate::model::RunId,
        task_id: Option<crate::model::TaskId>,
        call_id: Option<uuid::Uuid>,
        agent_id: Option<String>,
        kind: &str,
        message: String,
    ) -> Result<(), StoreError> {
        self.store
            .record_event(run_id, task_id, agent_id, call_id, kind, message)
    }

    fn reserve(
        &self,
        invocation: &ToolInvocation,
        effect: RuleEffect,
        matched_rule_ids: Vec<String>,
    ) -> Result<(CallRecord, Option<ApprovalRecord>), String> {
        let requires_approval = effect == RuleEffect::RequireApproval;
        let call_id = uuid::Uuid::new_v4();
        let approval_id = requires_approval.then(uuid::Uuid::new_v4);
        for _ in 0..16 {
            let run = self
                .store
                .load_run(invocation.run_id)
                .map_err(|error| error.to_string())?;
            let call = CallRecord {
                format_version: 1,
                id: call_id,
                run_id: invocation.run_id,
                task_id: invocation.task_id,
                node_id: invocation.node_id,
                agent_id: invocation.agent_id.clone(),
                tool: invocation.tool.clone(),
                arguments: invocation.arguments.clone(),
                matched_rule_ids: matched_rule_ids.clone(),
                status: if requires_approval {
                    CallStatus::PendingApproval
                } else {
                    CallStatus::Running
                },
                owner_id: (!requires_approval).then_some(self.owner_id),
                heartbeat_at_ms: (!requires_approval).then(now_ms),
                result: None,
            };
            let approval = approval_id.map(|id| ApprovalRecord {
                format_version: 1,
                revision: 1,
                id,
                run_id: invocation.run_id,
                call_id,
                status: ApprovalStatus::Pending,
                created_at_ms: now_ms(),
                resolved_at_ms: None,
            });
            if self
                .store
                .reserve_call(run.revision, &call, approval.as_ref())
                .is_ok()
            {
                return Ok((call, approval));
            }
        }
        Err("could not reserve tool call after 16 conflicts".into())
    }
}

impl ToolDispatcher for Broker {
    fn dispatch(&self, invocation: ToolInvocation) -> BoxFuture<'static, CommandResult> {
        let broker = self.clone();
        Box::pin(async move {
            if let Err(error) = broker.authorize(&invocation) {
                let _ = broker.append_audit(
                    invocation.run_id,
                    invocation.task_id,
                    None,
                    Some(invocation.agent_id.clone()),
                    "tool_denied",
                    format!("{}: {error}", invocation.tool.name()),
                );
                return broker.denied(error);
            }
            if let Err(error) =
                tool::validate_agent_tool_arguments(&invocation.tool, &invocation.arguments)
            {
                return broker.denied(error);
            }
            let run = match broker.store.load_run(invocation.run_id) {
                Ok(run) => run,
                Err(error) => return broker.denied(format!("could not read run: {error}")),
            };
            let decision = match policy::evaluate(
                &run.workflow.policy,
                &invocation.agent_id,
                invocation.tool.name(),
                &invocation.arguments,
                run.reserved_calls,
            ) {
                Ok(decision) => decision,
                Err(error) => return broker.denied(error),
            };
            if decision.effect == RuleEffect::Deny {
                let _ = broker.append_audit(
                    invocation.run_id,
                    invocation.task_id,
                    None,
                    Some(invocation.agent_id.clone()),
                    "tool_denied",
                    format!(
                        "{} denied by policy {}",
                        invocation.tool.name(),
                        decision.matched_rule_ids.join(", ")
                    ),
                );
                return broker.denied(format!(
                    "policy denied {} ({})",
                    invocation.tool.name(),
                    decision.matched_rule_ids.join(", ")
                ));
            }
            let (call, approval) = match broker.reserve(
                &invocation,
                decision.effect,
                decision.matched_rule_ids.clone(),
            ) {
                Ok(reserved) => reserved,
                Err(error) => return broker.denied(error),
            };
            let _ = broker.append_audit(
                invocation.run_id,
                invocation.task_id,
                Some(call.id),
                Some(invocation.agent_id.clone()),
                if approval.is_some() {
                    "approval_requested"
                } else {
                    "tool_reserved"
                },
                format!(
                    "{} {:?}",
                    invocation.tool.name(),
                    if approval.is_some() {
                        CallStatus::PendingApproval
                    } else {
                        CallStatus::Running
                    }
                ),
            );
            broker
                .execute(invocation.run_id, invocation.task_id, call, run.working_dir)
                .await
        })
    }
}

#[derive(Debug)]
struct InterruptGuard {
    store: Arc<Store>,
    owner_id: uuid::Uuid,
    call_id: uuid::Uuid,
    engaged: bool,
}

impl Drop for InterruptGuard {
    fn drop(&mut self) {
        if !self.engaged {
            return;
        }
        let owner_id = self.owner_id;
        let _ = self.store.update_call(self.call_id, |call| {
            if call.status == CallStatus::Running && call.owner_id == Some(owner_id) {
                call.status = CallStatus::Interrupted;
                call.heartbeat_at_ms = None;
                call.result = Some(CommandResult {
                    content: "broker exited while tool was running; outcome is unknown".into(),
                    is_error: true,
                    duration: Duration::ZERO,
                });
            }
            Ok(())
        });
    }
}
