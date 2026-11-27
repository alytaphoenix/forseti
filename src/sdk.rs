use std::sync::Arc;

use rmcp::{
    RoleClient, ServiceExt,
    handler::client::ClientHandler,
    model::{
        CallToolRequestParams, CallToolResult, ClientCapabilities, ClientConfig, Implementation,
        ListToolsResult,
    },
    service::RunningService,
    transport::child_process::TokioChildProcess,
};
use serde_json::{Map, Value};

#[derive(Debug, thiserror::Error)]
pub enum SdkError {
    #[error("{0}")]
    Message(String),
    #[error(transparent)]
    Mcp(#[from] rmcp::ServiceError),
}

#[derive(Debug, Clone, Default)]
pub struct ForsetiClientHandler;

impl ClientHandler for ForsetiClientHandler {
    fn get_info(&self) -> ClientConfig {
        ClientConfig::new(
            ClientCapabilities::default(),
            Implementation::new("forseti-sdk", env!("CARGO_PKG_VERSION")),
        )
    }
}

pub struct ForsetiClient {
    service: RunningService<RoleClient, ForsetiClientHandler>,
}

impl ForsetiClient {
    pub async fn spawn(command: tokio::process::Command) -> Result<Self, SdkError> {
        let transport = TokioChildProcess::new(command)
            .map_err(|error| SdkError::Message(format!("could not spawn MCP agent: {error}")))?;
        let service = ForsetiClientHandler
            .serve(transport)
            .await
            .map_err(|error| SdkError::Message(error.to_string()))?;
        Ok(Self { service })
    }

    pub async fn list_tools(&self) -> Result<ListToolsResult, SdkError> {
        self.service
            .peer()
            .list_tools(Default::default())
            .await
            .map_err(SdkError::from)
    }

    pub async fn call_tool(
        &self,
        name: &str,
        arguments: Value,
    ) -> Result<CallToolResult, SdkError> {
        let arguments = arguments
            .as_object()
            .cloned()
            .ok_or_else(|| SdkError::Message("tool arguments must be an object".into()))?;
        self.service
            .peer()
            .call_tool(CallToolRequestParams::new(name.to_owned()).with_arguments(arguments))
            .await
            .map_err(SdkError::from)
    }

    pub async fn current_tasks(&self) -> Result<CallToolResult, SdkError> {
        self.call_tool("forseti_current_tasks", Value::Object(Map::new()))
            .await
    }

    pub async fn submit_plan(
        &self,
        task_id: uuid::Uuid,
        plan: &str,
    ) -> Result<CallToolResult, SdkError> {
        self.call_tool(
            "forseti_submit_plan",
            serde_json::json!({"task_id": task_id, "plan": plan}),
        )
        .await
    }

    pub async fn submit_diff(&self, task_id: uuid::Uuid) -> Result<CallToolResult, SdkError> {
        self.call_tool(
            "forseti_submit_diff",
            serde_json::json!({"task_id": task_id}),
        )
        .await
    }

    pub async fn complete(
        &self,
        task_id: uuid::Uuid,
        text: &str,
    ) -> Result<CallToolResult, SdkError> {
        self.call_tool(
            "forseti_complete",
            serde_json::json!({"task_id": task_id, "text": text}),
        )
        .await
    }

    pub async fn fail(&self, task_id: uuid::Uuid, error: &str) -> Result<CallToolResult, SdkError> {
        self.call_tool(
            "forseti_fail",
            serde_json::json!({"task_id": task_id, "error": error}),
        )
        .await
    }

    pub async fn delegate(
        &self,
        parent_task_id: Option<uuid::Uuid>,
        arguments: Value,
    ) -> Result<CallToolResult, SdkError> {
        let mut value = arguments;
        let object = value
            .as_object_mut()
            .ok_or_else(|| SdkError::Message("delegate arguments must be an object".into()))?;
        if let Some(parent) = parent_task_id {
            object.insert("parent_task_id".into(), Value::String(parent.to_string()));
        }
        self.call_tool("forseti_delegate", value).await
    }

    pub async fn start_tasks(
        &self,
        parent_task_id: uuid::Uuid,
        group_id: uuid::Uuid,
    ) -> Result<CallToolResult, SdkError> {
        self.call_tool(
            "forseti_start_tasks",
            serde_json::json!({"parent_task_id": parent_task_id, "group_id": group_id}),
        )
        .await
    }

    pub async fn collect_tasks(
        &self,
        parent_task_id: uuid::Uuid,
        group_id: uuid::Uuid,
        wait: bool,
    ) -> Result<CallToolResult, SdkError> {
        self.call_tool(
            "forseti_collect_tasks",
            serde_json::json!({
                "parent_task_id": parent_task_id,
                "group_id": group_id,
                "wait": wait
            }),
        )
        .await
    }

    pub async fn close(&mut self) -> Result<(), SdkError> {
        let _ = self.service.close().await;
        Ok(())
    }

    pub fn peer(&self) -> Arc<rmcp::service::Peer<RoleClient>> {
        Arc::new(self.service.peer().clone())
    }
}
