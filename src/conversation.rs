//! The durable conversation a human has with a workflow: every message the human
//! sends starts a new run, and an `End { target: Chat }` posts its text back as an
//! answer from the workflow side.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::{
    model::{NodeId, RunId, StartInputKind},
    task::MessageAuthor,
};

pub const CONVERSATION_FORMAT_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ConversationId(pub u64);

/// One turn of a conversation. A human message carries its attachments and the run
/// it started; a workflow answer carries the `End` block that produced it, so a
/// repeated pump never posts the same answer twice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConversationMessage {
    pub author: MessageAuthor,
    pub body: String,
    pub timestamp_ms: u64,
    pub run_id: RunId,
    pub node_id: Option<NodeId>,
    pub attachments: Vec<(StartInputKind, PathBuf)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConversationRecord {
    pub format_version: u32,
    pub id: ConversationId,
    pub workflow_path: Option<PathBuf>,
    pub title: String,
    pub created_at_ms: u64,
    pub revision: u64,
    pub messages: Vec<ConversationMessage>,
    /// Durable identity of the workflow's dock session that owns this thread.
    #[serde(default)]
    pub dock_session: Option<crate::model::AgentSessionId>,
}
