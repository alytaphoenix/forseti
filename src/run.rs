use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::Arc,
};

use serde::{Deserialize, Serialize};

use crate::{
    agent::{self, AgentRequest},
    dispatch::{RunServices, ToolDispatcher},
    model::{
        AgentMode, AgentTool, DataType, GroupFlow, GroupId, NodeId, NodeKind, PortId,
        ReviewRequirements, RunId, StartPolicy, TaskId, Value as GraphValue, Workflow,
        WorkflowError,
    },
    tool,
};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum NodeStatus {
    #[default]
    Pending,
    Running,
    Waiting,
    Succeeded,
    Failed,
    Skipped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RunStatus {
    Running,
    WaitingForHuman,
    WaitingForAgents,
    Completed,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReceivedValue {
    pub value: Arc<GraphValue>,
    pub source_title: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct NodeRun {
    pub status: NodeStatus,
    pub received: Vec<ReceivedValue>,
    pub emitted: BTreeMap<PortId, Vec<Arc<GraphValue>>>,
    pub diagnostics: Vec<String>,
    pub selected_models: Vec<String>,
    pub tool_calls: Vec<crate::agent::ToolCallRecord>,
    pub started_at_ms: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct NodeOutput {
    pub emitted: BTreeMap<PortId, Vec<Arc<GraphValue>>>,
    pub diagnostics: Vec<String>,
    pub selected_models: Vec<String>,
    pub tool_calls: Vec<crate::agent::ToolCallRecord>,
}

impl NodeOutput {
    fn empty() -> Self {
        Self::default()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct NodeFailure {
    pub message: String,
}

impl NodeFailure {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PendingHuman {
    pub node_id: NodeId,
    pub title: String,
    pub instructions: String,
    pub values: Vec<ReceivedValue>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PendingAgent {
    pub task_id: TaskId,
    pub agent_id: String,
    pub instructions: String,
    pub values: Vec<ReceivedValue>,
    pub tools: Vec<AgentTool>,
    pub reviews: ReviewRequirements,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PendingAgentGroup {
    pub group_id: GroupId,
    pub node_id: NodeId,
    pub title: String,
    pub flow: GroupFlow,
    pub start: StartPolicy,
    pub members: Vec<PendingAgent>,
}

#[derive(Clone)]
pub struct NodeExecution {
    pub node_id: NodeId,
    pub kind: NodeKind,
    pub received: Vec<ReceivedValue>,
    pub tools: Vec<AgentTool>,
    pub agent_input: Option<String>,
    pub run_working_dir: PathBuf,
    pub connected_tool_failures: Vec<String>,
    pub run_id: RunId,
    pub agent_id: String,
    pub dispatcher: Arc<dyn ToolDispatcher>,
}

impl std::fmt::Debug for NodeExecution {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("NodeExecution")
            .field("node_id", &self.node_id)
            .field("kind", &self.kind)
            .field("received", &self.received)
            .field("tools", &self.tools)
            .field("agent_input", &self.agent_input)
            .field("run_working_dir", &self.run_working_dir)
            .field("connected_tool_failures", &self.connected_tool_failures)
            .field("run_id", &self.run_id)
            .field("agent_id", &self.agent_id)
            .field("dispatcher", &self.dispatcher)
            .finish()
    }
}

impl NodeExecution {
    pub async fn execute(self) -> Result<NodeOutput, NodeFailure> {
        match self.kind {
            NodeKind::Chat { text } => {
                if text.trim().is_empty() {
                    return Err(NodeFailure::new("chat input is empty"));
                }
                Ok(one_text(text))
            }
            NodeKind::Image { path } => match load_image(&path) {
                Ok(value) => Ok(one(Arc::new(GraphValue::Image(value)), PortId::Out)),
                Err(message) => Err(NodeFailure::new(message)),
            },
            NodeKind::Media { path } => match std::fs::read(&path) {
                Ok(bytes) => Ok(one(
                    Arc::new(GraphValue::File(crate::model::BinaryValue {
                        path: path.clone(),
                        bytes: Arc::new(bytes),
                    })),
                    PortId::Out,
                )),
                Err(error) => Err(NodeFailure::new(format!(
                    "could not read media {}: {error}",
                    path.display()
                ))),
            },
            NodeKind::Scope {
                root,
                max_file_bytes,
                max_total_bytes,
            } => match load_scope(&root, max_file_bytes, max_total_bytes) {
                Ok((text, warnings)) => {
                    let mut output = one_text(text);
                    output.diagnostics = warnings;
                    Ok(output)
                }
                Err(message) => Err(NodeFailure::new(message)),
            },
            NodeKind::Tool(definition) => match tool::validate_tool(&definition) {
                Ok(()) => Ok(NodeOutput::empty()),
                Err(message) => Err(NodeFailure::new(message)),
            },
            NodeKind::AgentInput => match self.agent_input.clone() {
                Some(text) => Ok(one_text(text)),
                None => Err(NodeFailure::new(
                    "In From Agent requires a workflow invocation input",
                )),
            },
            NodeKind::AgentOutput => {
                validate_output(self.received.iter(), "Agent", &[DataType::Text])
                    .map(|()| NodeOutput::empty())
            }
            NodeKind::WorkflowTool(definition) => {
                if let Err(message) =
                    tool::validate_agent_tool(&AgentTool::Workflow(definition.clone()))
                    .and_then(|()| {
                        crate::workflow_tool::resolve(&definition, &self.run_working_dir)
                    })
                {
                    return Err(NodeFailure::new(message));
                }
                Ok(NodeOutput::empty())
            }
            NodeKind::Agent(definition) => {
                if let Some(message) = self.connected_tool_failures.first() {
                    return Err(NodeFailure::new(format!(
                        "connected Tool is invalid: {message}"
                    )));
                }
                let mut names = BTreeSet::new();
                for connected in &self.tools {
                    if let Err(message) = tool::validate_agent_tool(connected) {
                        return Err(NodeFailure::new(format!(
                            "connected Tool is invalid: {message}"
                        )));
                    }
                    if !names.insert(connected.name().to_owned()) {
                        return Err(NodeFailure::new(format!(
                            "connected Tool names must be unique: {}",
                            connected.name()
                        )));
                    }
                }
                let request = AgentRequest {
                    run_id: self.run_id,
                    node_id: Some(self.node_id),
                    task_id: None,
                    agent_id: definition.agent_id.clone(),
                    definition,
                    run_working_dir: self.run_working_dir,
                    inputs: self.received,
                    tools: self.tools,
                    dispatcher: self.dispatcher,
                };
                let output = agent::execute(request)
                    .await
                    .map_err(|error| NodeFailure::new(error.to_string()))?;
                Ok(NodeOutput {
                    emitted: BTreeMap::from([(
                        PortId::Out,
                        vec![Arc::new(GraphValue::Text(output.text))],
                    )]),
                    diagnostics: Vec::new(),
                    selected_models: output.selected_models,
                    tool_calls: output.tool_calls,
                })
            }
            NodeKind::Logic { operation } => {
                let values = self
                    .received
                    .iter()
                    .map(|received| received.value.clone())
                    .collect::<Vec<_>>();
                let booleans = values
                    .iter()
                    .map(|value| match value.as_ref() {
                        GraphValue::Boolean(value) => Ok(*value),
                        other => Err(NodeFailure::new(format!(
                            "{} input requires Boolean values; received {}",
                            operation_label(operation),
                            other.data_type().label()
                        ))),
                    })
                    .collect::<Result<Vec<_>, NodeFailure>>()?;
                let result = match operation {
                    crate::model::LogicOperation::And => booleans.iter().all(|value| *value),
                    crate::model::LogicOperation::Or => booleans.iter().any(|value| *value),
                    crate::model::LogicOperation::Xor => {
                        booleans.iter().filter(|value| **value).count() % 2 == 1
                    }
                    crate::model::LogicOperation::Not => {
                        let [value] = booleans.as_slice() else {
                            return Err(NodeFailure::new(
                                "Logic Not requires exactly one Boolean input",
                            ));
                        };
                        !value
                    }
                };
                Ok(one(Arc::new(GraphValue::Boolean(result)), PortId::Out))
            }
            NodeKind::Conditional { predicate } => {
                let mut emitted: BTreeMap<PortId, Vec<Arc<GraphValue>>> = BTreeMap::new();
                let mut decision = true;
                for received in &self.received {
                    let matched = evaluate_predicate(&predicate, &received.value)
                        .map_err(NodeFailure::new)?;
                    decision &= matched;
                    emitted
                        .entry(if matched { PortId::True } else { PortId::False })
                        .or_default()
                        .push(received.value.clone());
                }
                emitted.insert(
                    PortId::Decision,
                    vec![Arc::new(GraphValue::Boolean(decision))],
                );
                Ok(NodeOutput {
                    emitted,
                    ..NodeOutput::empty()
                })
            }
            NodeKind::AgentGroup(_) => Err(NodeFailure::new(
                "agent groups are resolved by the durable runner",
            )),
            NodeKind::HumanGate { .. } => {
                Err(NodeFailure::new("human gates are resolved by the runner"))
            }
            NodeKind::TextOutput => validate_output(
                self.received.iter(),
                "Text",
                &[DataType::Text, DataType::Boolean],
            )
            .map(|()| NodeOutput::empty()),
            NodeKind::CodeOutput { .. } => {
                validate_output(self.received.iter(), "Code", &[DataType::Text])
                    .map(|()| NodeOutput::empty())
            }
            NodeKind::ImageOutput => {
                validate_output(self.received.iter(), "Image", &[DataType::Image])
                    .map(|()| NodeOutput::empty())
            }
            NodeKind::MediaOutput => {
                validate_output(self.received.iter(), "Media", &[DataType::File])
                    .map(|()| NodeOutput::empty())
            }
        }
    }
}

#[derive(Debug, Clone)]
pub enum RunStep {
    Execute(NodeExecution),
    WaitForHuman(PendingHuman),
    WaitForAgents(PendingAgentGroup),
    Finished(RunStatus),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Runner {
    workflow: Workflow,
    order: Vec<NodeId>,
    cursor: usize,
    runs: BTreeMap<NodeId, NodeRun>,
    pending_human: Option<PendingHuman>,
    pending_agents: Option<PendingAgentGroup>,
    run_working_dir: PathBuf,
    cancelled: bool,
    #[serde(default)]
    callable_input: Option<String>,
}

impl Runner {
    pub fn new(workflow: Workflow, run_working_dir: PathBuf) -> Result<Self, WorkflowError> {
        workflow.validate()?;
        if workflow
            .nodes
            .values()
            .any(|node| matches!(node.kind, NodeKind::AgentInput | NodeKind::AgentOutput))
        {
            return Err(WorkflowError::Invalid(
                "agent-boundary workflows must be invoked through a Workflow Tool".into(),
            ));
        }
        let order = workflow.topological_order()?;
        let runs = workflow
            .nodes
            .keys()
            .map(|id| (*id, NodeRun::default()))
            .collect();
        Ok(Self {
            workflow,
            order,
            cursor: 0,
            runs,
            pending_human: None,
            pending_agents: None,
            run_working_dir,
            cancelled: false,
            callable_input: None,
        })
    }

    pub fn new_callable(
        workflow: Workflow,
        run_working_dir: PathBuf,
        input: String,
    ) -> Result<Self, WorkflowError> {
        validate_callable(&workflow)?;
        let order = workflow.topological_order()?;
        let runs = workflow
            .nodes
            .keys()
            .map(|id| (*id, NodeRun::default()))
            .collect();
        Ok(Self {
            workflow,
            order,
            cursor: 0,
            runs,
            pending_human: None,
            pending_agents: None,
            run_working_dir,
            cancelled: false,
            callable_input: Some(input),
        })
    }

    pub fn agent_output(&self) -> Option<String> {
        let node_id = self
            .workflow
            .nodes
            .iter()
            .find(|(_, node)| matches!(node.kind, NodeKind::AgentOutput))
            .map(|(id, _)| *id)?;
        let run = self.runs.get(&node_id)?;
        if run.status != NodeStatus::Succeeded {
            return None;
        }
        let texts = run
            .received
            .iter()
            .filter_map(|received| match received.value.as_ref() {
                GraphValue::Text(text) => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>();
        if texts.is_empty() {
            return None;
        }
        Some(texts.join("\n"))
    }

    pub fn pending_agents(&self) -> Option<&PendingAgentGroup> {
        self.pending_agents.as_ref()
    }

    pub fn reset_stale_nodes(&mut self, max_age_ms: u64) -> bool {
        let now = crate::task::now_ms();
        let mut changed = false;
        for run in self.runs.values_mut() {
            if run.status == NodeStatus::Running
                && run
                    .started_at_ms
                    .is_none_or(|started| now.saturating_sub(started) > max_age_ms)
            {
                run.status = NodeStatus::Pending;
                run.started_at_ms = None;
                run.diagnostics
                    .push("recovered stale deterministic node".into());
                changed = true;
            }
        }
        changed
    }

    pub fn run_working_dir(&self) -> &Path {
        &self.run_working_dir
    }

    pub fn workflow(&self) -> &Workflow {
        &self.workflow
    }

    pub fn node_run(&self, id: NodeId) -> Option<&NodeRun> {
        self.runs.get(&id)
    }

    pub fn runs(&self) -> &BTreeMap<NodeId, NodeRun> {
        &self.runs
    }

    pub fn pending_human(&self) -> Option<&PendingHuman> {
        self.pending_human.as_ref()
    }

    pub fn cancel(&mut self) {
        self.pending_human = None;
        self.pending_agents = None;
        self.cancelled = true;
        for run in self.runs.values_mut() {
            if matches!(run.status, NodeStatus::Running | NodeStatus::Waiting) {
                run.status = NodeStatus::Skipped;
                run.diagnostics.push("run cancelled".into());
            }
        }
    }

    pub fn next_step(&mut self, services: &RunServices) -> RunStep {
        if self.cancelled {
            return RunStep::Finished(RunStatus::Cancelled);
        }
        if let Some(pending) = self.pending_human.clone() {
            return RunStep::WaitForHuman(pending);
        }
        if let Some(pending) = self.pending_agents.clone() {
            return RunStep::WaitForAgents(pending);
        }
        while self.cursor < self.order.len() {
            let id = self.order[self.cursor];
            let node = self.workflow.nodes[&id].clone();
            let received = self.runs[&id].received.clone();
            if node.kind.has_data_input() && received.is_empty() {
                self.set_status(id, NodeStatus::Skipped, Vec::new());
                self.cursor += 1;
                continue;
            }

            if let NodeKind::HumanGate { instructions } = &node.kind {
                let pending = PendingHuman {
                    node_id: id,
                    title: node.title.clone(),
                    instructions: instructions.clone(),
                    values: received,
                };
                self.runs
                    .get_mut(&id)
                    .expect("initialized node run")
                    .received = pending.values.clone();
                self.set_status(id, NodeStatus::Waiting, Vec::new());
                self.pending_human = Some(pending.clone());
                return RunStep::WaitForHuman(pending);
            }

            let connected_tool_failures = self.connected_tool_failures(id);
            let tools = self.connected_tool_definitions(id);
            let pending_members = match &node.kind {
                NodeKind::Agent(definition) if definition.mode == AgentMode::External => Some((
                    definition.start,
                    GroupFlow::Sequential,
                    definition.reviews,
                    vec![(
                        definition.agent_id.clone(),
                        definition.system_prompt.clone(),
                    )],
                )),
                NodeKind::AgentGroup(group) => Some((
                    group.start,
                    group.flow,
                    group.reviews,
                    group
                        .members
                        .iter()
                        .map(|member| (member.agent_id.clone(), member.instructions.clone()))
                        .collect(),
                )),
                _ => None,
            };
            if let Some((start, flow, reviews, members)) = pending_members {
                let group_id = GroupId(uuid::Uuid::new_v4());
                let members = members
                    .into_iter()
                    .map(|(agent_id, instructions)| PendingAgent {
                        task_id: TaskId(uuid::Uuid::new_v4()),
                        agent_id,
                        instructions,
                        values: received.clone(),
                        tools: tools.clone(),
                        reviews,
                    })
                    .collect::<Vec<_>>();
                let pending = PendingAgentGroup {
                    group_id,
                    node_id: id,
                    title: node.title.clone(),
                    flow,
                    start,
                    members,
                };
                self.runs
                    .get_mut(&id)
                    .expect("initialized node run")
                    .received = received;
                self.set_status(id, NodeStatus::Waiting, Vec::new());
                self.pending_agents = Some(pending.clone());
                return RunStep::WaitForAgents(pending);
            }
            self.set_status(id, NodeStatus::Running, Vec::new());
            if let Some(run) = self.runs.get_mut(&id) {
                run.started_at_ms = Some(crate::task::now_ms());
            }
            let agent_id = match &node.kind {
                NodeKind::Agent(definition) => definition.agent_id.clone(),
                _ => "default".to_owned(),
            };
            let agent_input = match &node.kind {
                NodeKind::AgentInput => self.callable_input.clone(),
                _ => None,
            };
            return RunStep::Execute(NodeExecution {
                node_id: id,
                kind: node.kind,
                received,
                tools,
                agent_input,
                run_working_dir: self.run_working_dir.clone(),
                connected_tool_failures,
                run_id: services.run_id,
                agent_id,
                dispatcher: services.dispatcher.clone(),
            });
        }
        RunStep::Finished(self.finish_status())
    }

    pub fn complete(&mut self, id: NodeId, result: Result<NodeOutput, NodeFailure>) -> bool {
        if self
            .pending_human
            .as_ref()
            .is_some_and(|pending| pending.node_id == id)
            || self
                .pending_agents
                .as_ref()
                .is_some_and(|pending| pending.node_id == id)
        {
            return false;
        }
        if !matches!(
            self.runs.get(&id).map(|run| run.status),
            Some(NodeStatus::Running)
        ) {
            return false;
        }
        let output = match result {
            Ok(output) => {
                self.propagate(id, &output.emitted);
                output
            }
            Err(failure) => {
                self.set_status(id, NodeStatus::Failed, vec![failure.message]);
                self.advance_if_current(id);
                return true;
            }
        };
        if let Some(run) = self.runs.get_mut(&id) {
            run.emitted = output.emitted;
            run.diagnostics = output.diagnostics;
            run.selected_models = output.selected_models;
            run.tool_calls = output.tool_calls;
        }
        self.set_status(id, NodeStatus::Succeeded, Vec::new());
        self.advance_if_current(id);
        true
    }

    pub fn complete_group(
        &mut self,
        id: NodeId,
        group_id: GroupId,
        results: Vec<(TaskId, Result<String, String>)>,
    ) -> bool {
        let Some(pending) = self.pending_agents.clone() else {
            return false;
        };
        if pending.node_id != id || pending.group_id != group_id {
            return false;
        }
        let expected = pending
            .members
            .iter()
            .map(|member| member.task_id)
            .collect::<BTreeSet<_>>();
        let actual = results
            .iter()
            .map(|(task_id, _)| *task_id)
            .collect::<BTreeSet<_>>();
        if expected != actual || results.len() != pending.members.len() {
            return false;
        }
        let results = results
            .into_iter()
            .collect::<BTreeMap<TaskId, Result<String, String>>>();
        let mut emitted = Vec::new();
        let mut diagnostics = Vec::new();
        let mut failed = false;
        for member in &pending.members {
            match results
                .get(&member.task_id)
                .expect("validated group result")
            {
                Ok(text) => emitted.push(Arc::new(GraphValue::Text(text.clone()))),
                Err(error) => {
                    failed = true;
                    diagnostics.push(format!("{}: {error}", member.agent_id));
                }
            }
        }
        let emitted = BTreeMap::from([(PortId::Out, emitted)]);
        self.propagate(id, &emitted);
        if let Some(run) = self.runs.get_mut(&id) {
            run.emitted = emitted;
            run.diagnostics.extend(diagnostics);
        }
        self.set_status(
            id,
            if failed {
                NodeStatus::Failed
            } else {
                NodeStatus::Succeeded
            },
            Vec::new(),
        );
        self.pending_agents = None;
        self.advance_if_current(id);
        true
    }

    pub fn resolve_human(&mut self, id: NodeId, approved: bool) -> bool {
        if !self
            .pending_human
            .as_ref()
            .is_some_and(|pending| pending.node_id == id)
        {
            return false;
        }
        let pending = self.pending_human.take().expect("checked pending human");
        let decision = Arc::new(GraphValue::Boolean(approved));
        let output_port = if approved {
            PortId::Approved
        } else {
            PortId::Rejected
        };
        let mut emitted = BTreeMap::new();
        emitted.insert(
            output_port,
            pending
                .values
                .iter()
                .map(|value| value.value.clone())
                .collect::<Vec<_>>(),
        );
        emitted.insert(PortId::Decision, vec![decision]);
        self.propagate(id, &emitted);
        if let Some(run) = self.runs.get_mut(&id) {
            run.emitted = emitted;
        }
        self.set_status(id, NodeStatus::Succeeded, Vec::new());
        self.advance_if_current(id);
        true
    }

    fn connected_tool_definitions(&self, id: NodeId) -> Vec<AgentTool> {
        let mut definitions = Vec::new();
        for edge in &self.workflow.edges {
            if edge.to == id && edge.to_port == PortId::Tools {
                if let Some(definition) = self
                    .workflow
                    .nodes
                    .get(&edge.from)
                    .and_then(|node| node.kind.agent_tool())
                {
                    let order = self
                        .order
                        .iter()
                        .position(|candidate| *candidate == edge.from)
                        .unwrap_or(usize::MAX);
                    definitions.push((order, definition));
                }
            }
        }
        definitions.sort_by_key(|(order, _)| *order);
        definitions
            .into_iter()
            .map(|(_, definition)| definition)
            .collect()
    }

    fn connected_tool_failures(&self, id: NodeId) -> Vec<String> {
        self.connected_tool_definitions(id)
            .iter()
            .filter_map(|definition| match definition {
                AgentTool::Command(command) => tool::validate_tool(command).err(),
                AgentTool::Workflow(workflow) => tool::validate_agent_tool(definition)
                    .and_then(|()| {
                        crate::workflow_tool::resolve(workflow, &self.run_working_dir).map(|_| ())
                    })
                    .err(),
            })
            .collect()
    }

    fn propagate(&mut self, id: NodeId, emitted: &BTreeMap<PortId, Vec<Arc<GraphValue>>>) {
        let source_title = self.workflow.node_title(id).unwrap_or_default().to_owned();
        let edges = self.workflow.edges.clone();
        for edge in edges {
            if edge.from != id || edge.to_port == PortId::Tools {
                continue;
            }
            let Some(values) = emitted.get(&edge.from_port) else {
                continue;
            };
            if let Some(target) = self.runs.get_mut(&edge.to) {
                for value in values {
                    target.received.push(ReceivedValue {
                        value: value.clone(),
                        source_title: source_title.clone(),
                    });
                }
            }
        }
    }

    fn set_status(&mut self, id: NodeId, status: NodeStatus, diagnostics: Vec<String>) {
        if let Some(run) = self.runs.get_mut(&id) {
            run.status = status;
            run.diagnostics.extend(diagnostics);
        }
    }

    fn advance_if_current(&mut self, id: NodeId) {
        if self.order.get(self.cursor) == Some(&id) {
            self.cursor += 1;
        }
    }

    fn finish_status(&self) -> RunStatus {
        if self.cancelled {
            RunStatus::Cancelled
        } else if self
            .runs
            .values()
            .any(|run| run.status == NodeStatus::Failed)
        {
            RunStatus::Failed
        } else {
            RunStatus::Completed
        }
    }
}

pub fn validate_for_run(workflow: &Workflow, run_working_dir: &Path) -> Result<(), String> {
    workflow.validate().map_err(|error| error.to_string())?;
    for node in workflow.nodes.values() {
        match &node.kind {
            NodeKind::Tool(tool) => {
                tool::validate_tool(tool).map_err(|error| format!("{}: {error}", node.title))?
            }
            NodeKind::WorkflowTool(definition) => {
                tool::validate_agent_tool(&AgentTool::Workflow(definition.clone()))
                    .and_then(|()| {
                        crate::workflow_tool::resolve(definition, run_working_dir).map(|_| ())
                    })
                    .map_err(|error| format!("{}: {error}", node.title))?
            }
            NodeKind::Conditional {
                predicate: crate::model::Predicate::Matches(pattern),
            } => {
                regex::Regex::new(pattern)
                    .map_err(|error| format!("{}: invalid regex: {error}", node.title))?;
            }
            NodeKind::Scope {
                max_file_bytes,
                max_total_bytes,
                ..
            } if *max_file_bytes == 0 || *max_total_bytes == 0 => {
                return Err(format!(
                    "{}: scope byte limits must be greater than zero",
                    node.title
                ));
            }
            _ => {}
        }
    }
    crate::external::validate_external(workflow)
}

pub fn validate_callable(workflow: &Workflow) -> Result<(), WorkflowError> {
    workflow.validate()?;
    let inputs = workflow
        .nodes
        .values()
        .filter(|node| matches!(node.kind, NodeKind::AgentInput))
        .count();
    let outputs = workflow
        .nodes
        .values()
        .filter(|node| matches!(node.kind, NodeKind::AgentOutput))
        .count();
    if inputs != 1 || outputs != 1 {
        return Err(WorkflowError::Invalid(
            "callable workflows require exactly one In From Agent and one Out To Agent".into(),
        ));
    }
    Ok(())
}

fn one(value: Arc<GraphValue>, port: PortId) -> NodeOutput {
    NodeOutput {
        emitted: BTreeMap::from([(port, vec![value])]),
        ..NodeOutput::empty()
    }
}

fn one_text(text: String) -> NodeOutput {
    one(Arc::new(GraphValue::Text(text)), PortId::Out)
}

fn operation_label(operation: crate::model::LogicOperation) -> &'static str {
    match operation {
        crate::model::LogicOperation::And => "Logic And",
        crate::model::LogicOperation::Or => "Logic Or",
        crate::model::LogicOperation::Xor => "Logic Xor",
        crate::model::LogicOperation::Not => "Logic Not",
    }
}

fn evaluate_predicate(
    predicate: &crate::model::Predicate,
    value: &GraphValue,
) -> Result<bool, String> {
    use crate::model::Predicate;
    match (predicate, value) {
        (Predicate::Contains(needle), GraphValue::Text(text)) => Ok(text.contains(needle)),
        (Predicate::Equals(expected), GraphValue::Text(text)) => Ok(text == expected),
        (Predicate::Matches(pattern), GraphValue::Text(text)) => regex::Regex::new(pattern)
            .map(|regex| regex.is_match(text))
            .map_err(|error| format!("invalid conditional regex: {error}")),
        (Predicate::IsEmpty, GraphValue::Text(text)) => Ok(text.is_empty()),
        (Predicate::IsTrue, GraphValue::Boolean(value)) => Ok(*value),
        (predicate, value) => Err(format!(
            "{} cannot evaluate {} values",
            predicate_label(predicate),
            value.data_type().label()
        )),
    }
}

fn predicate_label(predicate: &crate::model::Predicate) -> &'static str {
    use crate::model::Predicate;
    match predicate {
        Predicate::Contains(_) => "Conditional Contains",
        Predicate::Equals(_) => "Conditional Equals",
        Predicate::Matches(_) => "Conditional Matches",
        Predicate::IsEmpty => "Conditional Is Empty",
        Predicate::IsTrue => "Conditional Is True",
    }
}

fn validate_output<'a>(
    received: impl Iterator<Item = &'a ReceivedValue>,
    output: &str,
    allowed: &[DataType],
) -> Result<(), NodeFailure> {
    for item in received {
        let actual = item.value.data_type();
        if !allowed.contains(&actual) {
            return Err(NodeFailure::new(format!(
                "{output} Output does not accept {}; it accepts {}",
                actual.label(),
                allowed
                    .iter()
                    .map(|kind| kind.label())
                    .collect::<Vec<_>>()
                    .join(" or ")
            )));
        }
    }
    Ok(())
}

fn load_image(path: &Path) -> Result<crate::model::ImageValue, String> {
    let bytes = std::fs::read(path)
        .map_err(|error| format!("could not read image {}: {error}", path.display()))?;
    if bytes.is_empty() {
        return Err(format!("image is empty: {}", path.display()));
    }
    let cursor = std::io::Cursor::new(&bytes);
    let reader = image::ImageReader::new(cursor)
        .with_guessed_format()
        .map_err(|error| format!("could not detect image {}: {error}", path.display()))?;
    let mime = match reader.format() {
        Some(image::ImageFormat::Png) => "image/png",
        Some(image::ImageFormat::Jpeg) => "image/jpeg",
        Some(image::ImageFormat::Gif) => "image/gif",
        Some(image::ImageFormat::WebP) => "image/webp",
        Some(_) | None => {
            return Err(format!(
                "image must be PNG, JPEG, GIF, or WebP: {}",
                path.display()
            ));
        }
    };
    image::load_from_memory(&bytes)
        .map_err(|error| format!("image could not be decoded: {error}"))?;
    Ok(crate::model::ImageValue {
        path: path.to_path_buf(),
        bytes: Arc::new(bytes),
        mime: mime.to_owned(),
    })
}

fn load_scope(
    root: &Path,
    max_file_bytes: u64,
    max_total_bytes: u64,
) -> Result<(String, Vec<String>), String> {
    if !root.exists() {
        return Err(format!("scope root does not exist: {}", root.display()));
    }
    if root.is_file() {
        let bytes = std::fs::read(root)
            .map_err(|error| format!("could not read scope file {}: {error}", root.display()))?;
        if bytes.len() as u64 > max_file_bytes {
            return Err(format!(
                "scope file {} exceeds max_file_bytes",
                root.display()
            ));
        }
        let contents = std::str::from_utf8(&bytes)
            .map_err(|_| format!("scope file is not UTF-8: {}", root.display()))?;
        if bytes.len() as u64 > max_total_bytes {
            return Err(format!(
                "scope total exceeds max_total_bytes ({max_total_bytes})"
            ));
        }
        let label = root
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| ".".to_owned());
        return Ok((format!("\n\n--- {label} ---\n{contents}"), Vec::new()));
    }

    let mut files = Vec::new();
    let mut traversal_errors = Vec::new();
    for entry in ignore::WalkBuilder::new(root)
        .hidden(true)
        .ignore(true)
        .parents(true)
        .build()
    {
        match entry {
            Ok(entry) => {
                if !entry.file_type().is_some_and(|kind| kind.is_file()) {
                    continue;
                }
                let relative = entry
                    .path()
                    .strip_prefix(root)
                    .unwrap_or(entry.path())
                    .to_path_buf();
                files.push((
                    relative,
                    entry
                        .metadata()
                        .map_err(|error| {
                            format!("could not inspect {}: {error}", entry.path().display())
                        })?
                        .len(),
                ));
            }
            Err(error) => traversal_errors.push(error.to_string()),
        }
    }
    if !traversal_errors.is_empty() {
        return Err(format!(
            "scope traversal failed: {}",
            traversal_errors.join("; ")
        ));
    }
    files.sort_by(|left, right| left.0.cmp(&right.0));

    let mut text = String::new();
    let mut warnings = Vec::new();
    let mut total = 0_u64;
    for (relative, size) in files {
        let label = relative.to_string_lossy().into_owned();
        if size > max_file_bytes {
            warnings.push(format!("skipped {label} (over max_file_bytes)"));
            continue;
        }
        let path = root.join(&relative);
        let bytes = std::fs::read(&path)
            .map_err(|error| format!("could not read scope file {}: {error}", path.display()))?;
        let Ok(contents) = std::str::from_utf8(&bytes) else {
            warnings.push(format!("skipped {label} (binary or non-UTF-8)"));
            continue;
        };
        if total.saturating_add(bytes.len() as u64) > max_total_bytes {
            return Err(format!(
                "scope total exceeds max_total_bytes ({max_total_bytes})"
            ));
        }
        total += bytes.len() as u64;
        text.push_str(&format!("\n\n--- {label} ---\n{contents}"));
    }
    if total == 0 {
        return Err("scope contains no readable UTF-8 files".into());
    }
    Ok((text, warnings))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::CommandTool;
    use crate::{
        dispatch::ToolInvocation,
        model::{AgentDefinition, LogicOperation, Point, Predicate},
    };

    #[derive(Debug)]
    struct TestDispatcher;

    impl ToolDispatcher for TestDispatcher {
        fn dispatch(
            &self,
            invocation: ToolInvocation,
        ) -> futures::future::BoxFuture<'static, crate::tool::CommandResult> {
            Box::pin(async move {
                crate::tool::CommandResult {
                    content: format!("test dispatch: {}", invocation.tool.name()),
                    is_error: false,
                    duration: std::time::Duration::ZERO,
                }
            })
        }
    }

    fn services() -> RunServices {
        RunServices {
            run_id: RunId(uuid::Uuid::new_v4()),
            dispatcher: Arc::new(TestDispatcher),
        }
    }

    async fn run(workflow: Workflow) -> Runner {
        let mut runner =
            Runner::new(workflow.clone(), std::env::current_dir().expect("cwd")).expect("runner");
        let services = services();
        loop {
            match runner.next_step(&services) {
                RunStep::Execute(execution) => {
                    let id = execution.node_id;
                    let result = execution.execute().await;
                    runner.complete(id, result);
                }
                RunStep::WaitForHuman(pending) => {
                    runner.resolve_human(pending.node_id, true);
                }
                RunStep::WaitForAgents(_) => panic!("unexpected durable group in embedded test"),
                RunStep::Finished(_) => break,
            }
        }
        runner
    }

    async fn run_with(workflow: Workflow, decisions: Vec<(NodeId, bool)>) -> Runner {
        let mut runner =
            Runner::new(workflow.clone(), std::env::current_dir().expect("cwd")).expect("runner");
        let services = services();
        let mut decisions = decisions.into_iter();
        loop {
            match runner.next_step(&services) {
                RunStep::Execute(execution) => {
                    let id = execution.node_id;
                    let result = execution.execute().await;
                    runner.complete(id, result);
                }
                RunStep::WaitForHuman(pending) => {
                    let (_, approved) = decisions.next().expect("decision");
                    runner.resolve_human(pending.node_id, approved);
                }
                RunStep::WaitForAgents(_) => panic!("unexpected durable group in embedded test"),
                RunStep::Finished(_) => break,
            }
        }
        runner
    }

    fn chat(workflow: &mut Workflow, text: &str, x: f32) -> NodeId {
        workflow.add_node(
            NodeKind::Chat { text: text.into() },
            Point { x, y: 0.0 },
            None,
        )
    }

    fn output(workflow: &mut Workflow, x: f32) -> NodeId {
        workflow.add_node(NodeKind::TextOutput, Point { x, y: 120.0 }, None)
    }

    #[tokio::test]
    async fn conditional_true_only_runs_the_true_data_branch() {
        let mut workflow = Workflow::default();
        let source = chat(&mut workflow, "hello forseti", 0.0);
        let conditional = workflow.add_node(
            NodeKind::Conditional {
                predicate: Predicate::Contains("hello".into()),
            },
            Point { x: 160.0, y: 0.0 },
            None,
        );
        let true_output = output(&mut workflow, 320.0);
        let false_output = output(&mut workflow, 480.0);
        workflow
            .connect(source, PortId::Out, conditional, PortId::In)
            .expect("connect");
        workflow
            .connect(conditional, PortId::True, true_output, PortId::In)
            .expect("connect");
        workflow
            .connect(conditional, PortId::False, false_output, PortId::In)
            .expect("connect");

        let runner = run(workflow).await;
        assert_eq!(
            runner.node_run(true_output).expect("run").status,
            NodeStatus::Succeeded
        );
        assert_eq!(
            runner.node_run(false_output).expect("run").status,
            NodeStatus::Skipped
        );
    }

    fn callable_workflow() -> Workflow {
        let mut workflow = Workflow::default();
        let input = workflow.add_node(NodeKind::AgentInput, Point { x: 0.0, y: 0.0 }, None);
        let conditional = workflow.add_node(
            NodeKind::Conditional {
                predicate: Predicate::Contains("keep".into()),
            },
            Point { x: 160.0, y: 0.0 },
            None,
        );
        let gate = workflow.add_node(
            NodeKind::HumanGate {
                instructions: "release the output".into(),
            },
            Point { x: 320.0, y: 0.0 },
            None,
        );
        let output = workflow.add_node(NodeKind::AgentOutput, Point { x: 480.0, y: 0.0 }, None);
        workflow
            .connect(input, PortId::Out, conditional, PortId::In)
            .expect("connect input");
        workflow
            .connect(conditional, PortId::True, gate, PortId::In)
            .expect("connect true");
        workflow
            .connect(gate, PortId::Approved, output, PortId::In)
            .expect("connect approved");
        workflow
    }

    async fn run_callable(workflow: Workflow, input: &str) -> Runner {
        let mut runner = Runner::new_callable(
            workflow,
            std::env::current_dir().expect("cwd"),
            input.to_owned(),
        )
        .expect("callable runner");
        let services = services();
        loop {
            match runner.next_step(&services) {
                RunStep::Execute(execution) => {
                    let id = execution.node_id;
                    let result = execution.execute().await;
                    runner.complete(id, result);
                }
                RunStep::WaitForHuman(pending) => {
                    runner.resolve_human(pending.node_id, true);
                }
                RunStep::WaitForAgents(_) => panic!("unexpected durable group in embedded test"),
                RunStep::Finished(_) => break,
            }
        }
        runner
    }

    #[tokio::test]
    async fn callable_workflow_passes_input_through_gate_to_output() {
        let runner = run_callable(callable_workflow(), "keep this").await;
        assert_eq!(runner.finish_status(), RunStatus::Completed);
        assert_eq!(runner.agent_output().as_deref(), Some("keep this"));

        let skipped = run_callable(callable_workflow(), "drop this").await;
        assert_eq!(skipped.finish_status(), RunStatus::Completed);
        assert_eq!(skipped.agent_output(), None);

        let error = Runner::new(callable_workflow(), std::env::current_dir().expect("cwd"))
            .expect_err("boundary workflow must not start embedded");
        assert!(
            error
                .to_string()
                .contains("agent-boundary workflows must be invoked through a Workflow Tool")
        );

        let mut plain = Workflow::default();
        let source = chat(&mut plain, "plain", 0.0);
        let sink = output(&mut plain, 160.0);
        plain
            .connect(source, PortId::Out, sink, PortId::In)
            .expect("connect");
        let error = Runner::new_callable(plain, std::env::current_dir().expect("cwd"), "x".into())
            .expect_err("plain workflow is not callable");
        assert!(
            error
                .to_string()
                .contains("callable workflows require exactly one In From Agent")
        );
    }

    #[tokio::test]
    async fn logic_consumes_conditional_decisions() {
        for (operation, expected) in [
            (LogicOperation::And, true),
            (LogicOperation::Or, true),
            (LogicOperation::Xor, true),
        ] {
            let mut workflow = Workflow::default();
            let source = chat(&mut workflow, "hello", 0.0);
            let conditional = workflow.add_node(
                NodeKind::Conditional {
                    predicate: Predicate::Contains("hello".into()),
                },
                Point { x: 160.0, y: 0.0 },
                None,
            );
            let logic = workflow.add_node(
                NodeKind::Logic { operation },
                Point { x: 320.0, y: 0.0 },
                None,
            );
            let output = output(&mut workflow, 480.0);
            workflow
                .connect(source, PortId::Out, conditional, PortId::In)
                .expect("connect");
            workflow
                .connect(conditional, PortId::Decision, logic, PortId::In)
                .expect("connect");
            workflow
                .connect(conditional, PortId::Decision, output, PortId::In)
                .expect("connect");
            workflow
                .connect(logic, PortId::Out, output, PortId::In)
                .expect("connect");
            let runner = run(workflow).await;
            let values = &runner.node_run(output).expect("run").received;
            assert_eq!(
                values.last().expect("logic value").value.as_ref(),
                &GraphValue::Boolean(expected)
            );
        }
    }

    #[tokio::test]
    async fn rejected_human_output_follows_rejected_edge_without_failing_run() {
        let mut workflow = Workflow::default();
        let source = chat(&mut workflow, "decision", 0.0);
        let gate = workflow.add_node(
            NodeKind::HumanGate {
                instructions: "reject me".into(),
            },
            Point { x: 160.0, y: 0.0 },
            None,
        );
        let approved = output(&mut workflow, 320.0);
        let rejected = output(&mut workflow, 480.0);
        workflow
            .connect(source, PortId::Out, gate, PortId::In)
            .expect("connect");
        workflow
            .connect(gate, PortId::Approved, approved, PortId::In)
            .expect("connect");
        workflow
            .connect(gate, PortId::Rejected, rejected, PortId::In)
            .expect("connect");

        let runner = run_with(workflow, vec![(gate, false)]).await;
        assert_eq!(
            runner.node_run(approved).expect("run").status,
            NodeStatus::Skipped
        );
        assert_eq!(
            runner.node_run(rejected).expect("run").status,
            NodeStatus::Succeeded
        );
        assert_eq!(runner.finish_status(), RunStatus::Completed);
    }

    #[tokio::test]
    async fn cancelling_at_human_gate_discards_pending_decision() {
        let mut workflow = Workflow::default();
        let source = chat(&mut workflow, "decision", 0.0);
        let gate = workflow.add_node(
            NodeKind::HumanGate {
                instructions: "pause".into(),
            },
            Point { x: 160.0, y: 0.0 },
            None,
        );
        let approved = output(&mut workflow, 320.0);
        workflow
            .connect(source, PortId::Out, gate, PortId::In)
            .expect("chat");
        workflow
            .connect(gate, PortId::Approved, approved, PortId::In)
            .expect("gate");
        let mut runner =
            Runner::new(workflow, std::env::current_dir().expect("cwd")).expect("runner");
        let services = services();
        loop {
            match runner.next_step(&services) {
                RunStep::Execute(execution) => {
                    let id = execution.node_id;
                    let result = execution.execute().await;
                    runner.complete(id, result);
                }
                RunStep::WaitForHuman(_) => break,
                RunStep::WaitForAgents(_) => panic!("unexpected durable group"),
                RunStep::Finished(_) => panic!("expected human gate"),
            }
        }
        runner.cancel();
        assert!(runner.pending_human().is_none());
        assert_eq!(
            runner.node_run(gate).expect("gate").status,
            NodeStatus::Skipped
        );
        assert_eq!(
            runner.node_run(approved).expect("output").status,
            NodeStatus::Pending
        );
    }

    #[tokio::test]
    async fn failed_branch_does_not_erase_an_independent_output() {
        let mut workflow = Workflow::default();
        let good = chat(&mut workflow, "good", 0.0);
        let bad = workflow.add_node(
            NodeKind::Chat { text: "   ".into() },
            Point { x: 160.0, y: 0.0 },
            None,
        );
        let good_output = output(&mut workflow, 320.0);
        let bad_output = output(&mut workflow, 480.0);
        workflow
            .connect(good, PortId::Out, good_output, PortId::In)
            .expect("connect");
        workflow
            .connect(bad, PortId::Out, bad_output, PortId::In)
            .expect("connect");
        let runner = run(workflow).await;
        assert_eq!(
            runner.node_run(good_output).expect("run").status,
            NodeStatus::Succeeded
        );
        assert_eq!(
            runner.node_run(bad_output).expect("run").status,
            NodeStatus::Skipped
        );
        assert_eq!(runner.finish_status(), RunStatus::Failed);
    }

    #[tokio::test]
    async fn data_and_tool_fan_in_are_deterministic() {
        let mut workflow = Workflow::default();
        let first = chat(&mut workflow, "first", 0.0);
        let second = chat(&mut workflow, "second", 80.0);
        let tool_a = workflow.add_node(
            NodeKind::Tool(CommandTool {
                name: "a".into(),
                description: "A".into(),
                ..CommandTool::default()
            }),
            Point { x: 160.0, y: 0.0 },
            None,
        );
        let tool_b = workflow.add_node(
            NodeKind::Tool(CommandTool {
                name: "b".into(),
                description: "B".into(),
                ..CommandTool::default()
            }),
            Point { x: 240.0, y: 0.0 },
            None,
        );
        let agent = workflow.add_node(
            NodeKind::Agent(AgentDefinition::default()),
            Point { x: 320.0, y: 120.0 },
            None,
        );
        workflow
            .connect(tool_b, PortId::Tools, agent, PortId::Tools)
            .expect("tool b");
        workflow
            .connect(tool_a, PortId::Tools, agent, PortId::Tools)
            .expect("tool a");
        workflow
            .connect(second, PortId::Out, agent, PortId::In)
            .expect("second");
        workflow
            .connect(first, PortId::Out, agent, PortId::In)
            .expect("first");

        let mut runner =
            Runner::new(workflow, std::env::current_dir().expect("cwd")).expect("runner");
        let services = services();
        let mut tools = None;
        while let RunStep::Execute(execution) = runner.next_step(&services) {
            let is_agent = execution.node_id == agent;
            if is_agent {
                tools = Some(
                    execution
                        .tools
                        .iter()
                        .map(|tool| tool.name().to_owned())
                        .collect::<Vec<_>>(),
                );
                runner.complete(
                    execution.node_id,
                    Err(NodeFailure::new("skip provider in ordering test")),
                );
            } else {
                let id = execution.node_id;
                let result = execution.execute().await;
                runner.complete(id, result);
            }
        }
        let received = &runner.node_run(agent).expect("run").received;
        assert_eq!(
            received
                .iter()
                .map(|value| value.source_title.as_str())
                .collect::<Vec<_>>(),
            vec!["Chat", "Chat 2"]
        );
        assert_eq!(tools.expect("tools"), vec!["a", "b"]);
    }

    #[tokio::test]
    async fn duplicate_tool_names_fail_before_agent_execution() {
        let mut workflow = Workflow::default();
        let source = chat(&mut workflow, "hello", 0.0);
        let first = workflow.add_node(
            NodeKind::Tool(CommandTool {
                name: "same".into(),
                description: "A".into(),
                program: "/bin/cat".into(),
                ..CommandTool::default()
            }),
            Point::default(),
            None,
        );
        let second = workflow.add_node(
            NodeKind::Tool(CommandTool {
                name: "same".into(),
                description: "B".into(),
                program: "/bin/cat".into(),
                ..CommandTool::default()
            }),
            Point { x: 80.0, y: 0.0 },
            None,
        );
        let agent = workflow.add_node(
            NodeKind::Agent(AgentDefinition::default()),
            Point { x: 160.0, y: 160.0 },
            None,
        );
        workflow
            .connect(source, PortId::Out, agent, PortId::In)
            .expect("chat");
        workflow
            .connect(first, PortId::Tools, agent, PortId::Tools)
            .expect("tool a");
        workflow
            .connect(second, PortId::Tools, agent, PortId::Tools)
            .expect("tool b");
        let runner = run(workflow).await;
        assert_eq!(
            runner.node_run(agent).expect("run").status,
            NodeStatus::Failed
        );
        assert!(
            runner
                .node_run(agent)
                .expect("run")
                .diagnostics
                .iter()
                .any(|message| message.contains("unique"))
        );
    }

    #[tokio::test]
    async fn scope_paths_warnings_and_total_limit_are_reported() {
        let root = tempfile::tempdir().expect("tempdir");
        std::fs::write(root.path().join("b.txt"), "b").expect("b");
        std::fs::write(root.path().join("a.txt"), "a").expect("a");
        std::fs::write(root.path().join("binary.bin"), [0xff, 0xfe]).expect("binary");
        std::fs::write(root.path().join("big.txt"), "too large").expect("big");
        let mut workflow = Workflow::default();
        let scope = workflow.add_node(
            NodeKind::Scope {
                root: root.path().to_path_buf(),
                max_file_bytes: 4,
                max_total_bytes: 10,
            },
            Point::default(),
            None,
        );
        let text_output = output(&mut workflow, 160.0);
        workflow
            .connect(scope, PortId::Out, text_output, PortId::In)
            .expect("connect");
        let runner = run(workflow).await;
        let scope_run = runner.node_run(scope).expect("run");
        let text = match scope_run.emitted[&PortId::Out][0].as_ref() {
            GraphValue::Text(text) => text,
            other => panic!("unexpected {other:?}"),
        };
        assert!(text.contains("--- a.txt ---"), "{text}");
        assert!(text.find("a.txt").unwrap() < text.find("b.txt").unwrap());
        assert!(
            scope_run
                .diagnostics
                .iter()
                .any(|warning| warning.contains("binary.bin"))
        );
        assert!(
            scope_run
                .diagnostics
                .iter()
                .any(|warning| warning.contains("big.txt"))
        );
        assert_eq!(
            runner.node_run(text_output).expect("run").status,
            NodeStatus::Succeeded
        );

        let mut workflow = Workflow::default();
        let scope = workflow.add_node(
            NodeKind::Scope {
                root: root.path().to_path_buf(),
                max_file_bytes: 1,
                max_total_bytes: 1,
            },
            Point::default(),
            None,
        );
        let text_output = output(&mut workflow, 160.0);
        workflow
            .connect(scope, PortId::Out, text_output, PortId::In)
            .expect("connect");
        let runner = run(workflow).await;
        assert_eq!(
            runner.node_run(scope).expect("run").status,
            NodeStatus::Failed
        );
        assert!(
            runner
                .node_run(scope)
                .expect("run")
                .diagnostics
                .iter()
                .any(|message| message.contains("max_total_bytes"))
        );
    }

    #[tokio::test]
    async fn image_and_media_values_preserve_original_bytes_and_detected_mime() {
        let root = tempfile::tempdir().expect("tempdir");
        let image_path = root.path().join("picture.png");
        image::RgbaImage::from_pixel(1, 1, image::Rgba([255, 0, 0, 255]))
            .save(&image_path)
            .expect("png");
        let media_path = root.path().join("media.bin");
        std::fs::write(&media_path, [0_u8, 159, 146, 150]).expect("media");

        let mut workflow = Workflow::default();
        let image = workflow.add_node(
            NodeKind::Image {
                path: image_path.clone(),
            },
            Point::default(),
            None,
        );
        let image_output = workflow.add_node(NodeKind::ImageOutput, Point::default(), None);
        let media = workflow.add_node(
            NodeKind::Media {
                path: media_path.clone(),
            },
            Point::default(),
            None,
        );
        let media_output = workflow.add_node(NodeKind::MediaOutput, Point::default(), None);
        workflow
            .connect(image, PortId::Out, image_output, PortId::In)
            .expect("image");
        workflow
            .connect(media, PortId::Out, media_output, PortId::In)
            .expect("media");
        let runner = run(workflow).await;
        let image_run = runner.node_run(image_output).expect("image run");
        let GraphValue::Image(loaded) = image_run.received[0].value.as_ref() else {
            panic!("expected image");
        };
        assert_eq!(loaded.mime, "image/png");
        assert_eq!(
            loaded.bytes.as_slice(),
            std::fs::read(&image_path).expect("bytes")
        );
        let media_run = runner.node_run(media_output).expect("media run");
        let GraphValue::File(loaded) = media_run.received[0].value.as_ref() else {
            panic!("expected file");
        };
        assert_eq!(
            loaded.bytes.as_slice(),
            std::fs::read(&media_path).expect("bytes")
        );

        std::fs::write(&image_path, "not an image").expect("overwrite");
        let mut invalid = Workflow::default();
        let image = invalid.add_node(NodeKind::Image { path: image_path }, Point::default(), None);
        let output = invalid.add_node(NodeKind::ImageOutput, Point::default(), None);
        invalid
            .connect(image, PortId::Out, output, PortId::In)
            .expect("image");
        let runner = run(invalid).await;
        assert_eq!(
            runner.node_run(image).expect("image").status,
            NodeStatus::Failed
        );
    }

    #[tokio::test]
    async fn concrete_output_reports_actual_any_value_mismatch() {
        let mut workflow = Workflow::default();
        let source = chat(&mut workflow, "image please", 0.0);
        let conditional = workflow.add_node(
            NodeKind::Conditional {
                predicate: Predicate::Contains("image".into()),
            },
            Point { x: 160.0, y: 0.0 },
            None,
        );
        let image_output =
            workflow.add_node(NodeKind::ImageOutput, Point { x: 320.0, y: 120.0 }, None);
        workflow
            .connect(source, PortId::Out, conditional, PortId::In)
            .expect("connect");
        workflow
            .connect(conditional, PortId::True, image_output, PortId::In)
            .expect("connect");
        let runner = run(workflow).await;
        assert_eq!(
            runner.node_run(image_output).expect("run").status,
            NodeStatus::Failed
        );
        assert!(runner.node_run(image_output).expect("run").diagnostics[0].contains("Text"));
    }
}
