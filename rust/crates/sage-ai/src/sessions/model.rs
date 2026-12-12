//! Chat data model (ARCHITECTURE §6.15, §8.2; specs/06 §3.1). Session files are versioned `"v": 2`,
//! ISO-8601 dates, uppercase UUIDs (same id style as 1.x so imported ids keep their file names).

use std::fmt;
use std::str::FromStr;

use chrono::{DateTime, Utc};
use sage_core::chat_model::ChatContext;
use sage_tools::{ChangeRecord, Chip, PendingOp, TurnId};
use sage_vault::RelPath;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;
use uuid::Uuid;

use crate::engine::EngineRef;
use crate::error::AgentError;
use crate::provider::ChatMsg;

pub const SESSION_FORMAT: u32 = 2;
/// 1.1.0 title rule: first user message, ≤ 60 characters (`ChatViewModel.swift:412-414`).
pub const TITLE_MAX_CHARS: usize = 60;

macro_rules! uuid_id {
    ($name:ident) => {
        /// UUID rendered uppercase (Swift `UUID().uuidString`); parsing is case-insensitive.
        #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(pub Uuid);

        impl $name {
            pub fn new() -> Self {
                $name(Uuid::new_v4())
            }
        }
        impl Default for $name {
            fn default() -> Self {
                Self::new()
            }
        }
        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                let mut buf = Uuid::encode_buffer();
                f.write_str(self.0.hyphenated().encode_upper(&mut buf))
            }
        }
        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}({self})", stringify!($name))
            }
        }
        impl FromStr for $name {
            type Err = uuid::Error;
            fn from_str(s: &str) -> Result<Self, Self::Err> {
                Uuid::parse_str(s).map($name)
            }
        }
        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                s.collect_str(self)
            }
        }
        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                let s = String::deserialize(d)?;
                s.parse().map_err(serde::de::Error::custom)
            }
        }
    };
}

uuid_id!(SessionId);
uuid_id!(MessageId);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    User,
    Assistant,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StepStatus {
    Running,
    Done,
    Failed,
}

/// Expanded body of a step card: the call's arguments and (capped) structured result.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StepDetail {
    pub args: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Served from the per-turn repeated-call cache.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cached: bool,
    /// Run by the runtime before the model call (attachments, pre-routing).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub prerun: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ChangeState {
    Applied,
    Accepted,
    Undone,
    UndoRefused { reason: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ConfirmState {
    Pending,
    Approved,
    Cancelled,
}

/// Ordered parts of an assistant message; rendered in arrival order (specs/06 §3.1).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Part {
    Reasoning { text: String, seconds: f32, done: bool },
    Step { call_id: String, tool: String, chip: Chip, status: StepStatus, summary: Option<String>, detail: Option<StepDetail> },
    Text { markdown: String },
    /// The diff preview travels inside `change.diff` (sage-tools `ChangeRecord`).
    Change { change: ChangeRecord, state: ChangeState },
    Confirm { id: String, op: PendingOp, state: ConfirmState },
    Error { error: AgentError, details: Option<String> },
    /// Compaction marker: the first `compacted` messages of the session are represented by `text`.
    Summary { compacted: u32, text: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "lowercase")]
pub enum Mention {
    Note(RelPath),
    Folder(RelPath),
    Tag(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Attachment {
    Mention { mention: Mention },
    /// «Выделено в План.md, строки 12–18»; sent once with its message (specs/06 §6.4).
    Quote { note: RelPath, lines: (u32, u32), text: String },
}

/// Per-turn telemetry (ARCHITECTURE §6.9): logged at debug, stored on the answer, never sent anywhere.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TurnStats {
    pub ttft_ms: u64,
    pub total_ms: u64,
    pub steps: u32,
    pub tool_calls: u32,
    pub prefill_tokens: u32,
    pub reused_tokens: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Message {
    pub id: MessageId,
    pub role: Role,
    pub created_at: DateTime<Utc>,
    /// User text / the visible answer (concatenated `Text` parts) — copy, search, history.
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<Part>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine: Option<EngineRef>,
    /// «локально вместо GLM»: the engine the user chose before «Ответить локально».
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instead_of: Option<EngineRef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<Attachment>,
    /// Journal turn of the answer (undo all changes of this answer).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<TurnId>,
    /// Model-facing tool exchange of this answer (assistant tool calls + tool results), replayed in
    /// later turns so follow-ups keep their referent (R3).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub wire: Vec<ChatMsg>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stats: Option<TurnStats>,
    /// Short hash of the «Sage · AI · …» commit of this answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
}

impl Message {
    pub fn user(text: impl Into<String>, attachments: Vec<Attachment>) -> Message {
        Message { attachments, ..Message::empty(Role::User, text.into()) }
    }

    pub fn assistant() -> Message {
        Message::empty(Role::Assistant, String::new())
    }

    fn empty(role: Role, text: String) -> Message {
        Message {
            id: MessageId::new(),
            role,
            created_at: Utc::now(),
            text,
            parts: Vec::new(),
            engine: None,
            instead_of: None,
            attachments: Vec::new(),
            turn: None,
            wire: Vec::new(),
            stats: None,
            commit: None,
        }
    }

    /// Changes this answer applied and not undone (for «Отменить изменения прошлого ответа?»).
    pub fn applied_changes(&self) -> impl Iterator<Item = &ChangeRecord> {
        self.parts.iter().filter_map(|p| match p {
            Part::Change { change, state: ChangeState::Applied | ChangeState::Accepted } => Some(change),
            _ => None,
        })
    }

    pub fn summary(&self) -> Option<(u32, &str)> {
        self.parts.iter().rev().find_map(|p| match p {
            Part::Summary { compacted, text } => Some((*compacted, text.as_str())),
            _ => None,
        })
    }

    pub fn error(&self) -> Option<&AgentError> {
        self.parts.iter().rev().find_map(|p| match p {
            Part::Error { error, .. } => Some(error),
            _ => None,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Session {
    pub v: u32,
    pub id: SessionId,
    pub title: String,
    pub context: ChatContext,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault_path: Option<String>,
    #[serde(default)]
    pub pinned: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    #[serde(default)]
    pub messages: Vec<Message>,
}

impl Session {
    pub fn new(vault_path: Option<String>, context: ChatContext) -> Session {
        let now = Utc::now();
        Session {
            v: SESSION_FORMAT,
            id: SessionId::new(),
            title: String::new(),
            context,
            vault_path,
            pinned: false,
            created_at: now,
            updated_at: now,
            messages: Vec::new(),
        }
    }

    pub fn meta(&self) -> SessionMeta {
        SessionMeta {
            id: self.id,
            title: self.title.clone(),
            context: self.context.clone(),
            vault_path: self.vault_path.clone(),
            pinned: self.pinned,
            created_at: self.created_at,
            updated_at: self.updated_at,
            message_count: self.messages.len() as u32,
            last_engine: self.messages.iter().rev().find_map(|m| m.engine.clone()),
        }
    }

    pub fn message_index(&self, id: MessageId) -> Option<usize> {
        self.messages.iter().position(|m| m.id == id)
    }
}

/// `chats/index.json` row (rail list without loading sessions).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionMeta {
    pub id: SessionId,
    pub title: String,
    pub context: ChatContext,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault_path: Option<String>,
    #[serde(default)]
    pub pinned: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub message_count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_engine: Option<EngineRef>,
}

/// 1.1.0 title: first user message, ≤ 60 chars, trimmed.
pub fn title_from(text: &str) -> String {
    text.trim().chars().take(TITLE_MAX_CHARS).collect()
}
