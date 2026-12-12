//! `ChatPanel` (specs/06 §2, concept B): header, chats rail (push, or overlay at the minimum window),
//! transcript (SageChatView), confirm dock, composer (or the setup card when no engine is ready),
//! the voice overlay, and the drop target for sidebar rows / Finder notes. Hosted by SageShell via
//! [`chat_panel_view`] (kept alive at opacity 0 while another screen shows, 1.1.0).

pub mod model;

use std::rc::Rc;

use kit_ui::prelude::*;
use sage_ai::engine::Effective;
use sage_core::localization::{Key, t};
use sage_core::formatting::normalized_link_target;
use sage_design::prelude::*;
use sage_tools::Scope;
use sage_vault::RelPath;

pub use model::{
    AfterUndo, AgentMove, ChatHooks, ChatPanelHandle, ChatPanelModel, ChatServices, Dock, KeyOutcome, Popover, act, context_to_scope,
    move_pairs, scope_for_location, scope_to_context,
};

use super::composer::{composer_view, popover_view, setup_card};
use super::dock::dock_view;
use super::header::header_view;
use super::mentions::MENTION_POPOVER_WIDTH;
use super::rail::{OVERLAY_BELOW, RAIL_WIDTH, rail_view};
use super::transcript::{COLUMN_MAX, ChatActions, OpenTarget, ScopeKind, TranscriptConfig, transcript_column};
use crate::ui::voice::voice_overlay;

type Weak = std::rc::Weak<std::cell::RefCell<ChatPanelModel>>;

fn with(w: &Weak, f: impl FnOnce(&mut ChatPanelModel)) {
    if let Some(rc) = w.upgrade() {
        if let Ok(mut m) = rc.try_borrow_mut() {
            f(&mut m);
        }
    }
}

fn cb1<A: 'static>(w: &Weak, f: impl Fn(&mut ChatPanelModel, A) + 'static) -> Rc<dyn Fn(A)> {
    let w = w.clone();
    Rc::new(move |a| with(&w, |m| f(m, a)))
}

fn cb2<A: 'static, B: 'static>(w: &Weak, f: impl Fn(&mut ChatPanelModel, A, B) + 'static) -> Rc<dyn Fn(A, B)> {
    let w = w.clone();
    Rc::new(move |a, b| with(&w, |m| f(m, a, b)))
}

/// Transcript callbacks → panel model (SageChatView's `ChatActions`).
fn actions(h: &ChatPanelHandle) -> Rc<ChatActions> {
    let w = Rc::downgrade(h);
    Rc::new(ChatActions {
        on_confirm: cb2(&w, |m, id: String, approve: bool| m.confirm(&id, approve)),
        on_undo_change: cb2(&w, |m, msg, c| m.undo_change(msg, c)),
        on_accept_change: cb2(&w, |m, msg, c| m.accept_change(msg, c)),
        on_undo_turn: cb1(&w, |m, msg| m.undo_turn(msg)),
        on_regenerate: cb2(&w, |m, _msg, engine| m.regenerate(engine)),
        on_edit: cb1(&w, |m, msg| m.begin_edit(msg)),
        on_insert: cb2(&w, |m, msg, how| m.insert_into_note(msg, how)),
        on_retry: cb1(&w, |m, _msg| m.regenerate(None)),
        on_answer_locally: cb1(&w, |m, msg| m.answer_locally(msg)),
        on_error_action: cb2(&w, |m, msg, a| m.error_action(msg, a)),
        on_scope_folder: cb1(&w, |m, p| m.set_scope(Scope::Folder(p))),
        on_open: cb2(&w, |m, target, reveal| m.open_target(target, reveal)),
        on_pending_click: cb1(&w, |m, _id: String| m.focus_dock()),
        on_suggestion: cb1(&w, |m, text: String| m.send_input(sage_ai::UserInput::text(text))),
        ..ChatActions::default()
    })
}

impl ChatPanelModel {
    /// Transcript link / path click: note → editor (chat stays alive), folder → reveal; ⌘ = reveal.
    pub fn open_target(&mut self, target: OpenTarget, reveal: bool) {
        let hooks = self.services().hooks.clone();
        let rel = match target {
            OpenTarget::Note(p) => Some((p, false)),
            OpenTarget::Folder(p) => Some((p, true)),
            OpenTarget::Href(href) => {
                let href = super::blocks::clean_href(&href);
                if href.split_once(':').is_some_and(|(s, _)| matches!(s.to_ascii_lowercase().as_str(), "http" | "https" | "mailto")) {
                    open_external(href);
                    return;
                }
                let (cwd, _) = (hooks.location)();
                let snap = self.services().vault.snapshot();
                let target = normalized_link_target(href);
                let node = snap.chat_target(&target, &cwd).or_else(||
                    href.split_once('#').and_then(|(path, _)| snap.chat_target(&normalized_link_target(path), &cwd)));
                if node.is_none() {
                    (hooks.show_toast)(t(Key::ChatLinkNotFound).to_owned(), true);
                }
                node.map(|n| (n.path.clone(), n.is_folder()))
            }
        };
        if let Some((p, folder)) = rel {
            if reveal || folder { (hooks.reveal_in_sidebar)(&p) } else { (hooks.open_note)(&p) }
        }
    }

    /// Pending trace node click: bring the dock into focus (it is pinned; pulse it).
    pub fn focus_dock(&mut self) {
        if self.dock.is_some() {
            self.dock_pulse = self.dock_pulse.wrapping_add(1);
            invalidate();
        }
    }

    /// Panel width (rail overlay below `OVERLAY_BELOW`).
    pub fn set_width(&mut self, w: f64) {
        let overlay = w < OVERLAY_BELOW;
        // Fit the open slot even while closed. In smaller windows history
        // overlays the chat, so it no longer needs to reserve more space.
        let column_max = (w.max(OVERLAY_BELOW) - RAIL_WIDTH - 44.0).min(COLUMN_MAX);
        if overlay != self.rail.overlay || column_max != self.rail.column_max {
            self.rail.overlay = overlay;
            self.rail.column_max = column_max;
            invalidate();
        }
    }

    /// Drop of sidebar rows (kit object payload) or Finder files onto the chat.
    pub fn drop_payload(&mut self, payload: &DragPayload) -> bool {
        let root = self.services().vault.root().to_path_buf();
        let mut items: Vec<(RelPath, bool)> = Vec::new();
        let mut outside = false;
        for item in &payload.items {
            if let Some(v) = item.object.as_deref().and_then(crate::ui::sidebar::parse_vault_item) {
                if v.vault == root {
                    items.push((v.path, v.is_folder));
                    continue;
                }
                outside = true;
                continue;
            }
            if let Some(f) = &item.file {
                match self.services().vault.rel(f) {
                    Some(r) if !r.is_root() && (r.is_markdown() || f.is_dir()) => items.push((r.clone(), !r.is_markdown())),
                    _ => outside = true,
                }
            }
        }
        if items.is_empty() && !outside {
            return false;
        }
        self.drop_paths(items, outside);
        true
    }
}

fn open_external(url: &str) {
    kit_platform::workspace::open_url(url);
}

fn scope_kind(s: &Scope) -> ScopeKind {
    match s {
        Scope::Vault => ScopeKind::Vault,
        Scope::Folder(_) => ScopeKind::Folder,
        Scope::Note(_) => ScopeKind::Note,
    }
}

/// Drop hint over the panel while a valid drag hovers it.
fn drop_hint() -> View {
    let p = palette();
    Text::new(t(Key::ChatDropHint))
        .font(sage_font(13.0, FontWeight::Medium))
        .foreground(p.ac)
        .padding_edges(Edges::HORIZONTAL, 14.0)
        .frame(FrameSpec::new().height(34.0))
        .background(Capsule::new().fill(p.bg2))
        .overlay(Capsule::new().stroke_border(p.ac.opacity(0.28), 1.0))
        .frame(FrameSpec::new().max_width(f64::INFINITY).max_height(f64::INFINITY))
        .background(RoundedRectangle::new(12.0).fill(p.acs.opacity(0.5)))
        .overlay(RoundedRectangle::new(12.0).stroke_border_style(p.ac.opacity(0.6), StrokeStyle { dash: vec![6.0, 4.0], ..StrokeStyle::width(1.5) }))
        .padding(8.0)
        .allows_hit_testing(false)
        .transition(Transition::opacity())
        .id("drop-hint")
}

/// The chat panel (call from the shell's root closure every render).
pub fn chat_panel_view(h: &ChatPanelHandle) -> View {
    chat_panel_in_shell(h, 0.0, None)
}

/// `leading` is the file tree's contribution to window-space coordinates.
/// The rail and the transcript can each be repositioned by either toggle.
pub(crate) fn chat_panel_in_shell(h: &ChatPanelHandle, leading: f64, tree_motion: Option<Animation>) -> View {
    let m = h.borrow();
    let p = palette();
    let engine = m.engine.selected;
    let setup = matches!(m.engine.effective, Effective::None);
    let voice_on = m.voice_active();
    // specs/06 §11: Reduce Motion → no slides/fades (rail, dock, popovers, voice overlay).
    let reduce = m.reduce_motion.unwrap_or_else(kit_platform::workspace::reduce_motion);
    let motion = |a: Animation| (!reduce).then_some(a);

    let column_max = m.rail.column_max;
    let transcript = transcript_column(
        m.messages.clone(),
        TranscriptConfig {
            actions: actions(h),
            engine,
            engine_label: m.engine.label(),
            scope: scope_kind(&m.scope),
            git_on: (m.services().hooks.git_commit)(),
            local_ready: m.engine.local.installed,
        },
        column_max,
    )
    .max_height_infinity()
    .id(("transcript", m.session.to_string()));

    let bottom: View = if voice_on {
        EmptyView::new().into_view()
    } else if setup {
        setup_card(h)
    } else {
        composer_view(h, &m)
    };
    let anchor = matches!(m.popover, Some(Popover::Mention { .. })).then_some(m.popover_anchor).flatten();
    let bottom_pad = m.composer_height + 6.0;
    let popover = (!voice_on && !setup).then(|| popover_view(h, &m)).flatten().map(|v| {
        let v = v.fixed_size();
        let place = move |v: View, leading: f64| {
            v.padding_insets(EdgeInsets { top: 0.0, leading, bottom: bottom_pad, trailing: 0.0 })
                .frame(FrameSpec::new().max_width(f64::INFINITY).max_height(f64::INFINITY).alignment(Alignment::BOTTOM_LEADING))
        };
        match anchor {
            None => place(v, 28.0),
            // Concept B: the @-card hangs under the typed `@`, its leading edge 8 pt left of it,
            // kept inside the column.
            Some(at_x) => GeometryReader::new(move |g: &GeometryProxy| {
                let x = at_x - g.frame_in(&CoordinateSpace::Global).origin.x - 8.0;
                place(v.clone(), x.clamp(28.0, (g.size().width - MENTION_POPOVER_WIDTH - 16.0).max(28.0)))
            }),
        }
    });
    let fit = |view: View| view.frame(FrameSpec::new().max_width(column_max + 44.0));
    let dock = dock_view(h, &m).map(|d| fit(d.id(("dock-pulse", m.dock_pulse))));
    let main = VStack::new(views![transcript, dock, fit(bottom)])
        .spacing(0.0)
        .animation(motion(SageMotion::smooth()), &(m.dock.is_some(), setup))
        .frame(FrameSpec::new().max_width(f64::INFINITY).max_height(f64::INFINITY));
    let main = ZStack::new(views![main, popover.map(|v| v.transition(Transition::opacity()))])
        .alignment(Alignment::BOTTOM_LEADING)
        // Popovers fade 0.14 s (specs/06 §11).
        .animation(motion(SageMotion::quick()), &m.popover.is_some())
        .into_view();

    // Each column has a clipped document backing layer. Reflow once at the target
    // width and move the complete surfaces together, including AppKit text views.
    // The main document stays in the same slot through push, overlay and reversal.
    let open = m.rail.open;
    let overlay = m.rail.overlay;
    let sliding = m.rail.sliding && !reduce;
    let rail = (open || sliding).then(|| rail_view(h, &m, sliding));
    let dismiss = Rc::downgrade(h);
    let body = GeometryReader::new(move |g: &GeometryProxy| {
        use kit_ui::view::DocumentMotion;
        let size = g.size();
        let push = if open && !overlay { RAIL_WIDTH } else { 0.0 };
        let tree_phase = u8::from(leading > 0.0) << 1;
        let animation = if reduce { None } else { tree_motion.or_else(|| sliding.then(|| SageMotion::pane(open))) };
        let inset = push + ((size.width - push - column_max - 44.0) * 0.5).max(0.0);
        let column = main.clone()
            .frame(FrameSpec::fixed((size.width - push).max(0.0), size.height))
            .padding_edges(Edges::LEADING, push);
        let column = ScrollView::vertical(column)
            .shows_indicators(false)
            .document_motion(DocumentMotion {
                phase: tree_phase | u8::from(open && !overlay),
                viewport: true,
                anchor: leading + inset,
                translation: 0.0,
                opacity: 1.0,
                enter_from: None,
                animation,
            })
            .frame(FrameSpec::fixed(size.width, size.height));
        // The narrow drawer covers the transcript. Dim it gently, keep text
        // behind the drawer completely occluded, and eat the dismissing click.
        let shade = overlay.then(|| {
            let dismiss = dismiss.clone();
            Rectangle::new().fill(Color::BLACK)
                .opacity(if open { 0.18 } else { 0.0 })
                .animation(animation, open)
                .on_tap(move || with(&dismiss, |m| m.dismiss_rail_overlay()))
                .allows_hit_testing(open)
                .accessibility_hidden(true)
                .id("rail-shade")
        });
        let pane = rail.clone().map(|list| {
            let frame = FrameSpec::fixed(RAIL_WIDTH, size.height);
            ScrollView::vertical(list.frame(frame.clone()))
                .shows_indicators(false)
                .document_motion(DocumentMotion {
                    phase: tree_phase | u8::from(open),
                    viewport: true,
                    anchor: leading,
                    translation: if open { 0.0 } else { -RAIL_WIDTH },
                    opacity: 1.0,
                    enter_from: (open && sliding).then_some((-RAIL_WIDTH, 1.0)),
                    animation,
                })
                .frame(frame)
                .allows_hit_testing(open)
                .accessibility_hidden(!open)
                .id("rail-viewport")
        });
        ZStack::new(views![column, shade, pane]).alignment(Alignment::LEADING)
    });

    let content = VStack::new(views![header_view(h, &m, leading > 0.0, tree_motion), body]).spacing(0.0);
    let voice = voice_on.then(|| m.voice.as_ref().map(|v| voice_overlay(v).transition(Transition::opacity()))).flatten();
    let hw = h.clone();
    let hd = h.clone();
    let hh = h.clone();
    ZStack::new(views![content, m.drop_hover.then(drop_hint), voice])
        .animation(motion(Animation::ease_out(0.12)), &voice_on)
        .frame(FrameSpec::new().max_width(f64::INFINITY).max_height(f64::INFINITY))
        .background(p.bg)
        .on_geometry_change(move |size: Size| {
            if let Ok(mut m) = hw.try_borrow_mut() {
                m.set_width(size.width);
            }
        })
        .on_drop(&[DropType::Object, DropType::FileUrl], move |info: DropInfo| match hd.try_borrow_mut() {
            Ok(mut m) => m.drop_payload(&info.payload),
            Err(_) => false,
        })
        .on_drop_hover(move |inside| {
            if let Ok(mut m) = hh.try_borrow_mut() {
                if m.drop_hover != inside {
                    m.drop_hover = inside;
                    invalidate();
                }
            }
        })
        .id("chat-panel")
}

/// Panel-level shortcuts while the chat is visible: Esc (popover / dock / stop / edit), ⇧⌘H rail,
/// ⌘K rail search. Install once per panel (`ChatPanelModel::install_shortcuts`).
pub fn shortcut(m: &mut ChatPanelModel, ev: &KeyEvent) -> bool {
    if !m.visible || (m.svc.hooks.shell_overlay_open)() {
        return false;
    }
    let cmd = Modifiers::COMMAND;
    let cmd_shift = Modifiers(Modifiers::COMMAND.0 | Modifiers::SHIFT.0);
    if ev.key == Some(kit_ui::events::Key::Escape) && ev.modifiers == Modifiers::NONE {
        return m.escape();
    }
    let ch = ev.chars_ignoring_modifiers.to_lowercase();
    if ev.modifiers == cmd_shift && (ch == "h" || ev.key_code == 4) {
        m.toggle_rail();
        return true;
    }
    if ev.modifiers == cmd && (ch == "k" || ev.key_code == 40) {
        m.focus_rail_search();
        return true;
    }
    false
}
