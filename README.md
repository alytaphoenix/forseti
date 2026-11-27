# Forseti

Forseti is a native Rust workflow editor and enforcement runtime for brokered MCP agents. The iced GUI is the workflow designer, task chat console, plan/diff reviewer, approval surface, and audit viewer. External agents connect through a per-run `forseti-mcp` server; every tool call they make is authorized before execution.

Forseti governs tool side effects routed through its broker. It does not contain an unsandboxed agent's built-in shell, filesystem, credentials, or direct network access. Brokered calls run with the executing Forseti process's permissions.

## What it does

- Durable runs in redb with restart recovery and cross-process advancement leases.
- External MCP agents identified by run and agent ID, with per-call task binding.
- Sequential or parallel agent groups, including deferred, manual, and UTC-scheduled starts.
- Nested delegation with task budgets and depth limits.
- Interactive task chat while an agent is active.
- Versioned plan and git-diff review with line/file anchors; feedback returns to the same agent.
- Policy rules with `Allow`, `RequireApproval`, and `Deny`, plus call and task limits.
- Human gates and tool approval consoles with exact arguments and matched rules.
- Durable audit history for chat, review, delegation, approvals, execution, and completion.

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

- `forseti_current_tasks`
- `forseti_complete`
- `forseti_fail`
- `forseti_submit_plan`
- `forseti_submit_diff`
- `forseti_delegate`
- `forseti_start_tasks`
- `forseti_collect_tasks`

Ordinary tool calls use `{ "task_id": "<uuid>", "arguments": { ... } }`. Denied, disconnected, deferred, review-frozen, rejected, interrupted, and unknown calls return MCP tool errors, never fabricated success.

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

- `src/model.rs` — versioned workflow, policy, groups, and review settings
- `src/run.rs` — deterministic graph runner and group waits
- `src/external.rs` — durable external runtime, leases, task/group scheduling
- `src/broker.rs` — the single production policy/approval/process path
- `src/store.rs` — redb records, CAS revisions, audit events
- `src/review.rs` — plan/diff versions, anchors, and git capture
- `src/mcp.rs` — per-agent MCP server
- `src/sdk.rs` — Rust MCP client
- `src/ui/` — workflow, chat, review, policy, and activity surfaces
