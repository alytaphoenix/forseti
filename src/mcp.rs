use std::{borrow::Cow, path::PathBuf, sync::Arc};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use rmcp::{
    ErrorData as McpError, RoleServer, ServerHandler,
    model::{
        CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, JsonObject,
        ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
    },
    service::RequestContext,
};
use serde_json::{Value as Json, json};

use crate::{
    broker::Broker,
    dispatch::{RunServices, ToolDispatcher},
    external::{
        DelegateSpec, ExternalRuntime, agent_catalog, is_orchestrator, orchestrator_workers,
    },
    model::{
        AgentTool, GroupFlow, GroupId, ReviewMode, ReviewRequirements, ReviewerKind, RunId,
        StartPolicy, TaskId,
    },
    review::{ReviewId, ReviewRecord, ReviewThread},
    store::{RunLifecycle, Store},
    task::{MessageAuthor, TaskRecord, TaskStage},
};

pub const CONTROL_TOOLS: [&str; 11] = [
    "forseti_orchestrator_workers",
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
];

#[derive(Debug, Clone)]
pub struct BrokerConfig {
    pub database_path: PathBuf,
    pub run_id: RunId,
    pub agent_id: String,
}

#[derive(Clone)]
pub struct BrokerMcp {
    pub config: BrokerConfig,
    pub store: Arc<Store>,
    pub broker: Arc<Broker>,
    pub runtime: Arc<ExternalRuntime>,
}

impl BrokerMcp {
    pub fn new(store: Arc<Store>, run_id: RunId, agent_id: String) -> Result<Self, String> {
        let run = store.load_run(run_id).map_err(|error| error.to_string())?;
        if run.lifecycle != RunLifecycle::Active {
            return Err("run is not active".into());
        }
        if run.external_runner.is_none() {
            return Err("run is not external".into());
        }
        let catalog = agent_catalog(&run).map_err(|error| error.to_string())?;
        if !catalog.contains_key(&agent_id) {
            return Err(format!("agent {agent_id} is not in this run"));
        }
        let broker = Arc::new(Broker::new(store.clone()));
        let runtime = Arc::new(ExternalRuntime::new(
            store.clone(),
            RunServices {
                run_id,
                dispatcher: broker.clone(),
            },
        ));
        Ok(Self {
            config: BrokerConfig {
                database_path: store.path().to_path_buf(),
                run_id,
                agent_id,
            },
            store,
            broker,
            runtime,
        })
    }

    async fn controls(&self, params: CallToolRequestParams) -> Result<CallToolResult, String> {
        if matches!(
            params.name.as_ref(),
            "forseti_orchestrator_workers"
                | "forseti_delegate"
                | "forseti_start_tasks"
                | "forseti_collect_tasks"
        ) {
            let run = self
                .store
                .load_run(self.config.run_id)
                .map_err(|error| error.to_string())?;
            if run.workflow.orchestrator_id().is_some()
                && !is_orchestrator(&run, &self.config.agent_id)
            {
                return Ok(CallToolResult::error(vec![ContentBlock::text(
                    "only the orchestrator may control delegation",
                )]));
            }
        }
        if params.name.as_ref() == "forseti_orchestrator_workers" {
            return self.orchestrator_workers_result().await;
        }
        if params.name.as_ref() == "forseti_current_tasks" {
            return self.current_tasks_result().await;
        }
        let arguments = params.arguments.unwrap_or_default();
        let value = Json::Object(arguments);
        let result = match params.name.as_ref() {
            "forseti_current_tasks" => unreachable!("handled above"),
            "forseti_complete" => {
                let task_id = required_task(&value, "task_id")?;
                self.owned_task(task_id)?;
                let text = required_string(&value, "text")?;
                self.runtime
                    .complete_task(task_id, text)
                    .await
                    .map(|task| json!({"stage": task.stage, "result": task.result}))
                    .map_err(|error| error.to_string())
            }
            "forseti_fail" => {
                let task_id = required_task(&value, "task_id")?;
                self.owned_task(task_id)?;
                let error = required_string(&value, "error")?;
                self.runtime
                    .fail_task(task_id, error)
                    .await
                    .map(|task| json!({"stage": task.stage, "error": task.error}))
                    .map_err(|error| error.to_string())
            }
            "forseti_submit_plan" => {
                let task_id = required_task(&value, "task_id")?;
                self.owned_task(task_id)?;
                let plan = required_string(&value, "plan")?;
                crate::review::submit_plan(&self.store, task_id, plan)
                    .map(|review| review_json(&review))
                    .map_err(|error| error.to_string())
            }
            "forseti_submit_diff" => {
                let task_id = required_task(&value, "task_id")?;
                self.owned_task(task_id)?;
                let run = self
                    .store
                    .load_run(self.config.run_id)
                    .map_err(|error| error.to_string())?;
                crate::review::submit_diff(&self.store, task_id, &run)
                    .map(|review| review_json(&review))
                    .map_err(|error| error.to_string())
            }
            "forseti_reply_thread" => {
                let review_id = required_review(&value, "review_id")?;
                let thread_id = required_thread(&value, "thread_id")?;
                let body = required_string(&value, "body")?;
                self.owned_thread(review_id, thread_id)?;
                crate::review::reply_thread(
                    &self.store,
                    review_id,
                    thread_id,
                    MessageAuthor::Agent,
                    body,
                )
                .map(|review| review_json(&review))
                .map_err(|error| error.to_string())
            }
            "forseti_resolve_review" => {
                let review_id = required_review(&value, "review_id")?;
                let approved = value
                    .get("approved")
                    .and_then(Json::as_bool)
                    .ok_or_else(|| "approved is required".to_owned())?;
                let note = value.get("note").and_then(Json::as_str).unwrap_or("");
                let review = self
                    .store
                    .load_review(review_id)
                    .map_err(|error| error.to_string())?;
                let task = self
                    .store
                    .load_task(review.task_id)
                    .map_err(|error| error.to_string())?;
                if task.run_id != self.config.run_id {
                    return Err("review is not part of this run".into());
                }
                self.runtime
                    .resolve_agent_review(
                        self.config.run_id,
                        task.id,
                        review.id,
                        &self.config.agent_id,
                        approved,
                        note,
                    )
                    .await
                    .map(|()| json!({"review_id": review.id}))
                    .map_err(|error| error.to_string())
            }
            "forseti_delegate" => {
                let parent = required_task(&value, "parent_task_id")?;
                self.owned_task(parent)?;
                let agent_ids = value
                    .get("agent_ids")
                    .and_then(Json::as_array)
                    .ok_or_else(|| "agent_ids must be an array".to_string())?
                    .iter()
                    .map(|id| {
                        id.as_str()
                            .map(str::to_owned)
                            .ok_or_else(|| "agent_ids must contain strings".to_string())
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                let flow = match value
                    .get("flow")
                    .and_then(Json::as_str)
                    .unwrap_or("sequential")
                {
                    "sequential" => GroupFlow::Sequential,
                    "parallel" => GroupFlow::Parallel,
                    _ => return Err("flow must be sequential or parallel".into()),
                };
                let start = parse_start(value.get("start"))?;
                let reviews = parse_reviews(value.get("reviews"))?;
                self.runtime
                    .delegate(
                        self.config.run_id,
                        Some(parent),
                        DelegateSpec {
                            title: required_string(&value, "title")?.to_owned(),
                            instructions: required_string(&value, "instructions")?.to_owned(),
                            agent_ids,
                            flow,
                            start,
                            reviews,
                        },
                    )
                    .await
                    .map(|group_id| json!({"group_id": group_id}))
                    .map_err(|error| error.to_string())
            }
            "forseti_start_tasks" => {
                let parent = required_task(&value, "parent_task_id")?;
                self.owned_task(parent)?;
                let group_id = required_group(&value, "group_id")?;
                self.runtime
                    .start_group(self.config.run_id, Some(parent), group_id)
                    .await
                    .map(|()| json!({"started": true}))
                    .map_err(|error| error.to_string())
            }
            "forseti_collect_tasks" => {
                let parent = required_task(&value, "parent_task_id")?;
                self.owned_task(parent)?;
                let group_id = required_group(&value, "group_id")?;
                let wait = value.get("wait").and_then(Json::as_bool).unwrap_or(false);
                self.runtime
                    .collect_group(self.config.run_id, Some(parent), group_id, wait)
                    .await
                    .map(|result| serde_json::to_value(result).unwrap_or(Json::Null))
                    .map_err(|error| error.to_string())
            }
            name => return Err(format!("unknown control tool: {name}")),
        };
        Ok(match result {
            Ok(value) => CallToolResult::structured(value),
            Err(error) => CallToolResult::error(vec![ContentBlock::text(error)]),
        })
    }

    async fn current_tasks_result(&self) -> Result<CallToolResult, String> {
        let _ = self.runtime.pump(self.config.run_id).await;
        let tasks = self
            .store
            .list_tasks(self.config.run_id)
            .map_err(|error| error.to_string())?;
        let mut visible = Vec::new();
        let mut images = Vec::new();
        for task in tasks
            .into_iter()
            .filter(|task| task.agent_id == self.config.agent_id && task.stage.is_visible())
        {
            let plan = task
                .current_plan
                .map(|id| self.store.load_review(id))
                .transpose()
                .map_err(|error| error.to_string())?;
            let diff = task
                .current_diff
                .map(|id| self.store.load_review(id))
                .transpose()
                .map_err(|error| error.to_string())?;
            visible.push(task_json(&task, plan.as_ref(), diff.as_ref()));
            for input in &task.inputs {
                match input.value.as_ref() {
                    crate::model::Value::Image(image) => {
                        images.push(ContentBlock::image(
                            STANDARD.encode(image.bytes.as_slice()),
                            image.mime.clone(),
                        ));
                    }
                    crate::model::Value::File(file)
                        if std::str::from_utf8(&file.bytes).is_err() =>
                    {
                        return Ok(CallToolResult::error(vec![ContentBlock::text(format!(
                            "non-UTF-8 file {} cannot be sent to an agent; route it to Media Output",
                            file.path.display()
                        ))]));
                    }
                    _ => {}
                }
            }
        }
        let run_reviews = self
            .store
            .list_run_reviews(self.config.run_id)
            .map_err(|error| error.to_string())?;
        let mut review_requests = Vec::new();
        for review in &run_reviews {
            if review.status != crate::review::ReviewStatus::Pending
                || review.reviewer == crate::model::ReviewerKind::Human
                || review.agent_review.is_some()
                || review.reviewer_agent_id.as_deref() != Some(self.config.agent_id.as_str())
            {
                continue;
            }
            let Ok(task) = self.store.load_task(review.task_id) else {
                continue;
            };
            review_requests.push(json!({
                "review_id": review.id,
                "task_id": review.task_id,
                "origin_title": task.title,
                "origin_instructions": task.instructions,
                "kind": review.kind,
                "version": review.version,
                "artifact_text": review.artifact_text(),
                "instructions": "Review the artifact. Call forseti_resolve_review with approved=true to approve or approved=false and a non-empty note to request changes.",
            }));
        }
        // Threads addressed to this agent on other agents' reviews arrive as
        // consultations; reassignment hands off anchor context and history.
        let mut consultations = Vec::new();
        for review in &run_reviews {
            let Ok(task) = self.store.load_task(review.task_id) else {
                continue;
            };
            if task.agent_id == self.config.agent_id {
                continue;
            }
            for thread in &review.threads {
                if thread.effective_agent(&task.agent_id) == self.config.agent_id {
                    consultations.push(json!({
                        "review_id": review.id,
                        "task_id": review.task_id,
                        "kind": review.kind,
                        "version": review.version,
                        "status": review.status,
                        "thread": thread_json(thread),
                    }));
                }
            }
        }
        let structured = json!({ "tasks": visible, "review_threads": consultations, "review_requests": review_requests });
        let mut result = CallToolResult::structured(structured);
        result.content.extend(images);
        Ok(result)
    }

    async fn orchestrator_workers_result(&self) -> Result<CallToolResult, String> {
        let run = self
            .store
            .load_run(self.config.run_id)
            .map_err(|error| error.to_string())?;
        if !is_orchestrator(&run, &self.config.agent_id) {
            return Ok(CallToolResult::error(vec![ContentBlock::text(
                "only the orchestrator may control delegation",
            )]));
        }
        let mut workers = orchestrator_workers(&run).map_err(|error| error.to_string())?;
        workers.sort_by(|left, right| left.agent_id.cmp(&right.agent_id));
        let catalog = agent_catalog(&run).map_err(|error| error.to_string())?;
        let workers = workers
            .into_iter()
            .map(|worker| {
                let mut tools = catalog
                    .get(&worker.agent_id)
                    .cloned()
                    .unwrap_or_default()
                    .into_iter()
                    .map(|tool| tool.name().to_owned())
                    .collect::<Vec<_>>();
                tools.sort();
                json!({
                    "agent_id": worker.agent_id,
                    "instructions": worker.instructions,
                    "tools": tools,
                })
            })
            .collect::<Vec<_>>();
        Ok(CallToolResult::structured(json!({ "workers": workers })))
    }

    fn owned_task(&self, task_id: TaskId) -> Result<TaskRecord, String> {
        let task = self
            .store
            .load_task(task_id)
            .map_err(|error| error.to_string())?;
        if task.run_id != self.config.run_id || task.agent_id != self.config.agent_id {
            return Err("task is not owned by this run and agent".into());
        }
        Ok(task)
    }

    fn owned_thread(&self, review_id: ReviewId, thread_id: uuid::Uuid) -> Result<(), String> {
        let review = self
            .store
            .load_review(review_id)
            .map_err(|error| error.to_string())?;
        let task = self
            .store
            .load_task(review.task_id)
            .map_err(|error| error.to_string())?;
        if task.run_id != self.config.run_id {
            return Err("review is not part of this run".into());
        }
        let thread = review
            .threads
            .iter()
            .find(|thread| thread.id == thread_id)
            .ok_or_else(|| "thread does not exist".to_string())?;
        if thread.effective_agent(&task.agent_id) != self.config.agent_id {
            return Err("thread is addressed to another agent".into());
        }
        Ok(())
    }

    fn tool_list(&self) -> Result<Vec<Tool>, McpError> {
        let run = self.store.load_run(self.config.run_id).map_err(internal)?;
        let catalog = agent_catalog(&run).map_err(internal)?;
        let mut tools = catalog
            .get(&self.config.agent_id)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .map(agent_tool)
            .collect::<Result<Vec<_>, _>>()?;
        let orchestrator = is_orchestrator(&run, &self.config.agent_id);
        tools.extend(
            control_tools().into_iter().filter(|tool| {
                tool.name.as_ref() != "forseti_orchestrator_workers" || orchestrator
            }),
        );
        tools.sort_by(|left, right| left.name.cmp(&right.name));
        Ok(tools)
    }
}

impl ServerHandler for BrokerMcp {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_instructions("Forseti brokered tools. Call forseti_current_tasks before working.")
    }

    fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> impl std::future::Future<Output = Result<ListToolsResult, McpError>> + Send + '_ {
        async move {
            let mut result = ListToolsResult::default();
            result.tools = self.tool_list()?;
            Ok(result)
        }
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        if CONTROL_TOOLS.contains(&request.name.as_ref()) {
            return self
                .controls(request)
                .await
                .map(Into::into)
                .map_err(internal);
        }
        let arguments = request.arguments.unwrap_or_default();
        let envelope = Json::Object(arguments);
        let task_id = match required_task(&envelope, "task_id") {
            Ok(task_id) => task_id,
            Err(error) => {
                return Ok(CallToolResult::error(vec![ContentBlock::text(error)]).into());
            }
        };
        let task = match self.owned_task(task_id) {
            Ok(task) => task,
            Err(error) => {
                return Ok(CallToolResult::error(vec![ContentBlock::text(error)]).into());
            }
        };
        if task.stage != TaskStage::Active {
            return Ok(
                CallToolResult::error(vec![ContentBlock::text("task is not active")]).into(),
            );
        }
        let Some(tool) = task
            .tools
            .iter()
            .find(|tool| tool.name() == request.name.as_ref())
            .cloned()
        else {
            return Ok(CallToolResult::error(vec![ContentBlock::text(format!(
                "tool {} is not connected to task {task_id:?}",
                request.name
            ))])
            .into());
        };
        let Some(arguments) = envelope.get("arguments").cloned() else {
            return Ok(CallToolResult::error(vec![ContentBlock::text(
                "arguments object is required",
            )])
            .into());
        };
        let result = self
            .broker
            .dispatch(crate::dispatch::ToolInvocation {
                run_id: self.config.run_id,
                task_id: Some(task_id),
                node_id: task.node_id,
                agent_id: self.config.agent_id.clone(),
                tool,
                arguments,
            })
            .await;
        let mut response = CallToolResult::success(vec![ContentBlock::text(result.content)]);
        response.is_error = Some(result.is_error);
        Ok(response.into())
    }
}

fn agent_tool(tool: AgentTool) -> Result<Tool, McpError> {
    let schema = serde_json::from_value::<JsonObject>(tool.parameters().clone())
        .map_err(|error| McpError::internal_error(format!("invalid tool schema: {error}"), None))?;
    Ok(Tool::new(
        Cow::Owned(tool.name().to_owned()),
        Cow::Owned(tool.description().to_owned()),
        Arc::new(schema),
    ))
}

fn control_tools() -> Vec<Tool> {
    let definitions = [
        (
            "forseti_orchestrator_workers",
            "List disconnected external workers and their connected tools.",
            json!({"type":"object","properties":{},"additionalProperties":false}),
        ),
        (
            "forseti_current_tasks",
            "List active tasks, inputs, messages, and review state for this agent.",
            json!({"type":"object","properties":{},"additionalProperties":false}),
        ),
        (
            "forseti_complete",
            "Complete one active task.",
            json!({"type":"object","properties":{"task_id":{"type":"string","format":"uuid"},"text":{"type":"string"}},"required":["task_id","text"],"additionalProperties":false}),
        ),
        (
            "forseti_fail",
            "Fail one active task without failing sibling tasks.",
            json!({"type":"object","properties":{"task_id":{"type":"string","format":"uuid"},"error":{"type":"string"}},"required":["task_id","error"],"additionalProperties":false}),
        ),
        (
            "forseti_submit_plan",
            "Submit a plan version for review.",
            json!({"type":"object","properties":{"task_id":{"type":"string","format":"uuid"},"plan":{"type":"string"}},"required":["task_id","plan"],"additionalProperties":false}),
        ),
        (
            "forseti_submit_diff",
            "Capture and submit the current git diff for review.",
            json!({"type":"object","properties":{"task_id":{"type":"string","format":"uuid"}},"required":["task_id"],"additionalProperties":false}),
        ),
        (
            "forseti_reply_thread",
            "Reply to a review thread addressed to this agent.",
            json!({"type":"object","properties":{"review_id":{"type":"string","format":"uuid"},"thread_id":{"type":"string","format":"uuid"},"body":{"type":"string"}},"required":["review_id","thread_id","body"],"additionalProperties":false}),
        ),
        (
            "forseti_resolve_review",
            "Approve or request changes on an assigned agent review.",
            json!({"type":"object","properties":{"review_id":{"type":"string","format":"uuid"},"approved":{"type":"boolean"},"note":{"type":"string"}},"required":["review_id","approved"],"additionalProperties":false}),
        ),
        (
            "forseti_delegate",
            "Create a child group of external agents.",
            json!({"type":"object","properties":{"parent_task_id":{"type":"string","format":"uuid"},"title":{"type":"string"},"instructions":{"type":"string"},"agent_ids":{"type":"array","items":{"type":"string"}},"flow":{"type":"string","enum":["sequential","parallel"]},"start":{},"reviews":{}},"required":["parent_task_id","title","instructions","agent_ids","flow"],"additionalProperties":false}),
        ),
        (
            "forseti_start_tasks",
            "Start a deferred direct child group.",
            json!({"type":"object","properties":{"parent_task_id":{"type":"string","format":"uuid"},"group_id":{"type":"string","format":"uuid"}},"required":["parent_task_id","group_id"],"additionalProperties":false}),
        ),
        (
            "forseti_collect_tasks",
            "Collect declaration-ordered results from a direct child group.",
            json!({"type":"object","properties":{"parent_task_id":{"type":"string","format":"uuid"},"group_id":{"type":"string","format":"uuid"},"wait":{"type":"boolean"}},"required":["parent_task_id","group_id"],"additionalProperties":false}),
        ),
    ];
    definitions
        .into_iter()
        .map(|(name, description, schema)| {
            let schema = serde_json::from_value::<JsonObject>(schema).expect("control schema");
            Tool::new(
                Cow::Borrowed(name),
                Cow::Borrowed(description),
                Arc::new(schema),
            )
        })
        .collect()
}

fn task_json(task: &TaskRecord, plan: Option<&ReviewRecord>, diff: Option<&ReviewRecord>) -> Json {
    json!({
        "task_id": task.id,
        "group_id": task.group_id,
        "node_id": task.node_id,
        "parent_task_id": task.parent_task_id,
        "depth": task.depth,
        "agent_id": task.agent_id,
        "title": task.title,
        "instructions": task.instructions,
        "stage": task.stage,
        "inputs": task.inputs.iter().map(|input| json!({
            "source": input.source_title,
            "kind": input.value.data_type(),
            "text": match input.value.as_ref() {
                crate::model::Value::Text(text) => Some(text.clone()),
                crate::model::Value::Boolean(value) => Some(value.to_string()),
                crate::model::Value::File(file) => {
                    std::str::from_utf8(&file.bytes).ok().map(str::to_owned)
                }
                crate::model::Value::Image(_) => None,
            }
        })).collect::<Vec<_>>(),
        "messages": task.messages,
        "plan": plan.map(review_json),
        "diff": diff.map(review_json),
    })
}

fn review_json(review: &ReviewRecord) -> Json {
    json!({
        "review_id": review.id,
        "kind": review.kind,
        "version": review.version,
        "status": review.status,
        "comments": review.comments,
        "threads": review.threads.iter().map(thread_json).collect::<Vec<_>>(),
        "overall_note": review.overall_note,
        "reviewer": review.reviewer,
        "reviewer_agent_id": review.reviewer_agent_id.clone(),
        "agent_review": review.agent_review.clone(),
    })
}

fn thread_json(thread: &ReviewThread) -> Json {
    json!({
        "thread_id": thread.id,
        "anchor": thread.anchor,
        "anchor_text": thread.anchor_text,
        "agent_id": thread.agent_id,
        "status": thread.status,
        "messages": thread.messages,
    })
}

fn required_task(value: &Json, key: &str) -> Result<TaskId, String> {
    value
        .get(key)
        .and_then(Json::as_str)
        .ok_or_else(|| format!("{key} is required"))
        .and_then(|value| {
            uuid::Uuid::parse_str(value)
                .map(TaskId)
                .map_err(|error| error.to_string())
        })
}

fn required_group(value: &Json, key: &str) -> Result<GroupId, String> {
    value
        .get(key)
        .and_then(Json::as_str)
        .ok_or_else(|| format!("{key} is required"))
        .and_then(|value| {
            uuid::Uuid::parse_str(value)
                .map(GroupId)
                .map_err(|error| error.to_string())
        })
}

fn required_review(value: &Json, key: &str) -> Result<ReviewId, String> {
    value
        .get(key)
        .and_then(Json::as_str)
        .ok_or_else(|| format!("{key} is required"))
        .and_then(|value| {
            uuid::Uuid::parse_str(value)
                .map(ReviewId)
                .map_err(|error| error.to_string())
        })
}

fn required_thread(value: &Json, key: &str) -> Result<uuid::Uuid, String> {
    value
        .get(key)
        .and_then(Json::as_str)
        .ok_or_else(|| format!("{key} is required"))
        .and_then(|value| uuid::Uuid::parse_str(value).map_err(|error| error.to_string()))
}

fn required_string<'a>(value: &'a Json, key: &str) -> Result<&'a str, String> {
    value
        .get(key)
        .and_then(Json::as_str)
        .ok_or_else(|| format!("{key} is required"))
}

fn parse_start(value: Option<&Json>) -> Result<StartPolicy, String> {
    let Some(value) = value else {
        return Ok(StartPolicy::Immediate);
    };
    match value.get("type").and_then(Json::as_str) {
        Some("immediate") => Ok(StartPolicy::Immediate),
        Some("manual") => Ok(StartPolicy::Manual),
        Some("scheduled_at") => value
            .get("unix_ms")
            .and_then(Json::as_i64)
            .map(StartPolicy::ScheduledAt)
            .ok_or_else(|| "scheduled_at requires unix_ms".into()),
        _ => Err("start must be immediate, manual, or scheduled_at".into()),
    }
}

fn parse_reviews(value: Option<&Json>) -> Result<ReviewRequirements, String> {
    let Some(value) = value else {
        return Ok(ReviewRequirements::default());
    };
    let mode = |key: &str| match value.get(key).and_then(Json::as_str) {
        None | Some("off") => Ok(ReviewMode::Off),
        Some("required") => Ok(ReviewMode::Required),
        _ => Err(format!("reviews.{key} must be off or required")),
    };
    let reviewer = match value.get("reviewer").and_then(Json::as_str) {
        None | Some("human") => ReviewerKind::Human,
        Some("agent") => ReviewerKind::Agent,
        Some("agent_then_human") => ReviewerKind::AgentThenHuman,
        _ => return Err("reviews.reviewer must be agent, human, or agent_then_human".into()),
    };
    let reviewer_agent_id = match value.get("reviewer_agent_id") {
        None | Some(Json::Null) => None,
        Some(Json::String(id)) => Some(id.clone()),
        _ => return Err("reviews.reviewer_agent_id must be a string".into()),
    };
    Ok(ReviewRequirements {
        plan: mode("plan")?,
        diff: mode("diff")?,
        reviewer,
        reviewer_agent_id,
    })
}

fn internal(error: impl std::fmt::Display) -> McpError {
    McpError::internal_error(error.to_string(), None)
}
