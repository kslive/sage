//! 1.x `chats.json` → 2.0 sessions (M6, ARCHITECTURE §8.2). Decoding is `sage_core::chat_model::decode_v1`
//! (1.1.0 Codable shape: 2001-epoch dates, uppercase UUIDs, enum-object contexts, optional `vaultPath`).
//! Mapping: user text → user message; assistant text → one `Text` part; a 1.1.0 compaction message
//! (`📌 …`, `ChatViewModel.swift:197`) → a `Summary` part (it already stood for the older messages).

use chrono::{DateTime, TimeZone, Utc};
use sage_core::chat_model::{self, ChatRole};

use super::model::{Message, MessageId, Part, Role, SESSION_FORMAT, Session, SessionId, title_from};

/// 1.x could save raw DeepSeek calls as the visible assistant answer. Repair only the
/// imported, single-text shape. The original chats.json and user messages stay byte-for-byte intact.
pub(super) fn clean_legacy_answer(msg: &mut Message) {
    if msg.role != Role::Assistant || msg.engine.is_some() || msg.turn.is_some() || !msg.wire.is_empty()
        || !msg.text.contains('<') {
        return;
    }
    let [Part::Text { markdown }] = msg.parts.as_mut_slice() else { return };
    if *markdown != msg.text || markdown.contains("```") {
        return;
    }
    let clean = crate::sanitize::sanitize(markdown);
    if clean != *markdown {
        let visible = if clean.trim().is_empty() {
            if markdown.chars().any(|c| ('а'..='я').contains(&c) || ('А'..='Я').contains(&c)) {
                "В прежней версии Sage этот ответ не был завершён.".to_string()
            } else {
                "This reply was interrupted in an earlier version of Sage.".to_string()
            }
        } else { clean };
        markdown.clone_from(&visible);
        msg.text = visible;
    }
}

/// Seconds between 1970-01-01 and 2001-01-01 (Foundation reference date).
const SWIFT_EPOCH_OFFSET: f64 = 978_307_200.0;

/// Swift `Date` (Double seconds since 2001) → UTC, rounded to microseconds (the f64 carries no more).
pub(crate) fn date_2001(secs: f64) -> DateTime<Utc> {
    let micros = ((secs + SWIFT_EPOCH_OFFSET) * 1e6).round() as i64;
    Utc.timestamp_micros(micros).single().unwrap_or_else(Utc::now)
}

/// Decodes the whole file or nothing (an undecodable file imports nothing, ARCHITECTURE §8.2).
pub(crate) fn decode_v1(bytes: &[u8]) -> Result<Vec<Session>, String> {
    let v1 = chat_model::decode_v1(bytes).map_err(|e| e.to_string())?;
    let mut out = Vec::with_capacity(v1.len());
    for s in v1 {
        let id: SessionId = s.id.to_string().parse().map_err(|e| format!("session id: {e}"))?;
        let mut messages = Vec::with_capacity(s.messages.len());
        for m in &s.messages {
            let mid: MessageId = m.id.to_string().parse().map_err(|e| format!("message id: {e}"))?;
            let created_at = date_2001(m.created_at.0);
            let mut msg = match m.role {
                ChatRole::User => Message::user(m.text.clone(), Vec::new()),
                ChatRole::Assistant => {
                    let mut a = Message::assistant();
                    a.text = m.text.clone();
                    a.parts = vec![match m.text.strip_prefix("📌") {
                        Some(rest) => Part::Summary { compacted: 0, text: rest.trim().to_string() },
                        None => Part::Text { markdown: m.text.clone() },
                    }];
                    a
                }
            };
            clean_legacy_answer(&mut msg);
            msg.id = mid;
            msg.created_at = created_at;
            debug_assert!(matches!(msg.role, Role::User | Role::Assistant));
            messages.push(msg);
        }
        let updated_at = date_2001(s.updated_at.0);
        let created_at = messages.first().map(|m| m.created_at).unwrap_or(updated_at);
        let title = if s.title.trim().is_empty() {
            messages.iter().find(|m| m.role == Role::User).map(|m| title_from(&m.text)).unwrap_or_default()
        } else {
            s.title.clone()
        };
        out.push(Session {
            v: SESSION_FORMAT,
            id,
            title,
            context: s.context.clone(),
            vault_path: s.vault_path.clone(),
            pinned: false,
            created_at,
            updated_at,
            messages,
        });
    }
    Ok(out)
}
