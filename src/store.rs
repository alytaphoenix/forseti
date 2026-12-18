use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::Arc,
};

use redb::{Database, ReadableDatabase, ReadableTable, TableDefinition};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::{
    conversation::{
        CONVERSATION_FORMAT_VERSION, ConversationId, ConversationMessage, ConversationRecord,
    },
    model::{AgentTool, GroupId, NodeId, RunId, TaskId, Workflow},
    run::Runner,
    task::{GroupRecord, MessageAuthor, TaskRecord},
    tool::CommandResult,
};

const RUNS: TableDefinition<&str, &[u8]> = TableDefinition::new("runs");
const TASKS: TableDefinition<&str, &[u8]> = TableDefinition::new("tasks");
const GROUPS: TableDefinition<&str, &[u8]> = TableDefinition::new("groups");
const CALLS: TableDefinition<&str, &[u8]> = TableDefinition::new("calls");
const APPROVALS: TableDefinition<&str, &[u8]> = TableDefinition::new("approvals");
const REVIEWS: TableDefinition<&str, &[u8]> = TableDefinition::new("reviews");
const AUDIT: TableDefinition<&str, &[u8]> = TableDefinition::new("audit_events");
const CONVERSATIONS: TableDefinition<&str, &[u8]> = TableDefinition::new("conversations");
const CONVERSATION_SEQ: TableDefinition<&str, u64> = TableDefinition::new("conversation_sequence");
const CONVERSATION_SEQ_KEY: &str = "next";
const FORMAT_VERSION: u32 = 1;

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("{0}")]
    Database(String),
    #[error("record not found")]
    NotFound,
    #[error("revision conflict")]
    Conflict,
    #[error("{0}")]
    Invalid(String),
    #[error("serialization error: {0}")]
    Codec(String),
    #[error("unsupported record format version {0}")]
    Format(u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunLifecycle {
    Active,
    Cancelled,
    Completed,
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunRecord {
    pub format_version: u32,
    pub id: RunId,
    pub revision: u64,
    pub source_path: Option<PathBuf>,
    pub working_dir: PathBuf,
    pub workflow: Workflow,
    pub external_runner: Option<Runner>,
    pub lifecycle: RunLifecycle,
    pub reserved_calls: u64,
    pub next_event_sequence: u64,
    #[serde(default)]
    pub lease_owner: Option<uuid::Uuid>,
    #[serde(default)]
    pub lease_until_ms: u64,
    #[serde(default)]
    pub parent: Option<WorkflowCallParent>,
    /// The conversation this run answers, when a human message started it.
    #[serde(default)]
    pub conversation: Option<ConversationId>,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowCallParent {
    pub run_id: RunId,
    pub task_id: Option<TaskId>,
    pub call_id: uuid::Uuid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallStatus {
    PendingApproval,
    Approved,
    Running,
    Succeeded,
    Failed,
    Denied,
    Cancelled,
    Interrupted,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CallRecord {
    pub format_version: u32,
    pub id: uuid::Uuid,
    pub run_id: RunId,
    pub task_id: Option<TaskId>,
    pub node_id: Option<NodeId>,
    pub agent_id: String,
    pub tool: AgentTool,
    pub arguments: serde_json::Value,
    pub matched_rule_ids: Vec<String>,
    pub status: CallStatus,
    pub owner_id: Option<uuid::Uuid>,
    pub heartbeat_at_ms: Option<u64>,
    pub result: Option<CommandResult>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalStatus {
    Pending,
    Approved,
    Rejected,
    Cancelled,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApprovalRecord {
    pub format_version: u32,
    pub revision: u64,
    pub id: uuid::Uuid,
    pub run_id: RunId,
    pub call_id: uuid::Uuid,
    pub status: ApprovalStatus,
    pub created_at_ms: u64,
    pub resolved_at_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditEvent {
    pub run_id: RunId,
    pub sequence: u64,
    pub timestamp_ms: u64,
    pub task_id: Option<TaskId>,
    pub agent_id: Option<String>,
    pub call_id: Option<uuid::Uuid>,
    pub kind: String,
    pub message: String,
}

pub trait RecordVersion {
    fn revision(&self) -> u64;
    fn bump_revision(&mut self) -> Result<(), StoreError>;
}

impl RecordVersion for TaskRecord {
    fn revision(&self) -> u64 {
        self.revision
    }
    fn bump_revision(&mut self) -> Result<(), StoreError> {
        self.revision = self
            .revision
            .checked_add(1)
            .ok_or_else(|| StoreError::Invalid("task revision exhausted".into()))?;
        Ok(())
    }
}

impl RecordVersion for GroupRecord {
    fn revision(&self) -> u64 {
        self.revision
    }
    fn bump_revision(&mut self) -> Result<(), StoreError> {
        self.revision = self
            .revision
            .checked_add(1)
            .ok_or_else(|| StoreError::Invalid("group revision exhausted".into()))?;
        Ok(())
    }
}

impl RecordVersion for crate::review::ReviewRecord {
    fn revision(&self) -> u64 {
        self.revision
    }
    fn bump_revision(&mut self) -> Result<(), StoreError> {
        self.revision = self
            .revision
            .checked_add(1)
            .ok_or_else(|| StoreError::Invalid("review revision exhausted".into()))?;
        Ok(())
    }
}

impl RecordVersion for ConversationRecord {
    fn revision(&self) -> u64 {
        self.revision
    }
    fn bump_revision(&mut self) -> Result<(), StoreError> {
        self.revision = self
            .revision
            .checked_add(1)
            .ok_or_else(|| StoreError::Invalid("conversation revision exhausted".into()))?;
        Ok(())
    }
}

impl RecordVersion for ApprovalRecord {
    fn revision(&self) -> u64 {
        self.revision
    }
    fn bump_revision(&mut self) -> Result<(), StoreError> {
        self.revision = self
            .revision
            .checked_add(1)
            .ok_or_else(|| StoreError::Invalid("approval revision exhausted".into()))?;
        Ok(())
    }
}

#[derive(Debug)]
pub struct Store {
    db: Database,
    path: PathBuf,
}

impl Store {
    pub fn open(path: impl AsRef<Path>) -> Result<Arc<Self>, StoreError> {
        let path = path.as_ref().to_path_buf();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| StoreError::Database(error.to_string()))?;
        }
        let db = Database::builder()
            .set_concurrency_mode(redb::ConcurrencyMode::MultiWriter)
            .create(&path)
            .map_err(|error| StoreError::Database(error.to_string()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        }
        let store = Arc::new(Self { db, path });
        store.ensure_tables()?;
        Ok(store)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn ensure_tables(&self) -> Result<(), StoreError> {
        let txn = self
            .db
            .begin_write()
            .map_err(|error| StoreError::Database(error.to_string()))?;
        {
            txn.open_table(RUNS).map_err(db_error)?;
            txn.open_table(CONVERSATIONS).map_err(db_error)?;
            txn.open_table(CONVERSATION_SEQ).map_err(db_error)?;
            txn.open_table(TASKS).map_err(db_error)?;
            txn.open_table(GROUPS).map_err(db_error)?;
            txn.open_table(CALLS).map_err(db_error)?;
            txn.open_table(APPROVALS).map_err(db_error)?;
            txn.open_table(REVIEWS).map_err(db_error)?;
            txn.open_table(AUDIT).map_err(db_error)?;
        }
        txn.commit()
            .map_err(|error| StoreError::Database(error.to_string()))
    }

    pub fn create_run(
        &self,
        source_path: Option<PathBuf>,
        working_dir: PathBuf,
        workflow: Workflow,
        external_runner: Option<Runner>,
    ) -> Result<RunRecord, StoreError> {
        self.insert_run(
            source_path,
            working_dir,
            workflow,
            external_runner,
            None,
            None,
        )
    }

    /// A run started by a message in `conversation`, so its chat End can answer the
    /// conversation it came from.
    pub fn create_run_in_conversation(
        &self,
        conversation: ConversationId,
        source_path: Option<PathBuf>,
        working_dir: PathBuf,
        workflow: Workflow,
        external_runner: Option<Runner>,
    ) -> Result<RunRecord, StoreError> {
        self.insert_run(
            source_path,
            working_dir,
            workflow,
            external_runner,
            None,
            Some(conversation),
        )
    }

    pub fn create_workflow_run(
        &self,
        parent: WorkflowCallParent,
        source_path: PathBuf,
        working_dir: PathBuf,
        workflow: Workflow,
        runner: Runner,
    ) -> Result<RunRecord, StoreError> {
        self.insert_run(
            Some(source_path),
            working_dir,
            workflow,
            Some(runner),
            Some(parent),
            None,
        )
    }

    fn insert_run(
        &self,
        source_path: Option<PathBuf>,
        working_dir: PathBuf,
        workflow: Workflow,
        external_runner: Option<Runner>,
        parent: Option<WorkflowCallParent>,
        conversation: Option<ConversationId>,
    ) -> Result<RunRecord, StoreError> {
        let now = crate::task::now_ms();
        let record = RunRecord {
            format_version: FORMAT_VERSION,
            id: RunId(uuid::Uuid::new_v4()),
            revision: 1,
            source_path,
            working_dir,
            workflow,
            external_runner,
            lifecycle: RunLifecycle::Active,
            reserved_calls: 0,
            next_event_sequence: 1,
            lease_owner: None,
            lease_until_ms: 0,
            parent,
            conversation,
            created_at_ms: now,
            updated_at_ms: now,
        };
        let bytes = encode(&record)?;
        let txn = self
            .db
            .begin_write()
            .map_err(|error| StoreError::Database(error.to_string()))?;
        {
            let mut table = txn.open_table(RUNS).map_err(db_error)?;
            let key = record.id.0.to_string();
            if table.get(key.as_str()).map_err(db_error)?.is_some() {
                return Err(StoreError::Conflict);
            }
            table
                .insert(key.as_str(), bytes.as_slice())
                .map_err(db_error)?;
        }
        txn.commit().map_err(db_error)?;
        Ok(record)
    }

    pub fn load_run(&self, id: RunId) -> Result<RunRecord, StoreError> {
        let txn = self
            .db
            .begin_read()
            .map_err(|error| StoreError::Database(error.to_string()))?;
        let table = txn.open_table(RUNS).map_err(db_error)?;
        let key = id.0.to_string();
        let bytes = table
            .get(key.as_str())
            .map_err(db_error)?
            .ok_or(StoreError::NotFound)?;
        decode(bytes.value())
    }

    pub fn list_runs(&self) -> Result<Vec<RunRecord>, StoreError> {
        let txn = self
            .db
            .begin_read()
            .map_err(|error| StoreError::Database(error.to_string()))?;
        let table = txn.open_table(RUNS).map_err(db_error)?;
        let mut records: Vec<RunRecord> = Vec::new();
        for entry in table.iter().map_err(db_error)? {
            let (_, value) = entry.map_err(db_error)?;
            records.push(decode(value.value())?);
        }
        records.sort_by_key(|record| std::cmp::Reverse(record.created_at_ms));
        Ok(records)
    }

    pub fn update_run(
        &self,
        id: RunId,
        expected_revision: u64,
        update: impl FnOnce(&mut RunRecord) -> Result<(), StoreError>,
    ) -> Result<RunRecord, StoreError> {
        let txn = self
            .db
            .begin_write()
            .map_err(|error| StoreError::Database(error.to_string()))?;
        let mut record = {
            let table = txn.open_table(RUNS).map_err(db_error)?;
            let key = id.0.to_string();
            let bytes = table
                .get(key.as_str())
                .map_err(db_error)?
                .ok_or(StoreError::NotFound)?;
            decode::<RunRecord>(bytes.value())?
        };
        if record.revision != expected_revision {
            return Err(StoreError::Conflict);
        }
        update(&mut record)?;
        record.revision = record
            .revision
            .checked_add(1)
            .ok_or_else(|| StoreError::Invalid("run revision exhausted".into()))?;
        record.updated_at_ms = crate::task::now_ms();
        let bytes = encode(&record)?;
        {
            let mut table = txn.open_table(RUNS).map_err(db_error)?;
            table
                .insert(record.id.0.to_string().as_str(), bytes.as_slice())
                .map_err(db_error)?;
        }
        txn.commit().map_err(db_error)?;
        Ok(record)
    }

    pub fn create_conversation(
        &self,
        workflow_path: Option<PathBuf>,
        title: &str,
    ) -> Result<ConversationRecord, StoreError> {
        let txn = self
            .db
            .begin_write()
            .map_err(|error| StoreError::Database(error.to_string()))?;
        let record = {
            let mut sequence = txn.open_table(CONVERSATION_SEQ).map_err(db_error)?;
            let next = sequence
                .get(CONVERSATION_SEQ_KEY)
                .map_err(db_error)?
                .map(|current| current.value() + 1)
                .unwrap_or(1);
            sequence
                .insert(CONVERSATION_SEQ_KEY, next)
                .map_err(db_error)?;
            drop(sequence);
            let now = crate::task::now_ms();
            let record = ConversationRecord {
                format_version: CONVERSATION_FORMAT_VERSION,
                id: ConversationId(next),
                workflow_path,
                title: title.to_owned(),
                created_at_ms: now,
                revision: 1,
                messages: Vec::new(),
            };
            let bytes = encode(&record)?;
            let mut table = txn.open_table(CONVERSATIONS).map_err(db_error)?;
            table
                .insert(record.id.0.to_string().as_str(), bytes.as_slice())
                .map_err(db_error)?;
            record
        };
        txn.commit().map_err(db_error)?;
        Ok(record)
    }

    pub fn load_conversation(&self, id: ConversationId) -> Result<ConversationRecord, StoreError> {
        self.get(CONVERSATIONS, &id.0.to_string())
    }

    /// Conversations newest first; `None` lists every workflow's conversations. A
    /// tie on the creation millisecond resolves to the newer conversation first.
    pub fn list_conversations(
        &self,
        workflow_path: Option<&Path>,
    ) -> Result<Vec<ConversationRecord>, StoreError> {
        let mut records = self.list_records::<ConversationRecord>(CONVERSATIONS)?;
        if let Some(path) = workflow_path {
            records.retain(|record| record.workflow_path.as_deref() == Some(path));
        }
        records.sort_by(|left, right| {
            right
                .created_at_ms
                .cmp(&left.created_at_ms)
                .then(right.id.0.cmp(&left.id.0))
        });
        Ok(records)
    }

    /// Append one message, guarded by the caller's revision, exactly like
    /// [`Store::update_task`]: a stale revision is refused with
    /// [`StoreError::Conflict`] and leaves the stored conversation untouched.
    pub fn append_message(
        &self,
        id: ConversationId,
        revision: u64,
        message: ConversationMessage,
    ) -> Result<ConversationRecord, StoreError> {
        self.update_record(
            CONVERSATIONS,
            &id.0.to_string(),
            revision,
            |record: &mut ConversationRecord| {
                record.messages.push(message);
                Ok(())
            },
        )
    }

    /// Post each chat End's text of `runner` into the conversation its run belongs
    /// to, and report how many messages were actually posted. A run without a
    /// conversation posts nothing, and an answer already present for a
    /// `(run_id, node_id)` pair is never posted twice, so repeated pumps (and a pump
    /// after a restart) cannot answer the human again.
    pub fn post_run_replies(&self, run_id: RunId, runner: &Runner) -> Result<usize, StoreError> {
        let Some(conversation_id) = self.load_run(run_id)?.conversation else {
            return Ok(0);
        };
        let replies = runner.chat_replies();
        if replies.is_empty() {
            return Ok(0);
        }
        for _ in 0..16 {
            let conversation = self.load_conversation(conversation_id)?;
            let answered = conversation
                .messages
                .iter()
                .filter(|message| message.run_id == run_id)
                .filter_map(|message| message.node_id)
                .collect::<BTreeSet<NodeId>>();
            let fresh = replies
                .iter()
                .filter(|(node_id, _)| !answered.contains(node_id))
                .cloned()
                .collect::<Vec<_>>();
            if fresh.is_empty() {
                return Ok(0);
            }
            let now = crate::task::now_ms();
            let result = self.update_record(
                CONVERSATIONS,
                &conversation_id.0.to_string(),
                conversation.revision,
                |record: &mut ConversationRecord| {
                    for (node_id, text) in &fresh {
                        record.messages.push(ConversationMessage {
                            author: MessageAuthor::Agent,
                            body: text.clone(),
                            timestamp_ms: now,
                            run_id,
                            node_id: Some(*node_id),
                            attachments: Vec::new(),
                        });
                    }
                    Ok(())
                },
            );
            match result {
                Ok(_) => return Ok(fresh.len()),
                Err(StoreError::Conflict) => continue,
                Err(error) => return Err(error),
            }
        }
        Err(StoreError::Conflict)
    }

    pub fn insert_task(&self, task: &TaskRecord) -> Result<(), StoreError> {
        self.insert(TASKS, &task.id.0.to_string(), task)
    }

    pub fn load_task(&self, id: TaskId) -> Result<TaskRecord, StoreError> {
        self.get(TASKS, &id.0.to_string())
    }

    pub fn update_task(
        &self,
        id: TaskId,
        expected_revision: u64,
        update: impl FnOnce(&mut TaskRecord) -> Result<(), StoreError>,
    ) -> Result<TaskRecord, StoreError> {
        self.update_record(TASKS, &id.0.to_string(), expected_revision, update)
    }

    pub fn list_tasks(&self, run_id: RunId) -> Result<Vec<TaskRecord>, StoreError> {
        self.list_records::<TaskRecord>(TASKS)?
            .into_iter()
            .filter(|task| task.run_id == run_id)
            .collect::<Vec<_>>()
            .into_iter()
            .map(Ok)
            .collect()
    }

    pub fn insert_group(&self, group: &GroupRecord) -> Result<(), StoreError> {
        self.insert(GROUPS, &group.id.0.to_string(), group)
    }

    pub fn load_group(&self, id: GroupId) -> Result<GroupRecord, StoreError> {
        self.get(GROUPS, &id.0.to_string())
    }

    pub fn update_group(
        &self,
        id: GroupId,
        expected_revision: u64,
        update: impl FnOnce(&mut GroupRecord) -> Result<(), StoreError>,
    ) -> Result<GroupRecord, StoreError> {
        self.update_record(GROUPS, &id.0.to_string(), expected_revision, update)
    }

    pub fn list_groups(&self, run_id: RunId) -> Result<Vec<GroupRecord>, StoreError> {
        Ok(self
            .list_records::<GroupRecord>(GROUPS)?
            .into_iter()
            .filter(|group| group.run_id == run_id)
            .collect())
    }

    pub fn insert_review(&self, review: &crate::review::ReviewRecord) -> Result<(), StoreError> {
        self.insert(REVIEWS, &review.id.0.to_string(), review)
    }

    pub fn load_review(
        &self,
        id: crate::review::ReviewId,
    ) -> Result<crate::review::ReviewRecord, StoreError> {
        self.get(REVIEWS, &id.0.to_string())
    }

    pub fn update_review(
        &self,
        id: crate::review::ReviewId,
        expected_revision: u64,
        update: impl FnOnce(&mut crate::review::ReviewRecord) -> Result<(), StoreError>,
    ) -> Result<crate::review::ReviewRecord, StoreError> {
        self.update_record(REVIEWS, &id.0.to_string(), expected_revision, update)
    }

    pub fn list_reviews(
        &self,
        task_id: TaskId,
    ) -> Result<Vec<crate::review::ReviewRecord>, StoreError> {
        Ok(self
            .list_records::<crate::review::ReviewRecord>(REVIEWS)?
            .into_iter()
            .filter(|review| review.task_id == task_id)
            .collect())
    }

    pub fn insert_call(&self, call: &CallRecord) -> Result<(), StoreError> {
        self.insert(CALLS, &call.id.to_string(), call)
    }

    pub fn load_call(&self, id: uuid::Uuid) -> Result<CallRecord, StoreError> {
        self.get(CALLS, &id.to_string())
    }

    pub fn update_call(
        &self,
        id: uuid::Uuid,
        update: impl FnOnce(&mut CallRecord) -> Result<(), StoreError>,
    ) -> Result<CallRecord, StoreError> {
        let txn = self
            .db
            .begin_write()
            .map_err(|error| StoreError::Database(error.to_string()))?;
        let mut call = {
            let table = txn.open_table(CALLS).map_err(db_error)?;
            let bytes = table
                .get(id.to_string().as_str())
                .map_err(db_error)?
                .ok_or(StoreError::NotFound)?;
            decode::<CallRecord>(bytes.value())?
        };
        update(&mut call)?;
        let bytes = encode(&call)?;
        {
            let mut table = txn.open_table(CALLS).map_err(db_error)?;
            table
                .insert(id.to_string().as_str(), bytes.as_slice())
                .map_err(db_error)?;
        }
        txn.commit().map_err(db_error)?;
        Ok(call)
    }

    pub fn reserve_call(
        &self,
        expected_run_revision: u64,
        call: &CallRecord,
        approval: Option<&ApprovalRecord>,
    ) -> Result<RunRecord, StoreError> {
        let txn = self
            .db
            .begin_write()
            .map_err(|error| StoreError::Database(error.to_string()))?;
        let mut run = {
            let table = txn.open_table(RUNS).map_err(db_error)?;
            let key = call.run_id.0.to_string();
            let bytes = table
                .get(key.as_str())
                .map_err(db_error)?
                .ok_or(StoreError::NotFound)?;
            decode::<RunRecord>(bytes.value())?
        };
        if run.revision != expected_run_revision || call.run_id != run.id {
            return Err(StoreError::Conflict);
        }
        run.reserved_calls = run
            .reserved_calls
            .checked_add(1)
            .ok_or_else(|| StoreError::Invalid("reserved call count exhausted".into()))?;
        run.revision = run
            .revision
            .checked_add(1)
            .ok_or_else(|| StoreError::Invalid("run revision exhausted".into()))?;
        run.updated_at_ms = crate::task::now_ms();
        let call_bytes = encode(call)?;
        let run_bytes = encode(&run)?;
        {
            let mut calls = txn.open_table(CALLS).map_err(db_error)?;
            let call_key = call.id.to_string();
            calls
                .insert(call_key.as_str(), call_bytes.as_slice())
                .map_err(db_error)?;
            let mut approvals = txn.open_table(APPROVALS).map_err(db_error)?;
            if let Some(approval) = approval {
                let bytes = encode(approval)?;
                let approval_key = approval.id.to_string();
                approvals
                    .insert(approval_key.as_str(), bytes.as_slice())
                    .map_err(db_error)?;
            }
            let mut runs = txn.open_table(RUNS).map_err(db_error)?;
            let key = run.id.0.to_string();
            runs.insert(key.as_str(), run_bytes.as_slice())
                .map_err(db_error)?;
        }
        txn.commit().map_err(db_error)?;
        Ok(run)
    }

    pub fn list_calls(&self, run_id: RunId) -> Result<Vec<CallRecord>, StoreError> {
        Ok(self
            .list_records::<CallRecord>(CALLS)?
            .into_iter()
            .filter(|call| call.run_id == run_id)
            .collect())
    }

    pub fn insert_approval(&self, approval: &ApprovalRecord) -> Result<(), StoreError> {
        self.insert(APPROVALS, &approval.id.to_string(), approval)
    }

    pub fn load_approval(&self, id: uuid::Uuid) -> Result<ApprovalRecord, StoreError> {
        self.get(APPROVALS, &id.to_string())
    }

    pub fn update_approval(
        &self,
        id: uuid::Uuid,
        expected_revision: u64,
        update: impl FnOnce(&mut ApprovalRecord) -> Result<(), StoreError>,
    ) -> Result<ApprovalRecord, StoreError> {
        self.update_record(APPROVALS, &id.to_string(), expected_revision, update)
    }

    pub fn approval_for_call(&self, call_id: uuid::Uuid) -> Result<ApprovalRecord, StoreError> {
        self.list_records::<ApprovalRecord>(APPROVALS)?
            .into_iter()
            .find(|approval| approval.call_id == call_id)
            .ok_or(StoreError::NotFound)
    }

    pub fn list_approvals(&self, run_id: RunId) -> Result<Vec<ApprovalRecord>, StoreError> {
        Ok(self
            .list_records::<ApprovalRecord>(APPROVALS)?
            .into_iter()
            .filter(|approval| approval.run_id == run_id)
            .collect())
    }

    pub fn resolve_approval(
        &self,
        run_id: RunId,
        approval_id: uuid::Uuid,
        approved: bool,
    ) -> Result<ApprovalRecord, StoreError> {
        let txn = self
            .db
            .begin_write()
            .map_err(|error| StoreError::Database(error.to_string()))?;
        let mut approval = {
            let table = txn.open_table(APPROVALS).map_err(db_error)?;
            let bytes = table
                .get(approval_id.to_string().as_str())
                .map_err(db_error)?
                .ok_or(StoreError::NotFound)?;
            decode::<ApprovalRecord>(bytes.value())?
        };
        if approval.run_id != run_id {
            return Err(StoreError::Invalid(
                "approval does not belong to run".into(),
            ));
        }
        if approval.status != ApprovalStatus::Pending {
            return Err(StoreError::Conflict);
        }
        let mut call = {
            let table = txn.open_table(CALLS).map_err(db_error)?;
            let bytes = table
                .get(approval.call_id.to_string().as_str())
                .map_err(db_error)?
                .ok_or(StoreError::NotFound)?;
            decode::<CallRecord>(bytes.value())?
        };
        if call.status != CallStatus::PendingApproval {
            return Err(StoreError::Conflict);
        }
        approval.status = if approved {
            ApprovalStatus::Approved
        } else {
            ApprovalStatus::Rejected
        };
        approval.resolved_at_ms = Some(crate::task::now_ms());
        call.status = if approved {
            CallStatus::Approved
        } else {
            CallStatus::Denied
        };
        if !approved {
            call.result = Some(CommandResult {
                content: "tool call rejected by reviewer".into(),
                is_error: true,
                duration: std::time::Duration::ZERO,
            });
        }
        {
            let approval_bytes = encode(&approval)?;
            let call_bytes = encode(&call)?;
            let mut approvals = txn.open_table(APPROVALS).map_err(db_error)?;
            approvals
                .insert(approval_id.to_string().as_str(), approval_bytes.as_slice())
                .map_err(db_error)?;
            drop(approvals);
            let mut calls = txn.open_table(CALLS).map_err(db_error)?;
            calls
                .insert(call.id.to_string().as_str(), call_bytes.as_slice())
                .map_err(db_error)?;
        }
        txn.commit().map_err(db_error)?;
        Ok(approval)
    }

    pub fn append_audit(&self, event: AuditEvent) -> Result<AuditEvent, StoreError> {
        self.insert(AUDIT, &audit_key(event.run_id, event.sequence), &event)?;
        Ok(event)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_event(
        &self,
        run_id: RunId,
        task_id: Option<TaskId>,
        agent_id: Option<String>,
        call_id: Option<uuid::Uuid>,
        kind: &str,
        message: String,
    ) -> Result<(), StoreError> {
        for _ in 0..16 {
            let run = self.load_run(run_id)?;
            let sequence = run.next_event_sequence;
            match self.update_run(run_id, run.revision, |run| {
                run.next_event_sequence = run
                    .next_event_sequence
                    .checked_add(1)
                    .ok_or_else(|| StoreError::Invalid("audit sequence exhausted".into()))?;
                Ok(())
            }) {
                Ok(_) => {
                    self.append_audit(AuditEvent {
                        run_id,
                        sequence,
                        timestamp_ms: crate::task::now_ms(),
                        task_id,
                        agent_id,
                        call_id,
                        kind: kind.to_owned(),
                        message,
                    })?;
                    return Ok(());
                }
                Err(StoreError::Conflict) => continue,
                Err(error) => return Err(error),
            }
        }
        Err(StoreError::Conflict)
    }

    pub fn load_audit(&self, run_id: RunId, limit: usize) -> Result<Vec<AuditEvent>, StoreError> {
        let mut events = self
            .list_records::<AuditEvent>(AUDIT)?
            .into_iter()
            .filter(|event| event.run_id == run_id)
            .collect::<Vec<_>>();
        events.sort_by_key(|event| event.sequence);
        let start = events.len().saturating_sub(limit);
        Ok(events.split_off(start))
    }

    fn insert<T: Serialize>(
        &self,
        definition: TableDefinition<&str, &[u8]>,
        key: &str,
        value: &T,
    ) -> Result<(), StoreError> {
        let bytes = encode(value)?;
        let txn = self
            .db
            .begin_write()
            .map_err(|error| StoreError::Database(error.to_string()))?;
        {
            let mut table = txn.open_table(definition).map_err(db_error)?;
            table.insert(key, bytes.as_slice()).map_err(db_error)?;
        }
        txn.commit().map_err(db_error)
    }

    fn get<T: DeserializeOwned>(
        &self,
        definition: TableDefinition<&str, &[u8]>,
        key: &str,
    ) -> Result<T, StoreError> {
        let txn = self
            .db
            .begin_read()
            .map_err(|error| StoreError::Database(error.to_string()))?;
        let table = txn.open_table(definition).map_err(db_error)?;
        let bytes = table
            .get(key)
            .map_err(db_error)?
            .ok_or(StoreError::NotFound)?;
        decode(bytes.value())
    }

    fn update_record<T: Serialize + DeserializeOwned + RecordVersion>(
        &self,
        definition: TableDefinition<&str, &[u8]>,
        key: &str,
        expected_revision: u64,
        update: impl FnOnce(&mut T) -> Result<(), StoreError>,
    ) -> Result<T, StoreError> {
        let txn = self
            .db
            .begin_write()
            .map_err(|error| StoreError::Database(error.to_string()))?;
        let mut value = {
            let table = txn.open_table(definition).map_err(db_error)?;
            let bytes = table
                .get(key)
                .map_err(db_error)?
                .ok_or(StoreError::NotFound)?;
            decode::<T>(bytes.value())?
        };
        if value.revision() != expected_revision {
            return Err(StoreError::Conflict);
        }
        update(&mut value)?;
        value.bump_revision()?;
        let bytes = encode(&value)?;
        {
            let mut table = txn.open_table(definition).map_err(db_error)?;
            table.insert(key, bytes.as_slice()).map_err(db_error)?;
        }
        txn.commit().map_err(db_error)?;
        Ok(value)
    }

    fn list_records<T: DeserializeOwned>(
        &self,
        definition: TableDefinition<&str, &[u8]>,
    ) -> Result<Vec<T>, StoreError> {
        let txn = self
            .db
            .begin_read()
            .map_err(|error| StoreError::Database(error.to_string()))?;
        let table = txn.open_table(definition).map_err(db_error)?;
        let mut records = Vec::new();
        for entry in table.iter().map_err(db_error)? {
            let (_, value) = entry.map_err(db_error)?;
            records.push(decode(value.value())?);
        }
        Ok(records)
    }
}

fn audit_key(run_id: RunId, sequence: u64) -> String {
    format!("{}:{sequence:020}", run_id.0)
}

fn encode<T: Serialize>(value: &T) -> Result<Vec<u8>, StoreError> {
    let mut bytes = Vec::new();
    let mut serializer = rmp_serde::Serializer::new(&mut bytes).with_struct_map();
    value
        .serialize(&mut serializer)
        .map_err(|error| StoreError::Codec(error.to_string()))?;
    Ok(bytes)
}

fn decode<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, StoreError> {
    rmp_serde::from_slice(bytes).map_err(|error| StoreError::Codec(error.to_string()))
}

fn db_error(error: impl std::fmt::Display) -> StoreError {
    StoreError::Database(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        dispatch::{RunServices, ToolDispatcher, ToolInvocation},
        model::{
            CommandTool, EndDefinition, EndTarget, NodeKind, Point, PortId, StartDefinition,
            StartInput, StartInputKind, StartSource, StartValues, WorkflowToolDefinition,
        },
    };

    #[derive(serde::Serialize)]
    struct LegacyCallRecord {
        format_version: u32,
        id: uuid::Uuid,
        run_id: RunId,
        task_id: Option<TaskId>,
        node_id: Option<NodeId>,
        agent_id: String,
        tool: CommandTool,
        arguments: serde_json::Value,
        matched_rule_ids: Vec<String>,
        status: CallStatus,
        owner_id: Option<uuid::Uuid>,
        heartbeat_at_ms: Option<u64>,
        result: Option<CommandResult>,
    }

    #[derive(serde::Serialize)]
    struct LegacyRunRecord {
        format_version: u32,
        id: RunId,
        revision: u64,
        source_path: Option<PathBuf>,
        working_dir: PathBuf,
        workflow: Workflow,
        external_runner: Option<Runner>,
        lifecycle: RunLifecycle,
        reserved_calls: u64,
        next_event_sequence: u64,
        lease_owner: Option<uuid::Uuid>,
        lease_until_ms: u64,
        created_at_ms: u64,
        updated_at_ms: u64,
    }

    #[test]
    fn agent_boundary_tool_persistence() {
        let run_id = RunId(uuid::Uuid::new_v4());
        let legacy = LegacyCallRecord {
            format_version: 1,
            id: uuid::Uuid::new_v4(),
            run_id,
            task_id: None,
            node_id: None,
            agent_id: "default".into(),
            tool: CommandTool {
                name: "echo".into(),
                description: "Echo".into(),
                parameters: serde_json::json!({"type": "object"}),
                program: "/bin/echo".into(),
                ..CommandTool::default()
            },
            arguments: serde_json::json!({"value": "legacy"}),
            matched_rule_ids: Vec::new(),
            status: CallStatus::Running,
            owner_id: None,
            heartbeat_at_ms: None,
            result: None,
        };
        let bytes = encode(&legacy).expect("pack legacy call");
        let record: CallRecord = decode(&bytes).expect("legacy command tool decodes");
        assert!(
            matches!(&record.tool, AgentTool::Command(tool) if tool.name == "echo"),
            "legacy map must decode into the command variant"
        );

        let workflow_call = CallRecord {
            format_version: 1,
            id: uuid::Uuid::new_v4(),
            run_id,
            task_id: None,
            node_id: None,
            agent_id: "default".into(),
            tool: AgentTool::Workflow(WorkflowToolDefinition {
                name: "summarize".into(),
                description: "Summarize a document".into(),
                path: "/tmp/child.forseti.json".into(),
            }),
            arguments: serde_json::json!({"input": "keep this"}),
            matched_rule_ids: Vec::new(),
            status: CallStatus::Running,
            owner_id: None,
            heartbeat_at_ms: None,
            result: None,
        };
        let bytes = encode(&workflow_call).expect("pack workflow call");
        let decoded: CallRecord = decode(&bytes).expect("workflow tool round trip");
        match decoded.tool {
            AgentTool::Workflow(tool) => {
                assert_eq!(tool.name, "summarize");
                assert_eq!(tool.description, "Summarize a document");
                assert_eq!(tool.path, std::path::Path::new("/tmp/child.forseti.json"));
            }
            AgentTool::Command(_) => {
                panic!("workflow tool must round-trip as the workflow variant")
            }
        }

        let dir = tempfile::tempdir().expect("tempdir");
        let store = Store::open(dir.path().join("runtime.redb")).expect("store");
        let run = store
            .create_run(None, dir.path().to_path_buf(), Workflow::default(), None)
            .expect("create run");
        assert_eq!(run.parent, None);
        let legacy = LegacyRunRecord {
            format_version: run.format_version,
            id: run.id,
            revision: run.revision,
            source_path: None,
            working_dir: dir.path().to_path_buf(),
            workflow: Workflow::default(),
            external_runner: None,
            lifecycle: RunLifecycle::Active,
            reserved_calls: 0,
            next_event_sequence: 1,
            lease_owner: None,
            lease_until_ms: 0,
            created_at_ms: run.created_at_ms,
            updated_at_ms: run.updated_at_ms,
        };
        let legacy_bytes = encode(&legacy).expect("pack legacy run");
        let legacy_run: RunRecord = decode(&legacy_bytes).expect("legacy run record");
        assert_eq!(legacy_run.id, run.id);
        assert_eq!(legacy_run.parent, None);
        assert_eq!(legacy_run.conversation, None);
    }

    fn chat_message(
        author: MessageAuthor,
        body: &str,
        run_id: RunId,
        node_id: Option<NodeId>,
        attachments: Vec<(StartInputKind, PathBuf)>,
    ) -> ConversationMessage {
        ConversationMessage {
            author,
            body: body.to_owned(),
            timestamp_ms: crate::task::now_ms(),
            run_id,
            node_id,
            attachments,
        }
    }

    #[test]
    fn conversation_round_trip_and_revision_conflict() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Store::open(dir.path().join("runtime.redb")).expect("store");
        let workflow_path = dir.path().join("release-notes.forseti.json");
        let created = store
            .create_conversation(Some(workflow_path.clone()), "Release notes")
            .expect("create conversation");
        assert_eq!(created.format_version, CONVERSATION_FORMAT_VERSION);
        assert_eq!(created.revision, 1);
        assert_eq!(created.title, "Release notes");
        assert_eq!(
            created.workflow_path.as_deref(),
            Some(workflow_path.as_path())
        );
        assert!(created.messages.is_empty());

        let run_id = RunId(uuid::Uuid::new_v4());
        let document = PathBuf::from("/tmp/spec.md");
        let asked = store
            .append_message(
                created.id,
                created.revision,
                chat_message(
                    MessageAuthor::User,
                    "draft the notes",
                    run_id,
                    None,
                    vec![(StartInputKind::File, document.clone())],
                ),
            )
            .expect("append the human message");
        let answered = store
            .append_message(
                asked.id,
                asked.revision,
                chat_message(
                    MessageAuthor::Agent,
                    "here they are",
                    run_id,
                    Some(NodeId(2)),
                    vec![],
                ),
            )
            .expect("append the workflow answer");
        assert_eq!(answered.revision, 3);
        assert_eq!(
            answered
                .messages
                .iter()
                .map(|message| (message.author.clone(), message.body.as_str()))
                .collect::<Vec<_>>(),
            vec![
                (MessageAuthor::User, "draft the notes"),
                (MessageAuthor::Agent, "here they are"),
            ],
            "messages keep their order and author"
        );
        assert_eq!(
            answered.messages[0].attachments,
            vec![(StartInputKind::File, document)]
        );
        assert_eq!(answered.messages[1].node_id, Some(NodeId(2)));
        assert_eq!(answered.messages[1].run_id, run_id);
        assert_eq!(
            store.load_conversation(answered.id).expect("reload"),
            answered
        );

        let conflict = store
            .append_message(
                answered.id,
                answered.revision - 1,
                chat_message(MessageAuthor::User, "too late", run_id, None, vec![]),
            )
            .expect_err("a stale revision must conflict");
        assert!(matches!(conflict, StoreError::Conflict), "{conflict}");
        assert_eq!(
            store.load_conversation(answered.id).expect("reload"),
            answered,
            "a refused append must not touch the stored conversation"
        );

        let scratch = store
            .create_conversation(None, "Scratch")
            .expect("create second conversation");
        assert_eq!(scratch.id.0, created.id.0 + 1);
        assert_eq!(
            store
                .list_conversations(None)
                .expect("list all")
                .into_iter()
                .map(|conversation| conversation.id)
                .collect::<Vec<_>>(),
            vec![scratch.id, created.id],
            "newest conversation first"
        );
        assert_eq!(
            store
                .list_conversations(Some(&workflow_path))
                .expect("list one workflow")
                .into_iter()
                .map(|conversation| conversation.id)
                .collect::<Vec<_>>(),
            vec![created.id]
        );
    }

    #[derive(Debug)]
    struct TestDispatcher;

    impl ToolDispatcher for TestDispatcher {
        fn dispatch(
            &self,
            invocation: ToolInvocation,
        ) -> futures::future::BoxFuture<'static, CommandResult> {
            Box::pin(async move {
                CommandResult {
                    content: format!("test dispatch: {}", invocation.tool.name()),
                    is_error: false,
                    duration: std::time::Duration::ZERO,
                }
            })
        }
    }

    /// The smallest conversation a human can have with a workflow: one chat Start,
    /// one chat End, and the text the human typed straight through.
    async fn chat_run(input: &str) -> (Workflow, Runner, NodeId) {
        let mut workflow = Workflow::default();
        let start = workflow.add_node(
            NodeKind::Start(StartDefinition {
                source: StartSource::Chat,
                inputs: vec![StartInput {
                    kind: StartInputKind::Text,
                    name: "input".to_owned(),
                    required: true,
                }],
            }),
            Point { x: 0.0, y: 0.0 },
            None,
        );
        let end = workflow.add_node(
            NodeKind::End(EndDefinition {
                target: EndTarget::Chat,
            }),
            Point { x: 320.0, y: 0.0 },
            None,
        );
        workflow
            .connect(start, PortId::Out, end, PortId::In)
            .expect("connect start to end");
        let mut runner = Runner::new_with_inputs(
            workflow.clone(),
            std::env::current_dir().expect("cwd"),
            StartValues {
                text: Some(input.to_owned()),
                ..StartValues::default()
            },
        )
        .expect("chat runner");
        let services = RunServices {
            run_id: RunId(uuid::Uuid::new_v4()),
            dispatcher: Arc::new(TestDispatcher),
        };
        loop {
            match runner.next_step(&services) {
                crate::run::RunStep::Execute(execution) => {
                    let node_id = execution.node_id;
                    let result = execution.execute().await;
                    runner.complete(node_id, result);
                }
                crate::run::RunStep::WaitForHuman(pending) => {
                    runner.resolve_human(pending.node_id, true, std::collections::BTreeMap::new());
                }
                crate::run::RunStep::WaitForAgents(_) => {
                    panic!("unexpected durable group in embedded test")
                }
                crate::run::RunStep::Finished(_) => break,
            }
        }
        (workflow, runner, end)
    }

    #[tokio::test]
    async fn run_reply_posts_once_per_end_block() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Store::open(dir.path().join("runtime.redb")).expect("store");
        let conversation = store
            .create_conversation(None, "Release bot")
            .expect("conversation");

        let (workflow, runner, end) = chat_run("keep this").await;
        assert_eq!(runner.chat_replies().len(), 1);
        let run = store
            .create_run_in_conversation(
                conversation.id,
                None,
                dir.path().to_path_buf(),
                workflow,
                Some(runner.clone()),
            )
            .expect("run in conversation");
        assert_eq!(run.conversation, Some(conversation.id));

        assert_eq!(
            store
                .post_run_replies(run.id, &runner)
                .expect("post the first answer"),
            1
        );
        let posted = store
            .load_conversation(conversation.id)
            .expect("reload conversation");
        assert_eq!(posted.messages.len(), 1);
        assert_eq!(
            posted.messages[0],
            ConversationMessage {
                author: MessageAuthor::Agent,
                body: "keep this".to_owned(),
                timestamp_ms: posted.messages[0].timestamp_ms,
                run_id: run.id,
                node_id: Some(end),
                attachments: Vec::new(),
            }
        );
        assert_eq!(
            store
                .post_run_replies(run.id, &runner)
                .expect("pump the same run again"),
            0,
            "a repeated pump must not answer twice"
        );
        assert_eq!(
            store
                .load_conversation(conversation.id)
                .expect("reload")
                .messages
                .len(),
            1
        );

        let (workflow, second, _) = chat_run("and the changelog").await;
        let second_run = store
            .create_run_in_conversation(
                conversation.id,
                None,
                dir.path().to_path_buf(),
                workflow,
                Some(second.clone()),
            )
            .expect("second run in conversation");
        assert_eq!(
            store
                .post_run_replies(second_run.id, &second)
                .expect("post the second answer"),
            1,
            "the same End block in another run is a different answer"
        );
        let posted = store
            .load_conversation(conversation.id)
            .expect("reload conversation");
        assert_eq!(
            posted
                .messages
                .iter()
                .map(|message| (message.run_id, message.body.as_str()))
                .collect::<Vec<_>>(),
            vec![(run.id, "keep this"), (second_run.id, "and the changelog"),]
        );
        assert_eq!(
            store
                .post_run_replies(run.id, &runner)
                .expect("pump the first run again"),
            0
        );

        let plain = store
            .create_run(
                None,
                dir.path().to_path_buf(),
                Workflow::default(),
                Some(runner.clone()),
            )
            .expect("run without a conversation");
        assert_eq!(plain.conversation, None);
        assert_eq!(
            store
                .post_run_replies(plain.id, &runner)
                .expect("answer nowhere"),
            0
        );
    }
}
