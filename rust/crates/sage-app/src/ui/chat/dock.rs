//! `ConfirmDock` (specs/06 §4.4; concept B `.dock`): pinned above the composer while a destructive or
//! bulk op waits, so a waiting turn can never be scrolled past — exact paths (≤ 10 + «ещё N»),
//! «Удалить в Корзину» / «Отмена» (Esc). The same place hosts «Отменить изменения прошлого ответа?»
//! (regenerate / edit & resend) and «Удалить чат …?».

use kit_ui::prelude::*;
use sage_core::localization::{Key, fill, plural, t};
use sage_design::prelude::*;
use sage_tools::{ConfirmReason, PendingOp};

use super::panel::model::{ChatPanelHandle, ChatPanelModel, Dock, act};
use super::rail::kbd;

/// Paths listed in the dock before «ещё N».
pub const MAX_PATHS: usize = 10;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum BtnKind {
    Plain,
    Primary,
    Danger,
}

/// `.btn` (28 pt, radius 8, 12 pt medium) with optional glyph and trailing kbd hint.
pub fn btn(label: &str, kind: BtnKind, glyph: Option<SageGlyph>, hint: Option<&str>, action: impl Fn() + 'static) -> View {
    let p = palette();
    let (bg, fg, border, weight) = match kind {
        BtnKind::Plain => (Color::CLEAR, p.tx2, p.bd, FontWeight::Medium),
        BtnKind::Primary => (p.ac, p.on_accent, Color::CLEAR, FontWeight::Semibold),
        BtnKind::Danger => (p.error, if p.is_dark { rgb(0x2A0808) } else { Color::WHITE }, Color::CLEAR, FontWeight::Semibold),
    };
    let body = HStack::new(views![
        glyph.map(|g| glyph_icon(g, 13.0, fg)),
        Text::new(label).font(sage_font(12.0, weight)).foreground(fg).line_limit(Some(1)),
        hint.map(kbd),
    ])
    .spacing(6.0)
    .padding_edges(Edges::HORIZONTAL, 12.0)
    .frame(FrameSpec::new().height(28.0))
    .background(RoundedRectangle::new(8.0).fill(bg))
    .overlay(RoundedRectangle::new(8.0).stroke_border(border, 1.0))
    .content_shape(RoundedRectangle::new(8.0))
    .fixed_size();
    Button::new(action, body).button_style(ButtonStyle::Plain).into_view()
}

/// Title, subtitle and action label of a pending op.
pub fn confirm_texts(op: &PendingOp) -> (String, String, String) {
    let n = op.paths.len().max(1) as i64;
    let first = op.paths.first();
    let name = first.map(|p| p.name().to_owned()).unwrap_or_default();
    let to = op.to.as_ref().map(|p| fill(t(Key::ChatConfirmTo), &[("path", if p.is_root() { "/" } else { p.as_str() })]));
    let inside = (op.notes_inside > 0).then(|| plural(Key::ChatConfirmNotesInside, i64::from(op.notes_inside)));
    let join = |parts: Vec<Option<String>>| parts.into_iter().flatten().collect::<Vec<_>>().join(" · ");
    match op.reason {
        ConfirmReason::Delete => (
            plural(Key::ChatConfirmDeleteTitle, n),
            join(vec![inside, Some(t(Key::ChatConfirmDeleteBody).to_owned())]),
            t(Key::ChatConfirmDeleteAction).to_owned(),
        ),
        ConfirmReason::FolderMove => (fill(t(Key::ChatConfirmMoveFolder), &[("name", &name)]), join(vec![to, inside]), t(Key::ChatConfirmApply).to_owned()),
        ConfirmReason::FolderRename => (
            fill(t(Key::ChatConfirmRenameFolder), &[("name", &name)]),
            join(vec![op.to.as_ref().map(|p| p.name().to_owned()), inside]),
            t(Key::ChatConfirmApply).to_owned(),
        ),
        ConfirmReason::Overwrite => (
            fill(t(Key::ChatConfirmOverwrite), &[("title", first.map(|p| p.stem()).unwrap_or(""))]),
            t(Key::ChatConfirmUndoable).to_owned(),
            t(Key::ChatConfirmApply).to_owned(),
        ),
        ConfirmReason::Bulk if op.call.name() == "delete" => (
            plural(Key::ChatConfirmDeleteTitle, n),
            t(Key::ChatConfirmDeleteBody).to_owned(),
            t(Key::ChatConfirmDeleteAction).to_owned(),
        ),
        ConfirmReason::Bulk if op.call.name() == "move" => (plural(Key::ChatConfirmMoveNotes, n), join(vec![to, Some(t(Key::ChatConfirmUndoable).to_owned())]), t(Key::ChatConfirmApply).to_owned()),
        ConfirmReason::Bulk => (plural(Key::ChatConfirmBulk, n), t(Key::ChatConfirmUndoable).to_owned(), t(Key::ChatConfirmApply).to_owned()),
    }
}

/// Exact paths, ≤ 10 then «ещё N».
pub fn path_lines(op: &PendingOp) -> Vec<String> {
    let mut v: Vec<String> = op.paths.iter().take(MAX_PATHS).map(|p| p.as_str().to_owned()).collect();
    if op.paths.len() > MAX_PATHS {
        v.push(fill(t(Key::ChatConfirmMore), &[("n", &(op.paths.len() - MAX_PATHS).to_string())]));
    }
    v
}

fn frame_dock(icon: SageGlyph, danger: bool, title: String, sub: Option<String>, paths: Vec<String>, buttons: Vec<View>) -> View {
    let p = palette();
    let tint = if danger { p.error } else { p.ac };
    let bg = match (danger, p.is_dark) {
        (true, true) => rgb(0x1A1011),
        (true, false) => rgb(0xFEF6F6),
        (false, _) => p.bg2,
    };
    let border = if danger { p.error.opacity(0.28) } else { p.bd2 };
    let mut text: Vec<View> = vec![Text::new(title).font(sage_font(13.0, FontWeight::Medium)).foreground(p.tx).line_limit(Some(2)).into_view()];
    if let Some(s) = sub.filter(|s| !s.is_empty()) {
        text.push(Text::new(s).font(sage_font(11.5, FontWeight::Regular)).foreground(p.tx2).line_limit(Some(1)).truncation_mode(TruncationMode::Tail).into_view());
    }
    for (i, l) in paths.into_iter().enumerate() {
        text.push(
            Text::new(l)
                .font(Font::system_mono(11.0, FontWeight::Regular))
                .foreground(p.tx2)
                .line_limit(Some(1))
                .truncation_mode(TruncationMode::Middle)
                .id(("dock-path", i)),
        );
    }
    HStack::new(views![
        glyph_icon(icon, 15.0, tint).frame(FrameSpec::fixed(30.0, 30.0)).overlay(RoundedRectangle::new(8.0).stroke_border(border, 1.0)),
        VStack::new(text).alignment(HAlign::Leading).spacing(1.0).frame(FrameSpec::new().max_width(f64::INFINITY).alignment(Alignment::LEADING)),
        HStack::new(buttons).spacing(8.0),
    ])
    .spacing(11.0)
    .alignment(VAlign::Center)
    .padding_insets(EdgeInsets { top: 10.0, leading: 12.0, bottom: 10.0, trailing: 10.0 })
    .background(RoundedRectangle::new(12.0).fill(bg))
    .overlay(RoundedRectangle::new(12.0).stroke_border(border, 1.0))
    .frame(FrameSpec::new().max_width(720.0))
}

/// The dock for the current `Dock` state (None = nothing waits).
pub fn dock_view(h: &ChatPanelHandle, m: &ChatPanelModel) -> Option<View> {
    let dock = m.dock.as_ref()?;
    let v = match dock {
        Dock::Confirm { id, op, .. } => {
            let (title, sub, action) = confirm_texts(op);
            let destructive = matches!(op.reason, ConfirmReason::Delete) || op.call.name() == "delete";
            let (ida, idc) = (id.clone(), id.clone());
            frame_dock(
                SageGlyph::Trash,
                destructive,
                title,
                Some(sub),
                path_lines(op),
                vec![
                    btn(t(Key::CommonCancel), BtnKind::Plain, None, Some("Esc"), act(h, move |m| m.confirm(&idc, false))).id("dock-cancel"),
                    btn(
                        &action,
                        if destructive { BtnKind::Danger } else { BtnKind::Primary },
                        destructive.then_some(SageGlyph::Trash),
                        None,
                        act(h, move |m| m.confirm(&ida, true)),
                    )
                    .id("dock-approve"),
                ],
            )
            .id(("dock-confirm", id.clone()))
        }
        Dock::UndoPrevious { notes, .. } => frame_dock(
            SageGlyph::Undo,
            false,
            t(Key::ChatUndoPrevTitle).to_owned(),
            Some(ChatPanelModel::undo_prev_body(*notes)),
            Vec::new(),
            vec![
                btn(t(Key::ChatUndoPrevKeep), BtnKind::Plain, None, None, act(h, |m| m.resolve_undo_previous(false))).id("dock-keep"),
                btn(t(Key::ChatUndoPrevUndo), BtnKind::Primary, Some(SageGlyph::Undo), None, act(h, |m| m.resolve_undo_previous(true))).id("dock-undo"),
            ],
        )
        .id("dock-undo-previous"),
        Dock::DeleteChat { title, .. } => frame_dock(
            SageGlyph::Trash,
            true,
            fill(t(Key::ChatRailDeleteTitle), &[("title", title)]),
            Some(t(Key::ChatRailDeleteBody).to_owned()),
            Vec::new(),
            vec![
                btn(t(Key::CommonCancel), BtnKind::Plain, None, Some("Esc"), act(h, |m| m.resolve_delete(false))).id("dock-cancel"),
                btn(t(Key::CommonDelete), BtnKind::Danger, Some(SageGlyph::Trash), None, act(h, |m| m.resolve_delete(true))).id("dock-approve"),
            ],
        )
        .id("dock-delete-chat"),
    };
    Some(
        v.frame(FrameSpec::new().max_width(f64::INFINITY))
            .padding_insets(EdgeInsets { top: 0.0, leading: 22.0, bottom: 8.0, trailing: 22.0 })
            .transition(Transition::move_edge(Edge::Bottom).combined(Transition::opacity())),
    )
}
