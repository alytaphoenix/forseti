use std::sync::Arc;

use crate::{
    model::{AgentTool, NodeId, RunId, TaskId},
    tool::CommandResult,
};

#[derive(Debug, Clone)]
pub struct ToolInvocation {
    pub run_id: RunId,
    pub task_id: Option<TaskId>,
    pub node_id: Option<NodeId>,
    pub agent_id: String,
    pub tool: AgentTool,
    pub arguments: serde_json::Value,
}

pub trait ToolDispatcher: Send + Sync + std::fmt::Debug {
    fn dispatch(
        &self,
        invocation: ToolInvocation,
    ) -> futures::future::BoxFuture<'static, CommandResult>;
}

#[derive(Clone, Debug)]
pub struct RunServices {
    pub run_id: RunId,
    pub dispatcher: Arc<dyn ToolDispatcher>,
}
