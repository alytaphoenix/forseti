# Forseti iced workflow harness

## Context

Build the empty repository into a native Rust desktop harness using iced. Its primary window has a workflow logic-map editor above separate Input and Output sections. Users can build, save, and run typed directed graphs containing chat/image/scope/media inputs, OpenAI-compatible agents, boolean gates, conditionals, human approval gates, and text/code/image/media outputs. The delivered application must execute these graphs, pause for human decisions, and display real results—not only draw nodes.

## Approach

### 1. Establish the iced application and reusable boundaries

- Create a Rust 2024 package named `forseti`, with `src/main.rs` calling `forseti::app::run()` and `src/lib.rs` exposing the application, model, file, agent, and runner modules. The installed Rust 1.97.1 toolchain satisfies iced 0.14's Rust 1.88 minimum.
- Use these direct dependencies; no egui/eframe or node-editor dependency:
  - `iced = { version = "0.14", features = ["canvas", "image", "highlighter", "tokio"] }` for native UI, drawing, image previews, code highlighting, and async tasks.
  - `serde = { version = "1", features = ["derive"] }`, `serde_json = "1"`, and `thiserror = "2"` for versioned persistence and errors.
  - `reqwest = { version = "0.12", default-features = false, features = ["json", "rustls-tls"] }` for HTTP without native TLS.
  - `base64 = "0.22"`, `mime_guess = "2"`, and `image = { version = "0.25", default-features = false, features = ["png", "jpeg", "gif", "webp"] }` for supported image inputs.
  - `regex = "1"` and `ignore = "0.4"` for conditional predicates and repository-aware scope traversal.
  - `rfd = "0.17"` for async native open/save/folder dialogs.
  - Development dependencies: `tokio = { version = "1", features = ["macros", "rt-multi-thread"] }` and `tempfile = "3"`.
- Keep persistent graph data in `src/model.rs`, graph traversal in `src/run.rs`, OpenAI protocol work in `src/agent.rs`, project/scope/media I/O in `src/files.rs`, and all iced state transitions in `src/app.rs`. UI code goes in `src/ui/mod.rs`, `src/ui/canvas.rs`, `src/ui/inspector.rs`, `src/ui/input.rs`, and `src/ui/output.rs`.
- In `src/app.rs`, define `Forseti`, a single `Message` enum, `boot() -> (Forseti, Task<Message>)`, `update(&mut Forseti, Message) -> Task<Message>`, and `view(&Forseti) -> Element<'_, Message>`. Launch through `iced::application(boot, update, view)`; use `Task::perform` for file dialogs, project I/O, and node work so the UI never waits on filesystem or HTTP operations.

### 2. Define the versioned graph and exact node catalog

- In `src/model.rs`, use stable numeric IDs and owned data:
  - `NodeId(pub u64)`, `PortId::{In, Out, True, False, Decision, Approved, Rejected}` serialized as snake_case strings, and `Point { x: f32, y: f32 }`.
  - `Workflow { format_version: u32, name: String, nodes: BTreeMap<NodeId, Node>, edges: Vec<Edge>, next_node_id: u64, viewport: Viewport }`; new files use `format_version: 1`. `Viewport { x: f32, y: f32, zoom: f32 }` defaults to `(0, 0, 1)`.
  - `Node { id: NodeId, title: String, position: Point, kind: NodeKind }`.
  - `Edge { from: NodeId, from_port: PortId, to: NodeId, to_port: PortId }`.
  - `DataType::{Any, Text, Image, File, Boolean}` and `Value::{Text(String), Image(ImageValue), File(BinaryValue), Boolean(bool)}`, where `BinaryValue { path: PathBuf, bytes: Arc<Vec<u8>> }` and `ImageValue { path: PathBuf, bytes: Arc<Vec<u8>>, mime: String }`. Runtime values travel as `Arc<Value>` so fan-out does not copy text or media bytes.
- Define `NodeKind` and its persisted fields exactly:
  - `Chat { text: String }`.
  - `Image { path: PathBuf }`.
  - `Scope { root: PathBuf, max_file_bytes: u64, max_total_bytes: u64 }`; defaults are 262144 and 2097152.
  - `Media { path: PathBuf }`.
  - `Agent { base_url: String, api_key_env: String, model: String, system_prompt: String }`; defaults are `https://api.openai.com/v1`, `OPENAI_API_KEY`, `gpt-4.1-mini`, and an empty prompt. Persist only the environment-variable name, never its value.
  - `Logic { operation: LogicOperation }`, with `LogicOperation::{And, Or, Xor, Not}`.
  - `Conditional { predicate: Predicate }`, with `Predicate::{Contains(String), Equals(String), Matches(String), IsEmpty, IsTrue}`.
  - `HumanGate { instructions: String }`.
  - `TextOutput`, `CodeOutput { language: String }`, `ImageOutput`, and `MediaOutput`.
- Define `PortDef { id: PortId, data_type: DataType, label: &'static str }` and implement `NodeKind::inputs()`/`outputs()` returning `&'static [PortDef]`. Use these exact ports:
  - Every source input: no inputs; output `out`, respectively `Text`, `Image`, `Text`, or `File`.
  - Agent: input `in: Any`; output `out: Text`.
  - Logic: input `in: Boolean`; output `out: Boolean`.
  - Conditional: input `in: Any`; outputs `true: Any`, `false: Any`, `decision: Boolean`.
  - Human gate: input `in: Any`; outputs `approved: Any`, `rejected: Any`, `decision: Boolean`.
  - Text output: input `in: Any`; code output: `in: Text`; image output: `in: Image`; media output: `in: File`. Output nodes have no output ports.
- Centralize editing in `Workflow::{add_node, duplicate_node, remove_node, connect, disconnect}` and `validate()`. `connect` must reject unknown nodes/ports, direction into a source or out of an output, duplicate edges, incompatible types, and cycles. Type compatibility is equal types or either side being `Any`; `Any` mismatches are checked against actual values at execution. Permit fan-out and multiple incoming edges on every input port; `Not` later requires exactly one received boolean. Reject a cycle before mutating the edge list.
- Make `validate()` check format version 1, matching embedded/node-map IDs, `next_node_id` greater than every existing ID, unique edges, valid endpoints/ports/types, and acyclicity. Project-open failures leave the current workflow untouched.

### 3. Build the three-region iced interface and full graph editor

- In `src/ui/mod.rs`, render a toolbar with New, Open, Save, Save As, Run, and Cancel plus workflow name, dirty marker, and run status. Below it use a `FillPortion(3)` workflow region over a `FillPortion(2)` bottom row; bottom Input and Output panels have equal width. Start at 1440×960 with a 1100×720 minimum and a dark iced theme.
- Within the workflow region, place a 180-pixel node palette left, the canvas at fill width, and a 280-pixel inspector right. Palette buttons create every `NodeKind` at the current canvas center with a unique default title. Inspector edits the selected node's title and kind-specific settings, and lists incoming/outgoing connections with removal controls. Input-node controls also appear in the Input panel, operating on the same model fields.
- Implement `src/ui/canvas.rs` as an iced `canvas::Program<Message>` using `canvas::Cache`. Keep transient `CanvasState` for drag mode, pending source port, hover, and last cursor; persistent node positions and viewport offset/zoom live in application state. Draw a grid, cubic Bézier connectors with horizontal tangents, typed/colored circular ports, node titles, selection outlines, and per-node Pending/Running/Waiting/Succeeded/Failed/Skipped status.
- Implement these interactions with hit tests in world coordinates:
  - Click selects a node or edge; dragging a node header moves it; dragging empty space pans.
  - Drag from an output port to an input port calls `Workflow::connect`; show incompatibility/cycle errors without adding an edge. Escape cancels a pending wire.
  - Mouse-wheel zoom is cursor-centered and clamped to 0.25–2.5; provide `+`, `-`, and Fit controls. Fit computes bounds of all nodes and is a no-op for an empty graph.
  - Toolbar/inspector Delete removes the selected node and all incident edges, or the selected edge. Duplicate clones one selected node's configuration at offset `(24, 24)` with a fresh ID and no copied edges. Disable all editing while a run exists.
- In `src/ui/input.rs`, show a tab/card for each Chat/Image/Scope/Media node. Chat uses an editable `text_editor::Content`; file inputs have Browse and path/metadata/preview controls; Scope has file/folder Browse plus both byte limits. During `WaitingForHuman`, put the gate title, instructions, incoming text summaries/image thumbnails/file names, and Approve/Reject buttons first in this panel.
- In `src/ui/output.rs`, show one selectable tab per output node and its latest received values. Text displays strings and lowercase booleans as read-only wrapped text; Code is a read-only monospace `text_editor` using iced's `.highlight(&language, ...)`; Image uses `image::Handle::from_bytes` with aspect-preserving fit; Media shows file name, path, MIME guess, and byte length. Add Copy for text/code and Save for every output kind; Save opens `rfd::AsyncFileDialog::save_file` and writes original bytes or UTF-8 text only after the user chooses a destination.
- Show validation, file, HTTP, predicate, and node errors in the relevant inspector/output/run-status area. Dialog cancellation changes nothing. Never display API-key values or response headers.

### 4. Persist complete workflows safely

- In `src/files.rs`, implement `load_workflow(path) -> Result<Workflow, FileError>` and `save_workflow(path, &Workflow) -> Result<(), FileError>` using `.forseti.json` and human-readable serde JSON. Include node positions, viewport, and every node setting; exclude run results, selections, API secrets, and cached binary values.
- Save through a temporary file in the destination directory, flush it, then rename over the user-selected destination. A failed write reports the error and retains the previous saved path/dirty state. Open parses and fully validates before replacing application state; unsupported versions and malformed edges produce explicit errors.
- Track `current_path` and `dirty` in `Forseti`. Every successful graph/viewport/config edit marks dirty; successful save clears it. New/Open when dirty stores `PendingAction::{New, Open}` and opens an in-app Discard/Save/Cancel confirmation; Discard performs the pending action, Save performs it only after a successful save, and Cancel clears it. Save without a path delegates to Save As.

### 5. Execute deterministic branch-aware graphs

- In `src/run.rs`, keep execution independent of iced. Define `ReceivedValue { value: Arc<Value>, source_title: String }`. `Runner::new(Workflow)` computes a Kahn topological order with `NodeId` tie-breaking. Store `BTreeMap<NodeId, NodeRun>` where `NodeRun` contains status, `Vec<ReceivedValue>` received values, emitted `Arc<Value>` values keyed by `PortId`, and diagnostics.
- Expose this orchestration contract:
  - `Runner::next_step() -> RunStep`, with `RunStep::{Execute(NodeExecution), WaitForHuman(PendingHuman), Finished(RunStatus)}`.
  - `Runner::complete(NodeId, Result<NodeOutput, NodeFailure>)` records async work and allows advancement.
  - `Runner::resolve_human(NodeId, approved: bool)` emits the pending gate's values and allows advancement.
  - `NodeExecution::execute(self) -> Result<NodeOutput, NodeFailure>` performs source loading, agent calls, logic, predicates, and output capture.
- Process nodes sequentially in topological order. Source nodes always execute. For every other node, gather values from all incoming edges in source-topological order, then edge insertion order, attaching the immediate upstream node's title as each `source_title`. If no incoming edge produced a value, mark it `Skipped` and continue. A failed node does not stop independent later branches; final status is `Failed` if any node failed, otherwise `Completed`. Starting a run snapshots the workflow and clears old run results; editing remains locked until completion/cancellation.
- `app.rs` maps `Execute` to one abortable `Task::perform(NodeExecution::execute, ...)`, stores its `task::Handle`, and feeds completion back into `Runner`. On `WaitForHuman`, retain the pending values and start no task. Approve/Reject calls `resolve_human` and schedules the next step. Cancel aborts the current task, retains partial results, marks the run `Cancelled`, and discards the runner. Ignore stale task completions with a monotonically increasing `run_generation: u64`.
- Define node behavior exactly:
  - Chat emits its text; empty/whitespace-only chat is a node error.
  - Image reads the selected file, validates PNG/JPEG/GIF/WebP with `image`, and emits its bytes; agent data URLs use MIME from the detected format, not the filename extension. Missing, unreadable, empty, or unsupported files are node errors.
  - Media reads any selected file without decoding and emits `Value::File`.
  - Scope accepts one file or recursively walks a directory through `ignore::WalkBuilder` with hidden files and standard ignore rules excluded. Sort relative paths lexicographically; include readable UTF-8 files as `\n\n--- path/relative/to/root ---\n<contents>`. Skip binary/non-UTF-8 and over-`max_file_bytes` files with named warnings; fail if total included bytes exceeds `max_total_bytes`, traversal/read errors occur, or no readable UTF-8 files remain. Emit one `Text` value plus warnings.
  - Logic first fails on any received non-Boolean value (possible through an `Any` connection). It computes And/Or/Xor over all received booleans; Xor is true for an odd number of true values. Not requires exactly one. Logic emits one Boolean.
  - Conditional evaluates every received value independently. Contains/Equals/Matches/IsEmpty accept only Text and are case-sensitive; Matches uses `regex::Regex`; IsTrue accepts only Boolean. Route each original value to `true` or `false`, and emit its Boolean result on `decision`. Invalid regex or any wrong value type fails the node with a specific message.
  - Human gate does no work until a user decision. Approve emits all values on `approved` and `true` on `decision`; Reject emits all on `rejected` and `false` on `decision`. Rejection is not itself a run failure.
  - Output nodes validate all values before storing anything: Text Output accepts Text or Boolean; Code Output only Text; Image Output only Image; Media Output only File. Any mismatch fails the whole node. On success they store all received values in `NodeRun.received` and emit nothing; execution performs no automatic file writes.
- Agent input conversion accepts Text, Image, Boolean (`true`/`false` text), and UTF-8 File bytes. Non-UTF-8 File input fails with a message directing that media to Media Output. All other failures preserve completed outputs on other branches.

### 6. Implement the OpenAI-compatible agent boundary

- In `src/agent.rs`, define `AgentRequest` from persisted agent settings plus ordered `Vec<ReceivedValue>` inputs and `async fn execute(AgentRequest) -> Result<String, AgentError>`.
- POST to `<base_url trimmed of trailing />/chat/completions` with JSON `{ "model": model, "messages": [...] }`. Include a system message only for a nonempty system prompt. Use one user message whose `content` is an ordered array of `{ "type": "text", "text": ... }` and `{ "type": "image_url", "image_url": { "url": "data:<mime>;base64,<...>" } }` parts. Prefix each text/file part with its source node title so fan-in remains attributable. Do not strip Markdown fences from the returned text.
- If `api_key_env` is nonempty, read that variable and send `Authorization: Bearer <value>`; a missing/empty variable is a pre-request error. If the setting is empty, send no authorization header for local compatible servers. Require a nonempty base URL/model and at least one converted input part.
- Set a 120-second reqwest timeout. For non-2xx responses include HTTP status and at most the first 4096 bytes of the response body rendered lossily as UTF-8; for success parse `choices[0].message.content` as nonempty text and otherwise return a protocol error. Never retry automatically. Emit the returned string as `Value::Text`.

### 7. Add behavior-focused tests

- In `src/model.rs` tests, cover compatible/incompatible connections, duplicate rejection, cycle rejection without mutation, duplicate fresh IDs, and node deletion removing incident edges.
- In `src/run.rs` tests, construct graphs directly and prove: true/false conditionals activate only their selected data branch; `decision` feeds And/Or/Xor/Not correctly; rejection follows `rejected` without failing the run; skipped branches do not invoke downstream agents; a failed branch does not erase an independent output; deterministic fan-in ordering; scope path labels/warnings/limits; and actual `Any`-to-concrete output mismatch reporting.
- In `tests/agent_api.rs`, run a local `std::net::TcpListener` HTTP server and the real reqwest client. Assert method/path, bearer auth, model, ordered text and data-URL image parts, and returned `choices[0].message.content`; add non-2xx, missing-key, malformed-success, and non-UTF-8-file cases. No paid/external service is needed.
- In `src/files.rs` tests, round-trip every node variant, positions/viewport, and edges; assert API-key environment values are absent from serialized JSON and invalid JSON/versions/cycles return errors. In `src/app.rs` tests, verify failed open does not replace the existing workflow and failed save leaves dirty state set.

## Critical files & anchors

- `src/model.rs` — `NodeKind`, port definitions, `Workflow::connect`, `validate`: single source of truth shared by editor, persistence, and runner.
- `src/run.rs` — `Runner::next_step`, `NodeExecution::execute`: branch pruning, fan-in, failures, and human pause/resume semantics.
- `src/ui/canvas.rs` — `canvas::Program::{draw, update}` and world/screen transforms: all custom graph editing behavior.
- `src/app.rs` — `Message::update` orchestration: iced tasks, abort/generation handling, dialogs, dirty state, and run locking.
- `src/agent.rs` — `AgentRequest::execute`: sole OpenAI-compatible wire-protocol implementation.

## Verification

1. From the repository root, run `cargo test`. All model, runner, persistence, and local-HTTP agent tests above must pass without network access.
2. Run `cargo run`. In the actual window verify the workflow region is above equal-width Input and Output regions, all palette node kinds are present, and the initial window is usable at 1100×720.
3. Without any API server, build `Chat → Conditional(Contains("hello")) → Code Output(language="rust")` on `true`, and a second Text Output on `false`. Enter `hello forseti`; Run must show the text only in Code Output and mark the false branch Skipped. Change input to `goodbye`; only Text Output receives it. Drag nodes, pan/zoom/fit, duplicate one, delete an edge and a node, then Save As and reopen; the saved graph/configuration/positions must return exactly.
4. Build `Chat → Human Gate → Text Output` on `approved`, with a second Text Output on `rejected`. Run and confirm no downstream output before a decision; Approve displays only approved output. Run again and Reject; only rejected output appears and final status is Completed.
5. Build two Chat→Human Gate chains; connect both `decision` outputs to Logic(And), then Logic `out` to Conditional(IsTrue), with separate Text Outputs on `true` and `false`. Approve both gates and verify the true output; rerun and reject one gate to verify the false output. Exercise an attempted cycle and Text→Image Output connection; both are rejected visibly without corrupting the graph.
6. Choose a local PNG for `Image → Image Output`; Run displays the actual image and Save writes byte-identical content. Choose a directory with UTF-8, binary, and oversized files for `Scope → Text Output`; verify sorted path delimiters, warnings, and configured-limit failure. Choose a non-UTF-8 file for `Media → Media Output`; verify path/MIME/size and Save bytes.
7. Start this local server in a separate terminal, then configure `Chat → Agent → Text Output` with base URL `http://127.0.0.1:18080` and blank API-key environment setting:
   ```bash
   python3 - <<'PY'
   import json, time
   from http.server import BaseHTTPRequestHandler, HTTPServer

   class Handler(BaseHTTPRequestHandler):
       def do_POST(self):
           body = self.rfile.read(int(self.headers.get("Content-Length", "0")))
           model = json.loads(body).get("model")
           if model == "slow-test":
               time.sleep(5)
           if model == "error-test":
               self.send_response(500)
               payload = b"local agent failure"
           else:
               self.send_response(200)
               payload = b'{"choices":[{"message":{"content":"agent response"}}]}'
           self.send_header("Content-Type", "application/json")
           self.send_header("Content-Length", str(len(payload)))
           self.end_headers()
           self.wfile.write(payload)

       def log_message(self, *args):
           pass

   HTTPServer(("127.0.0.1", 18080), Handler).serve_forever()
   PY
   ```
   With model `local-test`, Run must display `agent response`. With model `error-test`, Run must show HTTP 500 and `local agent failure` while remaining responsive.
8. Run with model `slow-test` and press Cancel before five seconds elapse; confirm the run becomes Cancelled, no late result appears, editing unlocks, and a subsequent `local-test` run completes. During a waiting human gate, Cancel must also discard the pending decision safely.

## Assumptions & contingencies

- The target is a native iced desktop app, not a browser/WebAssembly app. Workflow occupies the top primary section; Input and Output share the bottom. Full graph editing is included.
- Agents use OpenAI-compatible `chat/completions`; non-image binary media is displayable/savable but is not sent as an invented provider-specific multimodal payload. Agent outputs are text, so image outputs consume image inputs or pass-through image values rather than generated images.
- Workflows are acyclic; conditionals select branches but loops are rejected at connection time. Execution is deterministic and sequential, not parallel.
- Absolute external file paths are persisted in version 1. Missing paths are reported when run; they do not prevent opening/editing the workflow.
- If iced 0.14's platform renderer fails on the target machine, rerun the same application with its documented `tiny-skia` renderer/ICED_BACKEND selection rather than replacing the GUI toolkit; record the exact renderer requirement in the README after reproducing it.
