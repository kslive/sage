//! SessionStore + 1.x import (ARCHITECTURE §8.2, specs/06 §8) and fold/save performance budgets.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use kit_platform::http::CancelToken;
use sage_ai::{AgentEvent, Message, MessageFolder, Part, Role, Session, SessionStore, StoreError, StoreEvent};
use sage_core::chat_model::ChatContext;
use sha2::{Digest, Sha256};

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/chats")
}

/// Copy a fixture into a temp dir (the import reads it from there; we hash it before/after).
fn staged(dir: &Path, name: &str) -> PathBuf {
    let dst = dir.join("chats.json");
    std::fs::copy(fixtures().join(name), &dst).unwrap();
    dst
}

fn fingerprint(p: &Path) -> (Vec<u8>, std::time::SystemTime) {
    let bytes = std::fs::read(p).unwrap();
    (Sha256::digest(&bytes).to_vec(), std::fs::metadata(p).unwrap().modified().unwrap())
}

#[test]
fn import_1_1_0_all_contexts_cyrillic_dates_ids() {
    let d = tempfile::tempdir().unwrap();
    let src = staged(d.path(), "chats-1.1.0.json");
    let before = fingerprint(&src);
    let store = SessionStore::open(&d.path().join("chats"));
    let r = store.import_v1(&src).unwrap();
    assert_eq!((r.total, r.imported, r.skipped), (4, 4, 0));
    assert_eq!(fingerprint(&src), before, "chats.json never written");
    assert!(d.path().join("chats/index.json").exists());

    let vault = Path::new("/Users/test/Документы/Хранилище");
    let list = store.list(vault);
    assert_eq!(list.len(), 2);
    let s = store.load(list.iter().find(|m| m.title.starts_with("какие встречи")).unwrap().id).unwrap();
    assert_eq!(s.context, ChatContext::Vault);
    assert_eq!(s.messages.len(), 4);
    assert_eq!(s.messages[0].text, "здарова");
    // 2001-epoch 813179253.731912 = unix 1791486453.731912 = 2026-10-08T19:07:33.731912Z
    assert_eq!(s.messages[0].created_at.to_rfc3339(), "2026-10-08T19:07:33.731912+00:00");
    assert!(s.id.to_string().chars().all(|c| !c.is_ascii_lowercase()), "uppercase ids kept");
    assert!(matches!(&s.messages[3].parts[0], Part::Text { markdown } if markdown.contains("Sync")));

    let f = store.load(list.iter().find(|m| m.title == "Кратко о заметке").unwrap().id).unwrap();
    assert!(matches!(&f.context, ChatContext::File { name, .. } if name == "План"));
    assert!(matches!(&f.messages[0].parts[0], Part::Summary { compacted: 0, text } if text.starts_with("• Обсуждали")));

    let other = store.list(Path::new("/Users/test/Vault"));
    assert_eq!(other.len(), 2);
    assert!(other.iter().any(|m| matches!(&m.context, ChatContext::Folder { file_count: 12, .. })));
    assert!(other.iter().any(|m| matches!(&m.context, ChatContext::Selection { file_name } if file_name == "Заметка.md")));

    // Idempotent re-run.
    let r2 = store.import_v1(&src).unwrap();
    assert_eq!((r2.imported, r2.skipped), (0, 4));
    assert_eq!(fingerprint(&src), before);

    // Files: one per session, ISO dates, v2.
    store.flush();
    let raw = std::fs::read_to_string(d.path().join(format!("chats/{}.json", s.id))).unwrap();
    assert!(raw.contains("\"v\":2") && raw.contains("\"createdAt\":\"2026-10-08T19:07:33.731912Z\""), "{raw}");
}

#[test]
fn import_1_0_x_without_vault_path_is_hidden_like_1_x() {
    let d = tempfile::tempdir().unwrap();
    let src = staged(d.path(), "chats-1.0.x.json");
    let store = SessionStore::open(&d.path().join("chats"));
    assert_eq!(store.import_v1(&src).unwrap().imported, 2);
    assert!(store.list(Path::new("/Users/test/Vault")).is_empty());
    store.flush();
    // Reopen: the index survives.
    let again = SessionStore::open(&d.path().join("chats"));
    assert_eq!(again.import_v1(&src).unwrap().skipped, 2);
}

#[test]
fn undecodable_imports_nothing_and_keeps_the_file() {
    let d = tempfile::tempdir().unwrap();
    let src = staged(d.path(), "chats-undecodable.json");
    let before = fingerprint(&src);
    let store = SessionStore::open(&d.path().join("chats"));
    assert!(matches!(store.import_v1(&src), Err(StoreError::Undecodable(_))));
    assert_eq!(fingerprint(&src), before);
    assert!(d.path().join("chats/index.json").exists(), "migration guard set → toast once");
    assert_eq!(std::fs::read(d.path().join("chats/chats.v1-undecodable.json")).unwrap(), std::fs::read(&src).unwrap());
    assert!(store.list(Path::new("/Users/test/Vault")).is_empty());
}

#[test]
fn missing_chats_json_is_a_clean_empty_import() {
    let d = tempfile::tempdir().unwrap();
    let store = SessionStore::open(&d.path().join("chats"));
    assert_eq!(store.import_v1(&d.path().join("chats.json")).unwrap().total, 0);
    assert!(!d.path().join("chats.json").exists());
}

#[test]
fn per_session_files_atomic_broken_file_never_overwritten() {
    let d = tempfile::tempdir().unwrap();
    let dir = d.path().join("chats");
    let store = SessionStore::open(&dir);
    let vault = Path::new("/v");
    let a = store.create(vault, ChatContext::Vault);
    let b = store.create(vault, ChatContext::Vault);
    store.append(a, Message::user("первый", vec![])).unwrap();
    store.flush();
    let b_path = dir.join(format!("{b}.json"));
    let b_bytes = std::fs::read(&b_path).unwrap();
    store.append(a, Message::user("второй", vec![])).unwrap();
    store.flush();
    assert_eq!(std::fs::read(&b_path).unwrap(), b_bytes, "only the changed session is written");
    // No temp files left behind.
    assert!(std::fs::read_dir(&dir).unwrap().flatten().all(|e| !e.file_name().to_string_lossy().ends_with(".tmp")));

    // Corrupt a: a fresh store refuses to load or overwrite it.
    let a_path = dir.join(format!("{a}.json"));
    std::fs::write(&a_path, b"{ broken").unwrap();
    drop(store);
    let s2 = SessionStore::open(&dir);
    assert!(matches!(s2.load(a), Err(StoreError::Undecodable(_))));
    assert!(s2.append(a, Message::user("x", vec![])).is_err());
    s2.flush();
    assert_eq!(std::fs::read(&a_path).unwrap(), b"{ broken");
    // Index rebuilt from files when missing.
    std::fs::remove_file(dir.join("index.json")).unwrap();
    let s3 = SessionStore::open(&dir);
    assert!(s3.meta(b).is_some());
}

#[test]
fn rename_pin_truncate_search_events() {
    let d = tempfile::tempdir().unwrap();
    let store = SessionStore::open(&d.path().join("chats"));
    let events = Arc::new(std::sync::Mutex::new(Vec::new()));
    let e2 = events.clone();
    let _sub = store.subscribe(Arc::new(move |e: &StoreEvent| e2.lock().unwrap().push(e.clone())));
    let vault = Path::new("/v");
    let s = store.create(vault, ChatContext::Vault);
    let m1 = Message::user("Где бюджет на ноябрь?", vec![]);
    let m1id = m1.id;
    store.append(s, m1).unwrap();
    let mut a = Message::assistant();
    a.text = "Бюджет в [План](План.md).".into();
    store.append(s, a).unwrap();
    store.append(s, Message::user("спасибо", vec![])).unwrap();
    assert_eq!(store.meta(s).unwrap().title, "Где бюджет на ноябрь?");
    store.rename(s, "Бюджет");
    store.set_pinned(s, true);
    let m = store.meta(s).unwrap();
    assert_eq!((m.title.as_str(), m.pinned, m.message_count), ("Бюджет", true, 3));
    let hits = store.search(vault, "план.md", &CancelToken::new());
    assert_eq!(hits.len(), 1);
    assert!(hits[0].snippet.contains("План"));
    let removed = store.truncate_after(s, m1id);
    assert_eq!(removed.len(), 2);
    assert_eq!(store.load(s).unwrap().messages.len(), 1);
    store.delete(s);
    assert!(store.list(vault).is_empty());
    let ev = events.lock().unwrap();
    assert!(ev.contains(&StoreEvent::Removed(s)));
    assert!(ev.iter().filter(|e| **e == StoreEvent::Changed(s)).count() >= 5);
}

#[test]
fn save_500_message_chat_under_20ms_on_worker() {
    let d = tempfile::tempdir().unwrap();
    let dir = d.path().join("chats");
    let store = SessionStore::open(&dir);
    let mut s = Session::new(Some("/v".into()), ChatContext::Vault);
    for i in 0..500 {
        let mut m = if i % 2 == 0 { Message::user(format!("вопрос {i}"), vec![]) } else { Message::assistant() };
        if m.role == Role::Assistant {
            m.text = "Ответ с [ссылкой](Work/W/Meetings/Синк.md) и таблицей\n\n| a | b |\n|---|---|\n| 1 | 2 |\n".repeat(4);
            m.parts.push(Part::Text { markdown: m.text.clone() });
        }
        s.messages.push(m);
    }
    let id = s.id;
    store.insert(s);
    store.flush();
    // Measure the writer's encode + atomic write of one changed 500-message session.
    let mut worst = Duration::ZERO;
    for _ in 0..10 {
        store.rename(id, "x");
        let t = Instant::now();
        store.flush();
        worst = worst.max(t.elapsed());
    }
    eprintln!("500-message session save (encode + atomic write), worst of 10: {worst:?}");
    assert!(worst <= Duration::from_millis(20), "{worst:?}");
}

#[test]
fn fold_delta_under_1ms() {
    let mut f = MessageFolder::new(Message::assistant());
    let chunk = "слово ".repeat(4);
    let mut worst = Duration::ZERO;
    for i in 0..4000 {
        let ev = if i % 500 == 0 { AgentEvent::ReasoningDelta("думаю ".into()) } else { AgentEvent::TextDelta(chunk.clone()) };
        let t = Instant::now();
        let d = f.apply(&ev).unwrap();
        worst = worst.max(t.elapsed());
        assert_eq!(d.generation, i + 1);
    }
    eprintln!("fold worst of 4000 deltas: {worst:?}");
    assert!(worst <= Duration::from_millis(1), "{worst:?}");
}
