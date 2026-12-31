use std::collections::BTreeSet;

use crate::{
    external,
    library::{LibraryFile, TemplateCatalog, TemplateId},
    model::{
        AgentDefinition, AgentMode, EndDefinition, EndTarget, NodeKind, Point, PortId, ReviewMode,
        ReviewRequirements, StartDefinition, StartInput, StartInputKind, StartSource, Workflow,
    },
    store::RunRecord,
    task::{TaskRecord, TaskStage},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrchestratorWorkerSpec {
    pub agent_id: String,
    pub instructions: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrchestratorSetup {
    pub name: String,
    pub coordinator_id: String,
    pub workers: Vec<OrchestratorWorkerSpec>,
    pub plan_review: bool,
    pub diff_review: bool,
}

impl Default for OrchestratorSetup {
    fn default() -> Self {
        Self {
            name: "Orchestrator".to_owned(),
            coordinator_id: "orchestrator".to_owned(),
            workers: vec![OrchestratorWorkerSpec {
                agent_id: "researcher".to_owned(),
                instructions: String::new(),
            }],
            plan_review: false,
            diff_review: false,
        }
    }
}

pub fn build_orchestrator_workflow(setup: &OrchestratorSetup) -> Result<Workflow, String> {
    let coordinator_id = setup.coordinator_id.trim();
    if coordinator_id.is_empty() {
        return Err("coordinator ID must not be empty".to_owned());
    }
    if setup.workers.is_empty() || setup.workers.len() > 32 {
        return Err("provide between 1 and 32 workers".to_owned());
    }
    let mut seen = BTreeSet::new();
    for worker in &setup.workers {
        let id = worker.agent_id.trim();
        if id.is_empty() {
            return Err("worker IDs must not be empty".to_owned());
        }
        if id == coordinator_id {
            return Err("worker IDs must differ from the coordinator".to_owned());
        }
        if !seen.insert(id.to_owned()) {
            return Err(format!("duplicate worker ID: {id}"));
        }
    }

    let catalog = TemplateCatalog::new(LibraryFile::default());
    let template = catalog
        .get(&TemplateId::new("builtin:agent-orchestrator"))
        .ok_or_else(|| "orchestrator blueprint is unavailable".to_owned())?;
    let NodeKind::Agent(mut coordinator) = template.blueprint.kind.clone() else {
        return Err("orchestrator blueprint is not an agent".to_owned());
    };
    coordinator.agent_id = coordinator_id.to_owned();
    coordinator.mode = AgentMode::Orchestrator;
    coordinator.reviews = ReviewRequirements {
        plan: if setup.plan_review {
            ReviewMode::Required
        } else {
            ReviewMode::Off
        },
        diff: if setup.diff_review {
            ReviewMode::Required
        } else {
            ReviewMode::Off
        },
        ..ReviewRequirements::default()
    };

    let mut workflow = Workflow {
        name: setup.name.trim().to_owned(),
        ..Workflow::default()
    };
    if workflow.name.is_empty() {
        workflow.name = "Orchestrator".to_owned();
    }
    let start = workflow.add_node(
        NodeKind::Start(StartDefinition {
            source: StartSource::Chat,
            inputs: vec![StartInput {
                kind: StartInputKind::Text,
                name: "input".to_owned(),
                required: true,
            }],
        }),
        Point { x: 0.0, y: 0.0 },
        Some("Start"),
    );
    let coordinator_node = workflow.add_node(
        NodeKind::Agent(coordinator),
        Point { x: 300.0, y: 0.0 },
        Some("Orchestrator"),
    );
    let end = workflow.add_node(
        NodeKind::End(EndDefinition {
            target: EndTarget::Chat,
        }),
        Point { x: 600.0, y: 0.0 },
        Some("End"),
    );
    for (index, worker) in setup.workers.iter().enumerate() {
        workflow.add_node(
            NodeKind::Agent(AgentDefinition {
                agent_id: worker.agent_id.trim().to_owned(),
                mode: AgentMode::External,
                system_prompt: worker.instructions.trim().to_owned(),
                ..AgentDefinition::default()
            }),
            Point {
                x: 300.0,
                y: 180.0 + index as f32 * 160.0,
            },
            Some(worker.agent_id.trim()),
        );
    }
    workflow
        .connect(start, PortId::Out, coordinator_node, PortId::In)
        .map_err(|error| error.to_string())?;
    workflow
        .connect(coordinator_node, PortId::Out, end, PortId::In)
        .map_err(|error| error.to_string())?;
    workflow.validate().map_err(|error| error.to_string())?;
    external::validate_external(&workflow)?;
    Ok(workflow)
}

pub fn coordinator_task<'a>(run: &RunRecord, tasks: &'a [TaskRecord]) -> Option<&'a TaskRecord> {
    let node_id = run.workflow.orchestrator_id()?;
    let coordinator_agent_id =
        run.workflow
            .nodes
            .get(&node_id)
            .and_then(|node| match &node.kind {
                NodeKind::Agent(agent) => Some(agent.agent_id.as_str()),
                _ => None,
            })?;
    tasks.iter().find(|task| {
        task.parent_task_id.is_none()
            && task.node_id == Some(node_id)
            && task.agent_id == coordinator_agent_id
            && task.stage != TaskStage::Deferred
    })
}

/// Reason the orchestrator composer must not submit right now, if any.
pub fn orchestrator_delegation_block_reason(
    run: &RunRecord,
    tasks: &[TaskRecord],
    checked_workers: usize,
    title: &str,
    instructions: &str,
) -> Option<String> {
    run.workflow.orchestrator_id()?;
    let Some(coordinator) = coordinator_task(run, tasks) else {
        return Some("coordinator task has not been materialized by the first pump".to_owned());
    };
    match coordinator.stage {
        TaskStage::WaitingPlanReview => {
            return Some("coordinator is waiting for plan review".to_owned());
        }
        TaskStage::WaitingDiffReview => {
            return Some("coordinator is waiting for diff review".to_owned());
        }
        TaskStage::Deferred => {
            return Some("coordinator task has not started".to_owned());
        }
        stage if stage.is_terminal() => {
            return Some("coordinator task is terminal".to_owned());
        }
        _ => {}
    }
    if checked_workers == 0 {
        return Some("select at least one worker".to_owned());
    }
    if title.trim().is_empty() || instructions.trim().is_empty() {
        return Some("delegation title and instructions are required".to_owned());
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guided_orchestrator_graph_is_valid_and_disconnected_workers() {
        let mut setup = OrchestratorSetup::default();
        setup.workers = vec![
            OrchestratorWorkerSpec {
                agent_id: "researcher".into(),
                instructions: "research".into(),
            },
            OrchestratorWorkerSpec {
                agent_id: "writer".into(),
                instructions: "write".into(),
            },
        ];
        setup.plan_review = true;
        let workflow = build_orchestrator_workflow(&setup).expect("valid guided graph");
        assert_eq!(workflow.nodes.len(), 5);
        assert_eq!(workflow.edges.len(), 2);
        let node_id = workflow.orchestrator_id().expect("coordinator");
        let NodeKind::Agent(agent) = &workflow.nodes[&node_id].kind else {
            panic!("agent");
        };
        assert!(agent.system_prompt.contains("forseti_complete"));
        assert!(!agent.system_prompt.contains("forseti_complete_task"));
        assert_eq!(agent.reviews.plan, ReviewMode::Required);
        let external_count = workflow
            .nodes
            .values()
            .filter(
                |node| matches!(&node.kind, NodeKind::Agent(a) if a.mode == AgentMode::External),
            )
            .count();
        assert_eq!(external_count, 2);
    }
}
