//! Rust ↔ JS bridge of the CodeMirror editor: `WebEditorController` (Swift → JS commands, epoch
//! bookkeeping) and the pure halves of `WebEditorView.Coordinator` (`docAction`, `decodeImage`,
//! message parsing), ported from `EditorFeature/Sources/WebEditorView.swift:9-90,250-315`.
//! The epoch machinery is ported as a unit (spec 05 §5.1) — do not simplify it.
//!
//! 2.0 additions (ARCHITECTURE §6.12): `sageSetSpellcheck`, `askChat`, and the cheap switch
//! pull `sageDocState()` (text only when the JS debounce holds unsent edits, plus the send
//! sequence so a tail dropped by the epoch filter is detected and re-fetched — PORTING_NOTES).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use kit_ui::appkit::webview::{JsCompletion, WebViewController};
use serde_json::Value;

/// Where JS commands go. The real target is the shared `WKWebView`; tests record the calls.
pub trait JsTarget {
    fn eval(&self, js: &str, done: Option<JsCompletion>);
}

impl JsTarget for WebViewController {
    fn eval(&self, js: &str, done: Option<JsCompletion>) {
        self.evaluate_js(js, done);
    }
}

/// `WebEditorController`: the Rust → JS command bridge of the one shared web view.
#[derive(Default)]
pub struct EditorBridge {
    target: RefCell<Option<Rc<dyn JsTarget>>>,
    ready: Cell<bool>,
    /// Document generation: grows on `set_doc`/`begin_switch`; `doc` messages carrying another
    /// generation are dropped (anti-overwrite).
    epoch: Cell<i64>,
    /// Epoch of the LAST real push into the web view (`set_doc`) — JS `currentEpoch` equals this.
    last_pushed_epoch: Cell<i64>,
    /// Highest JS send sequence (`doc.seq`) applied on the Rust side (2.0, see module docs).
    applied_seq: Cell<i64>,
    selected_text: RefCell<String>,
}

impl EditorBridge {
    pub fn new() -> EditorBridge {
        EditorBridge::default()
    }

    pub fn set_target(&self, t: Rc<dyn JsTarget>) {
        *self.target.borrow_mut() = Some(t);
    }

    /// The web view finished its cold start (`ready` message or the 0.4 s fallback).
    pub fn mark_ready(&self) {
        self.ready.set(true);
    }

    pub fn is_ready(&self) -> bool {
        self.ready.get()
    }

    pub fn epoch(&self) -> i64 {
        self.epoch.get()
    }

    pub fn last_pushed_epoch(&self) -> i64 {
        self.last_pushed_epoch.get()
    }

    pub fn applied_seq(&self) -> i64 {
        self.applied_seq.get()
    }

    pub fn note_applied_seq(&self, seq: Option<i64>) {
        if let Some(s) = seq
            && s > self.applied_seq.get()
        {
            self.applied_seq.set(s);
        }
    }

    pub fn selected_text(&self) -> String {
        self.selected_text.borrow().clone()
    }

    pub fn set_selected_text(&self, s: &str) {
        let mut cur = self.selected_text.borrow_mut();
        cur.clear();
        cur.push_str(s);
    }

    fn target_if_ready(&self) -> Option<Rc<dyn JsTarget>> {
        if !self.ready.get() {
            return None;
        }
        self.target.borrow().clone()
    }

    fn run(&self, js: &str) {
        if let Some(t) = self.target_if_ready() {
            t.eval(js, None);
        }
    }

    /// `setDoc`: new epoch, pushes `sageSetDoc(md, epoch)` (fresh undo history in JS).
    pub fn set_doc(&self, text: &str) {
        let mut js = String::with_capacity(text.len() + text.len() / 16 + 48);
        js.push_str("window.sageSetDoc(");
        push_js_string(&mut js, text);
        js.push(',');
        self.set_doc_prepared(js);
    }

    /// [`EditorBridge::set_doc`] with the call prefix `window.sageSetDoc(<literal>,` already built
    /// (off main, see [`set_doc_prefix`]); only the epoch is appended here.
    pub fn set_doc_prepared(&self, mut prefix: String) {
        self.epoch.set(self.epoch.get() + 1);
        self.last_pushed_epoch.set(self.epoch.get());
        use std::fmt::Write;
        let _ = write!(prefix, "{})", self.epoch.get());
        self.run(&prefix);
    }

    /// Raises the generation immediately when switching notes so tail messages of the previous
    /// document are dropped before the new one loads.
    pub fn begin_switch(&self) {
        self.epoch.set(self.epoch.get() + 1);
    }

    /// `sageDocState()` (2.0): the pending JS tail for the CURRENT document, if any.
    /// `done(Some(text))` = unsent edits to adopt; `done(None)` = nothing to adopt (or not ready).
    /// When a sent tail was dropped by the epoch filter (`seq` ahead of what Rust applied), falls
    /// back to the full `sageGetDoc` pull (Swift's path).
    pub fn take_pending_doc(self: &Rc<Self>, done: impl FnOnce(Option<String>) + 'static) {
        let Some(t) = self.target_if_ready() else {
            done(None);
            return;
        };
        let me = Rc::downgrade(self);
        t.eval(
            "window.sageDocState && window.sageDocState()",
            Some(Box::new(move |res| {
                let Some(me) = me.upgrade() else { return done(None) };
                match pending_state(res.ok().as_ref(), me.last_pushed_epoch(), me.applied_seq()) {
                    PendingState::Text { text, seq } => {
                        me.note_applied_seq(Some(seq));
                        done(Some(text));
                    }
                    PendingState::UpToDate => done(None),
                    PendingState::Refetch => me.fetch_doc(done),
                    PendingState::Foreign => done(None),
                }
            })),
        );
    }

    /// `fetchDoc`: pulls the live JS buffer (bypassing the JS debounce). Accepted ONLY when its
    /// epoch matches the last push; `None` when not ready or rejected.
    pub fn fetch_doc(self: &Rc<Self>, done: impl FnOnce(Option<String>) + 'static) {
        let Some(t) = self.target_if_ready() else {
            done(None);
            return;
        };
        let me = Rc::downgrade(self);
        t.eval(
            "window.sageGetDoc && window.sageGetDoc()",
            Some(Box::new(move |res| {
                let res = res.ok();
                let last = me.upgrade().map(|c| c.last_pushed_epoch()).unwrap_or(-1);
                let text = accept_fetched(res.as_ref(), last);
                if text.is_some()
                    && let Some(me) = me.upgrade()
                {
                    me.note_applied_seq(res.as_ref().and_then(|v| v.get("seq")).and_then(Value::as_i64));
                }
                done(text);
            })),
        );
    }

    pub fn set_mode(&self, preview: bool) {
        self.run(if preview { "window.sageSetMode('preview')" } else { "window.sageSetMode('markdown')" });
    }

    pub fn set_theme(&self, json: &str) {
        self.call1("sageSetTheme", json);
    }

    /// Localized labels of the in-web UI (slash menu, «В чат», «Свойства»).
    pub fn set_strings(&self, json: &str) {
        self.call1("sageSetStrings", json);
    }

    /// 2.0: `sage.gen.spell` applied to the CodeMirror content (1.1.0 ignored the setting).
    pub fn set_spellcheck(&self, on: bool) {
        self.run(if on { "window.sageSetSpellcheck(true)" } else { "window.sageSetSpellcheck(false)" });
    }

    pub fn scroll_to_heading(&self, text: &str) {
        self.call1("sageScrollToHeading", text);
    }

    pub fn mark_selection(&self) {
        self.run("window.sageMarkSelection()");
    }

    pub fn clear_mark(&self) {
        self.run("window.sageClearMark()");
    }

    pub fn replace_selection(&self, text: &str) {
        self.call1("sageReplaceSelection", text);
    }

    pub fn insert_at_cursor(&self, text: &str) {
        self.call1("sageInsertAtCursor", text);
    }

    /// A ready markdown string (link built in Rust) — replaces the selection / inserts at the caret.
    pub fn insert_text(&self, text: &str) {
        self.call1("sageInsertText", text);
    }

    pub fn insert_image(&self, rel: &str) {
        self.call1("sageInsertImage", rel);
    }

    /// Send the JS document now (bypassing its debounce) — critical edits (image insert).
    pub fn flush_doc(&self) {
        self.run("window.sageFlushDoc()");
    }

    pub fn insert_link(&self, title: &str, path: &str) {
        let mut js = String::from("window.sageInsertLink(");
        push_js_string(&mut js, title);
        js.push(',');
        push_js_string(&mut js, path);
        js.push(')');
        self.run(&js);
    }

    pub fn set_base_folder(&self, path: &str) {
        self.call1("sageSetBase", path);
    }

    pub fn focus(&self) {
        self.run("window.sageFocus()");
    }

    /// ⌘L from the menu while the web view is not focused: same path as the JS key binding.
    pub fn ask_chat(&self) {
        self.run("window.sageAskChat && window.sageAskChat()");
    }

    fn call1(&self, func: &str, arg: &str) {
        if !self.ready.get() {
            return;
        }
        let mut js = String::with_capacity(arg.len() + func.len() + 16);
        js.push_str("window.");
        js.push_str(func);
        js.push('(');
        push_js_string(&mut js, arg);
        js.push(')');
        self.run(&js);
    }
}

/// `window.sageSetDoc(<literal>,` — built on a worker so the main thread only appends the epoch.
pub fn set_doc_prefix(text: &str) -> String {
    let mut js = String::with_capacity(text.len() + text.len() / 16 + 48);
    js.push_str("window.sageSetDoc(");
    push_js_string(&mut js, text);
    js.push(',');
    js
}

/// Appends `s` as a JS string literal, byte-identical to [`kit_ui::appkit::webview::js_string`]
/// (Swift `jsString`: JSON escaping + `/` → `\/`) in one pass without intermediate copies.
pub fn push_js_string(out: &mut String, s: &str) {
    out.reserve(s.len() + 2);
    out.push('"');
    let bytes = s.as_bytes();
    let mut start = 0;
    for (i, &b) in bytes.iter().enumerate() {
        let esc: &str = match b {
            b'"' => "\\\"",
            b'\\' => "\\\\",
            b'/' => "\\/",
            b'\n' => "\\n",
            b'\r' => "\\r",
            b'\t' => "\\t",
            0x08 => "\\b",
            0x0c => "\\f",
            0..=0x1f => "",
            _ => continue,
        };
        out.push_str(&s[start..i]);
        if esc.is_empty() {
            use std::fmt::Write;
            let _ = write!(out, "\\u{:04x}", b);
        } else {
            out.push_str(esc);
        }
        start = i + 1;
    }
    out.push_str(&s[start..]);
    out.push('"');
}

/// `acceptFetched`: pure validation of a `sageGetDoc` answer.
pub fn accept_fetched(res: Option<&Value>, last_pushed_epoch: i64) -> Option<String> {
    let dict = res?.as_object()?;
    let text = dict.get("text")?.as_str()?;
    let epoch = dict.get("epoch")?.as_i64()?;
    (epoch == last_pushed_epoch).then(|| text.to_owned())
}

/// Decision on a `sageDocState()` answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PendingState {
    /// Unsent edits of the current document.
    Text { text: String, seq: i64 },
    /// Everything JS sent was applied and nothing is pending.
    UpToDate,
    /// A sent tail was not applied (dropped by the epoch filter): pull the full buffer.
    Refetch,
    /// Another document / not ready / garbage: nothing to adopt.
    Foreign,
}

pub fn pending_state(res: Option<&Value>, last_pushed_epoch: i64, applied_seq: i64) -> PendingState {
    let Some(dict) = res.and_then(Value::as_object) else { return PendingState::Foreign };
    let (Some(epoch), Some(seq)) = (dict.get("epoch").and_then(Value::as_i64), dict.get("seq").and_then(Value::as_i64)) else {
        return PendingState::Foreign;
    };
    if epoch != last_pushed_epoch {
        return PendingState::Foreign;
    }
    match dict.get("text").and_then(Value::as_str) {
        Some(t) => PendingState::Text { text: t.to_owned(), seq },
        None if seq > applied_seq => PendingState::Refetch,
        None => PendingState::UpToDate,
    }
}

/// `Coordinator.DocAction`: the pure decision for an incoming `doc` message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DocAction {
    Ignore,
    Apply { text: String, flush: bool },
}

/// Accept the edit ONLY when its generation matches the current one; else it is the tail of the
/// previous file.
pub fn doc_action(incoming_epoch: Option<i64>, current_epoch: i64, text: Option<&str>, flush: bool) -> DocAction {
    match (incoming_epoch, text) {
        (Some(e), Some(t)) if e == current_epoch => DocAction::Apply { text: t.to_owned(), flush },
        _ => DocAction::Ignore,
    }
}

/// `Coordinator.decodeImage`: base64 → (bytes, ext); invalid base64 → None; ext defaults to png.
pub fn decode_image(body: &Value) -> Option<(Vec<u8>, String)> {
    let b64 = body.get("b64")?.as_str()?;
    let data = base64_decode(b64)?;
    let ext = body.get("ext").and_then(Value::as_str).unwrap_or("png").to_owned();
    Some((data, ext))
}

/// Strict RFC 4648 base64 (Foundation `Data(base64Encoded:)` without options: no whitespace,
/// padding required to a multiple of 4).
pub fn base64_decode(s: &str) -> Option<Vec<u8>> {
    fn val(c: u8) -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => (c - b'A') as u32,
            b'a'..=b'z' => (c - b'a' + 26) as u32,
            b'0'..=b'9' => (c - b'0' + 52) as u32,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        })
    }
    let b = s.as_bytes();
    if !b.len().is_multiple_of(4) {
        return None;
    }
    let mut out = Vec::with_capacity(b.len() / 4 * 3);
    for (ci, chunk) in b.chunks(4).enumerate() {
        let last = ci == b.len() / 4 - 1;
        let pad = chunk.iter().rev().take_while(|&&c| c == b'=').count();
        if pad > 2 || (pad > 0 && !last) {
            return None;
        }
        let mut n: u32 = 0;
        for &c in &chunk[..4 - pad] {
            n = (n << 6) | val(c)?;
        }
        n <<= 6 * pad as u32;
        let bytes = [(n >> 16) as u8, (n >> 8) as u8, n as u8];
        out.extend_from_slice(&bytes[..3 - pad]);
    }
    Some(out)
}

/// One message from `window.webkit.messageHandlers.sage` (`WebEditorView.swift:266-315` + 2.0 `askChat`).
#[derive(Clone, Debug, PartialEq)]
pub enum JsMessage {
    Ready,
    Doc { text: Option<String>, epoch: Option<i64>, flush: bool, seq: Option<i64> },
    Selection(String),
    OpenLink(String),
    RequestAi { selection: Option<String> },
    RequestLink { rect: Option<LinkRect> },
    Escape,
    InsertImage(Option<(Vec<u8>, String)>),
    /// 2.0 «Спросить в чате»: quote text + 1-based line range (empty text = no quote).
    AskChat { text: String, from_line: u32, to_line: u32 },
    Unknown,
}

/// Caret/selection anchor of `requestLink` (client coordinates, Swift `CGRect(x:left, y:top, w:1, h:max(1, bottom-top))`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LinkRect {
    pub x: f64,
    pub y: f64,
    pub height: f64,
}

impl JsMessage {
    pub fn parse(body: Value) -> JsMessage {
        let Some(ty) = body.get("type").and_then(Value::as_str) else { return JsMessage::Unknown };
        let str_of = |k: &str| body.get(k).and_then(Value::as_str).map(str::to_owned);
        match ty {
            "ready" => JsMessage::Ready,
            "doc" => JsMessage::Doc {
                // Swift `as? Int`: an integral NSNumber.
                epoch: body.get("epoch").and_then(Value::as_i64),
                flush: body.get("flush").and_then(Value::as_bool) == Some(true),
                seq: body.get("seq").and_then(Value::as_i64),
                text: match body {
                    Value::Object(mut m) => match m.remove("text") {
                        Some(Value::String(s)) => Some(s),
                        _ => None,
                    },
                    _ => None,
                },
            },
            "selection" => JsMessage::Selection(str_of("text").unwrap_or_default()),
            "openLink" => match str_of("href") {
                Some(h) => JsMessage::OpenLink(h),
                None => JsMessage::Unknown,
            },
            "requestAI" => JsMessage::RequestAi { selection: str_of("selection") },
            "requestLink" => {
                let rect = body.get("rect").and_then(|r| {
                    let n = |k: &str| r.get(k).and_then(Value::as_f64);
                    let (left, top, bottom) = (n("left")?, n("top")?, n("bottom")?);
                    Some(LinkRect { x: left, y: top, height: (bottom - top).max(1.0) })
                });
                JsMessage::RequestLink { rect }
            }
            "escape" => JsMessage::Escape,
            "insertImage" => JsMessage::InsertImage(decode_image(&body)),
            "askChat" => {
                let line = |k: &str| body.get(k).and_then(Value::as_u64).map(|v| v.min(u32::MAX as u64) as u32).unwrap_or(1);
                JsMessage::AskChat { text: str_of("text").unwrap_or_default(), from_line: line("fromLine"), to_line: line("toLine") }
            }
            _ => JsMessage::Unknown,
        }
    }
}

#[cfg(test)]
mod tests {
    //! `WebEditorTests.swift` (11) + 2.0 additions.
    use super::*;
    use serde_json::json;

    /// Records every evaluated JS string.
    #[derive(Default)]
    pub(crate) struct Recorder {
        pub calls: RefCell<Vec<String>>,
    }

    impl JsTarget for Recorder {
        fn eval(&self, js: &str, _done: Option<JsCompletion>) {
            self.calls.borrow_mut().push(js.to_owned());
        }
    }

    #[test]
    fn set_doc_raises_epoch() {
        let c = EditorBridge::new();
        assert_eq!(c.epoch(), 0);
        c.set_doc("a");
        assert_eq!(c.epoch(), 1);
        c.set_doc("b");
        assert_eq!(c.epoch(), 2);
    }

    #[test]
    fn begin_switch_raises_epoch_without_send() {
        let c = EditorBridge::new();
        let r = Rc::new(Recorder::default());
        c.set_target(r.clone());
        c.mark_ready();
        c.begin_switch();
        assert_eq!(c.epoch(), 1);
        assert!(r.calls.borrow().is_empty());
    }

    #[test]
    fn set_doc_updates_last_pushed_epoch_but_begin_switch_does_not() {
        let c = EditorBridge::new();
        c.set_doc("a");
        assert_eq!(c.last_pushed_epoch(), c.epoch());
        c.begin_switch();
        assert_eq!(c.epoch(), 2);
        assert_eq!(c.last_pushed_epoch(), 1);
        c.set_doc("b");
        assert_eq!(c.last_pushed_epoch(), c.epoch());
    }

    #[test]
    fn accept_fetched_matching_epoch_returns_text() {
        assert_eq!(accept_fetched(Some(&json!({"text": "буфер", "epoch": 3})), 3).as_deref(), Some("буфер"));
    }

    #[test]
    fn accept_fetched_stale_or_garbage_returns_none() {
        assert_eq!(accept_fetched(Some(&json!({"text": "x", "epoch": 2})), 3), None);
        assert_eq!(accept_fetched(Some(&json!({"text": "x"})), 0), None);
        assert_eq!(accept_fetched(Some(&Value::Null), 0), None);
        assert_eq!(accept_fetched(None, 0), None);
    }

    #[test]
    fn doc_action_matching_epoch_applies() {
        assert_eq!(doc_action(Some(5), 5, Some("hi"), false), DocAction::Apply { text: "hi".into(), flush: false });
    }

    #[test]
    fn doc_action_stale_epoch_ignored() {
        assert_eq!(doc_action(Some(4), 5, Some("hi"), false), DocAction::Ignore);
    }

    #[test]
    fn doc_action_nil_epoch_or_text_ignored() {
        assert_eq!(doc_action(None, 5, Some("hi"), false), DocAction::Ignore);
        assert_eq!(doc_action(Some(5), 5, None, false), DocAction::Ignore);
    }

    #[test]
    fn doc_action_flush_propagates() {
        assert_eq!(doc_action(Some(3), 3, Some("x"), true), DocAction::Apply { text: "x".into(), flush: true });
    }

    #[test]
    fn decode_image_valid_base64() {
        let out = decode_image(&json!({"b64": "AQIDBA==", "ext": "jpg"})).unwrap();
        assert_eq!(out, (vec![1, 2, 3, 4], "jpg".to_owned()));
    }

    #[test]
    fn decode_image_defaults_ext_to_png() {
        assert_eq!(decode_image(&json!({"b64": "CQ=="})).unwrap().1, "png");
    }

    #[test]
    fn decode_image_invalid_returns_none() {
        assert_eq!(decode_image(&json!({"b64": "не base64!!!"})), None);
        assert_eq!(decode_image(&json!({})), None);
    }

    #[test]
    fn base64_round_trips_all_paddings() {
        assert_eq!(base64_decode("").unwrap(), b"");
        assert_eq!(base64_decode("Zg==").unwrap(), b"f");
        assert_eq!(base64_decode("Zm8=").unwrap(), b"fo");
        assert_eq!(base64_decode("Zm9v").unwrap(), b"foo");
        assert_eq!(base64_decode("+/+/").unwrap(), vec![0xfb, 0xff, 0xbf]);
        assert_eq!(base64_decode("Zg=a"), None);
        assert_eq!(base64_decode("Zg==Zg=="), None);
        assert_eq!(base64_decode("Zg"), None);
    }

    #[test]
    fn push_js_string_matches_kit_js_string() {
        let cases = ["", "a\"b\n", "Привет", "a/b", "tab\there\r\u{1}\u{1f}\u{8}\u{c}", "\\", "emoji 🎉 / \"q\" </script>", "\u{2028}"];
        for s in cases {
            let mut out = String::new();
            push_js_string(&mut out, s);
            assert_eq!(out, kit_ui::appkit::webview::js_string(s), "{s:?}");
        }
    }

    #[test]
    fn set_doc_prepared_equals_set_doc() {
        let a = EditorBridge::new();
        let ra = Rc::new(Recorder::default());
        a.set_target(ra.clone());
        a.mark_ready();
        a.set_doc("x / y");
        let b = EditorBridge::new();
        let rb = Rc::new(Recorder::default());
        b.set_target(rb.clone());
        b.mark_ready();
        b.set_doc_prepared(set_doc_prefix("x / y"));
        assert_eq!(*ra.calls.borrow(), *rb.calls.borrow());
        assert_eq!(ra.calls.borrow()[0], r#"window.sageSetDoc("x \/ y",1)"#);
    }

    #[test]
    fn commands_are_dropped_until_ready() {
        let c = EditorBridge::new();
        let r = Rc::new(Recorder::default());
        c.set_target(r.clone());
        c.set_theme("{}");
        c.set_spellcheck(true);
        assert!(r.calls.borrow().is_empty());
        c.mark_ready();
        c.set_spellcheck(true);
        c.set_spellcheck(false);
        assert_eq!(*r.calls.borrow(), vec!["window.sageSetSpellcheck(true)", "window.sageSetSpellcheck(false)"]);
    }

    #[test]
    fn pending_state_decisions() {
        let p = |v: Value, last, applied| pending_state(Some(&v), last, applied);
        assert_eq!(p(json!({"epoch": 2, "seq": 9, "text": "tail"}), 2, 3), PendingState::Text { text: "tail".into(), seq: 9 });
        assert_eq!(p(json!({"epoch": 2, "seq": 9}), 2, 9), PendingState::UpToDate);
        assert_eq!(p(json!({"epoch": 2, "seq": 9, "text": null}), 2, 8), PendingState::Refetch);
        assert_eq!(p(json!({"epoch": 1, "seq": 9, "text": "x"}), 2, 0), PendingState::Foreign);
        assert_eq!(pending_state(None, 2, 0), PendingState::Foreign);
    }

    #[test]
    fn parses_bridge_messages() {
        assert_eq!(JsMessage::parse(json!({"type": "ready"})), JsMessage::Ready);
        assert_eq!(
            JsMessage::parse(json!({"type": "doc", "text": "t", "epoch": 4, "seq": 7})),
            JsMessage::Doc { text: Some("t".into()), epoch: Some(4), flush: false, seq: Some(7) }
        );
        assert_eq!(
            JsMessage::parse(json!({"type": "askChat", "text": "q", "fromLine": 12, "toLine": 18})),
            JsMessage::AskChat { text: "q".into(), from_line: 12, to_line: 18 }
        );
        assert_eq!(
            JsMessage::parse(json!({"type": "requestLink", "rect": {"left": 10.0, "top": 20.0, "bottom": 20.0}})),
            JsMessage::RequestLink { rect: Some(LinkRect { x: 10.0, y: 20.0, height: 1.0 }) }
        );
        assert_eq!(JsMessage::parse(json!({"type": "requestLink", "rect": null})), JsMessage::RequestLink { rect: None });
        assert_eq!(JsMessage::parse(json!({"type": "openLink"})), JsMessage::Unknown);
        assert_eq!(JsMessage::parse(json!({"x": 1})), JsMessage::Unknown);
    }
}
