//! 1.x chat model (`ChatModels.swift`, `ChatHistoryGrouping.swift`): the exact `chats.json` wire shape
//! for the one-time import into the 2.0 session store (ARCHITECTURE.md §8.2, specs/03 §6.2), the
//! `ChatContext` scope enum reused by 2.0 sessions, history grouping and the voice-phase rule.
//!
//! `chats.json` = Swift `JSONEncoder` defaults: a JSON array of sessions; UUIDs as uppercase strings
//! (decoded case-insensitively); dates as `Double` seconds since 2001-01-01 (`deferredToDate`); the
//! context as an enum object (`{"vault":{}}`, `{"file":{"name","path"}}`, `{"folder":{"name","fileCount",
//! "path"}}`, `{"selection":{"fileName"}}`); `vaultPath` omitted when nil.

use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use uuid::Uuid;

use crate::formatting::relative_path;

/// Seconds between 1970-01-01 and 2001-01-01 (`NSTimeIntervalSince1970`).
pub const UNIX_TO_2001: f64 = 978_307_200.0;

/// A Swift `Date` as encoded by `JSONEncoder` defaults: seconds since 2001-01-01, kept as the exact
/// `f64` so an import → export round trip is bit-identical.
#[derive(Clone, Copy, Debug, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Swift2001Date(pub f64);

impl Swift2001Date {
    pub fn from_system_time(t: SystemTime) -> Swift2001Date {
        let unix = match t.duration_since(UNIX_EPOCH) {
            Ok(d) => d.as_secs_f64(),
            Err(e) => -e.duration().as_secs_f64(),
        };
        Swift2001Date(unix - UNIX_TO_2001)
    }

    pub fn now() -> Swift2001Date {
        Swift2001Date::from_system_time(SystemTime::now())
    }

    pub fn to_system_time(self) -> SystemTime {
        let unix = self.0 + UNIX_TO_2001;
        if unix >= 0.0 {
            UNIX_EPOCH + Duration::from_secs_f64(unix)
        } else {
            UNIX_EPOCH - Duration::from_secs_f64(-unix)
        }
    }
}

/// Swift `UUID` coding: uppercase hyphenated string out, any case in.
pub mod swift_uuid {
    use super::*;

    pub fn serialize<S: Serializer>(id: &Uuid, s: S) -> Result<S::Ok, S::Error> {
        let mut buf = Uuid::encode_buffer();
        s.serialize_str(id.hyphenated().encode_upper(&mut buf))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Uuid, D::Error> {
        let s = String::deserialize(d)?;
        Uuid::parse_str(&s).map_err(serde::de::Error::custom)
    }
}

/// Message author.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChatRole {
    User,
    Assistant,
}

/// One 1.x chat message.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatMessage {
    #[serde(with = "swift_uuid")]
    pub id: Uuid,
    pub role: ChatRole,
    pub text: String,
    pub created_at: Swift2001Date,
}

impl ChatMessage {
    pub fn new(role: ChatRole, text: impl Into<String>) -> ChatMessage {
        ChatMessage {
            id: Uuid::new_v4(),
            role,
            text: text.into(),
            created_at: Swift2001Date::now(),
        }
    }
}

/// What a chat is about (scope). 2.0 sessions keep the same enum and wire shape.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(from = "ContextWire", into = "ContextWire")]
pub enum ChatContext {
    Vault,
    File {
        name: String,
        path: String,
    },
    Folder {
        name: String,
        file_count: usize,
        path: String,
    },
    Selection {
        file_name: String,
    },
}

/// Swift's synthesized `Codable` for an enum with associated values.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum ContextWire {
    Vault {},
    File {
        name: String,
        path: String,
    },
    Folder {
        name: String,
        #[serde(rename = "fileCount")]
        file_count: usize,
        path: String,
    },
    Selection {
        #[serde(rename = "fileName")]
        file_name: String,
    },
}

impl From<ContextWire> for ChatContext {
    fn from(w: ContextWire) -> Self {
        match w {
            ContextWire::Vault {} => ChatContext::Vault,
            ContextWire::File { name, path } => ChatContext::File { name, path },
            ContextWire::Folder {
                name,
                file_count,
                path,
            } => ChatContext::Folder {
                name,
                file_count,
                path,
            },
            ContextWire::Selection { file_name } => ChatContext::Selection { file_name },
        }
    }
}

impl From<ChatContext> for ContextWire {
    fn from(c: ChatContext) -> Self {
        match c {
            ChatContext::Vault => ContextWire::Vault {},
            ChatContext::File { name, path } => ContextWire::File { name, path },
            ChatContext::Folder {
                name,
                file_count,
                path,
            } => ContextWire::Folder {
                name,
                file_count,
                path,
            },
            ChatContext::Selection { file_name } => ContextWire::Selection { file_name },
        }
    }
}

impl ChatContext {
    /// SF Symbol of 1.1.0 (`iconSymbol`) — mapped to SageGlyph names by `sage-design`.
    pub fn icon_symbol(&self) -> &'static str {
        match self {
            ChatContext::Vault => "sparkles",
            ChatContext::File { .. } => "doc.text",
            ChatContext::Folder { .. } => "folder",
            ChatContext::Selection { .. } => "text.quote",
        }
    }

    /// Mono path of a history row (`historyPath(vaultRoot:)`): vault → «Всё хранилище» (hard-coded
    /// Russian in 1.1.0, see PORTING_NOTES), file → path relative to the vault incl. `.md`, folder →
    /// `Name/`, selection → the file name.
    pub fn history_path(&self, vault_root: Option<&Path>) -> String {
        match self {
            ChatContext::Vault => "Всё хранилище".to_owned(),
            ChatContext::File { name, path } => match vault_root {
                Some(root) => relative_path(Path::new(path), root),
                None if name.ends_with(".md") => name.clone(),
                None => format!("{name}.md"),
            },
            ChatContext::Folder { name, path, .. } => {
                let rel = vault_root
                    .map_or_else(|| name.clone(), |root| relative_path(Path::new(path), root));
                format!("{rel}/")
            }
            ChatContext::Selection { file_name } => file_name.clone(),
        }
    }
}

/// One 1.x chat session (a `chats.json` element).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatSession {
    #[serde(with = "swift_uuid")]
    pub id: Uuid,
    pub title: String,
    pub context: ChatContext,
    pub messages: Vec<ChatMessage>,
    pub updated_at: Swift2001Date,
    /// Vault the session belongs to; 1.x hides sessions without it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault_path: Option<String>,
}

impl ChatSession {
    pub fn new(
        title: impl Into<String>,
        context: ChatContext,
        vault_path: Option<String>,
    ) -> ChatSession {
        ChatSession {
            id: Uuid::new_v4(),
            title: title.into(),
            context,
            messages: Vec::new(),
            updated_at: Swift2001Date::now(),
            vault_path,
        }
    }
}

/// Decodes a 1.x `chats.json` (any error = the whole file is unreadable, like Swift's `try? decode`).
pub fn decode_v1(bytes: &[u8]) -> Result<Vec<ChatSession>, serde_json::Error> {
    serde_json::from_slice(bytes)
}

/// Encodes sessions in the 1.x shape (fixtures and round-trip tests; 2.0 never writes `chats.json`).
pub fn encode_v1(sessions: &[ChatSession]) -> Vec<u8> {
    serde_json::to_vec(sessions).expect("chat sessions are always serializable")
}

/// History buckets (`ChatHistory.Bucket`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HistoryBucket {
    Today,
    Yesterday,
    Earlier,
}

impl HistoryBucket {
    pub const ALL: [HistoryBucket; 3] = [
        HistoryBucket::Today,
        HistoryBucket::Yesterday,
        HistoryBucket::Earlier,
    ];

    /// Bucket of `date` relative to `now` in the given time zone (`None` = the user's calendar).
    pub fn of(date: SystemTime, now: SystemTime, tz: Option<&str>) -> HistoryBucket {
        if crate::foundation::same_day(date, now, tz) {
            return HistoryBucket::Today;
        }
        let yesterday = crate::foundation::add_days(now, -1, tz);
        if crate::foundation::same_day(date, yesterday, tz) {
            HistoryBucket::Yesterday
        } else {
            HistoryBucket::Earlier
        }
    }
}

/// `ChatHistory.group`: buckets in today → yesterday → earlier order, empty ones dropped, input order kept.
pub fn group_history<T>(
    items: impl IntoIterator<Item = T>,
    updated_at: impl Fn(&T) -> SystemTime,
    now: SystemTime,
    tz: Option<&str>,
) -> Vec<(HistoryBucket, Vec<T>)> {
    let mut groups: [Vec<T>; 3] = [Vec::new(), Vec::new(), Vec::new()];
    for item in items {
        let b = HistoryBucket::of(updated_at(&item), now, tz);
        groups[b as usize].push(item);
    }
    HistoryBucket::ALL
        .into_iter()
        .zip(groups)
        .filter(|(_, v)| !v.is_empty())
        .collect()
}

/// Voice input phase (`VoicePhase`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum VoicePhase {
    Off,
    Permission,
    Listening,
    Transcribing,
}

/// The orb overlay (hiding the chat header and input) shows in every phase but `Off`.
pub fn voice_shows_orb_overlay(phase: VoicePhase) -> bool {
    phase != VoicePhase::Off
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_chat_context_icons() {
        assert_eq!(ChatContext::Vault.icon_symbol(), "sparkles");
        assert_eq!(
            ChatContext::File {
                name: "n".into(),
                path: "p".into()
            }
            .icon_symbol(),
            "doc.text"
        );
        assert_eq!(
            ChatContext::Folder {
                name: "n".into(),
                file_count: 1,
                path: "p".into()
            }
            .icon_symbol(),
            "folder"
        );
    }

    #[test]
    fn test_voice_shows_orb_overlay() {
        assert!(!voice_shows_orb_overlay(VoicePhase::Off));
        assert!(voice_shows_orb_overlay(VoicePhase::Permission));
        assert!(voice_shows_orb_overlay(VoicePhase::Listening));
        assert!(voice_shows_orb_overlay(VoicePhase::Transcribing));
    }

    #[test]
    fn test_history_path() {
        let root = Path::new("/V");
        assert_eq!(ChatContext::Vault.history_path(Some(root)), "Всё хранилище");
        let f = ChatContext::File {
            name: "python-shpargalka".into(),
            path: "/V/Reference/python-shpargalka.md".into(),
        };
        assert_eq!(f.history_path(Some(root)), "Reference/python-shpargalka.md");
        let d = ChatContext::Folder {
            name: "Reference".into(),
            file_count: 9,
            path: "/V/Reference".into(),
        };
        assert_eq!(d.history_path(Some(root)), "Reference/");
        assert_eq!(
            ChatContext::Selection {
                file_name: "note.md".into()
            }
            .history_path(Some(root)),
            "note.md"
        );
        assert_eq!(f.history_path(None), "python-shpargalka.md");
        assert_eq!(d.history_path(None), "Reference/");
    }

    #[test]
    fn context_wire_shape_matches_swift() {
        let cases = [
            (ChatContext::Vault, r#"{"vault":{}}"#),
            (
                ChatContext::File {
                    name: "a".into(),
                    path: "/v/a.md".into(),
                },
                r#"{"file":{"name":"a","path":"/v/a.md"}}"#,
            ),
            (
                ChatContext::Folder {
                    name: "F".into(),
                    file_count: 3,
                    path: "/v/F".into(),
                },
                r#"{"folder":{"name":"F","fileCount":3,"path":"/v/F"}}"#,
            ),
            (
                ChatContext::Selection {
                    file_name: "n.md".into(),
                },
                r#"{"selection":{"fileName":"n.md"}}"#,
            ),
        ];
        for (ctx, json) in cases {
            assert_eq!(serde_json::to_string(&ctx).unwrap(), json);
            assert_eq!(serde_json::from_str::<ChatContext>(json).unwrap(), ctx);
        }
    }

    /// 2026-06-DD HH:00 UTC.
    fn june(day: u64, hour: u64) -> SystemTime {
        // 2026-06-01 00:00:00 UTC = 1_780_272_000.
        UNIX_EPOCH + Duration::from_secs(1_780_272_000 + (day - 1) * 86_400 + hour * 3600)
    }

    #[test]
    fn test_bucketing() {
        let now = june(23, 10);
        let tz = Some("UTC");
        assert_eq!(
            HistoryBucket::of(june(23, 8), now, tz),
            HistoryBucket::Today
        );
        assert_eq!(
            HistoryBucket::of(june(22, 23), now, tz),
            HistoryBucket::Yesterday
        );
        assert_eq!(
            HistoryBucket::of(june(20, 12), now, tz),
            HistoryBucket::Earlier
        );
    }

    #[test]
    fn test_group_orders_buckets_and_drops_empty() {
        let now = june(23, 10);
        let items = [june(20, 12), june(23, 9), june(23, 8)];
        let groups = group_history(items, |t| *t, now, Some("UTC"));
        assert_eq!(
            groups.iter().map(|(b, _)| *b).collect::<Vec<_>>(),
            [HistoryBucket::Today, HistoryBucket::Earlier]
        );
        assert_eq!(groups[0].1.len(), 2);
        assert_eq!(groups[1].1.len(), 1);
    }

    #[test]
    fn swift_date_round_trip() {
        let d = Swift2001Date(813179263.6);
        let t = d.to_system_time();
        assert!((Swift2001Date::from_system_time(t).0 - d.0).abs() < 1e-6);
        assert_eq!(
            Swift2001Date(0.0).to_system_time(),
            UNIX_EPOCH + Duration::from_secs(978_307_200)
        );
    }
}
