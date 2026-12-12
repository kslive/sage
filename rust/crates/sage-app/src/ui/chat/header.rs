//! Chat header (specs/06 §2; concept B `.hdr`, 44 pt): rail toggle, chat title (click = rename),
//! the always-visible engine switcher `EngineSegmented` + `ModelChip` (SageEngines), and the ⋯ menu
//! (rename, pin, delete). No scope chip here — scope lives in the composer.

use std::rc::Rc;

use kit_ui::prelude::*;
use sage_core::localization::{Key, t};
use sage_design::prelude::*;

use super::mentions::{menu_row, popover_card};
use super::panel::model::{ChatPanelHandle, ChatPanelModel, Popover, act};
use crate::ui::engine_switcher::{EngineLink, EngineUi, engine_segmented, model_chip};

pub const HEADER_HEIGHT: f64 = 44.0;

/// `.ibtn` 28×28 icon button.
fn icon_button(glyph: SageGlyph, on: bool, help: &str, action: impl Fn() + 'static) -> View {
    let p = palette();
    Button::new(
        action,
        glyph_icon(glyph, 15.0, if on { p.ac } else { p.tx2 })
            .frame(FrameSpec::fixed(28.0, 28.0))
            .background(RoundedRectangle::new(8.0).fill(if on { p.bgh } else { Color::CLEAR }))
            .content_shape(RoundedRectangle::new(8.0)),
    )
    .button_style(ButtonStyle::Plain)
    .help(help)
}

/// Header title: the chat title, or «Чат с Sage» for a new chat; inline rename field while renaming.
fn title_view(h: &ChatPanelHandle, m: &ChatPanelModel) -> View {
    let p = palette();
    if m.persisted && m.renaming == Some(m.session) {
        let hc = h.clone();
        let he = h.clone();
        return TextField::new(t(Key::ChatHeaderRename), m.rename_text.binding())
            .font(sage_font(14.0, FontWeight::Semibold))
            .on_submit(move || {
                if let Ok(mut m) = hc.try_borrow_mut() {
                    m.commit_rename();
                }
            })
            .on_key_press(kit_ui::events::Key::Escape, move || {
                if let Ok(mut m) = he.try_borrow_mut() {
                    m.renaming = None;
                    invalidate();
                }
                KeyPressResult::Handled
            })
            .focused(Binding::constant(true))
            .frame(FrameSpec::new().min_width(120.0).max_width(360.0))
            .id("header-rename");
    }
    let title = if m.title.is_empty() { t(Key::ChatTitle).to_owned() } else { m.title.clone() };
    let text = Text::new(title).font(sage_font(14.0, FontWeight::Semibold)).foreground(p.tx).line_limit(Some(1)).truncation_mode(TruncationMode::Tail);
    if m.persisted {
        let id = m.session;
        Button::new(act(h, move |m| m.begin_rename(id)), text).button_style(ButtonStyle::Plain).help(t(Key::ChatHeaderRename)).id("header-title")
    } else {
        text.id("header-title")
    }
}

/// ⋯ menu (in-tree, so it works offscreen): rename, pin/unpin, delete.
fn header_menu(h: &ChatPanelHandle, m: &ChatPanelModel) -> View {
    let p = palette();
    let id = m.session;
    let pinned = m.services().agent.sessions().meta(id).is_some_and(|s| s.pinned);
    let label = |s: &str, c: Color| Text::new(s).font(sage_font(12.5, FontWeight::Regular)).foreground(c).into_view();
    popover_card(
        VStack::new(views![
            menu_row(Some(SageGlyph::Pencil), label(t(Key::ChatHeaderRename), p.tx), None, false, act(h, move |m| m.begin_rename(id))).id("menu-rename"),
            menu_row(
                Some(SageGlyph::Pin),
                label(if pinned { t(Key::ChatHeaderUnpin) } else { t(Key::ChatHeaderPin) }, p.tx),
                None,
                false,
                act(h, move |m| m.toggle_pin(id))
            )
            .id("menu-pin"),
            menu_row(Some(SageGlyph::Trash), label(t(Key::CommonDelete), p.error), None, false, act(h, move |m| m.request_delete(id))).id("menu-delete"),
        ])
        .alignment(HAlign::Leading)
        .spacing(0.0),
        200.0,
    )
    .id("header-menu")
}

/// The engine switcher handle of the panel (built once: it owns a store subscription).
pub fn make_engine_ui(svc: &crate::ui::chat::panel::ChatServices) -> EngineUi {
    let open = svc.hooks.open_settings.clone();
    EngineUi::new(svc.engines.clone(), Rc::new(move |_l: EngineLink| open("ai")))
}

pub fn header_view(h: &ChatPanelHandle, m: &ChatPanelModel, tree_open: bool, motion: Option<Animation>) -> View {
    let p = palette();
    let ui = &m.engine_ui;
    let menu_open = matches!(m.popover, Some(Popover::HeaderMenu));
    let more = m.persisted.then(|| {
        icon_button(
            SageGlyph::More,
            menu_open,
            t(Key::ChatHeaderMore),
            act(h, |m| {
                m.popover = if matches!(m.popover, Some(Popover::HeaderMenu)) { None } else { Some(Popover::HeaderMenu) };
                invalidate();
            }),
        )
        .id("header-more")
    });
    let more = more.map(|b| {
        if menu_open {
            let menu = header_menu(h, m).fixed_size().offset(0.0, 4.0).frame(FrameSpec::new().height(0.0).width(28.0).alignment(Alignment::TOP_TRAILING));
            b.overlay_aligned(menu, Alignment::BOTTOM_TRAILING)
        } else {
            b
        }
    });
    let nav = HStack::new(views![
        icon_button(SageGlyph::Panel, m.rail.open, t(Key::ChatHeaderRail), act(h, |m| m.toggle_rail())).id("rail-toggle"),
        title_view(h, m).padding_edges(Edges::LEADING, 2.0).layout_priority(-1.0),
    ])
    .spacing(8.0);
    let nav = crate::ui::titlebar::sliding_navigation(nav, tree_open, motion)
        .padding_edges(Edges::TRAILING, 16.0)
        .layout_priority(-1.0);
    HStack::new(views![
        nav,
        engine_segmented(ui).id("engine-segmented"),
        model_chip(ui, m.model_menu_open.binding()).id("model-chip"),
        more,
    ])
    .spacing(8.0)
    .alignment(VAlign::Center)
    .padding_insets(EdgeInsets { top: 0.0, leading: 12.0, bottom: 0.0, trailing: 14.0 })
    .frame(FrameSpec::new().height(HEADER_HEIGHT))
    .max_width_infinity()
    .overlay_aligned(Rectangle::new().fill(p.bd).frame(FrameSpec::new().height(1.0)), Alignment::BOTTOM)
    .id("chat-header")
    // Outside the id: the stack sorts its direct children by z, so the model / ⋯ menus hanging
    // below the header draw (and hit-test) above the transcript and the rail.
    .z_index(2.0)
}
