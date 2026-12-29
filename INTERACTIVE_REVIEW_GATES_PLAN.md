# Interactive review gates: region-scoped agent conversations as a mode

## Context

Forseti already has versioned plan and diff review: agents submit through
`forseti_submit_plan` / `forseti_submit_diff` (`src/mcp.rs`), producing a
`ReviewRecord` (`src/review.rs`) with `ReviewAnchor` regions (`PlanLine`,
`DiffFile`, `DiffLine`), and the human resolves via the review panel
(`src/ui/review.rs`) — click a line to anchor, add a flat comment, Approve or
Request changes. On Request changes, `resolve()` flattens every comment into a
single `MessageAuthor::Reviewer` blob returned to the agent on its next
`forseti_current_tasks` poll.

What this plan adds is the interactive gate: a **review mode** in which each
anchored region carries a **conversation thread** with a connected agent, so
the human can annotate, select a region, and talk with the agent about it —
multistep, across review versions — instead of writing one-shot comments that
only reach the agent when the gate closes. Three settled design decisions:

1. **Per-thread agent, defaulting to the originating agent.** Each thread
   names the agent it conversations with (default `task.agent_id`); the human
   can reassign a thread to another agent connected to the same run, with an
   automatic handoff of anchor context and thread history.
2. **Proposal-only.** Agents never edit a review artifact in place. Plans
   arrive as new versions, diffs as new snapshots; discussion and proposals
   happen inside threads, and only the human resolves the gate. The human
   stays the committer.
3. **Threads live in gate state, not the artifact.** Threads are stored on the
   `ReviewRecord` (which is already durable, versioned, and audited), never
   injected into the plan text or diff; on gate close the audit event stream
   is the archive.

## Approach

### 1. Threads replace flat comments on the review record

- In `src/review.rs`, add:
  ```rust
  #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
  #[serde(rename_all = "snake_case")]
  pub enum ThreadStatus {
      Open,
      Answered,
      Resolved,
      Stale,
  }

  #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
  pub struct ThreadMessage {
      pub author: MessageAuthor, // User | Agent; Reviewer stays gate-level
      pub body: String,
      pub timestamp_ms: u64,
  }

  #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
  pub struct ReviewThread {
      pub id: uuid::Uuid,
      pub anchor: ReviewAnchor,
      /// Anchored line text at creation, used to re-anchor across versions.
      pub anchor_text: String,
      /// Defaults to the task's agent; reassignable per thread.
      pub agent_id: String,
      pub status: ThreadStatus,
      pub messages: Vec<ThreadMessage>,
      pub created_at_ms: u64,
  }
  ```
- Replace `ReviewRecord.comments: Vec<ReviewComment>` with
  `threads: Vec<ReviewThread>` and bump `format_version` to `2`. Migrate
  version 1 non-destructively: each legacy `ReviewComment` becomes a
  single-message `ReviewThread` (author `User`, status `Open` if the review is
  still `Pending`, else `Resolved`). Keep `overall_note` and the
  `ReviewStatus` lifecycle unchanged. Persistence stays MessagePack struct-map
  based; do not reset or migrate the database destructively — old bytes must
  still load (same constraint as the command-tool migration in
  `AGENT_WORKFLOW_BOUNDARIES_PLAN.md`).
- New store operations in `src/review.rs` (replacing `add_comment`, whose call
  sites migrate):
  - `open_thread(store, review_id, anchor, body)` — validates the anchor with
    the existing `validate_anchor`, captures `anchor_text` from the artifact,
    sets `agent_id` to the task's agent, status `Open`.
  - `reply_thread(store, review_id, thread_id, author, body)` — appends a
    `ThreadMessage`; agent replies flip status `Open → Answered`.
  - `resolve_thread(store, review_id, thread_id)` — human marks `Resolved`.
  - `reassign_thread(store, review_id, thread_id, agent_id)` — sets the new
    agent and records a `review_thread_reassigned` event; the handoff itself
    is delivery-side (step 3), not a copied message.
- Every operation keeps the existing `store.record_event` audit pattern
  (`review_comment` gains siblings: `review_thread_opened`, `review_thread_reply`,
  `review_thread_resolved`, `review_thread_reassigned`).

### 2. Multistep: threads carry across versions and block approval

- In `submit_plan` / `submit_diff`, when `supersede()` retires the previous
  Pending version, carry its threads onto the new version: re-anchor each
  thread by matching `anchor_text` against the new artifact (plan: line text;
  diff: path + side + line text). Matched threads keep their status; unmatched
  threads arrive as `Stale` and stay visible until the human re-anchors or
  resolves them. This is what makes the gate multistep — the conversation
  survives the agent's revision instead of resetting with each version.
- In `resolve()`: **Approve is rejected while any thread on the current
  version is `Open` or `Answered`** (unresolved threads block the terminal
  action). `Stale` threads require an explicit human acknowledge (resolve or
  re-anchor) before approval. Request changes keeps its existing
  note-or-comment requirement, but the feedback message is now built from the
  unresolved threads only (anchor + latest message per thread) instead of
  flattening every comment ever written. This is a deliberate behavior change:
  today Approve silently ignores open comments.

### 3. Conversation transport: reuse the task-chat pipe, add a thread reply tool

- Human → agent: `open_thread` / `reply_thread` (author `User`) also push a
  `TaskMessage { author: User, review_id: Some(review_id), .. }` onto the
  task, exactly like `send_user_message` (`src/task.rs`) does today. The agent
  sees it on its existing `forseti_current_tasks` poll — no new delivery
  channel for the default case.
- Agent → human: add one brokered MCP tool in `src/mcp.rs`,
  `forseti_reply_thread { review_id, thread_id, body }`, guarded the same way
  as `owned_task`: the caller's per-run agent identity (`config.agent_id`)
  must equal `thread.agent_id`. Replies land on the thread with author
  `Agent` and surface in the review panel.
- Extend the `forseti_current_tasks` payload (already includes "messages and
  review state for this agent", `src/mcp.rs:446`) so review state includes
  each current review's threads — both threads on the agent's own tasks and
  threads addressed to this agent via reassignment. A reassigned (consulting)
  agent therefore receives the full thread history and anchor context on its
  next poll: that **is** the handoff, automatic on reassignment.
- Proposals stay on the existing tools: `forseti_submit_plan` /
  `forseti_submit_diff` create the new version; per-thread "accept" is the
  human replying in-thread ("fold this into the next version") plus marking
  the thread `Resolved` once the new version arrives and re-anchors.

### 4. Review mode in the GUI

- In `src/app.rs` / `src/ui/review.rs`, promote the review panel to a mode:
  selecting a `Pending` review enters review mode; the only exits are the
  terminal actions (Approve, Request changes) or an explicit defer that leaves
  the review `Pending`. While in mode, the artifact pane is read-only.
- Interaction model, reusing existing messages where possible
  (`SetReviewAnchor`, `ReviewDecision`):
  - Click a plan line / diff file / diff line → opens or focuses the thread at
    that anchor (new `Message::OpenThread`), instead of arming a one-shot
    comment.
  - A thread sidebar lists threads with status chips (`open`, `answered`,
    `resolved`, `stale`); selecting one shows its message history and a
    reply composer (`Message::ReplyThread`).
  - Thread header shows the connected agent and offers reassignment to any
    agent connected to the run (`agent_catalog` / `orchestrator_workers`,
    `src/external.rs`) via `Message::ReassignThread`.
  - The decision bar's Approve button is disabled while unresolved threads
    exist, with a caption counting them; Request changes stays available.
- New `Message` variants: `OpenThread`, `ReplyThread`, `ResolveThread`,
  `ReassignThread`, `ExitReviewMode`. `AddReviewComment` and the flat comments
  list are removed as the UI migrates to threads.
- Scope: this plan covers store + MCP + iced GUI (`src/ui/`). The TUI
  (`src/tui/activity.rs` also renders reviews) gets thread parity as a
  follow-up; see Assumptions.

## Verification

Run from `/Users/alytaphoenix/repos/forseti` after the final edit:

```sh
cargo test --lib review
cargo test --lib thread
cargo test --test mcp_external review_thread
cargo test --test recovery review
cargo check --all-targets
cargo test
```

Expected observable proof, with no paid/external service:

- Store tests: a v1 record with legacy comments loads and migrates to
  single-message threads without touching other records; old MessagePack bytes
  still deserialize.
- Version carry-over: agent submits plan v1, human opens a thread on line 12,
  agent submits v2 with line 12 shifted to line 15 — the thread re-anchors by
  text match; a thread whose text disappeared arrives `Stale`.
- Blocking: `resolve(approved = true)` fails while a thread is `Open` or
  `Answered`, succeeds once all are `Resolved`; Request changes feedback
  contains only unresolved threads.
- MCP test with a spawned test agent: human opens a thread, agent sees it via
  `forseti_current_tasks`, replies via `forseti_reply_thread`; a second
  connected agent cannot reply on a thread addressed to the first
  (`owned_thread` guard), but can after `reassign_thread`, and then sees the
  full history on its next poll (handoff).
- The final unfiltered `cargo test` is mandatory: `ReviewRecord` and
  `TaskMessage` are shared types affecting store, recovery, MCP, and UI tests
  whose names do not match the focused filters.

For native UI proof, run `cargo run`, configure an agent node with plan review
required, and drive a test agent that submits a plan. Confirm: selecting the
pending review enters review mode; clicking a line opens a thread; the agent's
reply arrives without leaving the mode; Approve is disabled with a visible
unresolved-thread count until each thread is resolved; Request changes returns
feedback to the agent, who submits v2, and the thread re-anchors in place.

## Assumptions & contingencies

- Proposal-only is preserved end to end: agents never mutate a review artifact
  in place; the human is the only party that resolves a gate. Diff "proposals"
  are snapshots of the agent's worktree, gated by version approval exactly as
  today.
- Re-anchoring is best-effort text matching, not a diff algorithm. If it
  proves noisy in practice, the fallback is to restrict threads to a single
  version and require the human to re-open them on the new version — the
  `Stale` status already represents this state.
- Consulting agents must be connected to the same run; the per-run MCP
  identity (run + agent ID) remains the only auth boundary, mirroring
  `owned_task`. No cross-run thread routing in this plan.
- Approve-blocked-by-open-threads is a behavior change from today (comments
  were ignored on approve). It is the point of the gate, but it is called out
  here so it is a deliberate choice, not a side effect.
- TUI parity (`src/tui/`) is explicitly out of scope for this plan; if the TUI
  must not regress, thread rendering there is the first follow-up.
