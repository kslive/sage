//! Root of the main window (`RootView` + `MainShellView`, `App/Sources/RootView.swift`): onboarding until
//! `sage.onboarded`, then the sliding workspace sidebar + main column
//! (titlebar + content) with window-wide overlays (search palette, toasts, What's New). The voice
//! overlay belongs to the chat panel (it covers the chat only, 1.1.0).
//!
//! Content: the editor stays mounted at all times (never reloaded: chat and Settings lie over it, the
//! editor is hidden + not hit-testable); Settings replaces the visible content; the chat, once opened,
//! stays mounted at opacity 0 so streaming continues (`chatOpened`, `RootView.swift:339-358`). Each
//! screen is its own branch identity (no layer morphing between screens).

use std::cell::RefCell;
use std::rc::Rc;

use kit_ui::prelude::*;
use sage_design::motion::SageMotion;
use sage_design::tokens::palette;

use super::{sidebar, titlebar, toasts};
use crate::model::{AppModel, AppView};

/// Keys the tree handles while it has focus (`SidebarView` `.onMoveCommand` / `.onKeyPress`).
const KEY_DELETE: u16 = 51;
const KEY_FORWARD_DELETE: u16 = 117;
const KEY_RETURN: u16 = 36;
const KEY_UP: u16 = 126;
const KEY_DOWN: u16 = 125;
const KEY_K: u16 = 40;

/// Whether keyboard input currently belongs to the sidebar tree: it was focused by a click and the
/// first responder is not a text field / web view (the SwiftUI `@FocusState` of the focusable ScrollView).
fn tree_has_keys(model: &AppModel) -> bool {
    if !model.sidebar.focused.get() || model.sidebar.renaming.with(Option::is_some) {
        return false;
    }
    if kit_ui::events::first_responder_is_text() {
        return false;
    }
    !first_responder_is_web()
}

fn first_responder_is_web() -> bool {
    let Some(w) = kit_ui::events::key_window() else { return false };
    let Some(r) = w.firstResponder() else { return false };
    r.class().name().to_str().is_ok_and(|n| n.starts_with("WK"))
}

/// Local key handling of the shell; returns `true` to swallow.
pub fn handle_key(model: &AppModel, ev: &KeyEvent) -> bool {
    let m = ev.modifiers;
    if model.sidebar.engine_menu.get() && ev.key == Some(kit_ui::events::Key::Escape) {
        model.sidebar.engine_menu.set(false);
        return true;
    }
    // ⌘K: chat-rail search when the chat is visible, otherwise the search palette.
    if ev.key_code == KEY_K && m == Modifiers::COMMAND {
        if model.router.view.get() == AppView::Chat
            && let Some(c) = model.chat()
        {
            c.focus_rail_search();
        } else {
            model.open_search();
        }
        return true;
    }
    if model.router.search_open.get() || !tree_has_keys(model) {
        return false;
    }
    match ev.key_code {
        KEY_UP | KEY_DOWN if !m.contains(Modifiers::COMMAND) && !m.contains(Modifiers::OPTION) => {
            model.move_cursor(ev.key_code == KEY_DOWN, m.contains(Modifiers::SHIFT));
            true
        }
        KEY_RETURN if m == Modifiers::NONE => model.return_key(),
        KEY_DELETE | KEY_FORWARD_DELETE if m == Modifiers::NONE => model.delete_from_tree(),
        _ => false,
    }
}

/// The window's root view.
pub fn root_view(model: &Rc<AppModel>) -> View {
    let p = palette();
    let onboarding = (!model.onboarded.get()).then(|| model.screens.borrow().onboarding.clone()).flatten();
    match onboarding {
        Some(f) => f().branch(0u8).background(p.bg).ignores_safe_area(),
        None => main_shell(model).branch(1u8).background(p.bg).ignores_safe_area(),
    }
}

fn main_shell(model: &Rc<AppModel>) -> View {
    let model = model.clone();
    stateful(move |scope| {
        let monitor = scope.retained(|| RefCell::new(None::<KeyMonitor>));
        let started = scope.retained(|| std::cell::Cell::new(false));
        let p = palette();
        let screens = model.screens.borrow().clone();
        let sidebar_open = model.router.sidebar_open.get();
        // The palette overlay is always mounted: it renders nothing while closed and fades itself.
        let search = screens.search.as_ref().map(|f| f());
        let whats_new = screens.whats_new.as_ref().and_then(|f| f()).map(|v| v.transition(Transition::opacity()));
        let (m_on, mon_on, mon_off) = (model.clone(), monitor.clone(), monitor.clone());
        let width = model.sidebar.width.get();
        let sliding = model.sidebar.slide.borrow().is_some();
        let side = (sidebar_open || sliding).then(|| {
            let content = sidebar::sidebar(&model);
            GeometryReader::new(move |g: &GeometryProxy| {
                let frame = FrameSpec::fixed(width, g.size().height);
                ScrollView::vertical(content.clone().frame(frame.clone()))
                    .shows_indicators(false)
                    .document_motion(kit_ui::view::DocumentMotion {
                        phase: sidebar_open as u8,
                        viewport: false,
                        anchor: 0.0,
                        translation: if sidebar_open { 0.0 } else { -width },
                        opacity: 1.0,
                        enter_from: (sliding && sidebar_open).then_some((-width, 1.0)),
                        animation: sliding.then(|| SageMotion::pane(sidebar_open)),
                    })
                    .frame(frame)
            })
            .frame(FrameSpec::new().width(width))
            .allows_hit_testing(sidebar_open)
            .accessibility_hidden(!sidebar_open)
        });
        // The sidebar's native viewport clips the menu's outside-click
        // target. Cover the rest of the window while the menu is open too.
        let dismiss = (sidebar_open && model.sidebar.engine_menu.get()).then(|| {
            let menu = model.sidebar.engine_menu.clone();
            Rectangle::new()
                .fill(Color::CLEAR)
                .content_shape(Rectangle::new())
                .on_tap(move || menu.set(false))
                .padding_edges(Edges::LEADING, width)
        });
        let main = main_column(&model).padding_edges(Edges::LEADING, if sidebar_open { width } else { 0.0 });
        // The entire file tree is a single opaque surface over the content.
        // During a slide its native scroll view travels with the chrome.
        let row = ZStack::new(views![main, side]).alignment(Alignment::LEADING);
        ZStack::new(views![row, dismiss, search, toasts::toasts_layer(&model), whats_new])
            .frame(FrameSpec::new().max_width(f64::INFINITY).max_height(f64::INFINITY))
            .background(p.bg)
            .on_appear(move || {
                let mut slot = mon_on.borrow_mut();
                if slot.is_none() {
                    let m = Rc::downgrade(&m_on);
                    *slot = Some(KeyMonitor::local_key_down(move |ev| m.upgrade().is_some_and(|m| handle_key(&m, ev))));
                }
                // The main shell's `.task`: the updater starts once the shell is shown (after onboarding).
                if !started.replace(true) {
                    m_on.start_updater();
                }
            })
            .on_disappear(move || {
                mon_off.borrow_mut().take();
            })
    })
}

fn main_column(model: &Rc<AppModel>) -> View {
    let p = palette();
    VStack::new(views![titlebar::titlebar(model), content(model)])
        .spacing(0.0)
        .frame(FrameSpec::new().max_width(f64::INFINITY).max_height(f64::INFINITY))
        .background(p.bg)
}

fn content(model: &Rc<AppModel>) -> View {
    let p = palette();
    let view = model.router.view.get();
    let screens = model.screens.borrow().clone();
    let editor = model.editor().map(|e| {
        let on = view == AppView::Editor;
        e.view().opacity(if on { 1.0 } else { 0.0 }).allows_hit_testing(on).accessibility_hidden(!on).branch(10u8)
    });
    let settings = (view == AppView::Settings)
        .then(|| screens.settings.as_ref().map(|f| f(&model.router.settings_tab).background(p.bg).branch(11u8)))
        .flatten();
    let chat = (model.router.chat_opened.get())
        .then(|| {
            model.chat().map(|c| {
                let on = view == AppView::Chat;
                c.view().opacity(if on { 1.0 } else { 0.0 }).allows_hit_testing(on).accessibility_hidden(!on).branch(12u8)
            })
        })
        .flatten();
    ZStack::new(views![editor, settings, chat])
        .frame(FrameSpec::new().max_width(f64::INFINITY).max_height(f64::INFINITY))
        .background(p.bg)
}
