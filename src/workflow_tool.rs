use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use crate::{
    dispatch::{RunServices, ToolDispatcher},
    external::{ExternalRuntime, PumpResult},
    files,
    model::{AgentTool, RunId, Workflow, WorkflowToolDefinition},
    run::{NodeStatus, Runner},
    store::{CallRecord, RunLifecycle, RunRecord, Store, WorkflowCallParent},
    tool::CommandResult,
};

pub const MAX_WORKFLOW_OUTPUT_BYTES: usize = 1024 * 1024;
const MAX_WORKFLOW_DEPTH: usize = 16;
const POLL_INTERVAL: Duration = Duration::from_millis(250);

#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedWorkflow {
    pub workflow: Workflow,
    pub source_path: PathBuf,
    pub working_dir: PathBuf,
}

pub fn resolve(
    definition: &WorkflowToolDefinition,
    parent_working_dir: &Path,
) -> Result<ResolvedWorkflow, String> {
    if definition.path.as_os_str().is_empty() {
        return Err(format!(
            "workflow tool {} has no workflow file path",
            definition.name
        ));
    }
    let candidate = if definition.path.is_absolute() {
        definition.path.clone()
    } else {
        parent_working_dir.join(&definition.path)
    };
    let source_path = candidate.canonicalize().map_err(|error| {
        format!(
            "workflow tool {} could not read {}: {error}",
            definition.name,
            definition.path.display()
        )
    })?;
    let workflow = files::load_workflow(&source_path).map_err(|error| {
        format!(
            "workflow tool {} could not load {}: {error}",
            definition.name,
            source_path.display()
        )
    })?;
    crate::run::validate_callable(&workflow).map_err(|error| {
        format!(
            "workflow tool {} rejected {}: {error}",
            definition.name,
            source_path.display()
        )
    })?;
    let working_dir = source_path
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    Ok(ResolvedWorkflow {
        workflow,
        source_path,
        working_dir,
    })
}

pub async fn execute(
    store: Arc<Store>,
    parent_run: RunRecord,
    call: CallRecord,
    dispatcher: Arc<dyn ToolDispatcher>,
) -> CommandResult {
    let started = Instant::now();
    let failure = |content: String| CommandResult {
        content,
        is_error: true,
        duration: started.elapsed(),
    };
    let AgentTool::Workflow(definition) = &call.tool else {
        return failure("workflow tool call does not reference a workflow".into());
    };
    let resolved = match resolve(definition, &parent_run.working_dir) {
        Ok(resolved) => resolved,
        Err(error) => return failure(error),
    };
    let input = match call.arguments.get("input") {
        Some(serde_json::Value::String(input)) => input.clone(),
        _ => {
            return failure(format!(
                "workflow tool {} requires a string \"input\" argument",
                definition.name
            ));
        }
    };
    let mut visited: BTreeSet<RunId> = BTreeSet::new();
    let mut depth = 0usize;
    let mut current = Some(parent_run.clone());
    while let Some(run) = current.take() {
        if !visited.insert(run.id) {
            return failure("workflow call parent chain is malformed".into());
        }
        depth += 1;
        if depth >= MAX_WORKFLOW_DEPTH {
            return failure("workflow nesting exceeds 16 levels".into());
        }
        if let Some(source) = run.source_path.as_deref() {
            if source
                .canonicalize()
                .is_ok_and(|source| source == resolved.source_path)
            {
                return failure(format!(
                    "workflow tool {} references an ancestor workflow: {}",
                    definition.name,
                    resolved.source_path.display()
                ));
            }
        }
        current = run
            .parent
            .map(|link| store.load_run(link.run_id))
            .transpose()
            .unwrap_or(None);
    }
    let runner = match Runner::new_callable(
        resolved.workflow.clone(),
        resolved.working_dir.clone(),
        input,
    ) {
        Ok(runner) => runner,
        Err(error) => {
            return failure(format!(
                "workflow tool {} rejected {}: {error}",
                definition.name,
                resolved.source_path.display()
            ));
        }
    };
    let child = match store.create_workflow_run(
        WorkflowCallParent {
            run_id: parent_run.id,
            task_id: call.task_id,
            call_id: call.id,
        },
        resolved.source_path.clone(),
        resolved.working_dir.clone(),
        resolved.workflow.clone(),
        runner,
    ) {
        Ok(child) => child,
        Err(error) => {
            return failure(format!("could not create child workflow run: {error}"));
        }
    };
    let _ = store.record_event(
        parent_run.id,
        call.task_id,
        Some(call.agent_id.clone()),
        Some(call.id),
        "workflow_started",
        format!("{} -> child run {}", definition.name, child.id.0),
    );
    let mut guard = ChildRunGuard {
        store: store.clone(),
        child_id: Some(child.id),
    };
    let runtime = ExternalRuntime::new(
        store.clone(),
        RunServices {
            run_id: child.id,
            dispatcher,
        },
    );
    let _ = runtime.recover(child.id);
    let lifecycle = loop {
        match runtime.pump(child.id).await {
            Ok(PumpResult::Finished(lifecycle)) => break lifecycle,
            Ok(_) => {}
            Err(error) => {
                return failure(format!(
                    "child run {} could not advance: {error}",
                    child.id.0
                ));
            }
        }
        tokio::time::sleep(POLL_INTERVAL).await;
    };
    let content = match lifecycle {
        RunLifecycle::Completed => store
            .load_run(child.id)
            .ok()
            .and_then(|child| child.external_runner)
            .and_then(|runner| runner.agent_output())
            .ok_or_else(|| {
                format!(
                    "workflow tool {} produced no Out To Agent output",
                    definition.name
                )
            }),
        RunLifecycle::Failed => {
            let diagnostics = store
                .load_run(child.id)
                .ok()
                .and_then(|child| child.external_runner)
                .map(|runner| failed_diagnostics(&runner))
                .unwrap_or_default();
            if diagnostics.is_empty() {
                Err("workflow failed".to_string())
            } else {
                Err(diagnostics.join("\n"))
            }
        }
        RunLifecycle::Cancelled => Err("workflow cancelled".to_string()),
        RunLifecycle::Active => Err("child workflow run is still active".to_string()),
    };
    guard.child_id = None;
    let (kind, content) = match content {
        Ok(content) if content.len() <= MAX_WORKFLOW_OUTPUT_BYTES => {
            ("workflow_completed", Ok(content))
        }
        Ok(content) => (
            "workflow_failed",
            Err(format!(
                "workflow tool {} returned {} bytes, exceeding the {} byte limit",
                definition.name,
                content.len(),
                MAX_WORKFLOW_OUTPUT_BYTES
            )),
        ),
        Err(message) => ("workflow_failed", Err(message)),
    };
    let _ = store.record_event(
        parent_run.id,
        call.task_id,
        Some(call.agent_id.clone()),
        Some(call.id),
        kind,
        format!(
            "{} · child run {} · {:?}",
            definition.name, child.id.0, lifecycle
        ),
    );
    match content {
        Ok(content) => CommandResult {
            content,
            is_error: false,
            duration: started.elapsed(),
        },
        Err(message) => failure(message),
    }
}

fn failed_diagnostics(runner: &Runner) -> Vec<String> {
    runner
        .runs()
        .iter()
        .filter(|(_, node)| node.status == NodeStatus::Failed)
        .flat_map(|(id, node)| {
            if node.diagnostics.is_empty() {
                let title = runner
                    .workflow()
                    .nodes
                    .get(id)
                    .map(|node| node.title.clone())
                    .unwrap_or_else(|| id.0.to_string());
                vec![format!("{title} failed")]
            } else {
                node.diagnostics.clone()
            }
        })
        .collect()
}

struct ChildRunGuard {
    store: Arc<Store>,
    child_id: Option<RunId>,
}

impl Drop for ChildRunGuard {
    fn drop(&mut self) {
        if let Some(child_id) = self.child_id {
            let _ = crate::external::cancel_tree(&self.store, child_id);
        }
    }
}
