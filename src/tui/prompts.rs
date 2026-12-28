use std::path::PathBuf;

use crate::app::{BrowseKind, Message};
use crate::model::{NodeId, StartInputKind, TabId};

use super::input::EditorBuffer;

#[derive(Debug, Clone)]
pub enum PromptCompletion {
    Open {
        revision: u64,
    },
    Save {
        tab_id: TabId,
    },
    Browse {
        tab_id: TabId,
        node_id: NodeId,
        kind: BrowseKind,
    },
    Attach {
        tab_id: TabId,
        kind: StartInputKind,
    },
    SaveOutput {
        tab_id: TabId,
        node_id: NodeId,
    },
}

impl PromptCompletion {
    pub fn finish(self, path: Option<PathBuf>) -> Message {
        match self {
            Self::Open { revision } => Message::OpenDialogFinished(path, revision),
            Self::Save { tab_id } => Message::SaveDialogFinished(tab_id, path),
            Self::Browse {
                tab_id,
                node_id,
                kind,
            } => Message::BrowseFinished(tab_id, node_id, kind, path),
            Self::Attach { tab_id, kind } => {
                Message::ConversationAttachFinished(tab_id, kind, path)
            }
            Self::SaveOutput { tab_id, node_id } => match path {
                Some(path) => Message::SaveOutputTo(node_id, path),
                None => Message::OutputSaved(tab_id, Ok(None)),
            },
        }
    }
}

#[derive(Debug, Clone)]
pub struct PathPrompt {
    pub title: String,
    pub kind_label: String,
    pub buffer: EditorBuffer,
    pub error: Option<String>,
    pub completion: PromptCompletion,
}

impl PathPrompt {
    pub fn new(
        title: impl Into<String>,
        kind_label: impl Into<String>,
        initial: String,
        completion: PromptCompletion,
    ) -> Self {
        Self {
            title: title.into(),
            kind_label: kind_label.into(),
            buffer: EditorBuffer::new(initial, false),
            error: None,
            completion,
        }
    }

    pub fn cancel_message(&self) -> Message {
        self.completion.clone().finish(None)
    }

    /// Attempts submission; returns Some(message) when accepted, else sets inline error.
    pub fn submit(&mut self) -> Option<Message> {
        let value = self.buffer.value().trim();
        if value.is_empty() {
            self.error = Some("path cannot be empty".into());
            return None;
        }
        Some(self.completion.clone().finish(Some(PathBuf::from(value))))
    }
}
