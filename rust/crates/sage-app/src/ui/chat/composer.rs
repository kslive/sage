//! Composer (specs/06 §2, §6–§7; concept B `.composer`): `ContextStrip` (scope chip first, mention
//! pills, quote attachments, «+»), the growing `ComposerField` (1–8 lines, atomic @-pills), and the
//! `ComposerToolbar` (@, /, «Думать дольше» for cloud engines, `ContextRing` + %, mic, send/stop).
//! Keys (orchestrator decision, deliberate change vs 1.1.0 — PLAN §11): ↩ sends, ⇧↩ and ⌥↩ insert a new
//! line (hint «⇧↩ — новая строка» while typing); Esc = close popover / stop / cancel edit; ↑ in an empty
//! field = edit the last message.

use std::hash::{Hash, Hasher};
use std::rc::Rc;

use kit_ui::prelude::*;
use sage_ai::Attachment;
use sage_core::localization::{Key, fill, t};
use sage_design::prelude::*;
use sage_tools::Scope;

use super::mentions::{MAX_MENTIONS, mention_from_token_id, mention_glyph, mention_label, mention_popover, pill};
use super::panel::model::{ChatPanelHandle, ChatPanelModel, Dock, KeyOutcome, Popover, act};
use super::slash::slash_menu;

/// Composer content (ARCHITECTURE §6.15 `ComposerState { text, tokens, attachments, think_longer }`).
/// `value` is a kit-ui `State` of its own so typing never borrows the panel model.
pub struct ComposerState {
    pub value: State<ComposerValue>,
    /// Context-strip items: dropped/added mentions and the quote of «спросить про выделенное».
    pub attachments: Vec<Attachment>,
    pub think_longer: bool,
}

impl ComposerState {
    pub fn new(think_longer: bool) -> ComposerState {
        ComposerState { value: State::new(ComposerValue::default()), attachments: Vec::new(), think_longer }
    }

    pub fn clear(&mut self) {
        self.value.set(ComposerValue::default());
        self.attachments.clear();
    }

    /// Mentions in the strip + mention tokens in the field.
    pub fn mention_count(&self) -> usize {
        let strip = self.attachments.iter().filter(|a| matches!(a, Attachment::Mention { .. })).count();
        strip + self.value.with(|v| v.tokens.len())
    }
}

/// Attachments of a message: strip items first, then the field's mention tokens (deduplicated,
/// ≤ 10 mentions — specs/06 §6.2).
pub fn attachments_from(value: &ComposerValue, strip: &[Attachment]) -> Vec<Attachment> {
    let mut out: Vec<Attachment> = Vec::new();
    let mut mentions = 0usize;
    let tokens = value.tokens.iter().filter_map(|(_, tok)| mention_from_token_id(&tok.id)).map(|mention| Attachment::Mention { mention });
    for a in strip.iter().cloned().chain(tokens) {
        if out.contains(&a) {
            continue;
        }
        if matches!(a, Attachment::Mention { .. }) {
            if mentions >= MAX_MENTIONS {
                continue;
            }
            mentions += 1;
        }
        out.push(a);
    }
    out
}

fn value_hash(v: &ComposerValue) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    v.hash(&mut h);
    h.finish()
}

/// Quote pill label «Выделено в «План», строки 12–18».
pub fn quote_label(note: &sage_vault::RelPath, lines: (u32, u32)) -> String {
    fill(t(Key::ChatQuoteSelection), &[("title", note.stem()), ("a", &lines.0.to_string()), ("b", &lines.1.to_string())])
}

/// Scope chip text + glyph: «Work/W/Meetings» / «План.md» / «Всё хранилище».
pub fn scope_chip(scope: &Scope) -> (SageGlyph, String) {
    match scope {
        Scope::Vault => (SageGlyph::FolderOpen, t(Key::ChatCtxVault).to_owned()),
        Scope::Folder(p) => (SageGlyph::FolderClosed, p.as_str().to_owned()),
        Scope::Note(p) => (SageGlyph::FileDoc, p.name().to_owned()),
    }
}

/// Token pill style inside the field (`.field .tok`: accent text on accent-soft, radius 4).
fn token_style(_tok: &Token) -> TokenStyle {
    let p = palette();
    TokenStyle { fill: p.acs, text: p.ac, corner_radius: 4.0, padding_h: 2.0, ..TokenStyle::default() }
}

/// Runs a composer key outcome that needs the controller (after the model borrow is released).
pub fn perform(h: &ChatPanelHandle, out: KeyOutcome) -> KeyPressResult {
    match out {
        KeyOutcome::Ignored => KeyPressResult::Ignored,
        KeyOutcome::Handled => KeyPressResult::Handled,
        KeyOutcome::InsertMention { chars, token } => {
            let ctl = h.borrow().controller().clone();
            ctl.replace_before_caret(chars, token);
            ctl.insert_text(" ");
            KeyPressResult::Handled
        }
    }
}

/// `.ctx` strip: scope chip, attachment pills, «+».
fn context_strip(h: &ChatPanelHandle, m: &ChatPanelModel) -> View {
    let p = palette();
    let (glyph, label) = scope_chip(&m.scope);
    let clear: Option<Rc<dyn Fn()>> = (m.scope != Scope::Vault).then(|| Rc::new(act(h, |m| m.clear_scope())) as Rc<dyn Fn()>);
    let scope = pill(glyph, &label, true, clear, Some(Rc::new(act(h, |m| m.open_scope_picker()))))
        .help(t(Key::ChatScopePick))
        .id("scope-chip");
    let mut items: Vec<View> = vec![scope];
    for (i, a) in m.composer.attachments.iter().enumerate() {
        let remove: Rc<dyn Fn()> = Rc::new(act(h, move |m| m.remove_attachment(i)));
        let v = match a {
            Attachment::Mention { mention } => pill(mention_glyph(mention), &mention_label(mention), false, Some(remove), None),
            Attachment::Quote { note, lines, .. } => pill(SageGlyph::Quote, &quote_label(note, *lines), false, Some(remove), None),
        };
        items.push(v.id(("att", i)));
    }
    let hh = h.clone();
    let add = Button::new(
        move || {
            let ctl = hh.borrow().controller().clone();
            hh.borrow().composer_focus.set(true);
            ctl.insert_text("@");
        },
        glyph_icon(SageGlyph::Plus, 12.0, p.tx3)
            .frame(FrameSpec::fixed(24.0, 24.0))
            .overlay(RoundedRectangle::new(7.0).stroke_border_style(p.bd2, StrokeStyle { line_width: 1.0, dash: vec![3.0, 2.0], ..StrokeStyle::width(1.0) }))
            .content_shape(Rectangle::new()),
    )
    .button_style(ButtonStyle::Plain)
    .help(t(Key::ChatComposerAdd))
    .id("add-context");
    items.push(add);
    HStack::new(items).spacing(6.0).alignment(VAlign::Center).frame(FrameSpec::new().height(26.0).alignment(Alignment::LEADING)).clipped()
}

/// «Редактирование — …» row above the field while ✎ is active.
fn edit_banner(h: &ChatPanelHandle) -> View {
    let p = palette();
    HStack::new(views![
        glyph_icon(SageGlyph::Pencil, 12.0, p.ac),
        Text::new(t(Key::ChatComposerEditing)).font(sage_font(11.5, FontWeight::Regular)).foreground(p.tx2).line_limit(Some(1)),
        Spacer::new(),
        Button::new(act(h, |m| m.cancel_edit()), Text::new(t(Key::CommonCancel)).font(sage_font(11.5, FontWeight::Medium)).foreground(p.tx2))
            .button_style(ButtonStyle::Plain)
            .id("cancel-edit"),
    ])
    .spacing(6.0)
    .padding_edges(Edges::HORIZONTAL, 2.0)
    .padding_edges(Edges::TOP, 4.0)
}

/// The field itself.
fn field(h: &ChatPanelHandle, m: &ChatPanelModel) -> View {
    let p = palette();
    let hk = h.clone();
    let hs = h.clone();
    let hc = h.clone();
    let value = m.composer.value.clone();
    let hash = value_hash(&value.get());
    ComposerField::new(value.binding())
        .placeholder(t(Key::ChatPlaceholder))
        .placeholder_color(p.tx3)
        .caret_color(p.ac)
        .line_limit(1..=8)
        .return_key(ReturnKey::ShiftNewline)
        .token_style(token_style)
        // Concept B `.field .tok`: the `@бюд` being typed looks like the pill it becomes (while the
        // @-popover is open for it).
        .query_style(matches!(m.popover, Some(Popover::Mention { .. })).then(|| QueryStyle {
            trigger: '@',
            text: p.ac,
            fill: p.acs,
            corner_radius: 4.0,
            padding_h: 2.0,
        }))
        .controller(m.controller())
        .on_key(move |ev| {
            let out = match hk.try_borrow_mut() {
                Ok(mut m) => m.composer_key(ev),
                Err(_) => return KeyPressResult::Ignored,
            };
            perform(&hk, out)
        })
        .font(sage_font(13.5, FontWeight::Regular))
        .foreground(p.tx)
        .padding_insets(EdgeInsets { top: 6.0, leading: 2.0, bottom: 4.0, trailing: 2.0 })
        .frame(FrameSpec::new().min_height(32.0).max_width(f64::INFINITY))
        .focused(m.composer_focus.binding())
        .on_submit(move || {
            if let Ok(mut m) = hs.try_borrow_mut() {
                m.send();
            }
        })
        .on_change(&hash, move || {
            if let Ok(mut m) = hc.try_borrow_mut() {
                m.composer_changed();
            }
        })
        .id("composer-field")
}

/// `ContextRing` (16 pt, conic fill) + «38 %».
pub fn context_ring(fraction: f64, tooltip: String) -> View {
    let p = palette();
    let warn = fraction >= 0.8;
    let color = if warn { p.error } else { p.tx2 };
    let ring = ZStack::new(views![
        Circle::new().stroke(p.bd2, StrokeStyle::width(2.8)),
        Circle::new().trim(0.0, fraction.max(0.001)).stroke(color, StrokeStyle::width(2.8)).rotation_effect(Angle::degrees(-90.0)),
    ])
    .frame(FrameSpec::fixed(13.2, 13.2))
    .frame(FrameSpec::fixed(16.0, 16.0));
    let pct = format!("{} %", (fraction * 100.0).round() as i64);
    HStack::new(views![
        ring,
        Text::new(pct).font(sage_font(11.0, FontWeight::Regular).monospaced_digit()).foreground(if warn { p.error } else { p.tx3 }),
    ])
    .spacing(5.0)
    .help(&tooltip)
    .id("context-ring")
}

/// `.tb` text button of the toolbar («@», «/»).
fn tool_text_button(label: &'static str, help: &str, action: impl Fn() + 'static) -> View {
    let p = palette();
    Button::new(action, Text::new(label).font(sage_font(13.0, FontWeight::Medium)).foreground(p.tx3).frame(FrameSpec::new().height(28.0)).frame(FrameSpec::new().min_width(28.0)))
        .button_style(ButtonStyle::Plain)
        .hover_highlight(p.bgh, 8.0)
        .help(help)
}

/// «Думать дольше» chip (`.chip`, `.chip.on`).
fn think_chip(h: &ChatPanelHandle, on: bool) -> View {
    let p = palette();
    let (bg, border, fg) = if on { (p.acs, p.ac.opacity(0.28), p.ac) } else { (Color::CLEAR, p.bd, p.tx2) };
    Button::new(
        act(h, move |m| m.set_think_longer(!on)),
        HStack::new(views![glyph_icon(SageGlyph::Bulb, 12.0, fg), Text::new(t(Key::EngineThinkLonger)).font(sage_font(11.5, FontWeight::Regular)).foreground(fg)])
            .spacing(6.0)
            .padding_edges(Edges::HORIZONTAL, 10.0)
            .frame(FrameSpec::new().height(26.0))
            .background(Capsule::new().fill(bg))
            .overlay(Capsule::new().stroke_border(border, 1.0)),
    )
    .button_style(ButtonStyle::Plain)
    .help(t(Key::EngineThinkLongerSub))
    .id(("think-longer", on))
}

/// Round 30 pt send / stop / mic buttons (`.cbtn`).
fn round_button(content: View, fill: Color, action: impl Fn() + 'static, help: &str, enabled: bool) -> View {
    Button::new(action, content.frame(FrameSpec::fixed(30.0, 30.0)).background(Circle::new().fill(fill)).content_shape(Circle::new()))
        .button_style(ButtonStyle::Plain)
        .disabled(!enabled)
        .opacity(if enabled { 1.0 } else { 0.45 })
        .help(help)
}

fn toolbar(h: &ChatPanelHandle, m: &ChatPanelModel) -> View {
    let p = palette();
    let hm = h.clone();
    let mention = tool_text_button("@", t(Key::ChatComposerMention), move || {
        let ctl = hm.borrow().controller().clone();
        hm.borrow().composer_focus.set(true);
        ctl.insert_text("@");
    })
    .id("tb-mention");
    let slash = tool_text_button(
        "/",
        t(Key::ChatComposerCommands),
        act(h, |m| {
            if m.composer.value.with(|v| v.is_empty()) {
                m.composer.value.set(ComposerValue::plain("/"));
                m.composer_focus.set(true);
            }
        }),
    )
    .id("tb-slash");
    let think = m.think_longer_available().then(|| think_chip(h, m.composer.think_longer));
    let typing = !m.composer.value.with(|v| v.text.is_empty());
    let hint = typing.then(|| {
        Text::new(t(Key::ChatComposerNewlineHint)).font(sage_font(11.0, FontWeight::Regular)).foreground(p.tx3).line_limit(Some(1)).id("newline-hint")
    });
    let ring = context_ring(m.usage_fraction(), m.usage_tooltip());
    let mic = (m.mic_available && m.voice.is_some()).then(|| {
        Button::new(act(h, |m| m.toggle_voice()), glyph_icon(SageGlyph::Mic, 16.0, p.tx2).frame(FrameSpec::fixed(30.0, 30.0)).content_shape(Circle::new()))
            .button_style(ButtonStyle::Plain)
            .help(t(Key::ChatComposerDictate))
            .id("mic")
    });
    // Concept B `agent`: while a confirm dock waits, the turn is paused on the user — send shows
    // dimmed (a draft may be typed, ↩ does not send), not ■; Esc / «Отмена» declines in the dock.
    let awaiting = matches!(m.dock, Some(Dock::Confirm { .. }));
    let action = if m.is_running() && m.editing.is_none() && !awaiting {
        round_button(
            RoundedRectangle::new(2.0).fill(p.bg).frame(FrameSpec::fixed(9.0, 9.0)),
            p.tx,
            act(h, |m| m.stop()),
            t(Key::ChatStopGen),
            true,
        )
        .id("stop")
    } else {
        let can_send = !awaiting && (!m.composer.value.with(|v| v.text.trim().is_empty()) || !m.composer.attachments.is_empty());
        round_button(glyph_icon(SageGlyph::ArrowUp, 16.0, p.on_accent), p.ac, act(h, |m| m.send()), t(Key::ChatComposerSend), can_send).id("send")
    };
    HStack::new(views![mention, slash, think, Spacer::new(), hint, ring, mic, action]).spacing(4.0).alignment(VAlign::Center).into_view()
}

/// The popover above the composer (mention / slash / scope picker). Placed by the panel inside its
/// own bounds (bottom-aligned over the transcript, just above the composer) so it is hit-testable.
pub fn popover_view(h: &ChatPanelHandle, m: &ChatPanelModel) -> Option<View> {
    let pick = {
        let h = h.clone();
        Rc::new(move |i: usize| {
            let out = match h.try_borrow_mut() {
                Ok(mut m) => m.pick(i),
                Err(_) => return,
            };
            perform(&h, out);
        }) as Rc<dyn Fn(usize)>
    };
    let v = match m.popover.as_ref()? {
        Popover::Mention { results, selected, .. } => mention_popover(results, *selected, pick).id("mention-popover"),
        Popover::Slash { items, selected, .. } => slash_menu(items, *selected, pick).id("slash-menu"),
        Popover::Scope { folders, selected } => scope_picker(h, m, folders, *selected, pick).id("scope-picker"),
        Popover::HeaderMenu => return None,
    };
    Some(v.transition(Transition::opacity()))
}

/// Scope picker: search + recent folders + «Всё хранилище».
fn scope_picker(h: &ChatPanelHandle, m: &ChatPanelModel, folders: &[sage_vault::RelPath], selected: usize, pick: Rc<dyn Fn(usize)>) -> View {
    use super::mentions::{menu_row, popover_caption, popover_card, popover_hint};
    let p = palette();
    let hq = h.clone();
    let query = m.scope_query.clone();
    let qhash = query.get();
    let search = TextField::new(t(Key::ChatScopeSearchFolders), query.binding())
        .font(sage_font(12.5, FontWeight::Regular))
        .on_change(&qhash, move || {
            if let Ok(mut m) = hq.try_borrow_mut() {
                m.scope_query_changed();
            }
        })
        .padding_edges(Edges::HORIZONTAL, 8.0)
        .frame(FrameSpec::new().height(28.0))
        .id("scope-search");
    let mut rows: Vec<View> = vec![search, popover_caption(t(Key::ChatScopePick))];
    rows.push(
        menu_row(Some(SageGlyph::FolderOpen), Text::new(t(Key::ChatCtxVault)).font(sage_font(12.5, FontWeight::Regular)).foreground(p.tx).into_view(), None, false, act(h, |m| m.clear_scope()))
            .id("scope-vault"),
    );
    for (i, f) in folders.iter().enumerate() {
        let pk = pick.clone();
        let detail = Text::new(f.as_str()).font(Font::system_mono(11.0, FontWeight::Regular)).foreground(p.tx3).line_limit(Some(1)).truncation_mode(TruncationMode::Head);
        rows.push(
            menu_row(Some(SageGlyph::FolderClosed), Text::new(f.name()).font(sage_font(12.5, FontWeight::Regular)).foreground(p.tx).line_limit(Some(1)).into_view(), Some(detail.into_view()), i == selected, move || pk(i))
                .id(("scope-folder", f.as_str().to_owned())),
        );
    }
    rows.push(popover_hint());
    popover_card(VStack::new(rows).alignment(HAlign::Leading).spacing(0.0), 320.0)
}

/// The whole composer block (`.composer` → `.comp`), with its popover floating above it.
pub fn composer_view(h: &ChatPanelHandle, m: &ChatPanelModel) -> View {
    let p = palette();
    let focused = m.composer_focus.get();
    let bg = if p.is_dark { rgb(0x121316) } else { p.bg2 };
    let shape = RoundedRectangle::new(16.0);
    let card = VStack::new(views![
        context_strip(h, m),
        m.editing.is_some().then(|| edit_banner(h)),
        field(h, m),
        toolbar(h, m),
    ])
    .alignment(HAlign::Leading)
    .spacing(2.0)
    .padding_insets(EdgeInsets { top: 8.0, leading: 10.0, bottom: 7.0, trailing: 8.0 })
    .background(shape.clone().fill(bg))
    .overlay(shape.clone().stroke_border(if focused { p.ac.opacity(0.28) } else { p.bd2 }, 1.0))
    .background(if focused { shape.clone().inset(-3.0).fill(p.acs) } else { shape.clone().inset(-3.0).fill(Color::CLEAR) })
    .frame(FrameSpec::new().max_width(720.0))
    .id("composer");
    let hg = Rc::downgrade(h);
    card.frame(FrameSpec::new().max_width(f64::INFINITY))
        .padding_insets(EdgeInsets { top: 0.0, leading: 22.0, bottom: 14.0, trailing: 22.0 })
        .on_geometry_change(move |size: Size| {
            let Some(rc) = hg.upgrade() else { return };
            if let Ok(mut m) = rc.try_borrow_mut() {
                if (m.composer_height - size.height).abs() > 0.5 {
                    m.composer_height = size.height;
                    invalidate();
                }
            }
        })
}

/// Setup card when no engine can answer (specs/06 §9): replaces the composer.
pub fn setup_card(h: &ChatPanelHandle) -> View {
    let p = palette();
    let hd = h.clone();
    let hc = h.clone();
    let download = SageButton::new(t(Key::ChatSetupDownload), move || (hd.borrow().services().hooks.open_settings)("ai")).kind(SageButtonKind::Primary);
    let cloud = SageButton::new(t(Key::ChatSetupCloud), move || (hc.borrow().services().hooks.open_settings)("ai")).kind(SageButtonKind::Secondary);
    VStack::new(views![
        HStack::new(views![
            spark_mark(14.0, p.ac).frame(FrameSpec::fixed(27.0, 27.0)).background(RoundedRectangle::new(6.0).fill(p.acs)),
            VStack::new(views![
                Text::new(t(Key::ChatSetupTitle)).font(sage_font(13.5, FontWeight::Semibold)).foreground(p.tx),
                Text::new(t(Key::ChatSetupBody)).font(sage_font(12.5, FontWeight::Regular)).foreground(p.tx2).fixed_size_axes(false, true),
            ])
            .alignment(HAlign::Leading)
            .spacing(2.0),
        ])
        .spacing(11.0)
        .alignment(VAlign::Top),
        HStack::new(views![download.id("setup-download"), cloud.id("setup-cloud")]).spacing(8.0).padding_edges(Edges::LEADING, 38.0),
    ])
    .alignment(HAlign::Leading)
    .spacing(12.0)
    .padding(14.0)
    .frame(FrameSpec::new().max_width(720.0).alignment(Alignment::LEADING))
    .background(RoundedRectangle::new(16.0).fill(p.bg2))
    .overlay(RoundedRectangle::new(16.0).stroke_border(p.bd2, 1.0))
    .frame(FrameSpec::new().max_width(f64::INFINITY))
    .padding_insets(EdgeInsets { top: 0.0, leading: 22.0, bottom: 14.0, trailing: 22.0 })
    .id("setup-card")
}

#[cfg(test)]
mod tests {
    use super::*;
    use sage_ai::Mention;
    use sage_vault::RelPath;

    #[test]
    fn attachments_dedupe_and_cap() {
        let note = Mention::Note(RelPath::new("a/x.md").unwrap());
        let mut v = ComposerValue::plain("see ");
        v.push_token(Token::new(super::super::mentions::token_id(&note), "x", "note"));
        let strip = vec![Attachment::Mention { mention: note.clone() }];
        let out = attachments_from(&v, &strip);
        assert_eq!(out, vec![Attachment::Mention { mention: note }]);

        let mut v = ComposerValue::default();
        for i in 0..14 {
            let m = Mention::Tag(format!("t{i}"));
            v.push_token(Token::new(super::super::mentions::token_id(&m), format!("#t{i}"), "tag"));
        }
        let quote = Attachment::Quote { note: RelPath::new("n.md").unwrap(), lines: (1, 2), text: "q".into() };
        let out = attachments_from(&v, &[quote.clone()]);
        assert_eq!(out.iter().filter(|a| matches!(a, Attachment::Mention { .. })).count(), MAX_MENTIONS);
        assert_eq!(out[0], quote);
    }

    #[test]
    fn scope_chip_texts() {
        assert_eq!(scope_chip(&Scope::Folder(RelPath::new("Work/W/Meetings").unwrap())).1, "Work/W/Meetings");
        assert_eq!(scope_chip(&Scope::Note(RelPath::new("Work/План.md").unwrap())).1, "План.md");
    }
}
