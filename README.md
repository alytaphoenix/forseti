# Forseti

[![License: MIT](https://img.shields.io/badge/license-MIT-green)](https://github.com/alytaphoenix/forseti/blob/main/LICENSE)

![forseti header](.github/header.gif)

Forseti is a native Rust workflow editor and enforcement runtime for brokered MCP agents. The iced GUI is the workflow designer, task chat console, plan/diff reviewer, approval surface, and audit viewer. External agents connect through a per-run `forseti-mcp` server; every tool call they make is authorized before execution.

Forseti governs tool side effects routed through its broker. It does not contain an unsandboxed agent's built-in shell, filesystem, credentials, or direct network access. Brokered calls run with the executing Forseti process's permissions.

## What it does

- Durable runs in redb with restart recovery and cross-process advancement leases.
- External MCP agents identified by run and agent ID, with per-call task binding.
- Sequential or parallel agent groups, including deferred, manual, and UTC-scheduled starts.
- Nested delegation with task budgets and depth limits.
- Interactive task chat while an agent is active.
- Versioned plan and git-diff review with line/file anchors; feedback returns to the same agent.
- Contract blocks combining ordered static text, skill files, and dynamic input into agent instructions.
- Human, agent, and agent → human review chains with durable verdicts.
- Explicit Git Commit, Git Push, and GitHub PR stages with approved-diff binding and recovery.
- Policy rules with `Allow`, `RequireApproval`, and `Deny`, plus call and task limits.
- Human gates and tool approval consoles with exact arguments and matched rules.
- Durable audit history for chat, review, delegation, approvals, execution, and completion.

## Workflow boundaries and sections

 Every workflow has exactly one **Start** and one **End** — or neither, for graphs
 that are only ever run by hand. A **Webhook Trigger** is a separate source boundary:
 one trigger, no Start, and at most one End. An authenticated localhost POST starts a
 durable run with the request body as text.
 
 - **Start** is addressed either to an external agent or to chat, and declares up to
  four typed inputs — Text, File, Image, JSON. Each declared input is an output port
  on the block, so only the values a workflow actually declares reach its blocks.
- **End** uses the same channel as its Start and carries one text input: that is what
  leaves the workflow.
- An agent invokes a callable workflow through a `Workflow Tool` with `input` (text),
  `file` / `image` (absolute paths, read into text up to 16 MiB) or `data` (a JSON
  object), matching the Start's declared inputs.
- A workflow addressed to chat gets a conversation in the Input panel: one message is
  one new run, attachments fill the Start's file/image/JSON inputs, and the chat `End`
  posts its text back as the answer. There is no message queue — send the next turn
  when the run finishes.
- **Sections** are named frames on the canvas (drag an empty canvas to draw one, or use
  **Section** in the canvas header). Membership is geometric: a block belongs to the
  section whose frame holds its centre, and a block inside two frames is a validation
  error. A section is an execution unit — it starts only once every section that feeds
  it is finished, and a skipped section releases the blocks that waited on it. The
  sidebar outline, the Output tabs and the run order all follow the sections. Deleting a
  frame keeps its blocks.

Workflow files are version 5. Versions 1–4 open; version 4 is migrated to version 5 on
load, and a legacy `In From Agent` or `Out to Agent` block becomes a `Start` or `End`
and is written back in v5 on save.

## Contract pipelines and reviewed delivery

A **Contract** combines ordered **Static**, **Skill**, and **Input** sections into the
target agent's system instructions. Skill paths are resolved when the run is built;
saved workflows retain their paths. A Contract connects to one Agent or Agent Group and
can require **Plan before work**, **Review before push**, or both. Reviews can be assigned
to **Human**, **Agent**, or **Agent → Human**; agent verdicts and human approval are
durable across run restarts.

Delivery is explicit: **Agent/Group → Git Commit → Git Push → GitHub PR**. Commit binds
the current raw diff to every required approved review. Push requires the completed commit
for the same HEAD and review set; PR Create requires the completed push for the same HEAD,
branch, and review set. Started delivery operations are persisted so recovery can reconcile
an existing commit, push, or PR without blindly repeating a side effect.

## Screenshots

Workflow editor with a Chat → External MCP Agent → Text Output graph and an attached echo tool:

![Forseti workflow editor](docs/screenshots/workflow-editor.png)

Activity after a real external MCP agent completed a UI-created run:

![Completed external run in Activity](docs/screenshots/activity-completed.png)

Policy editor:

![Forseti policy editor](docs/screenshots/policy-editor.png)

Pending tool approval with exact arguments and the matched rule:

![Pending tool approval](docs/screenshots/approval-console.png)

## Quick start

Requires Rust 1.96.1 or newer and `git` on `PATH`.

```sh
cargo run
```

The runtime database defaults to the platform data directory, for example on macOS:

```text
~/Library/Application Support/Forseti/forseti.redb
```

### First external workflow

1. Add **Chat**, **External MCP Agent**, **Command Tool**, and **Text Output** from the library.
2. Connect Chat → Agent, Agent → Text Output, and Command Tool → the Agent’s tools port.
3. Configure the agent with an ID such as `researcher`, and the tool with `echo`, program `/bin/cat`, and a schema accepting a `value` string.
4. Fresh workflows default to **deny**. Open **Policy** and either allow the tool or add a `RequireApproval` rule before running.
5. Click **Run**. Activity opens and shows the exact command for each agent:

```sh
forseti-mcp --database <PATH> --run-id <UUID> --agent-id <ID>
```

The SDK examples spawn `target/debug/forseti-mcp` by default. Build it first, or set `FORSETI_MCP` to another binary path:

```sh
cargo build --bin forseti-mcp
cargo run --example external_agent -- \
  --database "$HOME/Library/Application Support/Forseti/forseti.redb" \
  --run-id <UUID> --agent-id researcher --tool echo
```

The example agent reads its current task, calls the brokered `echo` tool once, and completes the task. `review_agent` exercises plan and diff review rounds:

```sh
cargo run --example review_agent -- \
  --database "$HOME/Library/Application Support/Forseti/forseti.redb" \
  --run-id <UUID> --agent-id researcher
```

## MCP surface

The broker exposes the agent's snapshotted tools plus:

- `forseti_orchestrator_workers` (advertised to the orchestrator)
- `forseti_current_tasks`
- `forseti_complete`
- `forseti_fail`
- `forseti_submit_plan`
- `forseti_submit_diff`
- `forseti_resolve_review`
- `forseti_delegate`
- `forseti_start_tasks`
- `forseti_collect_tasks`

Ordinary tool calls use `{ "task_id": "<uuid>", "arguments": { ... } }`. Denied, disconnected, deferred, review-frozen, rejected, interrupted, and unknown calls return MCP tool errors, never fabricated success.

Assigned agent reviewers discover pending requests through `forseti_current_tasks` and
resolve them with `forseti_resolve_review`; human approval controls are exposed only when
a review is waiting for a human.

In orchestrator workflows, `forseti_orchestrator_workers`, `forseti_delegate`, `forseti_start_tasks`, and `forseti_collect_tasks` are coordinator-only. Non-coordinators receive `only the orchestrator may control delegation`; workers retain `forseti_current_tasks`, completion/failure, review, and ordinary brokered tool access.

## Orchestrator mode and host integrations

An **Orchestrator** workflow has one coordinator on the active data path (`Chat` or `Start` → Orchestrator → Text Output/End) and one or more disconnected **External MCP Agent** or **AgentGroup** declarations that form its worker catalog. The coordinator discovers those workers with `forseti_orchestrator_workers`, creates durable child groups through the existing delegation runtime, collects their results, and completes the graph. Worker declarations do not schedule graph runs themselves. Orchestrator workflows require exactly one coordinator, no embedded agents, at least one external worker, unique worker IDs that differ from the coordinator ID, data input and output edges on the coordinator, and no data edges on worker declarations (tool edges are allowed).

All five host packages use the existing `forseti-mcp` stdio server and the three explicit values copied from Forseti **Activity**: `FORSETI_DATABASE`, `FORSETI_RUN_ID`, and `FORSETI_AGENT_ID`.

- [T3 Code](plugins/t3code/README.md) — MCP settings imported through Settings → Tools.
- [Orca](plugins/orca/README.md) — declarative manifest v2 `contributes.mcpServers`.
- [Herdr](plugins/herdr/README.md) — executable action that writes workspace-local `.mcp.json`.
- [OpenCode](plugins/opencode/README.md) — native server plugin using `ctx.mcp.transform`.
- [pi](plugins/pi/README.md) — native extension using `pi.registerMcpServer`.

After changing run or agent values, refresh the host session: start a new T3 Code or Orca session, restart the Herdr agent, run `opencode service restart` (or launch with `opencode --standalone`), and quit/relaunch pi.

Forseti governs brokered calls routed through its broker. It does not govern or sandbox an unsandboxed host agent's built-in shell, filesystem, credentials, or direct network access; those tools run with the host agent's own permissions.

## Persistence and recovery

Runs, tasks, groups, calls, approvals, reviews, and audit events are stored in redb. A run lease prevents the GUI and multiple MCP processes from advancing the same graph simultaneously. Stale deterministic nodes are reset after 30 seconds; stale running calls become `Interrupted` after a heartbeat gap and are never replayed automatically.

## Development

```sh
cargo fmt -- --check
cargo test
cargo check --all-targets
```

The test suite covers workflow migration, policy precedence, broker denial without spawn, approvals, plans and diff anchors, sequential/parallel groups, delegation limits, MCP error semantics, concurrent pump exclusion, restart recovery, and iced view construction.

Key modules:

- `src/model.rs` — versioned workflow, sections, policy, groups, and review settings
- `src/contract.rs` — deterministic Contract rendering and skill resolution
- `src/git.rs` — reviewed Git delivery and durable operation recovery
- `src/run.rs` — deterministic graph runner and group waits
- `src/external.rs` — durable external runtime, leases, task/group scheduling
- `src/broker.rs` — the single production policy/approval/process path
- `src/store.rs` — redb records, CAS revisions, audit events
- `src/conversation.rs` — human conversation records: one message per run
- `src/review.rs` — plan/diff versions, anchors, and git capture
- `src/mcp.rs` — per-agent MCP server
- `src/sdk.rs` — Rust MCP client
- `src/ui/` — canvas (sections, edges, blocks), workflow, chat, review, policy, and activity surfaces

## License

MIT © 2026 Alyta Phoenix — see [LICENSE](LICENSE).
