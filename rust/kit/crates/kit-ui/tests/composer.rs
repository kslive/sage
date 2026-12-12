//! `ComposerField` against the SwiftUI probes (`sage-rs-lab/KitExtract/composer-probe`): heights
//! of `TextField(axis: .vertical).lineLimit(lo...hi)` per font, growth 1 → limit then internal
//! scroll, ↩/⇧↩/⌥↩/⌃↩/Esc semantics, key interception, token pills (insert, delete as one unit,
//! copy/paste, value round-trip, undo), the IME marked-text guard, caret rect, focus/disabled,
//! and the main-thread cost of a height change. Offscreen, never-shown window, never key or
//! active (`TestWindow::set_key_for_test` fakes `isKeyWindow`); private pasteboards only.

#[path = "support/fonts.rs"]
mod fonts;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;

use kit_ui::appkit::composer::{composer_height, query_at_end};
use kit_ui::guard::contained_panics;
use kit_ui::prelude::*;
use kit_ui::testing::TestWindow;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, Message};
use objc2_app_kit::{
    NSApplication, NSEvent, NSEventModifierFlags, NSEventType, NSForegroundColorAttributeName, NSPasteboard, NSPasteboardTypeString,
    NSStandardKeyBindingResponding, NSTextInputClient, NSTextView, NSView,
};
use objc2_foundation::{NSNotFound, NSPoint, NSRange, NSString};

const WIDTH: f64 = 300.0;

fn ag_lines(k: usize) -> String {
    vec!["Ag"; k].join("\n")
}

/// Probe 2 (`results2.txt`): SwiftUI heights for content of k = [0,1,2,3,4,5,8,10] lines.
const LIMITS: [(usize, usize); 9] = [(1, 1), (1, 2), (1, 3), (1, 4), (1, 5), (1, 6), (1, 8), (2, 4), (3, 8)];
const KS: [usize; 8] = [0, 1, 2, 3, 4, 5, 8, 10];

fn check_table(name: &str, font: Option<&Font>, table: &[[f64; 8]; 9]) {
    for ((lo, hi), row) in LIMITS.iter().zip(table) {
        for (k, want) in KS.iter().zip(row) {
            let v = ComposerValue::plain(ag_lines(*k));
            let got = composer_height(&v, font, WIDTH, *lo..=*hi, None);
            assert_eq!(got, *want, "{name} lineLimit {lo}...{hi}, {k} lines");
        }
    }
}

fn heights_match_swiftui_probe() {
    // SwiftUI `.body` (no `.font`): the text-style body font, leading 0.69.
    check_table(
        "SF 13 .body",
        None,
        &[
            [16.0, 16.0, 16.0, 16.0, 16.0, 16.0, 16.0, 16.0],
            [16.0, 16.0, 32.0, 33.0, 33.0, 33.0, 33.0, 33.0],
            [16.0, 16.0, 32.0, 48.0, 49.0, 49.0, 49.0, 49.0],
            [16.0, 16.0, 32.0, 48.0, 64.0, 66.0, 66.0, 66.0],
            [16.0, 16.0, 32.0, 48.0, 64.0, 80.0, 83.0, 83.0],
            [16.0, 16.0, 32.0, 48.0, 64.0, 80.0, 99.0, 99.0],
            [16.0, 16.0, 32.0, 48.0, 64.0, 80.0, 128.0, 133.0],
            [33.0, 33.0, 33.0, 48.0, 64.0, 66.0, 66.0, 66.0],
            [49.0, 49.0, 49.0, 49.0, 64.0, 80.0, 128.0, 133.0],
        ],
    );
    let geist14 = [
        [18.0, 18.0, 18.0, 18.0, 18.0, 18.0, 18.0, 18.0],
        [18.0, 18.0, 36.0, 36.0, 36.0, 36.0, 36.0, 36.0],
        [18.0, 18.0, 36.0, 54.0, 54.0, 54.0, 54.0, 54.0],
        [18.0, 18.0, 36.0, 54.0, 72.0, 72.0, 72.0, 72.0],
        [18.0, 18.0, 36.0, 54.0, 72.0, 90.0, 90.0, 90.0],
        [18.0, 18.0, 36.0, 54.0, 72.0, 90.0, 108.0, 108.0],
        [18.0, 18.0, 36.0, 54.0, 72.0, 90.0, 144.0, 144.0],
        [36.0, 36.0, 36.0, 54.0, 72.0, 72.0, 72.0, 72.0],
        [54.0, 54.0, 54.0, 54.0, 72.0, 90.0, 144.0, 144.0],
    ];
    check_table("Geist 14", Some(&Font::custom("Geist-Regular", 14.0)), &geist14);
    let p17 = [
        [17.0, 17.0, 17.0, 17.0, 17.0, 17.0, 17.0, 17.0],
        [17.0, 17.0, 34.0, 34.0, 34.0, 34.0, 34.0, 34.0],
        [17.0, 17.0, 34.0, 51.0, 51.0, 51.0, 51.0, 51.0],
        [17.0, 17.0, 34.0, 51.0, 68.0, 68.0, 68.0, 68.0],
        [17.0, 17.0, 34.0, 51.0, 68.0, 85.0, 85.0, 85.0],
        [17.0, 17.0, 34.0, 51.0, 68.0, 85.0, 102.0, 102.0],
        [17.0, 17.0, 34.0, 51.0, 68.0, 85.0, 136.0, 136.0],
        [34.0, 34.0, 34.0, 51.0, 68.0, 68.0, 68.0, 68.0],
        [51.0, 51.0, 51.0, 51.0, 68.0, 85.0, 136.0, 136.0],
    ];
    check_table("SF 14", Some(&Font::system(14.0, FontWeight::Regular)), &p17);
    check_table("Geist 13", Some(&Font::custom("Geist-Regular", 13.0)), &p17);
    // General Sans (Sage's text face, font leading 1.4): only when the kit runs inside the Sage
    // checkout (the face is not a kit fixture).
    let gs = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../Projects/DesignSystem/Resources/Fonts");
    if gs.join("GeneralSans-Regular.otf").exists() {
        kit_ui::font::register_fonts(&gs, &["GeneralSans-Regular.otf"]).expect("General Sans");
        check_table(
            "GeneralSans 14",
            Some(&Font::custom("GeneralSans-Regular", 14.0)),
            &[
                [18.0, 18.0, 18.0, 18.0, 18.0, 18.0, 18.0, 18.0],
                [18.0, 18.0, 34.0, 37.0, 37.0, 37.0, 37.0, 37.0],
                [18.0, 18.0, 34.0, 51.0, 57.0, 57.0, 57.0, 57.0],
                [18.0, 18.0, 34.0, 51.0, 68.0, 76.0, 76.0, 76.0],
                [18.0, 18.0, 34.0, 51.0, 68.0, 85.0, 96.0, 96.0],
                [18.0, 18.0, 34.0, 51.0, 68.0, 85.0, 115.0, 115.0],
                [18.0, 18.0, 34.0, 51.0, 68.0, 85.0, 136.0, 154.0],
                [37.0, 37.0, 37.0, 51.0, 68.0, 76.0, 76.0, 76.0],
                [57.0, 57.0, 57.0, 57.0, 68.0, 85.0, 136.0, 154.0],
            ],
        );
        check_table(
            "GeneralSans 15",
            Some(&Font::custom("GeneralSans-Regular", 15.0)),
            &[
                [21.0, 21.0, 21.0, 21.0, 21.0, 21.0, 21.0, 21.0],
                [21.0, 21.0, 38.0, 44.0, 44.0, 44.0, 44.0, 44.0],
                [21.0, 21.0, 38.0, 57.0, 66.0, 66.0, 66.0, 66.0],
                [21.0, 21.0, 38.0, 57.0, 76.0, 89.0, 89.0, 89.0],
                [21.0, 21.0, 38.0, 57.0, 76.0, 95.0, 111.0, 111.0],
                [21.0, 21.0, 38.0, 57.0, 76.0, 95.0, 134.0, 134.0],
                [21.0, 21.0, 38.0, 57.0, 76.0, 95.0, 152.0, 179.0],
                [44.0, 44.0, 44.0, 57.0, 76.0, 89.0, 89.0, 89.0],
                [66.0, 66.0, 66.0, 66.0, 76.0, 95.0, 152.0, 179.0],
            ],
        );
    }
    // Probe 6: trailing newlines count as a line; wrapping (probe 1/4: 150 chars "word " → 4+
    // lines, 120 × "x" → 3 lines at 300 pt in SF 13).
    let h = |s: &str, hi: usize| composer_height(&ComposerValue::plain(s), None, WIDTH, 1..=hi, None);
    assert_eq!(h("a\n", 4), 32.0);
    assert_eq!(h("a\nb\nc\n", 4), 64.0);
    assert_eq!(h("a\nb\nc\nd\n", 4), 66.0);
    assert_eq!(h("a\nb\nc\nd\n", 8), 80.0);
    assert_eq!(h("a\nb\nc\nd\ne\n", 8), 96.0);
    assert_eq!(h(&"word ".repeat(40), 8), 80.0);
    assert_eq!(h(&("word ".repeat(40) + "\n"), 8), 96.0);
    assert_eq!(h(&"x".repeat(120), 4), 48.0);
    assert_eq!(h("The quick brown fox jumps over the lazy dog and keeps running far away", 4), 32.0);
}

// ---------------------------------------------------------------- live field helpers

struct Live {
    value: State<ComposerValue>,
    focused: State<bool>,
    disabled: State<bool>,
    submits: Rc<Cell<usize>>,
    escapes: Rc<Cell<usize>>,
    keys: Rc<RefCell<Vec<KeyEvent>>>,
    up_presses: Rc<Cell<usize>>,
    controller: ComposerController,
    host: Host,
}

fn live(lines: std::ops::RangeInclusive<usize>, return_key: ReturnKey, font: Option<Font>) -> Live {
    let value = State::new(ComposerValue::default());
    let focused = State::new(false);
    let disabled = State::new(false);
    let submits = Rc::new(Cell::new(0));
    let escapes = Rc::new(Cell::new(0));
    let keys = Rc::new(RefCell::new(Vec::new()));
    let up_presses = Rc::new(Cell::new(0));
    let controller = ComposerController::new();
    let (v, f, d, s, e, k, u, c) = (value.clone(), focused.clone(), disabled.clone(), submits.clone(), escapes.clone(), keys.clone(), up_presses.clone(), controller.clone());
    let host = Host::new(move || {
        let (s, e, k, u) = (s.clone(), e.clone(), k.clone(), u.clone());
        let field = ComposerField::new(v.binding())
            .placeholder("Ask anything")
            .line_limit(lines.clone())
            .return_key(return_key)
            .controller(&c)
            .on_escape(move || e.set(e.get() + 1))
            .on_key(move |ev: &KeyEvent| {
                k.borrow_mut().push(ev.clone());
                // A popover is "open": ↓ belongs to it.
                if ev.key == Some(Key::DownArrow) { KeyPressResult::Handled } else { KeyPressResult::Ignored }
            })
            .on_submit(move || s.set(s.get() + 1))
            .on_key_press(Key::UpArrow, move || {
                u.set(u.get() + 1);
                KeyPressResult::Handled
            })
            .focused(f.binding())
            .disabled(d.get())
            .frame(FrameSpec::new().width(WIDTH));
        let field = match &font {
            Some(font) => field.font(font.clone()),
            None => field,
        };
        VStack::new(views![field, Spacer::min_length(0.0)]).alignment(HAlign::Leading).spacing(0.0).frame(FrameSpec::new().max_width(f64::INFINITY).max_height(f64::INFINITY).alignment(Alignment::TOP_LEADING)).into_view()
    });
    Live { value, focused, disabled, submits, escapes, keys, up_presses, controller, host }
}

fn find_class(v: &NSView, class: &str) -> Option<Retained<NSView>> {
    if v.class().name().to_string_lossy() == class {
        return Some(v.retain());
    }
    v.subviews().iter().find_map(|s| find_class(&s, class))
}

fn field_frame(l: &Live) -> NSRectExt {
    let v = find_class(&l.host.ns_view(), "KitUIComposerHost").expect("composer host view");
    let f = v.frame();
    NSRectExt { y: f.origin.y, w: f.size.width, h: f.size.height, x: f.origin.x }
}

#[derive(Debug)]
struct NSRectExt {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

fn tv(l: &Live) -> Retained<NSTextView> {
    l.controller.text_view().expect("mounted composer")
}

fn clip_y(tv: &NSTextView) -> f64 {
    tv.enclosingScrollView().expect("scroll view").contentView().bounds().origin.y
}

fn key(tv: &NSTextView, code: u16, chars: &str, mods: NSEventModifierFlags) {
    let s = NSString::from_str(chars);
    let wn = tv.window().map(|w| w.windowNumber()).unwrap_or(0);
    let ev = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
        NSEventType::KeyDown,
        NSPoint::ZERO,
        mods,
        0.0,
        wn,
        None,
        &s,
        &s,
        false,
        code,
    )
    .expect("key event");
    tv.keyDown(&ev);
}

fn type_text(tv: &NSTextView, s: &str) {
    let ns = NSString::from_str(s);
    let any: &AnyObject = ns.as_ref();
    // SAFETY: NSString argument, "no replacement" range.
    unsafe { tv.insertText_replacementRange(any, NSRange::new(NSNotFound as usize, 0)) };
}

fn settle(w: &TestWindow) {
    render_now();
    w.pump(0.02);
}

fn select_all(tv: &NSTextView) {
    // SAFETY: plain NSText action, no sender.
    unsafe { tv.selectAll(None) };
}

fn focused_live(lines: std::ops::RangeInclusive<usize>, rk: ReturnKey) -> (Live, TestWindow) {
    let l = live(lines, rk, None);
    let w = TestWindow::new(&l.host, Size::new(340.0, 300.0));
    l.focused.set(true);
    w.set_key_for_test(true);
    settle(&w);
    assert!(l.controller.is_focused(), "the composer took focus in the (fake) key window");
    (l, w)
}

fn assert_no_activation(w: &TestWindow) {
    let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
    assert!(!app.isActive(), "the app was never activated");
    let _ = w;
}

// ---------------------------------------------------------------- cases

fn grows_then_scrolls() {
    let l = live(1..=4, ReturnKey::SwiftUI, None);
    let w = TestWindow::new(&l.host, Size::new(340.0, 300.0));
    settle(&w);
    let mut heights = Vec::new();
    for k in [0, 1, 2, 3, 4, 5, 10] {
        l.value.set(ComposerValue::plain(ag_lines(k)));
        settle(&w);
        let f = field_frame(&l);
        assert_eq!((f.x, f.y, f.w), (0.0, 0.0, WIDTH));
        heights.push(f.h);
    }
    assert_eq!(heights, vec![16.0, 16.0, 32.0, 48.0, 64.0, 66.0, 66.0], "SwiftUI SF 13 lineLimit(1...4) (probe 2)");
    // Typing while focused: grows per line up to the cap, then scrolls to keep the caret visible.
    l.value.set(ComposerValue::default());
    l.focused.set(true);
    w.set_key_for_test(true);
    settle(&w);
    let t = tv(&l);
    let mut typed = Vec::new();
    for k in 1..=7 {
        if k > 1 {
            key(&t, 36, "\r", NSEventModifierFlags::Option); // ⌥↩ = newline
        }
        type_text(&t, &format!("L{k}"));
        settle(&w);
        typed.push((field_frame(&l).h, clip_y(&t)));
    }
    assert_eq!(l.value.get().text, "L1\nL2\nL3\nL4\nL5\nL6\nL7");
    let hs: Vec<f64> = typed.iter().map(|x| x.0).collect();
    assert_eq!(hs, vec![16.0, 32.0, 48.0, 64.0, 66.0, 66.0, 66.0]);
    for (k, (h, y)) in typed.iter().enumerate() {
        if k < 4 {
            assert_eq!(*y, 0.0, "no scroll while the content fits (line {})", k + 1);
        } else {
            // Caret line bottom = field bottom (SwiftUI probe 4: caret at y 50, h 16 in 66).
            assert_eq!(*y, (k as f64 + 1.0) * 16.0 - h, "scrolled to the caret (line {})", k + 1);
        }
    }
    let caret = l.controller.caret_rect().expect("caret");
    assert_eq!((caret.origin.y, caret.size.height), (50.0, 16.0), "caret rect of the last visible line (host coords)");
    // Select all + type: shrinks back to one line, scroll reset.
    select_all(&t);
    type_text(&t, "x");
    settle(&w);
    assert_eq!((field_frame(&l).h, clip_y(&t)), (16.0, 0.0));
    // Undo restores the 7 lines (own undo manager).
    t.undoManager().expect("undo manager").undo();
    settle(&w);
    assert_eq!(l.value.get().text, "L1\nL2\nL3\nL4\nL5\nL6\nL7");
    assert_eq!(field_frame(&l).h, 66.0);
    w.set_key_for_test(false);
    assert_no_activation(&w);
}

fn return_keys_swiftui() {
    let (l, w) = focused_live(1..=8, ReturnKey::SwiftUI);
    let t = tv(&l);
    type_text(&t, "hi");
    settle(&w);
    key(&t, 36, "\r", NSEventModifierFlags::empty());
    assert_eq!((l.submits.get(), l.value.get().text.as_str()), (1, "hi"), "↩ submits");
    key(&t, 36, "\r", NSEventModifierFlags::Shift);
    assert_eq!((l.submits.get(), l.value.get().text.as_str()), (2, "hi"), "⇧↩ submits (SwiftUI)");
    key(&t, 36, "\r", NSEventModifierFlags::Option);
    assert_eq!((l.submits.get(), l.value.get().text.as_str()), (2, "hi\n"), "⌥↩ newline");
    key(&t, 36, "\r", NSEventModifierFlags::Option | NSEventModifierFlags::Shift);
    assert_eq!(l.value.get().text, "hi\n\n", "⇧⌥↩ newline");
    key(&t, 36, "\r", NSEventModifierFlags::Control);
    assert_eq!(l.value.get().text, "hi\n\n\u{2028}", "⌃↩ line separator");
    key(&t, 53, "\u{1b}", NSEventModifierFlags::empty());
    assert_eq!((l.escapes.get(), l.value.get().text.as_str()), (1, "hi\n\n\u{2028}"), "Esc → on_escape only");
    assert!(l.controller.is_focused(), "Esc keeps focus (SwiftUI)");
    // on_key sees keys first; ↓ handled by the "popover" never moves the caret.
    let caret = t.selectedRange();
    key(&t, 125, "\u{F701}", NSEventModifierFlags::empty());
    assert_eq!(t.selectedRange(), caret);
    assert_eq!(l.keys.borrow().last().and_then(|k| k.key), Some(Key::DownArrow));
    // `.on_key_press(.upArrow)` (command path).
    key(&t, 126, "\u{F700}", NSEventModifierFlags::empty());
    assert_eq!((l.up_presses.get(), t.selectedRange()), (1, caret), "on_key_press(↑) handled, caret unmoved");
    // ⇥ moves focus, never inserts a tab.
    key(&t, 48, "\t", NSEventModifierFlags::empty());
    assert!(!l.value.get().text.contains('\t'));
    settle(&w);
    w.set_key_for_test(false);
    assert_no_activation(&w);
}

fn return_keys_shift_newline() {
    let (l, w) = focused_live(1..=8, ReturnKey::ShiftNewline);
    let t = tv(&l);
    type_text(&t, "a");
    key(&t, 36, "\r", NSEventModifierFlags::Shift);
    assert_eq!((l.submits.get(), l.value.get().text.as_str()), (0, "a\n"), "⇧↩ newline");
    key(&t, 36, "\r", NSEventModifierFlags::empty());
    assert_eq!(l.submits.get(), 1, "↩ submits");
    w.set_key_for_test(false);
    assert_no_activation(&w);
}

fn tokens_are_atomic() {
    let (l, w) = focused_live(1..=8, ReturnKey::SwiftUI);
    let t = tv(&l);
    type_text(&t, "see @pla");
    assert_eq!(l.controller.query_before_caret('@').as_deref(), Some("pla"));
    let note = Token::new("n1", "План.md", "note");
    assert!(l.controller.replace_before_caret("@pla".chars().count(), note.clone()));
    type_text(&t, " now");
    settle(&w);
    let v = l.value.get();
    assert_eq!(v.text, "see План.md now");
    assert_eq!(v.tokens, vec![(4..4 + "План.md".len(), note.clone())]);
    assert_eq!(l.controller.query_before_caret('@'), None);
    // One line with a pill keeps the line height.
    assert_eq!(field_frame(&l).h, 16.0, "a pill never grows the line");
    // The pill is one character: ⌫ after it removes it whole.
    t.setSelectedRange(NSRange::new(5, 0));
    key(&t, 51, "\u{7f}", NSEventModifierFlags::empty());
    settle(&w);
    assert_eq!(l.value.get(), ComposerValue::plain("see  now"), "⌫ deleted the whole token");
    t.undoManager().unwrap().undo();
    settle(&w);
    assert_eq!(l.value.get(), v, "undo restores the token");
    // Copy/paste through a private pasteboard: text = labels, tokens restored on paste.
    let pb = NSPasteboard::pasteboardWithUniqueName();
    select_all(&t);
    l.controller.copy_selection_to(&pb);
    // SAFETY: AppKit pasteboard type constant.
    let plain = unsafe { pb.stringForType(NSPasteboardTypeString) }.map(|s| s.to_string());
    assert_eq!(plain.as_deref(), Some("see План.md now"));
    t.setSelectedRange(NSRange::new(t.string().length(), 0));
    type_text(&t, " | ");
    l.controller.paste_from(&pb);
    settle(&w);
    let v2 = l.value.get();
    assert_eq!(v2.text, "see План.md now | see План.md now");
    assert_eq!(v2.tokens.len(), 2, "pasted pill restored: {:?}", v2.tokens);
    assert_eq!(&v2.text[v2.tokens[1].0.clone()], "План.md");
    // Plain-text paste (from another app): no tokens.
    pb.clearContents();
    // SAFETY: AppKit pasteboard type constant.
    unsafe { pb.setString_forType(&NSString::from_str(" @x"), NSPasteboardTypeString) };
    l.controller.paste_from(&pb);
    settle(&w);
    assert_eq!(l.value.get().tokens.len(), 2);
    assert!(l.value.get().text.ends_with(" @x"));
    // SAFETY: plain NSPasteboard message, the unique pasteboard is ours.
    let _: () = unsafe { objc2::msg_send![&*pb, releaseGlobally] };
    // External value with tokens → pills in the editor (one U+FFFC each), same value back.
    let mut ext = ComposerValue::plain("ask ");
    ext.push_token(Token::new("f", "Projects", "folder"));
    ext.push_text(" and ");
    ext.push_token(Token::new("t", "#idea", "tag"));
    l.value.set(ext.clone());
    settle(&w);
    let shown = t.string().to_string();
    assert_eq!(shown, "ask \u{FFFC} and \u{FFFC}");
    assert_eq!(t.selectedRange().location, shown.encode_utf16().count(), "external set puts the caret at the end");
    type_text(&t, "!");
    let mut want = ext.clone();
    want.push_text("!");
    assert_eq!(l.value.get(), want, "round trip through the editor");
    // insert_token at the caret.
    l.controller.insert_token(Token::new("q", "Selection", "quote"));
    assert_eq!(l.value.get().tokens.len(), 3);
    w.set_key_for_test(false);
    assert_no_activation(&w);
}

fn marked_text_guard() {
    let (l, w) = focused_live(1..=8, ReturnKey::SwiftUI);
    let t = tv(&l);
    type_text(&t, "a");
    settle(&w);
    let marked = NSString::from_str("ni");
    let any: &AnyObject = marked.as_ref();
    // SAFETY: IME call with an NSString and valid ranges.
    unsafe { t.setMarkedText_selectedRange_replacementRange(any, NSRange::new(2, 0), NSRange::new(NSNotFound as usize, 0)) };
    assert!(l.controller.is_composing());
    assert_eq!(l.value.get().text, "a", "no binding write while text is marked (SwiftUI writes \"ani\")");
    // A re-render while composing keeps the marked text.
    l.disabled.set(false);
    invalidate();
    settle(&w);
    assert!(t.hasMarkedText() && t.string().to_string() == "ani", "render kept the composition");
    // ↩ while composing belongs to the IME: no submit.
    type_text(&t, "你");
    settle(&w);
    assert!(!l.controller.is_composing());
    assert_eq!(l.value.get().text, "a你");
    assert_eq!(l.submits.get(), 0);
    w.set_key_for_test(false);
    assert_no_activation(&w);
}

fn caret_rect_matches_probe() {
    let (l, w) = focused_live(1..=8, ReturnKey::SwiftUI);
    let empty = l.controller.caret_rect().expect("caret on empty field");
    assert_eq!((empty.origin.x, empty.origin.y, empty.size.height), (0.0, 0.0, 16.0));
    let t = tv(&l);
    type_text(&t, "L1");
    key(&t, 36, "\r", NSEventModifierFlags::Option);
    type_text(&t, "L2");
    settle(&w);
    let c = l.controller.caret_rect().unwrap();
    // SwiftUI probe 4 (SF 13): caret after "L1\nL2" at x 15.08, y 16, h 16 in host coords.
    assert!((c.origin.x - 15.08).abs() < 0.5, "caret x {}", c.origin.x);
    assert_eq!((c.origin.y, c.size.height), (16.0, 16.0));
    w.set_key_for_test(false);
    assert_no_activation(&w);
}

fn focus_and_disabled() {
    let l = live(1..=8, ReturnKey::SwiftUI, None);
    let w = TestWindow::new(&l.host, Size::new(340.0, 300.0));
    l.focused.set(true);
    settle(&w);
    assert!(!l.controller.is_focused(), "no focus in a background window");
    assert!(!w.window().isKeyWindow());
    w.set_key_for_test(true);
    settle(&w);
    assert!(l.controller.is_focused(), "pending focus applied once key");
    l.focused.set(false);
    settle(&w);
    assert!(!l.controller.is_focused(), ".focused = false resigns");
    l.disabled.set(true);
    l.focused.set(true);
    settle(&w);
    assert!(!l.controller.is_focused() && !tv(&l).isEditable(), "disabled: no focus, not editable");
    l.disabled.set(false);
    settle(&w);
    assert!(l.controller.is_focused() && tv(&l).isEditable());
    // Focus changes made by AppKit (click elsewhere) reach the binding.
    w.window().makeFirstResponder(None);
    settle(&w);
    assert!(!l.focused.get());
    w.set_key_for_test(false);
    assert_no_activation(&w);
}

/// Main-thread cost of a height change: one typed newline → binding → re-render (layout +
/// reconcile + native frame) in a host with ~60 other views. Also a plain keystroke.
fn height_change_timing() {
    let value = State::new(ComposerValue::default());
    let focused = State::new(true);
    let c = ComposerController::new();
    let (v, f, cc) = (value.clone(), focused.clone(), c.clone());
    let host = Host::new(move || {
        let rows: Vec<View> = (0..60).map(|i| Text::new(format!("message {i}")).padding(4.0).into_view()).collect();
        VStack::new(views![
            ScrollView::vertical(VStack::new(rows)).frame(FrameSpec::new().height(200.0)),
            ComposerField::new(v.binding()).controller(&cc).focused(f.binding()).padding(9.0),
        ])
        .into_view()
    });
    let w = TestWindow::new(&host, Size::new(400.0, 400.0));
    w.set_key_for_test(true);
    settle(&w);
    let t = c.text_view().unwrap();
    let mut newline = Vec::new();
    let mut keystroke = Vec::new();
    for i in 0..40 {
        let start = Instant::now();
        type_text(&t, "x");
        render_now();
        keystroke.push(start.elapsed().as_secs_f64() * 1000.0);
        let start = Instant::now();
        key(&t, 36, "\r", NSEventModifierFlags::Option);
        render_now();
        newline.push(start.elapsed().as_secs_f64() * 1000.0);
        if i % 7 == 6 {
            value.set(ComposerValue::default());
            settle(&w);
        }
    }
    let stat = |v: &mut Vec<f64>| {
        v.sort_by(f64::total_cmp);
        (v[v.len() / 2], v[v.len() * 9 / 10], v[v.len() - 1])
    };
    let (nm, n90, nmax) = stat(&mut newline);
    let (km, k90, kmax) = stat(&mut keystroke);
    println!("\n  height change (newline + render): median {nm:.3} ms, p90 {n90:.3} ms, max {nmax:.3} ms");
    println!("  keystroke (insert + render): median {km:.3} ms, p90 {k90:.3} ms, max {kmax:.3} ms");
    let budget = if cfg!(debug_assertions) { 12.0 } else { 2.0 };
    assert!(nm <= budget, "height change median {nm:.3} ms > {budget} ms");
    w.set_key_for_test(false);
    assert_no_activation(&w);
}

fn query_parsing() {
    assert_eq!(query_at_end("hello @Pl", '@'), Some("Pl"));
    assert_eq!(query_at_end("/sum", '/'), Some("sum"));
    assert_eq!(query_at_end("a/b", '/'), None);
}

/// `.query_style`: the `@word` typed at the caret gets the style's text colour (layout-manager
/// temporary attribute) and a rounded fill under it; the value never changes; a space, a
/// selection, the style turned off or a pill replacing the word end it.
fn query_styling() {
    let value = State::new(ComposerValue::default());
    let on = State::new(true);
    let focused = State::new(true);
    let c = ComposerController::new();
    let style = QueryStyle { trigger: '@', text: Color::rgb8(255, 0, 0), fill: Color::rgb8(0, 0, 255), corner_radius: 4.0, padding_h: 2.0 };
    let (v, o, f, cc) = (value.clone(), on.clone(), focused.clone(), c.clone());
    let host = Host::new(move || {
        let field = ComposerField::new(v.binding())
            .query_style(o.get().then(|| style.clone()))
            .controller(&cc)
            .focused(f.binding())
            .frame(FrameSpec::new().width(WIDTH));
        VStack::new(views![field, Spacer::min_length(0.0)]).frame(FrameSpec::new().max_width(f64::INFINITY).max_height(f64::INFINITY).alignment(Alignment::TOP_LEADING)).into_view()
    });
    let w = TestWindow::new(&host, Size::new(340.0, 300.0));
    w.set_key_for_test(true);
    settle(&w);
    let t = c.text_view().expect("mounted composer");
    let lm = unsafe { t.layoutManager() }.expect("TextKit 1");
    // SAFETY: AppKit attribute-name constant, index inside the storage, null effective range.
    let colored = |i: usize| unsafe { lm.temporaryAttribute_atCharacterIndex_effectiveRange(NSForegroundColorAttributeName, i, std::ptr::null_mut()) }.is_some();
    // Pixel 1 pt left of the `@` (fill overhang, no glyph there), middle of the line.
    let fill_left_of = |i: usize| {
        settle(&w);
        let g = unsafe { lm.glyphRangeForCharacterRange_actualCharacterRange(NSRange::new(i, 1), std::ptr::null_mut()) };
        let container = unsafe { t.textContainer() }.unwrap();
        let r = lm.boundingRectForGlyphRange_inTextContainer(g, &container);
        let o = t.textContainerOrigin();
        let b = t.bounds();
        let rep = t.bitmapImageRepForCachingDisplayInRect(b).unwrap();
        t.cacheDisplayInRect_toBitmapImageRep(b, &rep);
        let scale = rep.pixelsWide() as f64 / b.size.width;
        let (x, y) = (o.x + r.origin.x - 1.0, o.y + r.origin.y + r.size.height / 2.0);
        let px = rep.colorAtX_y((x * scale) as isize, (y * scale) as isize).unwrap();
        let (mut red, mut green, mut blue, mut alpha) = (0.0, 0.0, 0.0, 0.0);
        // SAFETY: plain out-pointer getter.
        unsafe { px.getRed_green_blue_alpha(&mut red, &mut green, &mut blue, &mut alpha) };
        alpha > 0.9 && blue > 0.8 && red < 0.2 && green < 0.2
    };
    type_text(&t, "see @pla");
    assert_eq!(c.styled_query(), Some(4..8), "the @word before the caret");
    assert!(colored(4) && colored(7) && !colored(2), "query text coloured, the rest not");
    assert!(fill_left_of(4), "rounded fill under the query");
    let (q, caret) = (c.query_rect('@').expect("query rect"), c.caret_rect().expect("caret rect"));
    assert!(q.size.width > 10.0 && (q.origin.x + q.size.width - caret.origin.x).abs() < 1.0 && q.origin.y == caret.origin.y, "query {q:?} ends at the caret {caret:?}");
    assert_eq!(value.get(), ComposerValue::plain("see @pla"), "display only");
    type_text(&t, " ");
    assert_eq!(c.styled_query(), None, "a space ends the query");
    assert!(!colored(5) && !fill_left_of(4), "styling removed");
    type_text(&t, "@x");
    assert_eq!(c.styled_query(), Some(9..11));
    t.setSelectedRange(NSRange::new(6, 0));
    assert_eq!(c.styled_query(), Some(4..6), "follows the caret: «@p» before it");
    t.setSelectedRange(NSRange::new(0, 11));
    assert_eq!(c.styled_query(), None, "no styling with a selection");
    t.setSelectedRange(NSRange::new(11, 0));
    assert_eq!(c.styled_query(), Some(9..11));
    on.set(false);
    settle(&w);
    assert_eq!(c.styled_query(), None, "style off");
    assert!(!colored(10) && !fill_left_of(9));
    on.set(true);
    settle(&w);
    assert_eq!(c.styled_query(), Some(9..11), "style back on");
    assert!(c.replace_before_caret(2, Token::new("n", "Note", "note")));
    settle(&w);
    assert_eq!(c.styled_query(), None, "a pill replaced the query");
    assert_eq!(value.get().tokens.len(), 1);
    w.set_key_for_test(false);
    assert_no_activation(&w);
}

/// The same flow through `kit_ui::testing::events` (key monitors first, then the first
/// responder's `keyDown:`); focus taken by AppKit (`focus_text_field_at`) reaches `.focused`.
fn driver_flow() {
    let l = live(1..=8, ReturnKey::SwiftUI, None);
    let w = TestWindow::new(&l.host, Size::new(340.0, 300.0));
    w.set_key_for_test(true);
    settle(&w);
    assert!(w.driver().focus_text_field_at(Point::new(20.0, 8.0)), "the composer's text view is editable at its frame");
    assert!(l.controller.is_focused() && l.focused.get(), "AppKit focus reached the .focused binding");
    assert!(w.type_text("hello"));
    assert!(w.key(Key::Return, Modifiers::OPTION));
    assert!(w.type_text("world"));
    assert!(w.key(Key::Return, Modifiers::NONE));
    settle(&w);
    assert_eq!((l.value.get().text.as_str(), l.submits.get()), ("hello\nworld", 1));
    assert_eq!(field_frame(&l).h, 32.0);
    assert!(w.key(Key::Escape, Modifiers::NONE));
    assert_eq!(l.escapes.get(), 1);
    w.set_key_for_test(false);
    assert_no_activation(&w);
}

fn main() {
    fonts::register().expect("fixture fonts");
    let cases: [(&str, fn()); 12] = [
        ("heights_match_swiftui_probe", heights_match_swiftui_probe),
        ("grows_then_scrolls", grows_then_scrolls),
        ("return_keys_swiftui", return_keys_swiftui),
        ("return_keys_shift_newline", return_keys_shift_newline),
        ("tokens_are_atomic", tokens_are_atomic),
        ("marked_text_guard", marked_text_guard),
        ("caret_rect_matches_probe", caret_rect_matches_probe),
        ("focus_and_disabled", focus_and_disabled),
        ("height_change_timing", height_change_timing),
        ("query_parsing", query_parsing),
        ("query_styling", query_styling),
        ("driver_flow", driver_flow),
    ];
    let filter: Option<String> = std::env::args().skip(1).find(|a| !a.starts_with('-'));
    let panics = contained_panics();
    let mut ran = 0;
    for (name, case) in cases {
        if filter.as_deref().is_some_and(|f| !name.contains(f)) {
            continue;
        }
        print!("test {name} ... ");
        case();
        println!("ok");
        ran += 1;
    }
    assert_eq!(contained_panics(), panics, "no entry point panicked");
    println!("\ntest result: ok. {ran} passed");
}
