# Agent workflow boundaries and callable workflows

## Context

Add explicit **In From Agent** start and **Out To Agent** stop blocks so a saved workflow can receive text from an invoking agent, transform it through the existing graph/gates/tools, and return text to that agent. The repository has no separate pipeline abstraction; the current equivalents are source nodes such as `Chat` and terminal nodes such as `TextOutput`. The requested end state is a real agent-callable workflow, not canvas-only blocks: agents gain access only through an explicit **Workflow Tool** node connected to their existing `tools` port.

## Approach

### 1. Add the persisted boundary and workflow-tool node contract

- In `src/model.rs`, add these `NodeKind` variants using the existing `#[serde(tag = "kind", content = "settings")]` representation:
  - `AgentInput`
  - `AgentOutput`
  - `WorkflowTool(WorkflowToolDefinition)`
- Add:
  ```rust
  #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
  pub struct WorkflowToolDefinition {
      pub name: String,
      pub description: String,
      pub path: PathBuf,
  }
  ```
  Its `Default` is `name: "workflow"`, empty `description`, and empty `path`.
- Wire `NodeKind` methods as follows; no new port IDs or data types are needed:
  - `AgentInput`: no inputs, `out: Text`; title/kind label/category `In From Agent` / `Agent Input` / `Input`.
  - `AgentOutput`: `in: Text`, no outputs; title/kind label/category `Out To Agent` / `Agent Output` / `Output`.
  - `WorkflowTool`: no data inputs, `tools: Tool`; title/kind label/category `Workflow Tool` / `Workflow` / `Tool`.
  - Add `default_for_kind` mappings `"agent-input"`, `"agent-output"`, and `"workflow-tool"` to those variants.
- Add `NodeKind::agent_tool(&self) -> Option<AgentTool>` (the `AgentTool` type is defined in step 2), returning a cloned command or workflow definition for `Tool`/`WorkflowTool` and `None` otherwise. Use this single helper for connected-tool collection and embedded authorization.
- Extend `Workflow::validate()` with a boundary-pair invariant:
  - `(0, 0)` and `(1, 1)` counts of `(AgentInput, AgentOutput)` are valid.
  - Every other combination returns `WorkflowError::Invalid("callable workflows require exactly one In From Agent and one Out To Agent")`.
  - This preserves ordinary workflows and prevents saving a partially specified or multi-start/multi-stop callable graph. Port definitions already reject edges into the start block or out of the stop block.
- Bump `WORKFLOW_FORMAT_VERSION` to `3`. In `src/files.rs::load_workflow`, migrate version `2` by changing only `format_version` to `3`, then deserialize and validate. Keep the version-1 behavior of removing legacy policy, applying `WorkflowPolicy::legacy_allow()`, and writing current version `3`. Library format versions and runtime record format versions stay unchanged.
- In `src/library.rs`:
  - Add built-ins `builtin:agent-input` (`In From Agent`, “Receive text from the agent that invoked this workflow.”), `builtin:agent-output` (`Out To Agent`, “Return text to the agent that invoked this workflow.”), and `builtin:workflow-tool` (`Workflow Tool`, “Expose a saved callable workflow to an agent.”). The existing 22 entries become 25.
  - Add exactly these six fresh defaults, in order: `builtin:chat`, `builtin:agent-input`, `builtin:agent-auto`, `builtin:tool-command`, `builtin:output-text`, `builtin:agent-output`. Do not add the workflow tool to fresh favorites automatically. Existing library files retain their saved favorites.
  - Extend `validate_blueprint` for `WorkflowTool` with the existing tool-name regex `^[A-Za-z0-9_-]{1,64}$`. Empty description/path remains editable-library state; run validation rejects them.

### 2. Generalize only the agent-facing tool representation

- In `src/model.rs`, add:
  ```rust
  #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
  #[serde(untagged)]
  pub enum AgentTool {
      Command(CommandTool),
      Workflow(WorkflowToolDefinition),
  }
  ```
  Add `From<CommandTool> for AgentTool`, plus:
  ```rust
  pub fn name(&self) -> &str;
  pub fn description(&self) -> &str;
  pub fn parameters(&self) -> &serde_json::Value;
  ```
  `Command` delegates to its stored fields. `Workflow` delegates name/description and returns a `std::sync::LazyLock<serde_json::Value>` containing exactly:
  ```json
  {
    "type": "object",
    "properties": {
      "input": { "type": "string", "maxLength": 1048576 }
    },
    "required": ["input"],
    "additionalProperties": false
  }
  ```
  Keep the schema static rather than rebuilding JSON for each provider/MCP listing.
- Preserve `CommandTool`, `NodeKind::Tool(CommandTool)`, `tool::execute_command`, and command-focused validation/tests. Change only agent-facing/persisted tool collections from `CommandTool` to `AgentTool`:
  - `agent::AgentRequest.tools`
  - `dispatch::ToolInvocation.tool`
  - `run::{PendingAgent.tools, NodeExecution.tools, connected_tool_definitions}`
  - `store::CallRecord.tool`
  - `task::{TaskRecord.tools, TaskRecord::new tools}`
  - `external::{agent_catalog, merge_catalog, connected_tools}` element types
- Because redb uses `rmp_serde` with `.with_struct_map()`, old command-tool maps deserialize as `AgentTool::Command`; new workflow definitions lack required command fields and deserialize as `AgentTool::Workflow`. Add `#[serde(default)]` only where a new field is introduced, not to the enum itself.
- In `src/tool.rs`, keep existing `validate_tool(&CommandTool)` and `validate_arguments(&CommandTool, ...)`; add `validate_agent_tool(&AgentTool)` and `validate_agent_tool_arguments(&AgentTool, ...)`. Command delegates to the existing functions. Workflow validation requires the same name regex, nonblank description, nonempty path, and argument validation against the fixed schema. File loading is handled in step 4.
- Update field access to methods at all agent-facing consumers: provider tool construction and lookup in `src/agent.rs`, broker policy/audit/approval code in `src/broker.rs`, MCP listing/lookup in `src/mcp.rs`, external catalog/reserved-name checks in `src/external.rs`, approval labels in `src/ui/input.rs`, and test dispatchers. Rename MCP helper `command_tool` to `agent_tool` and have it use the three accessors.
- Extend `Broker::authorize`’s embedded-agent connected-edge check to compare `invocation.tool` against `NodeKind::agent_tool()` for either source variant. External-task equality authorization continues unchanged with the generalized enum.
- Before editing these exported types, run LSP references on `CommandTool`, `ToolInvocation`, and `CallRecord`; the production consumers are the symbols listed above. Update direct test fixtures with `.into()` where they pass a `CommandTool` into an `AgentTool` slot; do not wrap command nodes themselves.

### 3. Seed callable input and capture callable output in the existing runner

- In `src/run.rs`, add `pub fn validate_callable(workflow: &Workflow) -> Result<(), WorkflowError>` beside `validate_for_run`. It calls `workflow.validate()` and requires exactly one of each boundary variant; ordinary `Runner::new` continues to accept graphs with no boundary pair.
- Add `#[serde(default)] callable_input: Option<String>` to `Runner`, defaulting to `None` for old persisted runners. Add:
  ```rust
  pub fn new_callable(
      workflow: Workflow,
      run_working_dir: PathBuf,
      input: String,
  ) -> Result<Self, WorkflowError>;
  pub fn agent_output(&self) -> Option<String>;
  ```
  `new_callable` uses `validate_callable`, stores the input, then uses the same topological-order/`NodeRun` initialization as `Runner::new`. `Runner::new` rejects a graph containing boundary nodes with `WorkflowError::Invalid("agent-boundary workflows must be invoked through a Workflow Tool")`; this gives the GUI Run action a clear error instead of executing a start node with fabricated input.
- Add `agent_input: Option<String>` to `NodeExecution`. `Runner::next_step` populates it only for `AgentInput`, cloning the stored string; every other node receives `None`.
- Extend `NodeExecution::execute`:
  - `AgentInput` emits `Value::Text(agent_input)` on `PortId::Out`. Empty text is valid so `Conditional Is Empty` can be used. Missing `agent_input` returns `NodeFailure::new("In From Agent requires a workflow invocation input")`.
  - `AgentOutput` reuses `validate_output(self.received.iter(), "Agent", &[DataType::Text])`, emits nothing, and retains values in `NodeRun.received` through the existing completion path.
  - `WorkflowTool` validates its definition and resolves/validates the referenced callable workflow through step 4’s loader, then returns `NodeOutput::empty()` just as a validated command Tool does.
- `agent_output()` returns `None` unless the sole `AgentOutput` succeeded and has at least one received text value. Otherwise it joins received texts in existing deterministic receive order with `"\n"`. `validate_for_run` resolves each `WorkflowTool` reference and rejects missing, malformed, non-callable, or unreadable files before starting the parent run; connected-tool failure collection performs the same check so an embedded agent never makes a provider request with a broken workflow tool.
- Extend `src/app.rs::is_output`, `src/ui/output.rs` output filtering/rendering, and output selection so `AgentOutput` behaves exactly like `TextOutput` for display, Copy, and Save. Do not add `AgentInput` to the editable Input panel; its value comes from invocation, not a user editor.

### 4. Execute workflow tools as durable child runs through the broker

- Add `src/workflow_tool.rs` and export it from `src/lib.rs`. No existing module provides nested workflow loading/execution. Define:
  ```rust
  pub struct ResolvedWorkflow {
      pub workflow: Workflow,
      pub source_path: PathBuf,
      pub working_dir: PathBuf,
  }

  pub fn resolve(
      definition: &WorkflowToolDefinition,
      parent_working_dir: &Path,
  ) -> Result<ResolvedWorkflow, String>;

  pub async fn execute(
      store: Arc<Store>,
      parent_run: RunRecord,
      call: CallRecord,
      dispatcher: Arc<dyn ToolDispatcher>,
  ) -> CommandResult;
  ```
- `resolve` treats a relative definition path as relative to `parent_working_dir`, canonicalizes the file (which also rejects a missing file), loads it with `files::load_workflow`, and applies callable validation. The child working directory is the canonical workflow file’s parent. Errors include the tool name and path; no directory scanning or agent-selected arbitrary path is allowed—the path comes only from the explicitly connected, authorized definition.
- In `src/store.rs`, add:
  ```rust
  #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
  pub struct WorkflowCallParent {
      pub run_id: RunId,
      pub task_id: Option<TaskId>,
      pub call_id: uuid::Uuid,
  }
  ```
  Add `#[serde(default)] pub parent: Option<WorkflowCallParent>` to `RunRecord`; old records decode with `None`. Keep `Store::create_run`’s public signature and have it share a private insertion helper with this new constructor:
  ```rust
  pub fn create_workflow_run(
      &self,
      parent: WorkflowCallParent,
      source_path: PathBuf,
      working_dir: PathBuf,
      workflow: Workflow,
      runner: Runner,
  ) -> Result<RunRecord, StoreError>;
  ```
  It stores `Some(parent)` and `external_runner: Some(runner)` for every callable child, even if the child has no external agent, so deterministic nodes and human gates survive restart.
- `workflow_tool::execute` performs this exact sequence:
  1. Require `call.tool` to be `AgentTool::Workflow`, resolve it against `parent_run.working_dir`, and extract the already schema-validated string at `arguments["input"]`.
  2. Reject recursion before creating a run if the canonical target path equals any canonical `source_path` in the `parent` ancestry. Track visited `RunId`s while walking ancestry so malformed parent links cannot loop. Reject depth greater than 16 with `"workflow nesting exceeds 16 levels"`.
  3. Build `Runner::new_callable`, then `Store::create_workflow_run` with `WorkflowCallParent { run_id: parent_run.id, task_id: call.task_id, call_id: call.id }`, the resolved source/working paths, and the loaded child workflow/policy.
  4. Record parent audit events `workflow_started` and terminal `workflow_completed`/`workflow_failed`, including tool name and child run ID. The child’s own existing audit continues to record its gates, agents, approvals, and inner calls.
  5. Drive `ExternalRuntime` with `RunServices { run_id: child_id, dispatcher }`: call `recover(child_id)` once, then `pump(child_id)` every 250 ms until terminal. `WaitingForHuman`, `WaitingForAgents`, `WaitingForTasks`, and lease-contended `InProgress` remain pending; they are not tool failures. The existing parent broker heartbeat/approval loop remains active around this future.
  6. On `RunLifecycle::Completed`, load the child runner and return `agent_output()` as successful `CommandResult.content`; missing output is an error. On `Failed`, join failed-node diagnostics with newlines (fallback `"workflow failed"`). On `Cancelled`, return `"workflow cancelled"`. Any returned content longer than 1 MiB is an error rather than an unbounded agent result. Reuse `CommandResult { content, is_error, duration }` for both tool variants.
- In `Broker::execute`, replace the command-only boxed future with a branch: `AgentTool::Command` uses the unchanged `tool::execute_command`; `AgentTool::Workflow` uses `workflow_tool::execute` with `Arc::new(self.clone())` as dispatcher. Reservation, parent-policy evaluation, approval, reauthorization, call heartbeat, status, and audit stay shared. The parent workflow’s policy authorizes the workflow call; the loaded child workflow’s policy authorizes tools inside that child run.
- Add a child-run guard around the active execution future. Dropping the future before a terminal result synchronously cancels the child subtree; normal terminal completion disarms it. Factor the existing `ExternalRuntime::cancel` body into reusable `ExternalRuntime::cancel_tree`, defined inside `impl ExternalRuntime` as `pub(crate) fn cancel_tree(store: &Arc<Store>, run_id: RunId) -> Result<(), ExternalError>`. It cancels descendants referenced by `RunRecord.parent` before applying the existing run/task/group/call/approval cancellation to each run. Keep the public async `cancel` as a wrapper. This prevents an orphaned child when the parent run is cancelled or the broker future is dropped.
- Extend `ExternalRuntime::recover`: when a stale workflow call transitions from `Running` to `Interrupted`, cancel every active child run whose `parent.call_id` matches. Preserve the existing no-replay behavior. Nested external agents continue through their existing per-child `forseti-mcp --run-id <child>` command and task records.

### 5. Expose configuration and nested gates in the native UI

- In `src/app.rs` and `src/ui/inspector.rs`, reuse `ToolField::Name` and `ToolField::Description` for `WorkflowTool` as well as `Tool`, including the existing draft/error behavior for names. Other `ToolField` variants remain command-only. Initialize the name draft for either variant.
- Add `PathField::Workflow` and `BrowseKind::Workflow`. `SetNodePathString`/`BrowseFinished` update `WorkflowToolDefinition.path`; `pick_node_path` uses `.add_filter("Forseti workflow", &["json"]).pick_file()`. The inspector shows Name, Description, Workflow path + Browse, and read-only text `Argument schema: { "input": string }`; it does not show command program, args, timeout, working directory, or editable schema fields. Boundary nodes need only the common title/connections inspector.
- Canvas shape, ports, category colors, library search/categories, duplicate/delete, save-to-library, and serialization then work through the existing `NodeKind` methods without a second rendering path.
- Make durable child runs selectable/attachable by changing Activity/RuntimeTick/RuntimeRefreshed durability checks from `has_external_nodes(&run.workflow)` to `run.external_runner.is_some()` where the decision is “can this run be pumped/attached,” not “does this run contain external agents.” Keep `has_external_nodes` for root-run startup and agent-specific delegation rules. Show `run.workflow.name` beside the existing short run ID/lifecycle in Activity so parent and child calls are distinguishable.
- In `app::pump_runtime` and durable `HumanDecision`, construct `RunServices { run_id: selected_or_child_id, dispatcher: Arc::new(Broker::new(store)) }` for the run being advanced instead of reusing the attached root’s `RunServices`.
- Add `Forseti::visible_pending_human(&self) -> Option<(RunId, PendingHuman)>`: prefer the selected durable run’s pending gate, then find the first pending gate in `runtime_runs`. Use it in `src/ui/input.rs` and `Message::HumanDecision`, while retaining the existing local `app.pending_human` path for nondurable root runs. This surfaces a callable child’s Human Gate without requiring the user to discover and attach the child first; Approve/Reject resolves that child through `ExternalRuntime::resolve_human`, and the waiting workflow-tool future resumes.

### 6. Add behavior-focused coverage alongside each layer

- `src/model.rs`: `agent_boundary_pair_and_ports` verifies exact port directions/types, `(0,0)`/`(1,1)` validity, duplicate/missing-boundary rejection, and WorkflowTool-to-Agent `tools` acceptance.
- `src/files.rs`: add `agent_boundary_round_trip_and_v2_migration`; round-trip all three new variants and verify a literal version-2 workflow loads as version 3 without changing nodes, edges, or policy.
- `src/library.rs`: add `agent_boundary_builtins_and_favorites`; verify the three stable built-in IDs, six fresh defaults with the two boundary favorites, and WorkflowTool name validation.
- `src/store.rs`: add `agent_boundary_tool_persistence`; encode/decode a legacy command `CallRecord` fixture as `AgentTool::Command`, round-trip `AgentTool::Workflow`, and verify old `RunRecord` data with no `parent` decodes as `None`.
- `src/run.rs`: add a callable runner helper mirroring the existing embedded test helper. `callable_workflow_passes_input_through_gate_to_output` constructs `AgentInput -> Conditional Contains("keep") -> HumanGate -> AgentOutput`, connects conditional `True` to the gate and gate `Approved` to output, invokes `new_callable(..., "keep this")`, approves the gate, and asserts `agent_output() == Some("keep this")`. Add a false-branch/missing-output assertion and a direct `Runner::new` boundary rejection.
- New `tests/workflow_tools.rs`: use temp directories, real redb, real `files::save_workflow`, and direct `Broker::dispatch`; no provider or network:
  - An embedded parent Agent with an explicitly connected WorkflowTool and allow policy invokes a saved conditional workflow with `{"input":"keep this"}` and receives exact text `keep this`; assert parent call `Succeeded`, child `Completed`, and parent linkage/call ID.
  - A nested HumanGate blocks the dispatch future; poll stored child state with a 5-second deadline, call `ExternalRuntime::resolve_human(child_id, gate_id, true)`, and assert the same dispatch returns the original input. Use `tokio::time::timeout` around every wait so a regression cannot hang the suite.
  - Default-deny parent policy rejects the workflow before creating a child; missing files, invalid boundary pairs, schema-invalid arguments, and direct/indirect recursive references return `is_error` with the relevant diagnostic and no spawned process/provider.
  - Cancelling the parent while a child waits at a gate cancels the child subtree.
- `tests/recovery.rs`: add `stale_workflow_call_cancels_child`; a stale Running workflow call recovered as `Interrupted` cancels its active child rather than replaying it.
- `tests/mcp_external.rs`: add `workflow_tool_listing_and_call_returns_agent_output` using the existing spawned `forseti-mcp` harness with a connected WorkflowTool and saved callable graph. Assert `list_tools` exposes the configured name/description and fixed required `input` schema; call it through `ForsetiClient::call_tool` with the real `task_id` envelope and assert returned text plus a completed linked child run. Complete the parent task as in the existing test and assert no authorization regression for command tools.
- `src/app.rs`: add `agent_boundary_ui_pending_human_and_workflow_tool`; construct the three node kinds, a WorkflowTool inspector, and a stored child pending gate. Verify `visible_pending_human` selects that child and `ui::view(&app)` constructs without a provider or display interaction.

## Critical files & anchors

- `src/model.rs` — `NodeKind`, port constants, `Workflow::validate`, new `AgentTool`: defines the shared persisted and UI/runtime contract.
- `src/run.rs` — `Runner::{new,new_callable,next_step,agent_output}`, `NodeExecution::execute`: seeds start-block input and captures stop-block output while preserving topological/gate behavior.
- `src/workflow_tool.rs` (new) — `resolve` and `execute`: canonical path safety, recursion/depth rejection, durable child lifecycle, output/error mapping, cancellation guard.
- `src/broker.rs` — `Broker::{authorize,execute,dispatch}`: single policy/approval/audit path for both command and workflow tools.
- `src/store.rs` — `RunRecord.parent`, `CallRecord.tool`, shared run insertion: backward-compatible persistence and parent/child recovery links.

## Verification

Run from `/Users/alytaphoenix/repos/forseti` after the final edit:

```sh
cargo test --lib agent_boundary
cargo test --lib callable_workflow
cargo test --test workflow_tools
cargo test --test mcp_external workflow_tool
cargo test --test recovery workflow
cargo check --all-targets
cargo test
```

Expected observable proof, with no paid/external service:

- The runner test receives exact `keep this` at Out To Agent after the conditional and approved HumanGate; the false branch produces no successful agent output.
- Direct broker tests show `In From Agent("keep this") -> gate/transform -> Out To Agent("keep this")`, a `Succeeded` parent workflow call, and a `Completed` child linked by `parent.call_id`; denial/recursion/missing-file cases return errors without a child executing.
- The nested-gate test remains pending until the real stored child gate is approved, then returns text to the waiting parent call. Cancellation/recovery leaves no active child subtree.
- The spawned MCP test shows the workflow beside existing command tools, accepts only the documented `input` argument, and returns the callable workflow’s text through the real agent tool-call surface.
- `cargo check --all-targets` proves every agent/tool/persistence callsite migrated; no legacy command-tool behavior or encoding is removed. The final unfiltered `cargo test` is mandatory because the shared `AgentTool` change affects existing command, collaboration, MCP, recovery, and UI tests whose names do not match the focused filters; it must run and pass all of them.

For native UI proof, run `cargo run`, choose **New**, and use **Open Library** to add **In From Agent**, **Out To Agent**, and **Workflow Tool**. Confirm fresh libraries show both boundary blocks in Favorites; the start block exposes only a blue `out` port, the stop block only an `in` port, and Workflow Tool exposes only a `tools` port. Select Workflow Tool and configure Name, Description, and a `.forseti.json` path; confirm no command-only fields appear. Build/save a one-input/one-output callable file and verify Out To Agent appears in the Output panel. The automated MCP and nested-gate tests above provide the execution proof; no paid provider is needed for the UI construction check.

## Assumptions & contingencies

- The requested behavior is full agent invocation, not visual-only blocks. Workflow access is explicit per parent graph through a Workflow Tool node; agents cannot enumerate or execute arbitrary files.
- The initial agent boundary is text-only, matching existing external-agent task results and MCP text tool results. Multiple values reaching the sole Out To Agent are joined with newlines in deterministic runner order.
- Parent policy governs permission to invoke the workflow; the explicitly selected child workflow’s own policy governs its internal tools. Each child has its own run/task/group records and call limits, while the parent workflow call consumes one parent call.
- If Serde’s untagged enum does not decode an existing MessagePack command-tool map in the actual store fixture, replace only the derived deserialization with a custom map-based `Deserialize` for `AgentTool` that attempts `CommandTool` first and `WorkflowToolDefinition` second. Preserve `.with_struct_map()` and existing command bytes; do not reset or migrate the database destructively.
