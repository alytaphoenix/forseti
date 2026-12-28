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
    model::{AgentTool, RunId, StartValues, Workflow, WorkflowToolDefinition},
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
    let working_dir = source_path
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    crate::run::validate_callable(&workflow).map_err(|error| {
        format!(
            "workflow tool {} rejected {}: {error}",
            definition.name,
            source_path.display()
        )
    })?;
    crate::run::validate_configuration(&workflow, &working_dir).map_err(|error| {
        format!(
            "workflow tool {} rejected {}: {error}",
            definition.name,
            source_path.display()
        )
    })?;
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
    let start_values = match start_values_from(definition, &call.arguments) {
        Ok(values) => values,
        Err(message) => return failure(message),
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
        start_values,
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
            .ok_or_else(|| format!("workflow tool {} produced no End output", definition.name)),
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

/// Tool arguments become the run's Start inputs: `input` as text, `file` and
/// `image` as absolute paths, `data` as JSON handed on as text.
fn start_values_from(
    definition: &WorkflowToolDefinition,
    arguments: &serde_json::Value,
) -> Result<StartValues, String> {
    let name = definition.name.as_str();
    let text = match arguments.get("input") {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::String(text)) if !text.is_empty() => Some(text.clone()),
        Some(_) => {
            return Err(format!(
                "workflow tool {name} requires a string \"input\" argument"
            ));
        }
    };
    let path = |key: &str| match arguments.get(key) {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::String(value)) if !value.trim().is_empty() => {
            let path = PathBuf::from(value);
            if path.is_absolute() {
                Ok(Some(path))
            } else {
                Err(format!(
                    "workflow tool {name} requires an absolute path for \"{key}\""
                ))
            }
        }
        Some(_) => Err(format!(
            "workflow tool {name} requires a string \"{key}\" argument"
        )),
    };
    let values = StartValues {
        text,
        file: path("file")?,
        image: path("image")?,
        json: arguments
            .get("data")
            .filter(|data| !data.is_null())
            .cloned(),
    };
    if values.is_empty() {
        return Err(format!(
            "workflow tool {name} requires at least one of \"input\", \"file\", \"image\", \"data\""
        ));
    }
    Ok(values)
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
