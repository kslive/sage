//! 1.1.0 `chats.json` import shape against a Swift-encoded fixture (`gen/swift_fixtures.sh` compiles the
//! real `ChatModels.swift` with `JSONEncoder()` defaults): every context case, 2001-epoch doubles,
//! uppercase UUIDs, escaped slashes, optional `vaultPath`.

use sage_core::chat_model::{
    ChatContext, ChatRole, ChatSession, Swift2001Date, decode_v1, encode_v1,
};
use std::time::{Duration, UNIX_EPOCH};

const FIXTURE: &[u8] = include_bytes!("fixtures/chats_v1.json");

#[test]
fn decodes_swift_encoded_chats_json() {
    let sessions = decode_v1(FIXTURE).unwrap();
    assert_eq!(sessions.len(), 4);
    let s0 = &sessions[0];
    assert_eq!(
        s0.id.to_string().to_uppercase(),
        "0F6B2C1E-3D4A-4B5C-8D9E-0A1B2C3D4E5F"
    );
    assert_eq!(s0.title, "Что в папке Встречи?");
    assert_eq!(
        s0.context,
        ChatContext::Folder {
            name: "Встречи".into(),
            file_count: 12,
            path: "/Users/me/Notes/Работа/Встречи".into()
        }
    );
    assert_eq!(s0.vault_path.as_deref(), Some("/Users/me/Notes"));
    assert_eq!(s0.messages.len(), 2);
    assert_eq!(s0.messages[0].role, ChatRole::User);
    assert_eq!(s0.messages[0].created_at, Swift2001Date(813179263.6));
    assert_eq!(s0.messages[1].role, ChatRole::Assistant);
    assert!(s0.messages[1].text.contains("[План](План.md)"));
    assert_eq!(s0.updated_at, Swift2001Date(813179270.125));
    assert_eq!(
        s0.updated_at.to_system_time(),
        UNIX_EPOCH + Duration::from_secs_f64(813179270.125 + 978_307_200.0)
    );
    assert!(
        matches!(sessions[1].context, ChatContext::File { ref name, .. } if name == "2026-06-24")
    );
    assert_eq!(sessions[2].context, ChatContext::Vault);
    assert!(sessions[2].messages.is_empty());
    assert_eq!(
        sessions[3].context,
        ChatContext::Selection {
            file_name: "note.md".into()
        }
    );
    assert_eq!(
        sessions[3].vault_path, None,
        "1.0.x session without vaultPath"
    );
}

#[test]
fn reencode_round_trips_values_and_shape() {
    let sessions = decode_v1(FIXTURE).unwrap();
    let bytes = encode_v1(&sessions);
    let again: Vec<ChatSession> = decode_v1(&bytes).unwrap();
    assert_eq!(again, sessions);
    let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(
        v[0]["id"], "0F6B2C1E-3D4A-4B5C-8D9E-0A1B2C3D4E5F",
        "uppercase UUID out"
    );
    assert_eq!(v[2]["context"], serde_json::json!({"vault": {}}));
    let swift: serde_json::Value = serde_json::from_slice(FIXTURE).unwrap();
    // Swift writes whole-second dates as integers (`800000000`), serde as `800000000.0`: compare as f64.
    fn norm(v: &serde_json::Value) -> serde_json::Value {
        match v {
            serde_json::Value::Number(n) => serde_json::json!(n.as_f64().unwrap()),
            serde_json::Value::Array(a) => serde_json::Value::Array(a.iter().map(norm).collect()),
            serde_json::Value::Object(o) => {
                serde_json::Value::Object(o.iter().map(|(k, x)| (k.clone(), norm(x))).collect())
            }
            other => other.clone(),
        }
    }
    assert_eq!(norm(&v), norm(&swift), "same JSON value as Swift's encoder");
}

#[test]
fn undecodable_file_is_an_error() {
    assert!(decode_v1(b"{not json").is_err());
    assert!(decode_v1(br#"[{"id":"x"}]"#).is_err());
    assert!(decode_v1(b"[]").unwrap().is_empty());
}
