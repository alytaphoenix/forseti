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
        AgentMode, AgentTool, DataType, EndTarget, GroupFlow, GroupId, HumanGateParameter,
        MAX_START_INPUT_BYTES, NodeId, NodeKind, PortId, ReviewRequirements, RunId, SectionId,
        SectionStatus, StartDefinition, StartInput, StartInputKind, StartPolicy, StartSource,
        StartValues, TaskId, Value as GraphValue, Workflow, WorkflowError,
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
    pub(crate) fn empty() -> Self {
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
    #[serde(default)]
    pub parameters: Vec<HumanGateParameter>,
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
    pub start_values: StartValues,
    pub run_working_dir: PathBuf,
    pub connected_tool_failures: Vec<String>,
    pub run_id: RunId,
    pub agent_id: String,
    pub history: Vec<crate::model::AgentMessage>,
    pub dispatcher: Arc<dyn ToolDispatcher>,
    pub contract_instructions: Option<String>,
}

impl std::fmt::Debug for NodeExecution {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("NodeExecution")
            .field("node_id", &self.node_id)
            .field("kind", &self.kind)
            .field("received", &self.received)
            .field("tools", &self.tools)
            .field("start_values", &self.start_values)
            .field("run_working_dir", &self.run_working_dir)
            .field("connected_tool_failures", &self.connected_tool_failures)
            .field("run_id", &self.run_id)
            .field("agent_id", &self.agent_id)
            .field("dispatcher", &self.dispatcher)
            .field("contract_instructions", &self.contract_instructions)
            .finish()
    }
}

impl NodeExecution {
    pub async fn execute(self, store: &Arc<crate::store::Store>) -> Result<NodeOutput, NodeFailure> {
        match self.kind {
            NodeKind::Contract(definition) => {
                crate::contract::render(&definition, &self.received).map(one_text)
            }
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
            NodeKind::Media { path } => {
                match crate::stage::read_capped_io(&path, crate::stage::MAX_STAGE_FILE_BYTES) {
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
                }
            }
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
            NodeKind::Start(definition) => emit_start_values(&definition, &self.start_values),
            NodeKind::WebhookTrigger(_) => {
                let payload = self
                    .start_values
                    .text
                    .clone()
                    .or_else(|| {
                        self.start_values
                            .json
                            .as_ref()
                            .map(|value| value.to_string())
                    })
                    .ok_or_else(|| {
                        NodeFailure::new("webhook trigger requires an HTTP request payload")
                    })?;
                Ok(one_text(payload))
            }
            NodeKind::End(definition) => {
                validate_output(self.received.iter(), "End", &[DataType::Text])?;
                Ok(NodeOutput {
                    diagnostics: vec![match definition.target {
                        EndTarget::ExternalAgent => {
                            "result returned to the agent that called this workflow".to_owned()
                        }
                        EndTarget::Chat => "reply posted to the conversation".to_owned(),
                    }],
                    ..NodeOutput::empty()
                })
            }
            NodeKind::WorkflowTool(definition) => {
                if let Err(message) = tool::validate_agent_tool(&AgentTool::Workflow(
                    definition.clone(),
                ))
                .and_then(|()| crate::workflow_tool::resolve(&definition, &self.run_working_dir))
                {
                    return Err(NodeFailure::new(message));
                }
                Ok(NodeOutput::empty())
            }
            NodeKind::Agent(mut definition) => {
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
                if let Some(instructions) = self.contract_instructions {
                    definition.system_prompt.push_str(&instructions);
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
                    history: self.history,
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
                let result = evaluate_logic_operation(operation, &self.received)?;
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
            NodeKind::Decision(definition) => {
                crate::decision::execute(&definition, self.received).await
            }
            kind @ (NodeKind::CodeStage(_)
            | NodeKind::Container(_)
            | NodeKind::FileRead { .. }
            | NodeKind::FileCheck { .. }
            | NodeKind::HttpRequest(_)
            | NodeKind::RestOutput(_)
            | NodeKind::JsonExtract { .. }
            | NodeKind::FileWrite { .. }
            | NodeKind::Env { .. }
            | NodeKind::GithubPr(_)
            | NodeKind::Git(_)
            | NodeKind::JiraIssue(_)) => {
                let context = crate::stage::StageContext {
                    run_id: self.run_id,
                    node_id: self.node_id,
                    run_working_dir: &self.run_working_dir,
                    store,
                };
                crate::stage::execute(&kind, self.received, context).await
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
    /// Values the run's Start part receives; empty for workflows without one.
    #[serde(default)]
    start_values: StartValues,
    /// Complete prior dock conversation turns visible to embedded agents.
    #[serde(default)]
    history: Vec<crate::model::AgentMessage>,
}

impl Runner {
    pub fn new(workflow: Workflow, run_working_dir: PathBuf) -> Result<Self, WorkflowError> {
        Self::new_with_inputs(workflow, run_working_dir, StartValues::default())
    }

    /// Entry for everything the app starts itself: a Start addressed to an
    /// external agent only ever runs through the Workflow Tool.
    pub fn new_with_inputs(
        workflow: Workflow,
        run_working_dir: PathBuf,
        start_values: StartValues,
    ) -> Result<Self, WorkflowError> {
        Self::new_with_history(workflow, run_working_dir, start_values, Vec::new())
    }

    pub fn new_with_history(
        workflow: Workflow,
        run_working_dir: PathBuf,
        start_values: StartValues,
        history: Vec<crate::model::AgentMessage>,
    ) -> Result<Self, WorkflowError> {
        workflow.validate()?;
        if workflow
            .nodes
            .values()
            .any(|node| matches!(&node.kind, NodeKind::Start(definition) if definition.source == StartSource::ExternalAgent))
        {
            return Err(WorkflowError::Invalid(
                "workflows started by an external agent must be invoked through a Workflow Tool"
                    .into(),
            ));
        }
        Self::build(workflow, run_working_dir, start_values, history)
    }

    pub fn new_callable(
        workflow: Workflow,
        run_working_dir: PathBuf,
        start_values: StartValues,
    ) -> Result<Self, WorkflowError> {
        validate_callable(&workflow)?;
        Self::build(workflow, run_working_dir, start_values, Vec::new())
    }

    fn build(
        mut workflow: Workflow,
        run_working_dir: PathBuf,
        start_values: StartValues,
        history: Vec<crate::model::AgentMessage>,
    ) -> Result<Self, WorkflowError> {
        agent::resolve_skills(&mut workflow, &run_working_dir).map_err(WorkflowError::Invalid)?;
        let order = workflow.section_aware_order()?;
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
            start_values,
            history,
        })
    }

    pub fn start_values(&self) -> &StartValues {
        &self.start_values
    }

    /// The text an external-agent End received, for the calling agent.
    pub fn agent_output(&self) -> Option<String> {
        let node_id = self.boundary_end(EndTarget::ExternalAgent)?;
        let texts = self.received_texts(node_id)?;
        Some(texts.join("\n"))
    }

    /// Text each chat End received, with the node that received it, so a finished
    /// run can answer the conversation it was started from.
    pub fn chat_replies(&self) -> Vec<(NodeId, String)> {
        self.workflow
            .nodes
            .iter()
            .filter(|(_, node)| {
                matches!(&node.kind, NodeKind::End(definition) if definition.target == EndTarget::Chat)
            })
            .filter_map(|(id, _)| {
                let texts = self.received_texts(*id)?;
                Some((*id, texts.join("\n")))
            })
            .collect()
    }

    fn boundary_end(&self, target: EndTarget) -> Option<NodeId> {
        self.workflow
            .nodes
            .iter()
            .find(|(_, node)| {
                matches!(&node.kind, NodeKind::End(definition) if definition.target == target)
            })
            .map(|(id, _)| *id)
    }

    /// Text the End block received, once it has finished successfully.
    fn received_texts(&self, id: NodeId) -> Option<Vec<&str>> {
        let run = self.runs.get(&id)?;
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
        (!texts.is_empty()).then_some(texts)
    }

    /// Derived progress of one section, for the canvas frame, outline and Activity.
    pub fn section_status(&self, id: SectionId) -> SectionStatus {
        let members = self.workflow.section_members(id);
        if members.is_empty() {
            return SectionStatus::Pending;
        }
        let statuses = members
            .iter()
            .filter_map(|member| self.runs.get(member))
            .map(|run| run.status)
            .collect::<Vec<_>>();
        if statuses
            .iter()
            .any(|status| matches!(status, NodeStatus::Running | NodeStatus::Waiting))
        {
            return SectionStatus::Running;
        }
        if statuses.contains(&NodeStatus::Failed) {
            return SectionStatus::Failed;
        }
        if statuses.iter().all(|status| *status == NodeStatus::Skipped) {
            return SectionStatus::Skipped;
        }
        if statuses.iter().all(|status| {
            matches!(
                status,
                NodeStatus::Succeeded | NodeStatus::Skipped | NodeStatus::Failed
            )
        }) {
            return SectionStatus::Complete;
        }
        SectionStatus::Pending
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
            let incoming_contract = self.incoming_contract(id);
            if let Some(contract_id) = incoming_contract {
                if self.runs.get(&contract_id).map(|run| run.status) != Some(NodeStatus::Succeeded) {
                    self.set_status(
                        id,
                        NodeStatus::Skipped,
                        vec![format!(
                            "Contract {} did not succeed",
                            self.workflow.node_title(contract_id).unwrap_or_default()
                        )],
                    );
                    self.cursor += 1;
                    continue;
                }
            }
            let contract_ready = incoming_contract.is_some();
            let has_incoming_data = self
                .workflow
                .edges
                .iter()
                .any(|edge| edge.to == id && edge.to_port != PortId::Tools);
            if node.kind.has_data_input()
                && received.is_empty()
                && !contract_ready
                && (!node.kind.input_optional() || has_incoming_data)
            {
                self.set_status(id, NodeStatus::Skipped, Vec::new());
                self.cursor += 1;
                continue;
            }

            if let NodeKind::HumanGate {
                instructions,
                parameters,
            } = &node.kind
            {
                let pending = PendingHuman {
                    node_id: id,
                    title: node.title.clone(),
                    instructions: instructions.clone(),
                    values: received,
                    parameters: parameters.clone(),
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
            let contract_instructions = self.contract_instructions(id);
            let pending_members = match &node.kind {
                NodeKind::Agent(definition)
                    if matches!(
                        definition.mode,
                        AgentMode::External | AgentMode::Orchestrator
                    ) =>
                {
                    let reviews = self
                        .contract_reviews(id)
                        .unwrap_or_else(|| definition.reviews.clone());
                    let instructions = external_agent_instructions(
                        &definition.system_prompt,
                        contract_instructions.as_deref(),
                        &reviews,
                    );
                    Some((
                        definition.start,
                        GroupFlow::Sequential,
                        reviews,
                        vec![(definition.agent_id.clone(), instructions)],
                    ))
                }
                NodeKind::AgentGroup(group) => {
                    let reviews = self
                        .contract_reviews(id)
                        .unwrap_or_else(|| group.reviews.clone());
                    let members = group
                        .members
                        .iter()
                        .map(|member| {
                            (
                                member.agent_id.clone(),
                                external_agent_instructions(
                                    &member.instructions,
                                    contract_instructions.as_deref(),
                                    &reviews,
                                ),
                            )
                        })
                        .collect();
                    Some((group.start, group.flow, reviews, members))
                }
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
                        reviews: reviews.clone(),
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
            return RunStep::Execute(NodeExecution {
                node_id: id,
                kind: node.kind,
                received,
                tools,
                start_values: self.start_values.clone(),
                run_working_dir: self.run_working_dir.clone(),
                connected_tool_failures,
                run_id: services.run_id,
                agent_id,
                history: self.history.clone(),
                dispatcher: services.dispatcher.clone(),
                contract_instructions,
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

    /// Resolve a waiting human gate. `answers` are normalized against the gate's
    /// declared parameters: only declared names survive, unanswered optional
    /// parameters become empty strings. Approving with a blank required answer
    /// returns `false` and leaves the gate pending.
    pub fn resolve_human(
        &mut self,
        id: NodeId,
        approved: bool,
        answers: BTreeMap<String, String>,
    ) -> bool {
        let Some(pending) = self
            .pending_human
            .as_ref()
            .filter(|pending| pending.node_id == id)
        else {
            return false;
        };
        let normalized = normalize_gate_answers(&pending.parameters, &answers);
        if approved
            && pending.parameters.iter().any(|parameter| {
                parameter.required
                    && normalized
                        .get(&parameter.name)
                        .is_none_or(|value| value.trim().is_empty())
            })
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
        if approved {
            emitted.insert(
                PortId::Response,
                vec![Arc::new(GraphValue::Text(
                    serde_json::to_string(&normalized).expect("string map is serializable"),
                ))],
            );
        }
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

    fn incoming_contract(&self, id: NodeId) -> Option<NodeId> {
        self.workflow.incoming_contract(id)
    }

    fn contract_reviews(&self, id: NodeId) -> Option<ReviewRequirements> {
        self.workflow.contract_reviews(id)
    }

    fn contract_instructions(&self, id: NodeId) -> Option<String> {
        let contract_id = self.incoming_contract(id)?;
        let run = self.runs.get(&contract_id)?;
        if run.status != NodeStatus::Succeeded {
            return None;
        }
        let title = self.workflow.node_title(contract_id)?;
        let text = run
            .emitted
            .get(&PortId::Out)?
            .iter()
            .filter_map(|value| match value.as_ref() {
                GraphValue::Text(text) => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        Some(format!("\n\n## Contract: {title}\n\n{text}"))
    }

    fn propagate(&mut self, id: NodeId, emitted: &BTreeMap<PortId, Vec<Arc<GraphValue>>>) {
        let source_title = self.workflow.node_title(id).unwrap_or_default().to_owned();
        let edges = self.workflow.edges.clone();
        for edge in edges {
            if edge.from != id || edge.to_port == PortId::Tools {
                continue;
            }
            let contract_instruction = self.workflow.nodes.get(&id).is_some_and(|node| {
                matches!(node.kind, NodeKind::Contract(_))
            }) && self.workflow.nodes.get(&edge.to).is_some_and(|node| {
                matches!(node.kind, NodeKind::Agent(_) | NodeKind::AgentGroup(_))
            });
            if contract_instruction {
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationIssue {
    pub field: String,
    pub message: String,
}

impl ValidationIssue {
    pub(crate) fn new(field: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            field: field.into(),
            message: message.into(),
        }
    }
}

pub fn validate_configuration_issues(
    workflow: &Workflow,
    run_working_dir: &Path,
) -> Result<Vec<(NodeId, ValidationIssue)>, String> {
    workflow.validate().map_err(|error| error.to_string())?;
    let mut issues = Vec::new();
    for node in workflow.nodes.values() {
        match &node.kind {
            NodeKind::Tool(tool) => {
                if let Err((field, error)) = tool::validate_tool_with_field(tool) {
                    issues.push((node.id, ValidationIssue::new(field, error)));
                }
            }
            NodeKind::WorkflowTool(definition) => {
                if let Err(error) =
                    tool::validate_agent_tool(&AgentTool::Workflow(definition.clone()))
                {
                    issues.push((node.id, ValidationIssue::new("tool", error)));
                }
            }
            NodeKind::Conditional {
                predicate: crate::model::Predicate::Matches(pattern),
            } => {
                if let Err(error) = regex::Regex::new(pattern) {
                    issues.push((
                        node.id,
                        ValidationIssue::new("pattern", format!("invalid regex: {error}")),
                    ));
                }
            }
            NodeKind::Scope {
                max_file_bytes,
                max_total_bytes,
                ..
            } if *max_file_bytes == 0 || *max_total_bytes == 0 => {
                issues.push((
                    node.id,
                    ValidationIssue::new(
                        "max_file_bytes",
                        "scope byte limits must be greater than zero",
                    ),
                ));
            }
            NodeKind::Agent(agent) => {
                if let Some(acp) = &agent.acp {
                    if let Err(error) = acp.validate() {
                        issues.push((node.id, ValidationIssue::new("acp_command", error)));
                    }
                }
            }
            _ => {}
        }
        for issue in crate::stage::validate_fields(&node.kind)
            .into_iter()
            .chain(crate::contract::validate_fields(&node.kind))
            .chain(crate::decision::validate_fields(&node.kind))
            .chain(crate::webhook::validate_fields(&node.kind))
        {
            issues.push((node.id, issue));
        }
        if let Some(directory) = crate::stage::configured_working_dir(&node.kind) {
            let resolved = if directory.is_absolute() {
                directory.to_path_buf()
            } else {
                run_working_dir.join(directory)
            };
            if !resolved.is_dir() {
                return Err(format!(
                    "{}: working directory does not exist: {}",
                    node.title,
                    resolved.display()
                ));
            }
        }
    }
    let mut resolved = workflow.clone();
    agent::resolve_skills(&mut resolved, run_working_dir)?;
    crate::external::validate_external(workflow)?;
    Ok(issues)
}

pub(crate) fn validate_configuration(
    workflow: &Workflow,
    run_working_dir: &Path,
) -> Result<(), String> {
    workflow.validate().map_err(|error| error.to_string())?;
    for node in workflow.nodes.values() {
        match &node.kind {
            NodeKind::Tool(tool) => {
                tool::validate_tool(tool).map_err(|error| format!("{}: {error}", node.title))?
            }
            NodeKind::WorkflowTool(definition) => {
                tool::validate_agent_tool(&AgentTool::Workflow(definition.clone()))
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
        if let Err(error) = crate::stage::validate_kind(&node.kind) {
            return Err(format!("{}: {error}", node.title));
        }
        if let Err(error) = crate::contract::validate_kind(&node.kind) {
            return Err(format!("{}: {error}", node.title));
        }
        if let Err(error) = crate::decision::validate_kind(&node.kind) {
            return Err(format!("{}: {error}", node.title));
        }
        if let Err(error) = crate::webhook::validate_kind(&node.kind) {
            return Err(format!("{}: {error}", node.title));
        }
        if let Some(directory) = crate::stage::configured_working_dir(&node.kind) {
            let resolved = if directory.is_absolute() {
                directory.to_path_buf()
            } else {
                run_working_dir.join(directory)
            };
            if !resolved.is_dir() {
                return Err(format!(
                    "{}: working directory does not exist: {}",
                    node.title,
                    resolved.display()
                ));
            }
        }
    }
    let mut resolved = workflow.clone();
    agent::resolve_skills(&mut resolved, run_working_dir)?;
    crate::external::validate_external(workflow)
}

pub fn validate_for_run(workflow: &Workflow, run_working_dir: &Path) -> Result<(), String> {
    validate_configuration(workflow, run_working_dir)?;
    for node in workflow.nodes.values() {
        if let NodeKind::WorkflowTool(definition) = &node.kind {
            crate::workflow_tool::resolve(definition, run_working_dir)
                .map_err(|error| format!("{}: {error}", node.title))?;
        }
    }
    Ok(())
}

/// Answers restricted to the gate's declared parameters, in parameter order,
/// with empty strings for unanswered optional parameters.
fn normalize_gate_answers(
    parameters: &[HumanGateParameter],
    answers: &BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    parameters
        .iter()
        .map(|parameter| {
            (
                parameter.name.clone(),
                answers.get(&parameter.name).cloned().unwrap_or_default(),
            )
        })
        .collect()
}

/// A workflow an external agent can invoke: validation already guarantees exactly
/// one Start and one End on the same channel, so a chat Start is not callable.
pub fn validate_callable(workflow: &Workflow) -> Result<(), WorkflowError> {
    workflow.validate()?;
    if !workflow
        .nodes
        .values()
        .any(|node| matches!(&node.kind, NodeKind::Start(definition) if definition.source == StartSource::ExternalAgent))
    {
        return Err(WorkflowError::Invalid(
            "callable workflows require a Start addressed to an external agent".into(),
        ));
    }
    Ok(())
}

/// Emit one port per declared Start input. Absent optional inputs emit nothing,
/// which is how the runner already releases downstream blocks.
fn emit_start_values(
    definition: &StartDefinition,
    values: &StartValues,
) -> Result<NodeOutput, NodeFailure> {
    let mut emitted: BTreeMap<PortId, Vec<Arc<GraphValue>>> = BTreeMap::new();
    for input in &definition.inputs {
        match start_input_value(input, values) {
            Ok(Some(value)) => {
                emitted.insert(input.kind.port(), vec![value]);
            }
            Ok(None) if input.required => {
                return Err(NodeFailure::new(format!(
                    "Start requires the {} input",
                    input.name
                )));
            }
            Ok(None) => {}
            Err(message) => return Err(NodeFailure::new(message)),
        }
    }
    if emitted.is_empty() {
        return Err(NodeFailure::new(format!(
            "Start received no input; it expects {}",
            definition
                .inputs
                .iter()
                .map(|input| format!("{} ({})", input.name, input.kind.label()))
                .collect::<Vec<_>>()
                .join(", ")
        )));
    }
    Ok(NodeOutput {
        emitted,
        ..NodeOutput::empty()
    })
}

fn start_input_value(
    input: &StartInput,
    values: &StartValues,
) -> Result<Option<Arc<GraphValue>>, String> {
    let path = match input.kind {
        StartInputKind::Text => {
            return Ok(values
                .text
                .clone()
                .filter(|text| !text.is_empty())
                .map(|text| Arc::new(GraphValue::Text(text))));
        }
        StartInputKind::Json => {
            return Ok(values
                .json
                .clone()
                .filter(|json| !json.is_null())
                .map(|json| Arc::new(GraphValue::Text(json.to_string()))));
        }
        StartInputKind::File => values.file.as_ref(),
        StartInputKind::Image => values.image.as_ref(),
    };
    let Some(path) = path else { return Ok(None) };
    if input.kind == StartInputKind::Image {
        return load_image(path).map(|value| Some(Arc::new(GraphValue::Image(value))));
    }
    let size = std::fs::metadata(path)
        .map(|metadata| metadata.len())
        .map_err(|error| format!("could not read {}: {error}", path.display()))?;
    if size > MAX_START_INPUT_BYTES {
        return Err(format!(
            "{} is over the {} MiB Start input limit",
            path.display(),
            MAX_START_INPUT_BYTES / (1024 * 1024)
        ));
    }
    let bytes = std::fs::read(path)
        .map_err(|error| format!("could not read {}: {error}", path.display()))?;
    Ok(Some(Arc::new(GraphValue::File(
        crate::model::BinaryValue {
            path: path.clone(),
            bytes: Arc::new(bytes),
        },
    ))))
}

fn one(value: Arc<GraphValue>, port: PortId) -> NodeOutput {
    NodeOutput {
        emitted: BTreeMap::from([(port, vec![value])]),
        ..NodeOutput::empty()
    }
}

fn external_agent_instructions(
    base: &str,
    contract: Option<&str>,
    reviews: &ReviewRequirements,
) -> String {
    let mut instructions = base.to_owned();
    if let Some(contract) = contract {
        instructions.push_str(contract);
    }
    if reviews.plan == crate::model::ReviewMode::Required {
        instructions.push_str("\n\nForseti policy: submit a plan with forseti_submit_plan and wait for approval before doing work or calling connected tools.");
    }
    if reviews.diff == crate::model::ReviewMode::Required {
        instructions.push_str("\n\nForseti policy: submit the final diff with forseti_submit_diff and do not commit, push, or create a PR until review is approved.");
    }
    instructions
}

fn one_text(text: String) -> NodeOutput {
    one(Arc::new(GraphValue::Text(text)), PortId::Out)
}

pub(crate) fn operation_label(operation: crate::model::LogicOperation) -> &'static str {
    match operation {
        crate::model::LogicOperation::And => "Logic And",
        crate::model::LogicOperation::Or => "Logic Or",
        crate::model::LogicOperation::Xor => "Logic Xor",
        crate::model::LogicOperation::Not => "Logic Not",
    }
}

pub(crate) fn evaluate_logic_operation(
    operation: crate::model::LogicOperation,
    received: &[ReceivedValue],
) -> Result<bool, NodeFailure> {
    let booleans = received
        .iter()
        .map(|received| match received.value.as_ref() {
            GraphValue::Boolean(value) => Ok(*value),
            other => Err(NodeFailure::new(format!(
                "{} input requires Boolean values; received {}",
                operation_label(operation),
                other.data_type().label()
            ))),
        })
        .collect::<Result<Vec<_>, NodeFailure>>()?;
    Ok(match operation {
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
    })
}

pub(crate) fn evaluate_predicate(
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

pub(crate) fn predicate_label(predicate: &crate::model::Predicate) -> &'static str {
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
    let bytes = crate::stage::read_capped_io(path, crate::stage::MAX_STAGE_FILE_BYTES)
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
        let read_limit = max_file_bytes.min(crate::stage::MAX_STAGE_FILE_BYTES);
        let bytes = match crate::stage::read_capped_io(root, read_limit) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::InvalidData => {
                return Err(format!(
                    "scope file {} exceeds max_file_bytes",
                    root.display()
                ));
            }
            Err(error) => {
                return Err(format!(
                    "could not read scope file {}: {error}",
                    root.display()
                ));
            }
        };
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
        let read_limit = max_file_bytes.min(crate::stage::MAX_STAGE_FILE_BYTES);
        let bytes = match crate::stage::read_capped_io(&path, read_limit) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::InvalidData => {
                warnings.push(format!("skipped {label} (over max_file_bytes)"));
                continue;
            }
            Err(error) => {
                return Err(format!(
                    "could not read scope file {}: {error}",
                    path.display()
                ));
            }
        };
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
        model::{
            AgentDefinition, CodeStageDefinition, DecisionDefinition, DecisionMode, DecisionOption,
            DecisionProvider, DecisionRule, EndDefinition, FilePredicate, GithubPrAction,
            GithubPrDefinition, HttpHeader, HttpMethod, HttpRequestDefinition, HumanGateParameter,
            JiraAction, JiraIssueDefinition, LogicOperation, Point, Predicate, Rect,
        },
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

    async fn execute_node(mut execution: NodeExecution) -> Result<NodeOutput, NodeFailure> {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = crate::store::Store::open(dir.path().join("runtime.redb")).expect("store");
        if matches!(&execution.kind, NodeKind::Git(_) | NodeKind::GithubPr(_)) {
            // Durable delivery stages persist their operation against a real run.
            let record = store
                .create_run(
                    None,
                    execution.run_working_dir.clone(),
                    Workflow::default(),
                    None,
                )
                .expect("run record");
            execution.run_id = record.id;
        }
        execution.execute(&store).await
    }

    async fn run(workflow: Workflow) -> Runner {
        run_in(workflow, &std::env::current_dir().expect("cwd")).await
    }

    async fn run_in(workflow: Workflow, working_dir: &Path) -> Runner {
        let mut runner = Runner::new(workflow, working_dir.to_path_buf()).expect("runner");
        let services = services();
        loop {
            match runner.next_step(&services) {
                RunStep::Execute(execution) => {
                    let id = execution.node_id;
                    let result = execute_node(execution).await;
                    runner.complete(id, result);
                }
                RunStep::WaitForHuman(pending) => {
                    runner.resolve_human(pending.node_id, true, BTreeMap::new());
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
                    let result = execute_node(execution).await;
                    runner.complete(id, result);
                }
                RunStep::WaitForHuman(pending) => {
                    let (_, approved) = decisions.next().expect("decision");
                    runner.resolve_human(pending.node_id, approved, BTreeMap::new());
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

    fn decision_definition(ids: &[&str]) -> DecisionDefinition {
        DecisionDefinition {
            options: ids
                .iter()
                .map(|id| DecisionOption {
                    id: (*id).to_owned(),
                    description: String::new(),
                })
                .collect(),
            ..DecisionDefinition::default()
        }
    }

    fn code_stage(program: &str, script: &str) -> NodeKind {
        NodeKind::CodeStage(CodeStageDefinition {
            program: program.into(),
            args: vec!["-c".into(), script.into()],
            ..CodeStageDefinition::default()
        })
    }

    /// Exit status picks the exclusive branch; stdout is the payload either way.
    const ROUTER_SCRIPT: &str = r#"input=$(cat); case "$input" in *pass*) printf approved;; *) printf rejected; exit 1;; esac"#;

    fn emitted_text(runner: &Runner, id: NodeId, port: PortId) -> Option<String> {
        let value = runner.node_run(id)?.emitted.get(&port)?.first()?.clone();
        match value.as_ref() {
            GraphValue::Text(text) => Some(text.clone()),
            other => panic!(
                "expected text on {port:?}, received {}",
                other.data_type().label()
            ),
        }
    }

    fn emitted_decision(runner: &Runner, id: NodeId) -> Option<bool> {
        let value = runner
            .node_run(id)?
            .emitted
            .get(&PortId::Decision)?
            .first()?
            .clone();
        match value.as_ref() {
            GraphValue::Boolean(decision) => Some(*decision),
            other => panic!(
                "expected boolean decision, received {}",
                other.data_type().label()
            ),
        }
    }

    /// One-shot HTTP server answering `responses` in order, recording each request
    /// so tests can assert method, path, headers, and body without a live service.
    fn spawn_test_server(responses: &[(u16, &str)]) -> (String, std::sync::mpsc::Receiver<String>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let (sender, receiver) = std::sync::mpsc::channel();
        let responses: Vec<(u16, String)> = responses
            .iter()
            .map(|&(status, body)| (status, body.to_owned()))
            .collect();
        std::thread::spawn(move || {
            for (status, body) in responses {
                let (mut stream, _) = listener.accept().expect("accept");
                let mut bytes: Vec<u8> = Vec::new();
                let mut chunk = [0_u8; 4_096];
                loop {
                    let read = stream.read(&mut chunk).unwrap_or(0);
                    if read == 0 {
                        break;
                    }
                    bytes.extend_from_slice(&chunk[..read]);
                    let head = String::from_utf8_lossy(&bytes)
                        .find("\r\n\r\n")
                        .map(|end| (end, String::from_utf8_lossy(&bytes[..end]).into_owned()));
                    if let Some((end, head)) = head {
                        let declared = head
                            .lines()
                            .find_map(|line| line.strip_prefix("Content-Length:"))
                            .and_then(|value| value.trim().parse::<usize>().ok())
                            .unwrap_or(0);
                        if bytes.len() >= end + 4 + declared {
                            break;
                        }
                    }
                }
                let _ = sender.send(String::from_utf8_lossy(&bytes).into_owned());
                let head = format!(
                    "HTTP/1.1 {status} OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(body.as_bytes());
                let _ = stream.flush();
            }
        });
        (format!("http://127.0.0.1:{port}"), receiver)
    }

    fn request_line(request: &str) -> String {
        request.lines().next().expect("request line").to_owned()
    }

    fn request_body(request: &str) -> serde_json::Value {
        let body = request.split("\r\n\r\n").nth(1).expect("request body");
        serde_json::from_str(body).expect("json request body")
    }

    fn received_text(runner: &Runner, id: NodeId) -> String {
        runner
            .node_run(id)
            .expect("run")
            .received
            .iter()
            .map(|value| match value.value.as_ref() {
                GraphValue::Text(text) => text.clone(),
                other => panic!(
                    "expected text input, received {}",
                    other.data_type().label()
                ),
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn fake_executable(root: &Path, name: &str, script: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = root.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).expect("script");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
            .expect("permissions");
        path
    }

    fn gate_parameters() -> Vec<HumanGateParameter> {
        vec![
            HumanGateParameter {
                name: "risk".into(),
                prompt: "Risk level".into(),
                required: true,
            },
            HumanGateParameter {
                name: "note".into(),
                prompt: "Notes".into(),
                required: false,
            },
        ]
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

    #[tokio::test]
    async fn decision_rules_select_one_branch_and_emit_the_response_json() {
        let mut workflow = Workflow::default();
        let source = chat(&mut workflow, "please revise this", 0.0);
        let decision = workflow.add_node(
            NodeKind::Decision(DecisionDefinition {
                mode: DecisionMode::Rules,
                rules: vec![
                    DecisionRule {
                        predicate: Predicate::Contains("approve".into()),
                        option: "approve".into(),
                    },
                    DecisionRule {
                        predicate: Predicate::Contains("revise".into()),
                        option: "revise".into(),
                    },
                ],
                fallback: "approve".into(),
                ..DecisionDefinition::default()
            }),
            Point { x: 160.0, y: 0.0 },
            None,
        );
        let approve_output = output(&mut workflow, 320.0);
        let revise_output = output(&mut workflow, 480.0);
        let response_output = output(&mut workflow, 640.0);
        workflow
            .connect(source, PortId::Out, decision, PortId::In)
            .expect("connect input");
        workflow
            .connect(decision, PortId::Branch(0), approve_output, PortId::In)
            .expect("connect approve");
        workflow
            .connect(decision, PortId::Branch(1), revise_output, PortId::In)
            .expect("connect revise");
        workflow
            .connect(decision, PortId::Response, response_output, PortId::In)
            .expect("connect response");

        let runner = run(workflow).await;
        assert_eq!(runner.finish_status(), RunStatus::Completed);
        assert_eq!(
            runner.node_run(revise_output).expect("revise").status,
            NodeStatus::Succeeded
        );
        assert_eq!(received_text(&runner, revise_output), "please revise this");
        assert_eq!(
            runner.node_run(approve_output).expect("approve").status,
            NodeStatus::Skipped
        );
        assert_eq!(
            received_text(&runner, response_output),
            r#"{"choice":"revise","reason":"rule 1 matched","source":"rules"}"#
        );
        assert!(
            runner
                .node_run(decision)
                .expect("decision")
                .diagnostics
                .contains(&"decision: revise (rules)".to_owned())
        );
    }

    #[tokio::test]
    async fn decision_system_one_model_routes_the_selected_option() {
        const SYSTEM_ONE_BODY: &str = r#"{"id":"r1","model":"local-decider","answers":{"course_of_action":{"value":{"type":"choice","choice":"escalate","probabilities":{"approve":0.1,"revise":0.2,"escalate":0.7}},"confidence":0.9}}}"#;
        let (base, requests) = spawn_test_server(&[(200, SYSTEM_ONE_BODY)]);
        let mut workflow = Workflow::default();
        let source = chat(&mut workflow, "please escalate this", 0.0);
        let mut definition = decision_definition(&["approve", "revise", "escalate"]);
        definition.mode = DecisionMode::Model;
        definition.model.provider = DecisionProvider::SystemOne;
        definition.model.endpoint = format!("{base}/custom/systemone");
        definition.model.model = "local-decider".into();
        definition.model.instructions = "Pick the course of action.".into();
        let decision = workflow.add_node(
            NodeKind::Decision(definition),
            Point { x: 160.0, y: 0.0 },
            None,
        );
        let approve_output = output(&mut workflow, 320.0);
        let revise_output = output(&mut workflow, 480.0);
        let escalate_output = output(&mut workflow, 640.0);
        let response_output = output(&mut workflow, 800.0);
        workflow
            .connect(source, PortId::Out, decision, PortId::In)
            .expect("connect input");
        for (port, sink) in [
            (PortId::Branch(0), approve_output),
            (PortId::Branch(1), revise_output),
            (PortId::Branch(2), escalate_output),
            (PortId::Response, response_output),
        ] {
            workflow
                .connect(decision, port, sink, PortId::In)
                .expect("connect decision output");
        }

        let runner = run(workflow).await;
        assert_eq!(runner.finish_status(), RunStatus::Completed);
        let request = requests
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("System One request");
        assert!(
            request_line(&request).starts_with("POST /custom/systemone HTTP/1.1"),
            "{request}"
        );
        assert!(
            !request
                .lines()
                .any(|line| line.to_ascii_lowercase().starts_with("authorization:")),
            "{request}"
        );
        let body = request_body(&request);
        assert_eq!(body["model"].as_str(), Some("local-decider"));
        let question = &body["questions"]["course_of_action"];
        assert_eq!(question["type"].as_str(), Some("choice"));
        let criteria = question["criteria"].as_object().expect("criteria");
        assert_eq!(criteria.len(), 3);
        for id in ["approve", "revise", "escalate"] {
            assert!(criteria.contains_key(id), "missing criterion {id}");
        }
        assert_eq!(
            body["state"]["inputs"][0]["text"].as_str(),
            Some("please escalate this")
        );
        assert_eq!(
            runner.node_run(escalate_output).expect("escalate").status,
            NodeStatus::Succeeded
        );
        assert_eq!(
            runner.node_run(approve_output).expect("approve").status,
            NodeStatus::Skipped
        );
        assert_eq!(
            runner.node_run(revise_output).expect("revise").status,
            NodeStatus::Skipped
        );
        let response: serde_json::Value =
            serde_json::from_str(&received_text(&runner, response_output)).expect("response JSON");
        assert_eq!(response["choice"].as_str(), Some("escalate"));
        assert_eq!(response["source"].as_str(), Some("system_one"));
        assert_eq!(response["probabilities"]["escalate"].as_f64(), Some(0.7));
        assert_eq!(response["confidence"].as_f64(), Some(0.9));
        assert_eq!(
            runner.node_run(decision).expect("decision").selected_models,
            vec!["local-decider".to_owned()]
        );
    }

    #[tokio::test]
    async fn decision_chat_model_routes_the_replied_option() {
        let (base, requests) = spawn_test_server(&[(
            200,
            r#"{"choices":[{"message":{"role":"assistant","content":"  revise\n"}}]}"#,
        )]);
        let mut workflow = Workflow::default();
        let source = chat(&mut workflow, "please revise this", 0.0);
        let mut definition = decision_definition(&["approve", "revise"]);
        definition.mode = DecisionMode::Model;
        definition.model.provider = DecisionProvider::Chat;
        definition.model.endpoint = format!("{base}/custom/chat");
        definition.model.model = "chat-decider".into();
        definition.model.instructions = "Choose the next step.".into();
        let decision = workflow.add_node(
            NodeKind::Decision(definition),
            Point { x: 160.0, y: 0.0 },
            None,
        );
        let approve_output = output(&mut workflow, 320.0);
        let revise_output = output(&mut workflow, 480.0);
        let response_output = output(&mut workflow, 640.0);
        workflow
            .connect(source, PortId::Out, decision, PortId::In)
            .expect("connect input");
        workflow
            .connect(decision, PortId::Branch(0), approve_output, PortId::In)
            .expect("connect approve");
        workflow
            .connect(decision, PortId::Branch(1), revise_output, PortId::In)
            .expect("connect revise");
        workflow
            .connect(decision, PortId::Response, response_output, PortId::In)
            .expect("connect response");

        let runner = run(workflow).await;
        assert_eq!(runner.finish_status(), RunStatus::Completed);
        let request = requests
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("chat request");
        assert!(
            request_line(&request).starts_with("POST /custom/chat HTTP/1.1"),
            "{request}"
        );
        let body = request_body(&request);
        let system = body["messages"][0]["content"]
            .as_str()
            .expect("system message");
        assert!(system.contains("- approve"), "{system}");
        assert!(system.contains("- revise"), "{system}");
        assert_eq!(
            runner.node_run(revise_output).expect("revise").status,
            NodeStatus::Succeeded
        );
        assert_eq!(
            runner.node_run(approve_output).expect("approve").status,
            NodeStatus::Skipped
        );
        assert_eq!(
            received_text(&runner, response_output),
            r#"{"choice":"revise","reason":"revise","source":"chat"}"#
        );
    }

    fn chat_decision_workflow(base: &str) -> (Workflow, NodeId) {
        let mut workflow = Workflow::default();
        let source = chat(&mut workflow, "please revise this", 0.0);
        let mut definition = decision_definition(&["approve", "revise"]);
        definition.mode = DecisionMode::Model;
        definition.model.provider = DecisionProvider::Chat;
        definition.model.endpoint = format!("{base}/chat");
        definition.model.model = "chat-decider".into();
        let decision = workflow.add_node(
            NodeKind::Decision(definition),
            Point { x: 160.0, y: 0.0 },
            None,
        );
        workflow
            .connect(source, PortId::Out, decision, PortId::In)
            .expect("connect input");
        (workflow, decision)
    }

    #[tokio::test]
    async fn decision_model_failures_are_reported() {
        let (base, requests) =
            spawn_test_server(&[(200, r#"{"choices":[{"message":{"content":"maybe"}}]}"#)]);
        let (workflow, decision) = chat_decision_workflow(&base);
        let runner = run(workflow).await;
        assert_eq!(runner.finish_status(), RunStatus::Failed);
        let failed = runner.node_run(decision).expect("decision");
        assert_eq!(failed.status, NodeStatus::Failed);
        assert!(
            failed.diagnostics.iter().any(|line| line.contains(
                "decision model replied \"maybe\", which is not one of: approve, revise"
            )),
            "{:?}",
            failed.diagnostics
        );
        let _request = requests
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("invalid reply request");

        let (base, requests) = spawn_test_server(&[(500, "boom")]);
        let (workflow, decision) = chat_decision_workflow(&base);
        let runner = run(workflow).await;
        assert_eq!(runner.finish_status(), RunStatus::Failed);
        let failed = runner.node_run(decision).expect("decision");
        assert_eq!(failed.status, NodeStatus::Failed);
        assert!(
            failed
                .diagnostics
                .iter()
                .any(|line| line.contains("decision model returned HTTP 500")),
            "{:?}",
            failed.diagnostics
        );
        let _request = requests
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("HTTP failure request");
    }

    #[tokio::test]
    async fn decision_chat_sends_bearer_key() {
        unsafe { std::env::set_var("FORSETI_TEST_DECISION_KEY", "secret-token") };
        let (base, requests) =
            spawn_test_server(&[(200, r#"{"choices":[{"message":{"content":"revise"}}]}"#)]);
        let mut workflow = Workflow::default();
        let source = chat(&mut workflow, "please revise this", 0.0);
        let mut definition = decision_definition(&["approve", "revise"]);
        definition.mode = DecisionMode::Model;
        definition.model.provider = DecisionProvider::Chat;
        definition.model.endpoint = format!("{base}/chat");
        definition.model.model = "chat-decider".into();
        definition.model.api_key_env = "FORSETI_TEST_DECISION_KEY".into();
        let decision = workflow.add_node(
            NodeKind::Decision(definition),
            Point { x: 160.0, y: 0.0 },
            None,
        );
        workflow
            .connect(source, PortId::Out, decision, PortId::In)
            .expect("connect input");
        let runner = run(workflow).await;
        assert_eq!(runner.finish_status(), RunStatus::Completed);
        let request = requests
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("authenticated request");
        assert!(
            request
                .lines()
                .any(|line| line.eq_ignore_ascii_case("authorization: Bearer secret-token")),
            "{request}"
        );
        unsafe { std::env::remove_var("FORSETI_TEST_DECISION_KEY") };
    }

    #[tokio::test]
    async fn decision_logic_mode_emits_boolean_and_routes_false_branch() {
        let mut workflow = Workflow::default();
        let source = chat(&mut workflow, "hello", 0.0);
        let conditional = workflow.add_node(
            NodeKind::Conditional {
                predicate: Predicate::Contains("hello".into()),
            },
            Point { x: 160.0, y: 0.0 },
            None,
        );
        let mut definition = decision_definition(&["approve", "revise"]);
        definition.mode = DecisionMode::Logic;
        definition.logic_operation = LogicOperation::Not;
        let decision = workflow.add_node(
            NodeKind::Decision(definition),
            Point { x: 320.0, y: 0.0 },
            None,
        );
        let true_output = output(&mut workflow, 480.0);
        let false_output = output(&mut workflow, 640.0);
        let decision_output = output(&mut workflow, 800.0);
        let response_output = output(&mut workflow, 960.0);
        workflow
            .connect(source, PortId::Out, conditional, PortId::In)
            .expect("connect source");
        workflow
            .connect(conditional, PortId::Decision, decision, PortId::In)
            .expect("connect Boolean input");
        for (port, sink) in [
            (PortId::Branch(0), true_output),
            (PortId::Branch(1), false_output),
            (PortId::Decision, decision_output),
            (PortId::Response, response_output),
        ] {
            workflow
                .connect(decision, port, sink, PortId::In)
                .expect("connect logic output");
        }

        let runner = run(workflow).await;
        assert_eq!(runner.finish_status(), RunStatus::Completed);
        assert_eq!(
            runner.node_run(true_output).expect("true").status,
            NodeStatus::Skipped
        );
        assert_eq!(
            runner.node_run(false_output).expect("false").status,
            NodeStatus::Succeeded
        );
        assert_eq!(emitted_decision(&runner, decision), Some(false));
        let decision_values = &runner
            .node_run(decision_output)
            .expect("decision output")
            .received;
        assert_eq!(
            decision_values
                .last()
                .expect("Boolean result")
                .value
                .as_ref(),
            &GraphValue::Boolean(false)
        );
        let response: serde_json::Value =
            serde_json::from_str(&received_text(&runner, response_output)).expect("response JSON");
        assert_eq!(response["choice"].as_str(), Some("revise"));
        assert_eq!(response["source"].as_str(), Some("logic"));
        assert_eq!(
            response["reason"].as_str(),
            Some("Logic Not evaluated to false")
        );
    }

    #[tokio::test]
    async fn rest_output_fires_request_without_emitting_response_payload() {
        let (base, requests) = spawn_test_server(&[(200, "response body must be discarded")]);
        let mut workflow = Workflow::default();
        let source = chat(&mut workflow, "request body", 0.0);
        let rest = workflow.add_node(
            NodeKind::RestOutput(HttpRequestDefinition {
                url: format!("{base}/custom/rest"),
                method: HttpMethod::Post,
                ..HttpRequestDefinition::default()
            }),
            Point { x: 160.0, y: 0.0 },
            None,
        );
        workflow
            .connect(source, PortId::Out, rest, PortId::In)
            .expect("connect REST input");

        let runner = run(workflow).await;
        assert_eq!(runner.finish_status(), RunStatus::Completed);
        let request = requests
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("REST request");
        assert!(
            request_line(&request).starts_with("POST /custom/rest HTTP/1.1"),
            "{request}"
        );
        assert_eq!(request.split("\r\n\r\n").nth(1), Some("request body"));
        let rest_run = runner.node_run(rest).expect("REST run");
        assert_eq!(rest_run.status, NodeStatus::Succeeded);
        assert!(rest_run.emitted.is_empty());
        assert!(
            rest_run
                .diagnostics
                .iter()
                .any(|line| line.contains("HTTP 200")),
            "{:?}",
            rest_run.diagnostics
        );
    }

    #[tokio::test]
    async fn rest_output_records_http_errors_without_routes() {
        let (base, requests) = spawn_test_server(&[(500, "ignored error body")]);
        let mut workflow = Workflow::default();
        let rest = workflow.add_node(
            NodeKind::RestOutput(HttpRequestDefinition {
                url: format!("{base}/configured"),
                method: HttpMethod::Post,
                body: "configured body".into(),
                ..HttpRequestDefinition::default()
            }),
            Point::default(),
            None,
        );

        let runner = run(workflow).await;
        assert_eq!(runner.finish_status(), RunStatus::Completed);
        let request = requests
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("configured REST request");
        assert_eq!(request.split("\r\n\r\n").nth(1), Some("configured body"));
        let rest_run = runner.node_run(rest).expect("REST run");
        assert_eq!(rest_run.status, NodeStatus::Succeeded);
        assert!(rest_run.emitted.is_empty());
        assert!(
            rest_run
                .diagnostics
                .iter()
                .any(|line| line.contains("HTTP 500")),
            "{:?}",
            rest_run.diagnostics
        );
    }

    fn callable_workflow() -> Workflow {
        let mut workflow = Workflow::default();
        let input = workflow.add_node(
            NodeKind::Start(StartDefinition::default()),
            Point { x: 0.0, y: 0.0 },
            None,
        );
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
                parameters: Vec::new(),
            },
            Point { x: 320.0, y: 0.0 },
            None,
        );
        let output = workflow.add_node(
            NodeKind::End(EndDefinition::default()),
            Point { x: 480.0, y: 0.0 },
            None,
        );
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

    fn text_start_values(input: &str) -> StartValues {
        StartValues {
            text: Some(input.to_owned()),
            ..StartValues::default()
        }
    }

    async fn run_callable(workflow: Workflow, input: &str) -> Runner {
        let mut runner = Runner::new_callable(
            workflow,
            std::env::current_dir().expect("cwd"),
            text_start_values(input),
        )
        .expect("callable runner");
        let services = services();
        loop {
            match runner.next_step(&services) {
                RunStep::Execute(execution) => {
                    let id = execution.node_id;
                    let result = execute_node(execution).await;
                    runner.complete(id, result);
                }
                RunStep::WaitForHuman(pending) => {
                    runner.resolve_human(pending.node_id, true, BTreeMap::new());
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
            .expect_err("an external Start must not start embedded");
        assert!(error.to_string().contains(
            "workflows started by an external agent must be invoked through a Workflow Tool"
        ));

        let mut plain = Workflow::default();
        let source = chat(&mut plain, "plain", 0.0);
        let sink = output(&mut plain, 160.0);
        plain
            .connect(source, PortId::Out, sink, PortId::In)
            .expect("connect");
        let error = Runner::new_callable(
            plain,
            std::env::current_dir().expect("cwd"),
            text_start_values("x"),
        )
        .expect_err("plain workflow is not callable");
        assert!(
            error
                .to_string()
                .contains("callable workflows require a Start addressed to an external agent")
        );
    }

    #[tokio::test]
    async fn contract_reaches_external_instructions_without_duplicating_inputs() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("SKILL.md"), "skill contents").expect("skill");
        let mut workflow = Workflow::default();
        let start = workflow.add_node(
            NodeKind::Start(StartDefinition {
                source: crate::model::StartSource::Chat,
                ..StartDefinition::default()
            }),
            Point::default(),
            None,
        );
        let contract = workflow.add_node(
            NodeKind::Contract(crate::model::ContractDefinition {
                sections: vec![
                    crate::model::ContractSection::Static("A".into()),
                    crate::model::ContractSection::Skill("SKILL.md".into()),
                    crate::model::ContractSection::Input,
                    crate::model::ContractSection::Static("B".into()),
                ],
                reviews: ReviewRequirements {
                    plan: crate::model::ReviewMode::Required,
                    diff: crate::model::ReviewMode::Required,
                    ..ReviewRequirements::default()
                },
            }),
            Point { x: 160.0, y: 0.0 },
            None,
        );
        workflow.nodes.get_mut(&contract).expect("contract").title = "Contract title".into();
        let agent = workflow.add_node(
            NodeKind::Agent(AgentDefinition {
                agent_id: "target".into(),
                mode: AgentMode::External,
                system_prompt: "base".into(),
                ..AgentDefinition::default()
            }),
            Point { x: 320.0, y: 0.0 },
            None,
        );
        let end = workflow.add_node(NodeKind::End(EndDefinition {
            target: crate::model::EndTarget::Chat,
        }), Point { x: 480.0, y: 0.0 }, None);
        workflow.connect(start, PortId::Out, contract, PortId::In).expect("start to contract");
        workflow.connect(start, PortId::Out, agent, PortId::In).expect("start to agent");
        workflow.connect(contract, PortId::Out, agent, PortId::In).expect("contract to agent");
        workflow.connect(agent, PortId::Out, end, PortId::In).expect("agent to end");

        let mut runner = Runner::new_with_inputs(
            workflow.clone(),
            dir.path().to_path_buf(),
            text_start_values("C"),
        )
        .expect("runner");
        assert!(matches!(
            &workflow.nodes.get(&contract).expect("saved contract").kind,
            NodeKind::Contract(definition)
                if matches!(definition.sections.get(1), Some(crate::model::ContractSection::Skill(path)) if path == &PathBuf::from("SKILL.md"))
        ));
        assert!(matches!(
            &runner.workflow().nodes.get(&contract).expect("resolved contract").kind,
            NodeKind::Contract(definition)
                if matches!(definition.sections.get(1), Some(crate::model::ContractSection::Static(text)) if text.contains("skill contents"))
        ));

        let services = services();
        let pending = loop {
            match runner.next_step(&services) {
                RunStep::Execute(execution) => {
                    let id = execution.node_id;
                    let result = execute_node(execution).await;
                    assert!(runner.complete(id, result));
                }
                RunStep::WaitForAgents(pending) => break pending,
                other => panic!("unexpected run step: {other:?}"),
            }
        };
        let member = &pending.members[0];
        assert_eq!(member.values.len(), 1);
        assert!(matches!(member.values[0].value.as_ref(), GraphValue::Text(text) if text == "C"));
        assert_eq!(member.instructions.matches("## Contract: Contract title").count(), 1);
        assert!(member.instructions.starts_with("base\n\n## Contract: Contract title\n\nA\n\n## Skill: SKILL.md\n\nskill contents\n\nC\n\nB"));
        assert!(member.instructions.contains("forseti_submit_plan"));
        assert!(member.instructions.contains("forseti_submit_diff"));
    }

    #[test]
    fn start_declares_one_value_per_input_and_reads_paths() {
        let dir = std::env::temp_dir().join(format!("forseti-start-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("scratch dir");
        let document = dir.join("doc.txt");
        std::fs::write(&document, "body").expect("write document");
        let definition = StartDefinition {
            source: StartSource::Chat,
            inputs: vec![
                StartInput {
                    kind: StartInputKind::Text,
                    name: "note".to_owned(),
                    required: true,
                },
                StartInput {
                    kind: StartInputKind::File,
                    name: "doc".to_owned(),
                    required: true,
                },
                StartInput {
                    kind: StartInputKind::Json,
                    name: "meta".to_owned(),
                    required: false,
                },
                StartInput {
                    kind: StartInputKind::Image,
                    name: "shot".to_owned(),
                    required: false,
                },
            ],
        };

        let output = emit_start_values(
            &definition,
            &StartValues {
                text: Some("hello".to_owned()),
                file: Some(document.clone()),
                image: None,
                json: Some(serde_json::json!({"a": 1})),
            },
        )
        .expect("start emits");
        assert_eq!(
            output
                .emitted
                .iter()
                .map(|(port, values)| (*port, values[0].data_type()))
                .collect::<Vec<_>>(),
            vec![
                (PortId::Out, DataType::Text),
                (PortId::File, DataType::File),
                (PortId::Data, DataType::Text),
            ],
            "an absent optional image emits nothing"
        );
        assert!(
            matches!(output.emitted[&PortId::Out][0].as_ref(), GraphValue::Text(text) if text == "hello")
        );
        assert!(
            matches!(output.emitted[&PortId::Data][0].as_ref(), GraphValue::Text(text) if text == "{\"a\":1}"),
            "structured JSON travels as text"
        );
        assert!(
            matches!(output.emitted[&PortId::File][0].as_ref(), GraphValue::File(read) if read.path == document && read.bytes.as_slice() == b"body")
        );

        let error = emit_start_values(
            &definition,
            &StartValues {
                text: Some("only text".to_owned()),
                ..StartValues::default()
            },
        )
        .expect_err("a required file input is missing");
        assert_eq!(error.message, "Start requires the doc input");

        let optional_only = StartDefinition {
            source: StartSource::Chat,
            inputs: vec![StartInput {
                kind: StartInputKind::File,
                name: "doc".to_owned(),
                required: false,
            }],
        };
        let error = emit_start_values(&optional_only, &StartValues::default())
            .expect_err("no input at all");
        assert!(
            error.message.contains("Start received no input")
                && error.message.contains("doc (File)"),
            "{error}"
        );

        let huge = dir.join("huge.txt");
        std::fs::write(&huge, vec![b'x'; MAX_START_INPUT_BYTES as usize + 1]).expect("write huge");
        let error = start_input_value(
            &StartInput {
                kind: StartInputKind::File,
                name: "doc".to_owned(),
                required: true,
            },
            &StartValues {
                file: Some(huge),
                ..StartValues::default()
            },
        )
        .expect_err("oversized input");
        assert!(
            error.contains("over the 16 MiB Start input limit"),
            "{error}"
        );
        std::fs::remove_dir_all(&dir).expect("clean scratch dir");
    }

    #[test]
    fn sections_are_scheduled_as_units() {
        let mut workflow = Workflow::default();
        let draft = workflow.add_section(
            "Draft",
            Rect {
                x: -100.0,
                y: -200.0,
                width: 600.0,
                height: 400.0,
            },
        );
        let review = workflow.add_section(
            "Review",
            Rect {
                x: 700.0,
                y: -200.0,
                width: 600.0,
                height: 400.0,
            },
        );
        let intro = workflow.add_node(
            NodeKind::Chat {
                text: "intro".into(),
            },
            Point { x: 0.0, y: 0.0 },
            Some("Intro"),
        );
        let reviewer = workflow.add_node(
            NodeKind::TextOutput,
            Point { x: 720.0, y: 0.0 },
            Some("Review note"),
        );
        let wrap = workflow.add_node(
            NodeKind::Chat {
                text: "wrap".into(),
            },
            Point { x: 320.0, y: 0.0 },
            Some("Wrap"),
        );
        workflow
            .connect(intro, PortId::Out, reviewer, PortId::In)
            .expect("connect");
        workflow.validate().expect("sections validate");
        assert_eq!(
            workflow.topological_order().expect("plain order"),
            vec![intro, reviewer, wrap],
            "without sections the two frames interleave"
        );

        let runner = Runner::new(workflow, std::env::current_dir().expect("cwd")).expect("runner");
        assert_eq!(
            runner.order,
            vec![intro, wrap, reviewer],
            "the whole Draft section runs before Review starts"
        );
        assert_eq!(runner.section_status(draft), SectionStatus::Pending);
        assert_eq!(runner.section_status(review), SectionStatus::Pending);
    }

    #[tokio::test]
    async fn a_skipped_section_releases_the_section_it_feeds() {
        let mut workflow = Workflow::default();
        let gate_section = workflow.add_section(
            "Screen",
            Rect {
                x: -100.0,
                y: -200.0,
                width: 700.0,
                height: 400.0,
            },
        );
        let publish = workflow.add_section(
            "Publish",
            Rect {
                x: 800.0,
                y: -200.0,
                width: 400.0,
                height: 400.0,
            },
        );
        let source = workflow.add_node(
            NodeKind::Chat {
                text: "drop this".into(),
            },
            Point { x: -80.0, y: 0.0 },
            Some("Source"),
        );
        let conditional = workflow.add_node(
            NodeKind::Conditional {
                predicate: Predicate::Contains("keep".into()),
            },
            Point { x: 160.0, y: 0.0 },
            None,
        );
        let held = workflow.add_node(
            NodeKind::Conditional {
                predicate: Predicate::Contains("never".into()),
            },
            Point { x: 400.0, y: 0.0 },
            Some("Held"),
        );
        let sink = workflow.add_node(NodeKind::TextOutput, Point { x: 820.0, y: 0.0 }, None);
        workflow
            .connect(source, PortId::Out, conditional, PortId::In)
            .expect("source");
        workflow
            .connect(conditional, PortId::True, held, PortId::In)
            .expect("true");
        workflow
            .connect(held, PortId::True, sink, PortId::In)
            .expect("publish");
        let mut runner =
            Runner::new(workflow, std::env::current_dir().expect("cwd")).expect("runner");
        let services = services();
        loop {
            match runner.next_step(&services) {
                RunStep::Execute(execution) => {
                    let id = execution.node_id;
                    let result = execute_node(execution).await;
                    runner.complete(id, result);
                }
                RunStep::WaitForHuman(_) | RunStep::WaitForAgents(_) => {
                    panic!("no gate in this workflow")
                }
                RunStep::Finished(status) => {
                    assert_eq!(status, RunStatus::Completed, "skipping is not a failure");
                    break;
                }
            }
        }
        assert_eq!(
            runner.node_run(held).expect("held").status,
            NodeStatus::Skipped
        );
        assert_eq!(
            runner.section_status(gate_section),
            SectionStatus::Complete,
            "a section that ran with one skipped block still finished"
        );
        assert_eq!(
            runner.section_status(publish),
            SectionStatus::Skipped,
            "a section whose blocks were all skipped is skipped, not stuck"
        );
    }

    #[tokio::test]
    async fn a_waiting_gate_marks_its_section_running() {
        let mut workflow = Workflow::default();
        let section = workflow.add_section(
            "Approval",
            Rect {
                x: -100.0,
                y: -200.0,
                width: 600.0,
                height: 400.0,
            },
        );
        let source = workflow.add_node(
            NodeKind::Chat { text: "ask".into() },
            Point { x: 0.0, y: 0.0 },
            Some("Ask"),
        );
        let gate = workflow.add_node(
            NodeKind::HumanGate {
                instructions: "approve".into(),
                parameters: Vec::new(),
            },
            Point { x: 320.0, y: 0.0 },
            None,
        );
        workflow
            .connect(source, PortId::Out, gate, PortId::In)
            .expect("connect");
        let mut runner =
            Runner::new(workflow, std::env::current_dir().expect("cwd")).expect("runner");
        let services = services();
        loop {
            match runner.next_step(&services) {
                RunStep::Execute(execution) => {
                    let id = execution.node_id;
                    let result = execute_node(execution).await;
                    runner.complete(id, result);
                }
                RunStep::WaitForHuman(pending) => {
                    assert_eq!(runner.section_status(section), SectionStatus::Running);
                    runner.resolve_human(pending.node_id, true, BTreeMap::new());
                }
                RunStep::WaitForAgents(_) => panic!("no durable group here"),
                RunStep::Finished(_) => break,
            }
        }
        assert_eq!(runner.section_status(section), SectionStatus::Complete);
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
                parameters: Vec::new(),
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
                parameters: Vec::new(),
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
                    let result = execute_node(execution).await;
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
                let result = execute_node(execution).await;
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
    async fn media_image_and_scope_enforce_bounded_file_reads() {
        let root = tempfile::TempDir::new().expect("tempdir");
        let oversized = root.path().join("oversized.bin");
        std::fs::File::create(&oversized)
            .expect("create sparse file")
            .set_len(crate::stage::MAX_STAGE_FILE_BYTES + 1)
            .expect("sparse length");

        for (kind, output_kind) in [
            (
                NodeKind::Media {
                    path: oversized.clone(),
                },
                NodeKind::MediaOutput,
            ),
            (
                NodeKind::Image {
                    path: oversized.clone(),
                },
                NodeKind::ImageOutput,
            ),
        ] {
            let mut workflow = Workflow::default();
            let source = workflow.add_node(kind, Point::default(), None);
            let target = workflow.add_node(output_kind, Point::default(), None);
            workflow
                .connect(source, PortId::Out, target, PortId::In)
                .expect("connect oversized input");
            let runner = run(workflow).await;
            let node = runner.node_run(source).expect("source run");
            assert_eq!(node.status, NodeStatus::Failed);
            assert!(
                node.diagnostics
                    .iter()
                    .any(|message| message.contains("over the 16777216 byte limit")),
                "{:?}",
                node.diagnostics
            );
        }

        let small = root.path().join("small.txt");
        std::fs::write(&small, "12345").expect("small file");
        let mut workflow = Workflow::default();
        let scope = workflow.add_node(
            NodeKind::Scope {
                root: small.clone(),
                max_file_bytes: 4,
                max_total_bytes: 1024,
            },
            Point::default(),
            None,
        );
        let target = workflow.add_node(NodeKind::TextOutput, Point::default(), None);
        workflow
            .connect(scope, PortId::Out, target, PortId::In)
            .expect("connect scope");
        let runner = run(workflow).await;
        assert_eq!(
            runner.node_run(scope).expect("scope run").status,
            NodeStatus::Failed
        );

        let mut workflow = Workflow::default();
        let scope = workflow.add_node(
            NodeKind::Scope {
                root: oversized,
                max_file_bytes: u64::MAX,
                max_total_bytes: u64::MAX,
            },
            Point::default(),
            None,
        );
        let target = workflow.add_node(NodeKind::TextOutput, Point::default(), None);
        workflow
            .connect(scope, PortId::Out, target, PortId::In)
            .expect("connect scope ceiling");
        let runner = run(workflow).await;
        assert_eq!(
            runner.node_run(scope).expect("scope run").status,
            NodeStatus::Failed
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

    struct RouterFixture {
        workflow: Workflow,
        router: NodeId,
        approved: NodeId,
        rejected: NodeId,
    }

    fn router_fixture() -> RouterFixture {
        let mut workflow = Workflow::default();
        let input = workflow.add_node(
            NodeKind::Start(StartDefinition::default()),
            Point { x: 0.0, y: 0.0 },
            None,
        );
        let router = workflow.add_node(
            code_stage("/bin/sh", ROUTER_SCRIPT),
            Point { x: 160.0, y: 0.0 },
            None,
        );
        let approved = workflow.add_node(
            code_stage("/bin/sh", "printf yes"),
            Point { x: 320.0, y: -80.0 },
            None,
        );
        let rejected = workflow.add_node(
            code_stage("/bin/sh", "printf no"),
            Point { x: 320.0, y: 80.0 },
            None,
        );
        let sink = workflow.add_node(
            NodeKind::End(EndDefinition::default()),
            Point { x: 480.0, y: 0.0 },
            None,
        );
        workflow
            .connect(input, PortId::Out, router, PortId::In)
            .expect("input");
        workflow
            .connect(router, PortId::True, approved, PortId::In)
            .expect("true");
        workflow
            .connect(router, PortId::False, rejected, PortId::In)
            .expect("false");
        workflow
            .connect(approved, PortId::Out, sink, PortId::In)
            .expect("approved");
        workflow
            .connect(rejected, PortId::Out, sink, PortId::In)
            .expect("rejected");
        RouterFixture {
            workflow,
            router,
            approved,
            rejected,
        }
    }

    #[tokio::test]
    async fn code_stage_exit_status_selects_one_exclusive_branch() {
        let fixture = router_fixture();
        let passing = run_callable(fixture.workflow.clone(), "pass now").await;
        assert_eq!(passing.finish_status(), RunStatus::Completed);
        assert_eq!(passing.agent_output().as_deref(), Some("yes"));
        assert_eq!(
            emitted_text(&passing, fixture.router, PortId::Out).as_deref(),
            Some("approved")
        );
        assert_eq!(emitted_decision(&passing, fixture.router), Some(true));
        assert!(
            !passing
                .node_run(fixture.router)
                .expect("router")
                .emitted
                .contains_key(&PortId::False)
        );
        assert_eq!(
            passing.node_run(fixture.rejected).expect("rejected").status,
            NodeStatus::Skipped
        );

        let failing = run_callable(fixture.workflow, "fail now").await;
        assert_eq!(
            failing.finish_status(),
            RunStatus::Completed,
            "a nonzero exit is a route, not a failed run"
        );
        assert_eq!(failing.agent_output().as_deref(), Some("no"));
        assert_eq!(
            emitted_text(&failing, fixture.router, PortId::False).as_deref(),
            Some("rejected")
        );
        assert_eq!(emitted_decision(&failing, fixture.router), Some(false));
        assert!(
            !failing
                .node_run(fixture.router)
                .expect("router")
                .emitted
                .contains_key(&PortId::True)
        );
        assert_eq!(
            failing.node_run(fixture.approved).expect("approved").status,
            NodeStatus::Skipped
        );
    }

    #[tokio::test]
    async fn code_stage_echoes_upstream_text_through_the_whole_graph() {
        let mut workflow = Workflow::default();
        let source = chat(&mut workflow, "hello stage", 0.0);
        let stage = workflow.add_node(
            NodeKind::CodeStage(CodeStageDefinition {
                program: "/bin/cat".into(),
                args: Vec::new(),
                ..CodeStageDefinition::default()
            }),
            Point { x: 160.0, y: 0.0 },
            None,
        );
        let sink = output(&mut workflow, 320.0);
        workflow
            .connect(source, PortId::Out, stage, PortId::In)
            .expect("stage");
        workflow
            .connect(stage, PortId::Out, sink, PortId::In)
            .expect("sink");
        let runner = run(workflow).await;
        assert_eq!(runner.finish_status(), RunStatus::Completed);
        assert_eq!(
            emitted_text(&runner, stage, PortId::Out).as_deref(),
            Some("hello stage")
        );
        assert_eq!(received_text(&runner, sink), "hello stage");
    }

    #[tokio::test]
    async fn standalone_code_stage_runs_with_empty_stdin() {
        let mut workflow = Workflow::default();
        let stage = workflow.add_node(
            code_stage(
                "/bin/sh",
                r#"if [ -n "$(cat)" ]; then printf got-input; else printf empty; fi"#,
            ),
            Point { x: 0.0, y: 0.0 },
            None,
        );
        let sink = output(&mut workflow, 160.0);
        workflow
            .connect(stage, PortId::Out, sink, PortId::In)
            .expect("connect");
        let runner = run(workflow).await;
        assert_eq!(
            runner.node_run(stage).expect("stage").status,
            NodeStatus::Succeeded
        );
        assert_eq!(
            emitted_text(&runner, stage, PortId::Out).as_deref(),
            Some("empty")
        );
    }

    #[tokio::test]
    async fn file_read_feeds_a_conditional_and_only_one_branch_writes() {
        let root = tempfile::tempdir().expect("tempdir");
        std::fs::write(root.path().join("note.txt"), "keep this line").expect("note");
        let mut workflow = Workflow::default();
        let read = workflow.add_node(
            NodeKind::FileRead {
                path: root.path().join("note.txt"),
                max_bytes: 1_024,
            },
            Point { x: 0.0, y: 0.0 },
            None,
        );
        let conditional = workflow.add_node(
            NodeKind::Conditional {
                predicate: Predicate::Contains("keep".into()),
            },
            Point { x: 160.0, y: 0.0 },
            None,
        );
        let kept = workflow.add_node(
            NodeKind::FileWrite {
                path: root.path().join("kept.txt"),
            },
            Point { x: 320.0, y: -80.0 },
            None,
        );
        let dropped = workflow.add_node(
            NodeKind::FileWrite {
                path: root.path().join("dropped.txt"),
            },
            Point { x: 320.0, y: 80.0 },
            None,
        );
        workflow
            .connect(read, PortId::Out, conditional, PortId::In)
            .expect("read");
        workflow
            .connect(conditional, PortId::True, kept, PortId::In)
            .expect("true");
        workflow
            .connect(conditional, PortId::False, dropped, PortId::In)
            .expect("false");

        let runner = run_in(workflow, root.path()).await;
        assert_eq!(
            runner.node_run(kept).expect("kept").status,
            NodeStatus::Succeeded
        );
        assert_eq!(
            runner.node_run(dropped).expect("dropped").status,
            NodeStatus::Skipped
        );
        assert_eq!(
            std::fs::read_to_string(root.path().join("kept.txt")).expect("kept file"),
            "keep this line"
        );
        assert!(!root.path().join("dropped.txt").exists());
    }

    #[tokio::test]
    async fn file_check_predicates_report_decision_and_payload() {
        let root = tempfile::tempdir().expect("tempdir");
        std::fs::write(root.path().join("present.txt"), "done already").expect("present");
        std::fs::write(root.path().join("empty.txt"), "").expect("empty");
        let cases = [
            (
                "exists",
                "present.txt",
                FilePredicate::Exists,
                true,
                "done already",
            ),
            (
                "not-exists",
                "absent.txt",
                FilePredicate::NotExists,
                true,
                "",
            ),
            (
                "contains",
                "present.txt",
                FilePredicate::Contains("already".into()),
                true,
                "done already",
            ),
            (
                "matches",
                "present.txt",
                FilePredicate::Matches("^done".into()),
                true,
                "done already",
            ),
            ("is-empty", "empty.txt", FilePredicate::IsEmpty, true, ""),
            (
                "contains-missing",
                "present.txt",
                FilePredicate::Contains("absent".into()),
                false,
                "done already",
            ),
        ];
        let mut workflow = Workflow::default();
        let ids = cases
            .iter()
            .map(|(_, path, predicate, _, _)| {
                workflow.add_node(
                    NodeKind::FileCheck {
                        path: root.path().join(path),
                        max_bytes: 1_024,
                        predicate: predicate.clone(),
                    },
                    Point { x: 0.0, y: 0.0 },
                    None,
                )
            })
            .collect::<Vec<_>>();
        let runner = run_in(workflow, root.path()).await;
        for ((name, _, _, decision, payload), id) in cases.into_iter().zip(ids) {
            let node_run = runner.node_run(id).expect(name);
            assert_eq!(node_run.status, NodeStatus::Succeeded, "{name}");
            assert_eq!(emitted_decision(&runner, id), Some(decision), "{name}");
            let branch = if decision {
                PortId::True
            } else {
                PortId::False
            };
            assert_eq!(
                emitted_text(&runner, id, branch).as_deref(),
                Some(payload),
                "{name}"
            );
        }
    }

    #[test]
    fn invalid_stage_configuration_is_rejected_before_the_run_starts() {
        let mut workflow = Workflow::default();
        workflow.add_node(
            NodeKind::FileCheck {
                path: PathBuf::from("present.txt"),
                max_bytes: 1_024,
                predicate: FilePredicate::Matches("(unclosed".into()),
            },
            Point { x: 0.0, y: 0.0 },
            None,
        );
        let error = validate_for_run(&workflow, &std::env::current_dir().expect("cwd"))
            .expect_err("an invalid predicate regex must not start a run");
        assert!(error.contains("invalid regular expression"), "{error}");
    }

    #[tokio::test]
    async fn json_extract_resolves_pointers_and_fails_when_unmatched() {
        let mut workflow = Workflow::default();
        let source = chat(&mut workflow, r#"{"a":{"b":["x",2]}}"#, 0.0);
        let first = workflow.add_node(
            NodeKind::JsonExtract {
                pointer: "/a/b/0".into(),
            },
            Point { x: 160.0, y: 0.0 },
            None,
        );
        let second = workflow.add_node(
            NodeKind::JsonExtract {
                pointer: "/a/b/1".into(),
            },
            Point { x: 160.0, y: 80.0 },
            None,
        );
        let unmatched = workflow.add_node(
            NodeKind::JsonExtract {
                pointer: "/a/c".into(),
            },
            Point { x: 160.0, y: 160.0 },
            None,
        );
        for target in [first, second, unmatched] {
            workflow
                .connect(source, PortId::Out, target, PortId::In)
                .expect("extract");
        }
        let runner = run(workflow).await;
        assert_eq!(
            emitted_text(&runner, first, PortId::Out).as_deref(),
            Some("x")
        );
        assert_eq!(
            emitted_text(&runner, second, PortId::Out).as_deref(),
            Some("2")
        );
        let failed = runner.node_run(unmatched).expect("unmatched");
        assert_eq!(failed.status, NodeStatus::Failed);
        assert!(
            failed
                .diagnostics
                .iter()
                .any(|line| line.contains("did not match any value")),
            "{:?}",
            failed.diagnostics
        );
    }

    #[tokio::test]
    async fn file_write_round_trips_text_and_reports_the_written_path() {
        let root = tempfile::tempdir().expect("tempdir");
        let target = root.path().join("reports").join("daily.txt");
        let mut workflow = Workflow::default();
        let source = chat(&mut workflow, "line one\nline two", 0.0);
        let write = workflow.add_node(
            NodeKind::FileWrite {
                path: target.clone(),
            },
            Point { x: 160.0, y: 0.0 },
            None,
        );
        let read = workflow.add_node(
            NodeKind::FileRead {
                path: target.clone(),
                max_bytes: 1_024,
            },
            Point { x: 320.0, y: 0.0 },
            None,
        );
        let sink = output(&mut workflow, 480.0);
        workflow
            .connect(source, PortId::Out, write, PortId::In)
            .expect("write");
        workflow
            .connect(write, PortId::Out, read, PortId::In)
            .expect("read");
        workflow
            .connect(read, PortId::Out, sink, PortId::In)
            .expect("sink");
        let runner = run_in(workflow, root.path()).await;
        assert_eq!(
            std::fs::read_to_string(&target).expect("written file"),
            "line one\nline two"
        );
        assert_eq!(
            emitted_text(&runner, write, PortId::Out).as_deref(),
            target.to_str()
        );
        assert_eq!(
            emitted_text(&runner, read, PortId::Out).as_deref(),
            Some("line one\nline two")
        );
        assert_eq!(received_text(&runner, sink), "line one\nline two");
    }

    #[tokio::test]
    async fn environment_stage_reads_a_variable_and_fails_when_absent() {
        let mut workflow = Workflow::default();
        let present = workflow.add_node(
            NodeKind::Env {
                name: "PATH".into(),
            },
            Point { x: 0.0, y: 0.0 },
            None,
        );
        let absent = workflow.add_node(
            NodeKind::Env {
                name: "FORSETI_DEFINITELY_ABSENT".into(),
            },
            Point { x: 0.0, y: 80.0 },
            None,
        );
        let runner = run(workflow).await;
        assert_eq!(
            emitted_text(&runner, present, PortId::Out),
            std::env::var("PATH").ok()
        );
        let failed = runner.node_run(absent).expect("absent");
        assert_eq!(failed.status, NodeStatus::Failed);
        assert!(
            failed
                .diagnostics
                .iter()
                .any(|line| line.contains("FORSETI_DEFINITELY_ABSENT")),
            "{:?}",
            failed.diagnostics
        );
    }

    #[tokio::test]
    async fn http_request_routes_on_status_without_failing_the_node() {
        let (base, requests) = spawn_test_server(&[(200, "pong"), (500, "boom")]);
        let mut workflow = Workflow::default();
        let accepted = workflow.add_node(
            NodeKind::HttpRequest(HttpRequestDefinition {
                url: format!("{base}/ok"),
                ..HttpRequestDefinition::default()
            }),
            Point { x: 0.0, y: 0.0 },
            None,
        );
        let rejected_route = workflow.add_node(
            NodeKind::HttpRequest(HttpRequestDefinition {
                url: format!("{base}/error"),
                method: HttpMethod::Post,
                headers: vec![HttpHeader {
                    name: "X-Forseti".into(),
                    value: "1".into(),
                }],
                body: "{\"run\":true}".into(),
                timeout_secs: 20,
            }),
            Point { x: 0.0, y: 80.0 },
            None,
        );
        let runner = run(workflow).await;
        assert_eq!(runner.finish_status(), RunStatus::Completed);
        assert_eq!(
            runner.node_run(accepted).expect("accepted").status,
            NodeStatus::Succeeded
        );
        assert_eq!(
            emitted_text(&runner, accepted, PortId::True).as_deref(),
            Some("pong")
        );
        assert_eq!(emitted_decision(&runner, accepted), Some(true));
        let error_run = runner.node_run(rejected_route).expect("rejected route");
        assert_eq!(error_run.status, NodeStatus::Succeeded);
        assert_eq!(
            emitted_text(&runner, rejected_route, PortId::False).as_deref(),
            Some("boom")
        );
        assert_eq!(emitted_decision(&runner, rejected_route), Some(false));

        let timeout = std::time::Duration::from_secs(10);
        let get = requests.recv_timeout(timeout).expect("GET request");
        assert_eq!(request_line(&get), "GET /ok HTTP/1.1");
        let post = requests.recv_timeout(timeout).expect("POST request");
        assert_eq!(request_line(&post), "POST /error HTTP/1.1");
        let posted = post.to_lowercase();
        assert!(posted.contains("x-forseti: 1"), "{post}");
        assert!(post.ends_with("{\"run\":true}"), "{post}");
    }

    #[test]
    fn agent_skills_are_inlined_into_the_system_prompt_in_order() {
        let root = tempfile::tempdir().expect("tempdir");
        let file = root.path().join("alpha.md");
        std::fs::write(&file, "alpha skill").expect("alpha skill");
        let directory = root.path().join("beta");
        std::fs::create_dir(&directory).expect("skill directory");
        std::fs::write(directory.join("SKILL.md"), "beta skill").expect("beta skill");
        let mut workflow = Workflow::default();
        let source = chat(&mut workflow, "hello", 0.0);
        let agent = workflow.add_node(
            NodeKind::Agent(AgentDefinition {
                system_prompt: "base prompt".into(),
                skills: vec![file.clone(), directory.clone()],
                ..AgentDefinition::default()
            }),
            Point { x: 160.0, y: 0.0 },
            None,
        );
        let sink = output(&mut workflow, 320.0);
        workflow
            .connect(source, PortId::Out, agent, PortId::In)
            .expect("agent");
        workflow
            .connect(agent, PortId::Out, sink, PortId::In)
            .expect("sink");
        let runner = Runner::new(workflow, root.path().to_path_buf()).expect("runner");
        let NodeKind::Agent(definition) = &runner.workflow().nodes[&agent].kind else {
            panic!("expected the agent node to survive");
        };
        assert_eq!(
            definition.system_prompt,
            format!(
                "base prompt\n\n## Skill: {}\n\nalpha skill\n\n## Skill: {}\n\nbeta skill",
                file.display(),
                directory.display()
            )
        );
    }

    #[test]
    fn a_missing_skill_fails_before_any_provider_call() {
        let mut workflow = Workflow::default();
        let source = chat(&mut workflow, "hello", 0.0);
        let agent = workflow.add_node(
            NodeKind::Agent(AgentDefinition {
                system_prompt: "base prompt".into(),
                skills: vec![PathBuf::from("skills/missing.md")],
                ..AgentDefinition::default()
            }),
            Point { x: 160.0, y: 0.0 },
            None,
        );
        let sink = output(&mut workflow, 320.0);
        workflow
            .connect(source, PortId::Out, agent, PortId::In)
            .expect("agent");
        workflow
            .connect(agent, PortId::Out, sink, PortId::In)
            .expect("sink");
        let error = Runner::new(workflow, std::env::current_dir().expect("cwd"))
            .expect_err("a missing skill must not start a run");
        assert!(
            error.to_string().contains("could not read skill"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn human_gate_requires_answers_and_emits_the_response_json() {
        let mut workflow = Workflow::default();
        let input = workflow.add_node(
            NodeKind::Start(StartDefinition::default()),
            Point { x: 0.0, y: 0.0 },
            None,
        );
        let gate = workflow.add_node(
            NodeKind::HumanGate {
                instructions: "release the output".into(),
                parameters: gate_parameters(),
            },
            Point { x: 160.0, y: 0.0 },
            None,
        );
        let sink = workflow.add_node(
            NodeKind::End(EndDefinition::default()),
            Point { x: 320.0, y: 0.0 },
            None,
        );
        workflow
            .connect(input, PortId::Out, gate, PortId::In)
            .expect("input");
        workflow
            .connect(gate, PortId::Response, sink, PortId::In)
            .expect("response");

        let mut runner = Runner::new_callable(
            workflow,
            std::env::current_dir().expect("cwd"),
            text_start_values("release me"),
        )
        .expect("callable runner");
        let services = services();
        let mut blank_attempted = false;
        loop {
            match runner.next_step(&services) {
                RunStep::Execute(execution) => {
                    let id = execution.node_id;
                    let result = execute_node(execution).await;
                    runner.complete(id, result);
                }
                RunStep::WaitForHuman(pending) => {
                    assert_eq!(pending.parameters, gate_parameters());
                    if !blank_attempted {
                        blank_attempted = true;
                        assert!(
                            !runner.resolve_human(
                                pending.node_id,
                                true,
                                BTreeMap::from([("risk".to_owned(), "   ".to_owned())])
                            ),
                            "a blank required answer must not approve"
                        );
                        assert!(runner.pending_human.is_some());
                    } else {
                        assert!(runner.resolve_human(
                            pending.node_id,
                            true,
                            BTreeMap::from([
                                ("risk".to_owned(), "high".to_owned()),
                                ("ignored".to_owned(), "discarded".to_owned()),
                            ])
                        ));
                    }
                }
                RunStep::WaitForAgents(_) => panic!("unexpected durable group"),
                RunStep::Finished(_) => break,
            }
        }
        assert_eq!(runner.finish_status(), RunStatus::Completed);
        assert_eq!(
            emitted_text(&runner, gate, PortId::Response).as_deref(),
            Some(r#"{"note":"","risk":"high"}"#)
        );
        assert_eq!(
            runner.agent_output().as_deref(),
            Some(r#"{"note":"","risk":"high"}"#)
        );
    }

    #[tokio::test]
    async fn gate_rejection_emits_no_response_and_keeps_pass_through() {
        let mut workflow = Workflow::default();
        let source = chat(&mut workflow, "release me", 0.0);
        let gate = workflow.add_node(
            NodeKind::HumanGate {
                instructions: "release the output".into(),
                parameters: gate_parameters(),
            },
            Point { x: 160.0, y: 0.0 },
            None,
        );
        let approved = output(&mut workflow, 320.0);
        let rejected = output(&mut workflow, 480.0);
        let response = output(&mut workflow, 640.0);
        workflow
            .connect(source, PortId::Out, gate, PortId::In)
            .expect("input");
        workflow
            .connect(gate, PortId::Approved, approved, PortId::In)
            .expect("approved");
        workflow
            .connect(gate, PortId::Rejected, rejected, PortId::In)
            .expect("rejected");
        workflow
            .connect(gate, PortId::Response, response, PortId::In)
            .expect("response");

        let runner = run_with(workflow, vec![(gate, false)]).await;
        assert_eq!(runner.finish_status(), RunStatus::Completed);
        let gate_run = runner.node_run(gate).expect("gate");
        assert!(!gate_run.emitted.contains_key(&PortId::Response));
        assert_eq!(gate_run.status, NodeStatus::Succeeded);
        assert_eq!(
            runner.node_run(rejected).expect("rejected").status,
            NodeStatus::Succeeded
        );
        assert_eq!(received_text(&runner, rejected), "release me");
        assert_eq!(
            runner.node_run(approved).expect("approved").status,
            NodeStatus::Skipped
        );
        assert_eq!(
            runner.node_run(response).expect("response").status,
            NodeStatus::Skipped
        );
    }

    #[tokio::test]
    async fn github_pr_actions_build_gh_arguments_and_route_nonzero_exits() {
        let root = tempfile::tempdir().expect("tempdir");
        let git = |args: &[&str]| {
            let output = std::process::Command::new("git")
                .arg("-C")
                .arg(root.path())
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "git {args:?} failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        git(&["init"]);
        git(&["config", "user.email", "runner@example.test"]);
        git(&["config", "user.name", "Runner Test"]);
        std::fs::write(root.path().join("file.txt"), "before\n").unwrap();
        git(&["add", "file.txt"]);
        git(&["commit", "-m", "before"]);
        let recorded = ["create", "comment", "view", "failure"]
            .iter()
            .map(|name| root.path().join(format!("{name}-args.txt")))
            .collect::<Vec<_>>();
        let script = |record: &Path, exit: &str| {
            format!(
                "printf '%s' \"$*\" > '{}'{exit}",
                record.display(),
                exit = if exit.is_empty() {
                    String::new()
                } else {
                    format!("\n{exit}")
                }
            )
        };
        let gh_create = fake_executable(
            root.path(),
            "gh-create",
            &script(
                &recorded[0],
                "printf 'https://github.com/owner/repo/pull/1\\n'",
            ),
        );
        let gh_comment = fake_executable(
            root.path(),
            "gh-comment",
            &script(&recorded[1], "printf 'commented\\n'"),
        );
        let gh_view = fake_executable(
            root.path(),
            "gh-view",
            &script(&recorded[2], "printf '{\"number\":17}\\n'"),
        );
        let gh_failure =
            fake_executable(root.path(), "gh-failure", &script(&recorded[3], "exit 3"));

        let mut workflow = Workflow::default();
        let source = chat(&mut workflow, "from-input", 0.0);
        let create = workflow.add_node(
            NodeKind::GithubPr(GithubPrDefinition {
                action: GithubPrAction::Create,
                gh_path: gh_create.display().to_string(),
                repo: "owner/repo".into(),
                title: "Title".into(),
                draft: true,
                ..GithubPrDefinition::default()
            }),
            Point { x: 160.0, y: 0.0 },
            None,
        );
        let comment = workflow.add_node(
            NodeKind::GithubPr(GithubPrDefinition {
                action: GithubPrAction::Comment,
                gh_path: gh_comment.display().to_string(),
                repo: "owner/repo".into(),
                reference: "17".into(),
                ..GithubPrDefinition::default()
            }),
            Point { x: 160.0, y: 80.0 },
            None,
        );
        let view = workflow.add_node(
            NodeKind::GithubPr(GithubPrDefinition {
                action: GithubPrAction::View,
                gh_path: gh_view.display().to_string(),
                repo: "owner/repo".into(),
                reference: "17".into(),
                ..GithubPrDefinition::default()
            }),
            Point { x: 160.0, y: 160.0 },
            None,
        );
        let failure = workflow.add_node(
            NodeKind::GithubPr(GithubPrDefinition {
                action: GithubPrAction::View,
                gh_path: gh_failure.display().to_string(),
                ..GithubPrDefinition::default()
            }),
            Point { x: 160.0, y: 240.0 },
            None,
        );
        for target in [create, comment, view, failure] {
            workflow
                .connect(source, PortId::Out, target, PortId::In)
                .expect("gh stage");
        }
        let runner = run_in(workflow, root.path()).await;
        assert_eq!(
            runner.finish_status(),
            RunStatus::Completed,
            "a nonzero gh exit is a route, not a failed run"
        );
        let create_args = std::fs::read_to_string(&recorded[0]).expect("create arguments");
        assert!(
            create_args.starts_with(
                "pr create --title Title --body from-input\n\n<!-- Forseti-Operation: "
            ),
            "{create_args}"
        );
        assert!(
            create_args.contains(" --> --repo owner/repo --head "),
            "{create_args}"
        );
        assert!(create_args.ends_with(" --draft"), "{create_args}");
        assert_eq!(
            emitted_text(&runner, create, PortId::True).as_deref(),
            Some("https://github.com/owner/repo/pull/1\n")
        );
        assert_eq!(
            std::fs::read_to_string(&recorded[1]).expect("comment arguments"),
            "pr comment 17 --body from-input --repo owner/repo"
        );
        assert_eq!(
            std::fs::read_to_string(&recorded[2]).expect("view arguments"),
            "pr view 17 --json number,title,state,url,headRefName,baseRefName --repo owner/repo"
        );
        assert_eq!(
            std::fs::read_to_string(&recorded[3]).expect("failure arguments"),
            "pr view --json number,title,state,url,headRefName,baseRefName"
        );
        assert_eq!(
            runner.node_run(failure).expect("failure").status,
            NodeStatus::Succeeded
        );
        assert_eq!(
            emitted_text(&runner, failure, PortId::False).as_deref(),
            Some("")
        );
        assert_eq!(emitted_decision(&runner, failure), Some(false));
        assert!(
            runner
                .node_run(failure)
                .expect("failure")
                .diagnostics
                .iter()
                .any(|line| line.contains("exited with 3")),
            "{:?}",
            runner.node_run(failure).expect("failure").diagnostics
        );
    }

    #[tokio::test]
    async fn jira_actions_use_rest_v3_with_adf_bodies_and_route_errors() {
        fn jira(base: &str, action: JiraAction, project: &str, issue_key: &str) -> NodeKind {
            NodeKind::JiraIssue(JiraIssueDefinition {
                action,
                base_url: base.into(),
                email: "ops@example.test".into(),
                token_env: "PATH".into(),
                project: project.into(),
                issue_key: issue_key.into(),
                issue_type: "Task".into(),
                summary: "Summary".into(),
                description: String::new(),
                timeout_secs: 20,
            })
        }

        let (base, requests) = spawn_test_server(&[
            (201, r#"{"key":"PROJ-2"}"#),
            (200, r#"{"key":"PROJ-1"}"#),
            (201, r#"{"id":"10001"}"#),
            (400, r#"{"errorMessages":["bad request"]}"#),
        ]);
        let mut workflow = Workflow::default();
        let source = chat(&mut workflow, "from-input", 0.0);
        let create = workflow.add_node(
            jira(&base, JiraAction::Create, "PROJ", ""),
            Point { x: 160.0, y: 0.0 },
            None,
        );
        let get = workflow.add_node(
            jira(&base, JiraAction::Get, "", "PROJ-1"),
            Point { x: 160.0, y: 80.0 },
            None,
        );
        let comment = workflow.add_node(
            jira(&base, JiraAction::Comment, "", "PROJ-1"),
            Point { x: 160.0, y: 160.0 },
            None,
        );
        let failing = workflow.add_node(
            jira(&base, JiraAction::Get, "", "PROJ-404"),
            Point { x: 160.0, y: 240.0 },
            None,
        );
        for target in [create, get, comment, failing] {
            workflow
                .connect(source, PortId::Out, target, PortId::In)
                .expect("jira stage");
        }
        let runner = run(workflow).await;
        assert_eq!(runner.finish_status(), RunStatus::Completed);

        let timeout = std::time::Duration::from_secs(10);
        let created = requests.recv_timeout(timeout).expect("create request");
        assert_eq!(request_line(&created), "POST /rest/api/3/issue HTTP/1.1");
        assert!(
            created.to_lowercase().contains("authorization: basic "),
            "{created}"
        );
        let body = request_body(&created);
        assert_eq!(body["fields"]["project"]["key"], "PROJ");
        assert_eq!(body["fields"]["summary"], "Summary");
        assert_eq!(body["fields"]["description"]["type"], "doc");
        assert_eq!(
            emitted_text(&runner, create, PortId::True).as_deref(),
            Some(r#"{"key":"PROJ-2"}"#)
        );

        let fetched = requests.recv_timeout(timeout).expect("get request");
        assert_eq!(
            request_line(&fetched),
            "GET /rest/api/3/issue/PROJ-1 HTTP/1.1"
        );
        assert_eq!(
            emitted_text(&runner, get, PortId::True).as_deref(),
            Some(r#"{"key":"PROJ-1"}"#)
        );

        let commented = requests.recv_timeout(timeout).expect("comment request");
        assert_eq!(
            request_line(&commented),
            "POST /rest/api/3/issue/PROJ-1/comment HTTP/1.1"
        );
        let body = request_body(&commented);
        assert_eq!(body["body"]["type"], "doc");
        assert_eq!(
            body["body"]["content"][0]["content"][0]["text"],
            "from-input"
        );
        assert_eq!(
            emitted_text(&runner, comment, PortId::True).as_deref(),
            Some(r#"{"id":"10001"}"#)
        );

        let errored = requests.recv_timeout(timeout).expect("failing request");
        assert_eq!(
            request_line(&errored),
            "GET /rest/api/3/issue/PROJ-404 HTTP/1.1"
        );
        assert_eq!(
            runner.node_run(failing).expect("failing").status,
            NodeStatus::Succeeded
        );
        assert_eq!(
            emitted_text(&runner, failing, PortId::False).as_deref(),
            Some(r#"{"errorMessages":["bad request"]}"#)
        );
        assert_eq!(emitted_decision(&runner, failing), Some(false));
    }

    #[test]
    fn validate_configuration_issues_collects_independent_node_fields() {
        let root = tempfile::TempDir::new().expect("tempdir");
        let mut workflow = Workflow::default();
        let hook = workflow.add_node(
            NodeKind::WebhookTrigger(crate::model::WebhookTriggerDefinition {
                path: "bad?query".into(),
                token_env: String::new(),
            }),
            crate::model::Point::default(),
            None,
        );
        let http = workflow.add_node(
            NodeKind::HttpRequest(crate::model::HttpRequestDefinition {
                url: "not-a-url".into(),
                timeout_secs: 0,
                ..crate::model::HttpRequestDefinition::default()
            }),
            crate::model::Point { x: 150.0, y: 0.0 },
            None,
        );
        let git = workflow.add_node(
            NodeKind::Git(crate::model::GitDefinition::default()),
            crate::model::Point { x: 450.0, y: 0.0 },
            None,
        );
        let tool = workflow.add_node(
            NodeKind::Tool(crate::model::CommandTool::default()),
            crate::model::Point { x: 600.0, y: 0.0 },
            None,
        );
        let end = workflow.add_node(
            NodeKind::End(crate::model::EndDefinition {
                target: crate::model::EndTarget::Chat,
            }),
            crate::model::Point { x: 300.0, y: 0.0 },
            None,
        );
        workflow
            .connect(hook, PortId::Out, http, PortId::In)
            .unwrap();
        workflow
            .connect(http, PortId::Out, end, PortId::In)
            .unwrap();
        workflow.validate().expect("structural workflow valid");

        let issues = validate_configuration_issues(&workflow, root.path())
            .expect("field issues are not structural errors");
        let keys_for = |node_id: NodeId| {
            issues
                .iter()
                .filter(|(id, _)| *id == node_id)
                .map(|(_, issue)| issue.field.as_str())
                .collect::<std::collections::BTreeSet<_>>()
        };
        let hook_keys = keys_for(hook);
        assert!(
            hook_keys.contains("webhook_path") && hook_keys.contains("webhook_token_env"),
            "{hook_keys:?}"
        );
        let http_keys = keys_for(http);
        assert!(
            http_keys.contains("url") && http_keys.contains("timeout"),
            "{http_keys:?}"
        );
        assert!(keys_for(git).contains("git_message"));
        assert!(keys_for(tool).contains("description"));

        let mut model = crate::model::DecisionDefinition {
            mode: crate::model::DecisionMode::Model,
            ..crate::model::DecisionDefinition::default()
        };
        model.options[0].id = "bad id".into();
        model.model.endpoint = "not-a-url".into();
        model.model.model.clear();
        model.model.timeout_secs = 0;
        let decision_issues = crate::decision::validate_fields(&NodeKind::Decision(model.clone()));
        let decision_keys = decision_issues
            .iter()
            .map(|issue| issue.field.as_str())
            .collect::<std::collections::BTreeSet<_>>();
        for expected in [
            "decision_option_0_id",
            "decision_endpoint",
            "decision_model",
            "timeout",
        ] {
            assert!(decision_keys.contains(expected), "{decision_keys:?}");
        }
        assert_eq!(
            crate::decision::validate_kind(&NodeKind::Decision(model)).unwrap_err(),
            decision_issues[0].message
        );
    }
}
