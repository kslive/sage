//! Engine switcher UI (owner SageEngines, W10; ARCHITECTURE §6.10–6.11, specs/02 R21–R23):
//!
//! * [`engine_segmented`] — the always-visible `SageSegmented` «✦ На Mac | DeepSeek | GLM •» of the chat
//!   header (chat mockup concept B): one tap switches, the switch applies to the NEXT request; an
//!   engine that cannot answer is dimmed with a dot and routes to «Подключить…» / «Скачать…».
//! * [`model_chip`] — «deepseek-v4-flash ⌄» with its menu: the selected engine's models, «Думать
//!   дольше» (cloud with a key only), links for engines that are not ready («GLM: нужен ключ ·
//!   Подключить…»), «Настройки ИИ…».
//! * [`engine_footer`] — the sidebar-footer engine line (model · «облако DeepSeek» / «работает
//!   локально») with an engine menu.
//! * [`engine_settings_section`] — Settings › ИИ (settings mockup B): engine tiles with live state,
//!   local models (new / previous generation, honest download progress, verify, cancel, retry, select,
//!   delete) and the cloud key blocks (validation, masked key, model, GLM region).
//! * [`llm_row`] — pure data of one local-model row, shared with onboarding.
//!
//! Main thread only. Views read `EngineStore::snapshot()` (cached state, µs) at every render; store and
//! download notifications arrive on other threads and become one coalesced main-thread `invalidate()`.
//! Menus are in-tree overlays (no `NSPopover`): they work in offscreen windows, open in one render and
//! close on a click anywhere outside them.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use kit_cloud::{ClientError, CloudProvider, CloudRegion};
use kit_platform::http::CancelToken;
use kit_platform::main_thread::run_on_main;
use kit_ui::prelude::*;
use sage_ai::Subscription;
use sage_ai::engine::{AiEngine, CloudEngineState, EngineSnapshot, EngineStore, cloud_model_subtitle};
use sage_ai::models::{ModelGroup, ModelSpec, ModelState};
use sage_core::localization::{Key, fill, plural, t};
use sage_design::prelude::*;

use crate::ui::settings::chrome::{
    BODY_LH, BtnKind, CardItem, ModelRow, Status, Tile, btn, card_head, css_lh, display_font, field, icon_btn, model_row,
    more_row, pill, select_field, selected_mark, spinner, sub_head, ui_font,
};
use crate::ui::settings::glyphs::{Glyph, glyph};
use crate::ui::settings::worker::spawn_then;
use crate::ui::sidebar;

/// Sidebar-footer engine menu width at the default 246-pt sidebar (chat mockup B); narrower
/// sidebars get a narrower menu.
const FOOTER_MENU_WIDTH: f64 = 230.0;
/// The menu sits this far left of the footer line (8-pt inset from the sidebar edge).
const FOOTER_MENU_OUTSET: f64 = 4.0;

/// Where a disabled engine / link sends the user (the shell routes all of them to Settings › ИИ).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EngineLink {
    ConnectKey(CloudProvider),
    DownloadModel(&'static str),
    AllModels,
}

/// Handle shared by the engine views of one window (build once; it holds the store subscription).
#[derive(Clone)]
pub struct EngineUi {
    pub store: EngineStore,
    pub on_link: Rc<dyn Fn(EngineLink)>,
    _watch: Rc<Subscription>,
}

impl EngineUi {
    pub fn new(store: EngineStore, on_link: Rc<dyn Fn(EngineLink)>) -> EngineUi {
        let wake = invalidator();
        let watch = store.subscribe(Arc::new(move |_: &EngineSnapshot| wake()));
        EngineUi { store, on_link, _watch: Rc::new(watch) }
    }

    fn link(&self, l: EngineLink) {
        (self.on_link)(l)
    }
}

/// A coalesced main-thread `invalidate()` callable from any thread (at most one hop pending).
fn invalidator() -> Arc<dyn Fn() + Send + Sync> {
    let pending = Arc::new(AtomicBool::new(false));
    Arc::new(move || {
        if !pending.swap(true, Ordering::AcqRel) {
            let pending = pending.clone();
            run_on_main(move || {
                pending.store(false, Ordering::Release);
                invalidate();
            });
        }
    })
}

/// The link that makes `e` ready.
fn link_for(snap: &EngineSnapshot, e: AiEngine) -> EngineLink {
    match e.cloud() {
        Some(p) => EngineLink::ConnectKey(p),
        None => EngineLink::DownloadModel(snap.local.model_id),
    }
}

/// «GLM: нужен ключ» / «На Mac: модель не скачана».
fn not_ready_text(e: AiEngine) -> String {
    match e.cloud() {
        Some(p) => fill(t(Key::EngineKeyMissing), &[("name", p.display_name())]),
        None => t(Key::EngineModelMissing).to_owned(),
    }
}

/// «41 %» of a download.
fn percent(done: u64, total: u64) -> (f64, String) {
    let f = if total == 0 { 0.0 } else { (done as f64 / total as f64).clamp(0.0, 1.0) };
    (f, format!("{} %", (f * 100.0).floor() as i64))
}

// ── segmented ──────────────────────────────────────────────────────────────────────────────────

/// «✦ На Mac | DeepSeek | GLM •» (`SageSegmented`, accent thumb sliding with `matchedGeometryEffect`,
/// smooth 0.2 s). A tap on a ready engine selects it (written to `sage.ai.engine`, used by the next
/// request); a tap on an engine that is not ready opens its link and leaves the selection alone.
pub fn engine_segmented(ui: &EngineUi) -> View {
    let ui = ui.clone();
    stateful(move |scope| {
        let ns = scope.namespace();
        let snap = ui.store.snapshot();
        let items: Vec<SegmentItem<AiEngine>> = AiEngine::ALL
            .into_iter()
            .map(|e| {
                let item = SegmentItem::new(e, e.display_name()).disabled(!snap.is_ready(e));
                if e == AiEngine::Local { item.icon(|fg: Color| spark_mark(12.0, fg)) } else { item }
            })
            .collect();
        let ui2 = ui.clone();
        // Runs inside `with_animation(smooth)` (SageSegmented): the invalidate carries the animation,
        // so the thumb slides in the very next render.
        let on_select: Rc<dyn Fn(AiEngine)> = Rc::new(move |e| {
            let snap = ui2.store.snapshot();
            if !snap.is_ready(e) {
                ui2.link(link_for(&snap, e));
            } else if e != snap.selected || snap.selected_implicitly {
                ui2.store.select(e);
                invalidate();
            }
        });
        let tips: Vec<String> = AiEngine::ALL.into_iter().filter(|e| !snap.is_ready(*e)).map(not_ready_text).collect();
        let body = sage_segmented_body(&palette(), &items, &snap.selected, true, Some(ns), Some(on_select));
        if tips.is_empty() { body } else { body.help(&tips.join("\n")) }
    })
}

// ── model chip + menu ──────────────────────────────────────────────────────────────────────────

/// Text of the model chip and whether the selected engine is ready.
fn chip_text(snap: &EngineSnapshot) -> (String, bool) {
    match snap.selected.cloud() {
        None if snap.local.installed => (snap.local.display.to_owned(), true),
        None => match snap.local.downloading {
            Some((done, total)) => (fill(t(Key::EngineDownloading), &[("progress", &percent(done, total).1)]), false),
            None => (t(Key::EngineDownload).to_owned(), false),
        },
        Some(p) if !snap.cloud(p).has_key => (t(Key::EngineConnect).to_owned(), false),
        Some(p) => (snap.cloud(p).effective_model().unwrap_or_else(|| p.display_name().to_owned()), true),
    }
}

/// Lists the selected cloud provider's models when the menu opens and none are cached yet.
fn prefetch(store: &EngineStore) {
    let snap = store.snapshot();
    if let Some(p) = snap.selected.cloud() {
        let c = snap.cloud(p);
        if c.has_key && c.models.is_empty() && !c.checking {
            store.refresh_models(p);
        }
    }
}

/// Full-window transparent layer under an open menu: a click outside the menu closes it.
fn dismiss_layer(close: Rc<dyn Fn()>) -> View {
    Rectangle::new()
        .fill(Color::CLEAR)
        .frame(FrameSpec::fixed(8000.0, 8000.0))
        .content_shape(Rectangle::new())
        .on_tap(move || close())
        .id("engine-menu-dismiss")
}

/// `.pop`: `#131417` (dark) / `bg2`, 1 pt `bd2`, radius 11, elevation; `.mopop` padding 8, gap 2.
fn menu_card(rows: Vec<View>, width: f64) -> View {
    let p = palette();
    let bg = if p.is_dark { rgb(0x131417) } else { p.bg2 };
    VStack::new(rows)
        .alignment(HAlign::Leading)
        .spacing(2.0)
        .padding(8.0)
        .frame(FrameSpec::new().width(width).alignment(Alignment::TOP_LEADING))
        .background(RoundedRectangle::new(Radius::LG).fill(bg))
        .overlay(RoundedRectangle::new(Radius::LG).stroke_border(p.bd2, 1.0).allows_hit_testing(false))
        .sage_elevation(&p)
        .content_shape(RoundedRectangle::new(Radius::LG))
}

/// `.cap`: 11 semibold caps, tracking .44, `tx3`, padding 6/8/4.
fn menu_caption(text: &str) -> View {
    Text::new(text)
        .font(sage_font(11.0, FontWeight::Semibold))
        .tracking(0.44)
        .text_case(Some(TextCase::Uppercase))
        .foreground(palette().tx3)
        .fixed_size()
        .padding_insets(EdgeInsets { top: 6.0, leading: 8.0, bottom: 4.0, trailing: 8.0 })
}

/// `.sepl`: 1 pt `bd` bleeding through the card padding, margin 4.
fn menu_separator() -> View {
    Rectangle::new().fill(palette().bd).frame(FrameSpec::new().height(1.0)).padding_edges(Edges::VERTICAL, 4.0).padding_edges(Edges::HORIZONTAL, -8.0)
}

/// `.erow .nm` + `.ds`; both wrap (two lines at most) in a menu narrower than their text.
fn two_lines(title: &str, sub: &str) -> View {
    let p = palette();
    VStack::new(views![
        Text::new(title).font(sage_font(12.5, FontWeight::Medium)).foreground(p.tx).line_limit(Some(2)).fixed_size_axes(false, true),
        (!sub.is_empty()).then(|| {
            Text::new(sub).font(sage_font(11.5, FontWeight::Regular)).foreground(p.tx3).line_limit(Some(2)).fixed_size_axes(false, true)
        }),
    ])
    .alignment(HAlign::Leading)
    .spacing(1.0)
    .into_view()
}

/// `.erow`: ✓ (hidden unless selected), name + description, optional trailing control; the current
/// row on `bgh`, hover on `bgh`.
fn menu_row(title: &str, sub: &str, selected: bool, trailing: Option<View>, on_tap: Option<Rc<dyn Fn()>>) -> View {
    let p = palette();
    let row = HStack::new(views![
        glyph(Glyph::Check, 14.0, 1.8, p.ac).opacity(if selected { 1.0 } else { 0.0 }),
        two_lines(title, sub),
        Spacer::min_length(8.0),
        trailing,
    ])
    .spacing(10.0)
    .alignment(VAlign::Center)
    .padding_insets(EdgeInsets { top: 7.0, leading: 8.0, bottom: 7.0, trailing: 8.0 })
    .frame(FrameSpec::new().max_width(f64::INFINITY).alignment(Alignment::LEADING))
    .background(RoundedRectangle::new(Radius::SM).fill(if selected { p.bgh } else { Color::CLEAR }))
    .content_shape(RoundedRectangle::new(Radius::SM));
    match on_tap {
        Some(f) => Button::new(move || f(), row).button_style(ButtonStyle::Plain).hover_highlight(p.bgh, Radius::SM),
        None => row,
    }
}

/// `.lk`: 12 `tx2` text with an optional accent action on the right («Подключить…»).
fn link_row(text: &str, action: Option<&str>, on_tap: Rc<dyn Fn()>) -> View {
    let p = palette();
    let row = HStack::new(views![
        Text::new(text).font(sage_font(12.0, FontWeight::Regular)).foreground(p.tx2).fixed_size(),
        Spacer::min_length(10.0),
        action.map(|a| Text::new(a).font(sage_font(12.0, FontWeight::Regular)).foreground(p.ac).fixed_size()),
    ])
    .padding_insets(EdgeInsets { top: 6.0, leading: 8.0, bottom: 4.0, trailing: 8.0 })
    .frame(FrameSpec::new().max_width(f64::INFINITY).alignment(Alignment::LEADING))
    .content_shape(Rectangle::new());
    Button::new(move || on_tap(), row).button_style(ButtonStyle::Plain).hover_highlight(p.bgh, Radius::SM)
}

/// The model menu (chat mockup B `.mopop`, 300 pt).
fn model_menu(ui: &EngineUi, snap: &EngineSnapshot, close: Rc<dyn Fn()>) -> View {
    let mut rows: Vec<View> = Vec::new();
    let caption = match snap.selected.cloud() {
        Some(p) => fill(t(Key::EngineModelOf), &[("name", p.display_name())]),
        None => t(Key::EngineModelLocal).to_owned(),
    };
    rows.push(menu_caption(&caption));
    match snap.selected.cloud() {
        None => {
            let mut ids = snap.local.installed_ids.clone();
            if !ids.contains(&snap.local.model_id) {
                ids.push(snap.local.model_id);
            }
            for id in ids {
                let Some(spec) = ui.store.models().spec(id) else { continue };
                let installed = snap.local.installed_ids.contains(&id);
                let selected = id == snap.local.model_id;
                let sub = if installed {
                    sage_core::formatting::file_size(spec.size_bytes as i64, sage_core::localization::language())
                } else {
                    match snap.local.downloading {
                        Some((done, total)) => fill(t(Key::EngineDownloading), &[("progress", &percent(done, total).1)]),
                        None => t(Key::SettingsEngineNeedsModel).to_owned(),
                    }
                };
                let (ui2, close) = (ui.clone(), close.clone());
                rows.push(
                    menu_row(
                        spec.name,
                        &sub,
                        selected,
                        None,
                        Some(Rc::new(move || {
                            close();
                            if installed {
                                ui2.store.set_local_model(id);
                            } else {
                                ui2.link(EngineLink::DownloadModel(id));
                            }
                        })),
                    )
                    .id(("model", id)),
                );
            }
        }
        Some(p) => {
            let c = snap.cloud(p);
            let mut models = c.models.clone();
            if let Some(m) = &c.model
                && !models.contains(m)
            {
                models.insert(0, m.clone());
            }
            if models.is_empty() && c.has_key {
                let note = match &c.list_error {
                    Some(_) if !c.checking => fill(t(Key::EngineUnreachable), &[("name", p.display_name())]),
                    _ => t(Key::EngineModelsLoading).to_owned(),
                };
                rows.push(menu_row(&note, "", false, None, None));
            }
            let current = c.effective_model();
            for m in models {
                let selected = current.as_deref() == Some(m.as_str());
                let sub = cloud_model_subtitle(c, &m);
                let (ui2, close, id) = (ui.clone(), close.clone(), m.clone());
                rows.push(
                    menu_row(
                        &m,
                        &sub,
                        selected,
                        None,
                        Some(Rc::new(move || {
                            close();
                            ui2.store.set_cloud_model(p, &id);
                        })),
                    )
                    .id(("model", m.clone())),
                );
            }
            if snap.think_longer_available() {
                rows.push(menu_separator());
                let (get, set) = (ui.store.clone(), ui.store.clone());
                let think = Binding::new(move || get.snapshot().think_longer, move |v| set.set_think_longer(v));
                let flip = think.clone();
                rows.push(
                    menu_row(
                        t(Key::EngineThinkLonger),
                        t(Key::EngineThinkLongerSub),
                        false,
                        Some(sage_toggle(think)),
                        Some(Rc::new(move || flip.set(!flip.get()))),
                    )
                    .id("think-longer"),
                );
            }
        }
    }
    rows.push(menu_separator());
    for e in AiEngine::ALL.into_iter().filter(|e| !snap.is_ready(*e)) {
        let (ui2, close, link) = (ui.clone(), close.clone(), link_for(snap, e));
        let action = if e.cloud().is_some() { t(Key::EngineConnect) } else { t(Key::EngineDownload) };
        rows.push(
            link_row(
                &not_ready_text(e),
                Some(action),
                Rc::new(move || {
                    close();
                    ui2.link(link);
                }),
            )
            .id(("link", e.id())),
        );
    }
    let ui2 = ui.clone();
    rows.push(
        link_row(
            t(Key::EngineAiSettings),
            None,
            Rc::new(move || {
                close();
                ui2.link(EngineLink::AllModels);
            }),
        )
        .id("ai-settings"),
    );
    menu_card(rows, 300.0).id("model-menu")
}

/// Model chip «deepseek-v4-flash ⌄» (`.model`: 28 pt, r8, 1 pt `bd`, 12 `tx2`; open = `bgh`/`bd2`/`tx`)
/// with its menu below, trailing edges aligned (chat mockup B). `open` is the caller's state (the
/// `/модель` command opens it too).
pub fn model_chip(ui: &EngineUi, open: Binding<bool>) -> View {
    let p = palette();
    let snap = ui.store.snapshot();
    let is_open = open.get();
    let (text, ready) = chip_text(&snap);
    let fg = if is_open { p.tx } else if ready { p.tx2 } else { p.tx3 };
    let (toggle, store) = (open.clone(), ui.store.clone());
    let chip = Button::new(
        move || {
            let now = !toggle.get();
            if now {
                prefetch(&store);
            }
            toggle.set(now);
        },
        HStack::new(views![
            Text::new(text.as_str()).font(sage_font(12.0, FontWeight::Regular)).foreground(fg).fixed_size(),
            glyph_icon(SageGlyph::ChevronDown, 11.0, p.tx3),
        ])
        .spacing(6.0)
        .padding_edges(Edges::LEADING, 10.0)
        .padding_edges(Edges::TRAILING, 8.0)
        .frame(FrameSpec::new().height(28.0))
        .background(RoundedRectangle::new(Radius::SM).fill(if is_open { p.bgh } else { Color::CLEAR }))
        .overlay(RoundedRectangle::new(Radius::SM).stroke_border(if is_open { p.bd2 } else { p.bd }, 1.0).allows_hit_testing(false))
        .content_shape(RoundedRectangle::new(Radius::SM)),
    )
    .button_style(ButtonStyle::Plain);
    if !is_open {
        return chip;
    }
    let close: Rc<dyn Fn()> = Rc::new(move || open.set(false));
    let menu = model_menu(ui, &snap, close.clone());
    chip.overlay(dismiss_layer(close))
        .overlay_aligned(
            menu.offset(0.0, 4.0).frame(FrameSpec::new().height(0.0).alignment(Alignment::TOP_TRAILING)),
            Alignment::BOTTOM_TRAILING,
        )
        .z_index(1.0)
}

// ── sidebar footer ─────────────────────────────────────────────────────────────────────────────

/// `(line 1, line 2, ready)` of the footer: model + «работает локально» / «облако DeepSeek».
fn footer_lines(snap: &EngineSnapshot) -> (String, String, bool) {
    match snap.selected.cloud() {
        None => {
            let second = match (snap.local.installed, snap.local.downloading) {
                (true, _) => t(Key::AppLocalRunning).to_owned(),
                (false, Some((done, total))) => fill(t(Key::EngineDownloading), &[("progress", &percent(done, total).1)]),
                (false, None) => t(Key::EngineFooterNeedsModel).to_owned(),
            };
            (snap.local.display.to_owned(), second, snap.local.installed)
        }
        Some(p) => {
            let c = snap.cloud(p);
            if c.has_key {
                let first = c.effective_model().unwrap_or_else(|| p.display_name().to_owned());
                (first, fill(t(Key::EngineFooterCloud), &[("name", p.display_name())]), true)
            } else {
                (p.display_name().to_owned(), t(Key::EngineFooterNeedsKey).to_owned(), false)
            }
        }
    }
}

/// Subtitle of an engine in the footer menu (its model or what it needs).
fn engine_status_text(snap: &EngineSnapshot, e: AiEngine) -> String {
    match e.cloud() {
        None if snap.local.installed => snap.local.display.to_owned(),
        None => match snap.local.downloading {
            Some((done, total)) => fill(t(Key::EngineDownloading), &[("progress", &percent(done, total).1)]),
            None => t(Key::SettingsEngineNeedsModel).to_owned(),
        },
        Some(p) => {
            let c = snap.cloud(p);
            match (c.has_key, c.effective_model()) {
                (true, Some(m)) => m,
                (true, None) => t(Key::SettingsEngineKeyActive).to_owned(),
                (false, _) => t(Key::SettingsEngineNoKey).to_owned(),
            }
        }
    }
}

/// The footer engine menu: the three engines (✓ on the selected one; a ready engine switches at once,
/// one that is not ready opens its link) and «Настройки ИИ…»; `width` fits the sidebar (rows wrap).
fn footer_menu(ui: &EngineUi, snap: &EngineSnapshot, close: Rc<dyn Fn()>, width: f64) -> View {
    let mut rows = vec![menu_caption(t(Key::EngineCaption))];
    for e in AiEngine::ALL {
        let ready = snap.is_ready(e);
        let (ui2, close, link) = (ui.clone(), close.clone(), link_for(snap, e));
        rows.push(
            menu_row(
                e.display_name(),
                &engine_status_text(snap, e),
                e == snap.selected,
                None,
                Some(Rc::new(move || {
                    close();
                    if ready {
                        ui2.store.select(e);
                    } else {
                        ui2.link(link);
                    }
                })),
            )
            .id(("engine", e.id())),
        );
    }
    rows.push(menu_separator());
    let ui2 = ui.clone();
    rows.push(
        link_row(
            t(Key::EngineAiSettings),
            None,
            Rc::new(move || {
                close();
                ui2.link(EngineLink::AllModels);
            }),
        )
        .id("ai-settings"),
    );
    menu_card(rows, width).id("engine-menu")
}

/// Sidebar footer engine line (chat mockup B `.sb-foot`): status dot (accent = ready), model (12
/// medium) over «облако DeepSeek» / «работает локально» (10.5 `tx3`) and ⇅; a click opens the engine
/// menu above it. The text column takes all the width left of ⇅ and wraps (at most two lines each)
/// instead of truncating, so every engine × model fits down to the 200-pt minimum sidebar. The shell
/// adds the gear 2 pt after ⇅ ([`crate::ui::sidebar::engine_footer_view`]).
pub fn engine_footer(ui: &EngineUi, open: Binding<bool>) -> View {
    let p = palette();
    let snap = ui.store.snapshot();
    let (first, second, ready) = footer_lines(&snap);
    let is_open = open.get();
    let toggle = open.clone();
    let line = Button::new(
        move || toggle.set(!toggle.get()),
        HStack::new(views![
            if ready { status_dot(7.0, None) } else { Circle::new().fill(p.tx3).frame(FrameSpec::fixed(7.0, 7.0)) },
            VStack::new(views![
                Text::new(first.as_str())
                    .font(sage_font(12.0, FontWeight::Medium))
                    .foreground(p.tx)
                    .line_limit(Some(2))
                    .fixed_size_axes(false, true),
                Text::new(second.as_str())
                    .font(sage_font(10.5, FontWeight::Regular))
                    .foreground(p.tx3)
                    .line_limit(Some(2))
                    .fixed_size_axes(false, true),
            ])
            .alignment(HAlign::Leading)
            .spacing(1.0)
            .frame(FrameSpec::new().max_width(f64::INFINITY).alignment(Alignment::LEADING)),
            glyph_icon(SageGlyph::UpDown, 12.0, if is_open { p.tx } else { p.tx3 }).frame(FrameSpec::fixed(20.0, 20.0)),
        ])
        .spacing(9.0)
        .alignment(VAlign::Center)
        .content_shape(Rectangle::new()),
    )
    .button_style(ButtonStyle::Plain)
    .id("engine-footer");
    if !is_open {
        return line;
    }
    let close: Rc<dyn Fn()> = Rc::new(move || open.set(false));
    let (ui2, close2) = (ui.clone(), close.clone());
    // The menu spans the sidebar between its 8-pt insets (230 pt at the default 246), down to the
    // 200-pt minimum: line width + ⇅ → gear gap + gear + footer padding − the 4-pt outset below.
    let menu = GeometryReader::new(move |g: &GeometryProxy| {
        let trailing = sidebar::ENGINE_FOOTER_GAP + sidebar::FOOTER_GEAR + sidebar::FOOTER_PAD_X - FOOTER_MENU_OUTSET;
        let width = (g.size().width + trailing).min(FOOTER_MENU_WIDTH);
        footer_menu(&ui2, &ui2.store.snapshot(), close2.clone(), width)
            .offset(-FOOTER_MENU_OUTSET, -8.0)
            .frame(FrameSpec::new().height(0.0).alignment(Alignment::BOTTOM_LEADING))
    });
    line.overlay(dismiss_layer(close))
        .overlay_aligned(menu.frame(FrameSpec::new().height(0.0)), Alignment::TOP_LEADING)
        .z_index(1.0)
}

// ── shared local-model row data ────────────────────────────────────────────────────────────────

/// What a local-model row offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LlmAction {
    /// Installed and selected («Выбрана»).
    Selected,
    /// Installed, not selected: «Выбрать» (+ delete).
    Use,
    Download,
    /// Downloading: «Отмена».
    Cancel,
    /// Checking the finished files (spinner, no action).
    Verifying,
    /// The last download failed: «Повторить» (technical detail in the payload).
    Retry(String),
}

/// Pure data of one local-model row (Settings › ИИ, onboarding).
#[derive(Clone, Debug, PartialEq)]
pub struct LlmRow {
    pub spec: &'static ModelSpec,
    /// «Рекомендуем».
    pub badge: Option<&'static str>,
    /// One-line description («Лучший баланс скорости и качества»).
    pub desc: &'static str,
    /// Status line: «3,0 ГБ · для Mac от 8 ГБ», «Скачивается · 2,4 ГБ из 5,8 ГБ», «Проверяю файлы…»,
    /// «Не удалось скачать — проверьте сеть» (`error`).
    pub status: String,
    pub error: bool,
    /// `(fraction, «41 %»)` while downloading (honest bytes in flight) or verifying (full bar).
    pub progress: Option<(f64, String)>,
    pub action: LlmAction,
    /// The Mac has at least the recommended memory.
    pub fits: bool,
}

/// Row data of `spec` in `state`; `selected` = the `sage.model.llm` choice.
pub fn llm_row(spec: &'static ModelSpec, state: &ModelState, selected: bool, physical_memory: u64) -> LlmRow {
    let lang = sage_core::localization::language();
    let size = sage_core::formatting::file_size(spec.size_bytes as i64, lang);
    let meta = fill(t(Key::ModelsMeta), &[("size", &size), ("ram", &spec.ram_gb.to_string())]);
    let (status, error, progress, action) = match state {
        ModelState::Downloading { done, total } => {
            let total = (*total).max(*done);
            let text = fill(
                t(Key::SettingsDownloadingOf),
                &[
                    ("done", &sage_core::formatting::file_size(*done as i64, lang)),
                    ("total", &sage_core::formatting::file_size(total as i64, lang)),
                ],
            );
            (text, false, Some(percent(*done, total)), LlmAction::Cancel)
        }
        ModelState::Verifying => (t(Key::ModelsVerifying).to_owned(), false, Some((1.0, "100 %".to_owned())), LlmAction::Verifying),
        ModelState::Failed(msg) => (t(Key::ModelsFailed).to_owned(), true, None, LlmAction::Retry(msg.clone())),
        ModelState::Installed if selected => (meta, false, None, LlmAction::Selected),
        ModelState::Installed => (meta, false, None, LlmAction::Use),
        ModelState::NotInstalled => (meta, false, None, LlmAction::Download),
    };
    LlmRow {
        spec,
        badge: (spec.group == ModelGroup::Recommended).then(|| t(Key::ModelsRecommended)),
        desc: Key::from_name(spec.desc_key).map_or("", t),
        status,
        error,
        progress,
        action,
        fits: spec.fits_memory(physical_memory),
    }
}

// ── Settings › ИИ ──────────────────────────────────────────────────────────────────────────────

thread_local! {
    /// «Ещё 5 моделей Qwen3» expanded (reset when the ИИ tab disappears).
    static PREV_EXPANDED: RefCell<Option<State<bool>>> = const { RefCell::new(None) };
}

fn prev_expanded() -> State<bool> {
    PREV_EXPANDED.with(|c| c.borrow_mut().get_or_insert_with(|| State::new(false)).clone())
}

/// Download progress of every model (not only the selected one, which the store already reports)
/// → coalesced re-render while the ИИ tab is shown.
struct SettingsWatch {
    _models: Subscription,
}

/// The ИИ tab's cards (settings mockup B), each a list of card children for SageSettings' `card`:
/// engine tiles · models on this Mac · cloud keys.
pub fn engine_settings_section(ui: &EngineUi) -> Vec<Vec<CardItem>> {
    let snap = ui.store.snapshot();
    vec![engines_card(ui, &snap), local_models_card(ui, &snap), cloud_card(ui, &snap)]
}

/// `.radio`: 15 pt ring (`bd2`; on: accent ring + 8 pt dot).
fn radio(on: bool) -> View {
    let p = palette();
    ZStack::new(views![
        Circle::new().stroke_border(if on { p.ac } else { p.bd2 }, 1.5),
        on.then(|| Circle::new().fill(p.ac).frame(FrameSpec::fixed(8.0, 8.0))),
    ])
    .frame(FrameSpec::fixed(15.0, 15.0))
}

/// Status line of an engine tile and whether the engine is ready.
fn tile_status(snap: &EngineSnapshot, e: AiEngine) -> (String, bool) {
    match e.cloud() {
        None => (engine_status_text(snap, e), snap.local.installed),
        Some(p) => {
            let c = snap.cloud(p);
            if c.has_key {
                (engine_status_text(snap, e), true)
            } else if c.checking {
                (t(Key::SettingsEngineChecking).to_owned(), false)
            } else if snap.selected == e {
                (t(Key::SettingsEngineNeedsKey).to_owned(), false)
            } else {
                (t(Key::SettingsEngineNoKey).to_owned(), false)
            }
        }
    }
}

/// `.etile`: 1.5 pt border r11 (on: accent border on `acs`), 30 pt icon tile, name 13.5 semibold,
/// status dot + 11.5 line, radio top-right. A click selects the engine (even one that is not ready:
/// the cards below show what it needs).
fn engine_tile(ui: &EngineUi, snap: &EngineSnapshot, e: AiEngine) -> View {
    let p = palette();
    let on = snap.selected == e;
    let (status, ok) = tile_status(snap, e);
    let (ibg, ifg) = if on { (p.ac, p.on_accent) } else { (p.bg3, p.tx2) };
    let icon_inner = match e {
        AiEngine::Local => glyph(Glyph::Mac, 16.0, 1.4, ifg),
        AiEngine::DeepSeek => Text::new("DS").font(display_font(11.5)).foreground(ifg).fixed_size().into_view(),
        AiEngine::Glm => Text::new("Z").font(display_font(11.5)).foreground(ifg).fixed_size().into_view(),
    };
    let icon = ZStack::new(views![RoundedRectangle::new(8.0).fill(ibg), icon_inner]).frame(FrameSpec::fixed(30.0, 30.0));
    let status_line = HStack::new(views![
        Circle::new().fill(if ok { p.ac } else { p.tx3 }).frame(FrameSpec::fixed(6.0, 6.0)),
        css_lh(
            Text::new(status.as_str()).font(ui_font(11.5, FontWeight::Regular)).foreground(if ok { p.tx2 } else { p.tx3 }).fixed_size(),
            11.5,
            FontWeight::Regular,
            BODY_LH,
        ),
    ])
    .spacing(6.0);
    let body = VStack::new(views![
        icon,
        css_lh(Text::new(e.display_name()).font(ui_font(13.5, FontWeight::Semibold)).foreground(p.tx).fixed_size(), 13.5, FontWeight::Semibold, BODY_LH)
            .padding_edges(Edges::TOP, 8.0),
        status_line.padding_edges(Edges::TOP, 3.0),
    ])
    .alignment(HAlign::Leading)
    .spacing(0.0)
    .padding_insets(EdgeInsets { top: 12.0, leading: 12.0, bottom: 11.0, trailing: 12.0 })
    .frame(FrameSpec::new().max_width(f64::INFINITY).alignment(Alignment::TOP_LEADING))
    .background(RoundedRectangle::new(11.0).fill(if on { p.acs } else if p.is_dark { p.bg } else { p.bg2 }))
    .overlay(RoundedRectangle::new(11.0).stroke_border(if on { p.ac } else { p.bd }, 1.5).allows_hit_testing(false))
    .overlay_aligned(radio(on).padding(11.0), Alignment::TOP_TRAILING)
    .content_shape(RoundedRectangle::new(11.0));
    let ui2 = ui.clone();
    Button::new(
        move || {
            let snap = ui2.store.snapshot();
            if e != snap.selected || snap.selected_implicitly {
                ui2.store.select(e);
                invalidate();
            }
        },
        body,
    )
    .button_style(ButtonStyle::Plain)
    .id(("engine-tile", e.id()))
}

/// Card 1: «Чем отвечает Sage в чате и редакторе», three tiles, the privacy note.
fn engines_card(ui: &EngineUi, snap: &EngineSnapshot) -> Vec<CardItem> {
    let p = palette();
    let tiles_ui = ui.clone();
    let snap_t = snap.clone();
    // The tiles row carries the tab's lifetime hooks: the download watch (while shown), a disk
    // re-scan + model listing on appear, the «Ещё …» reset on disappear.
    let tiles = stateful(move |scope| {
        let models = tiles_ui.store.models().clone();
        scope.retained(|| {
            let wake = invalidator();
            SettingsWatch { _models: models.subscribe(Arc::new(move |_, _| wake())) }
        });
        let row = HStack::new(AiEngine::ALL.into_iter().map(|e| engine_tile(&tiles_ui, &snap_t, e)).collect::<Vec<_>>())
            .spacing(10.0)
            .alignment(VAlign::Top)
            .padding_insets(EdgeInsets { top: 10.0, leading: 16.0, bottom: 14.0, trailing: 16.0 });
        let store = tiles_ui.store.clone();
        row.on_appear(move || {
            store.models().refresh();
            let snap = store.snapshot();
            for p in CloudProvider::ALL {
                let c = snap.cloud(p);
                if c.has_key && c.models.is_empty() && !c.checking {
                    store.refresh_models(p);
                }
            }
        })
        .on_disappear(|| prev_expanded().set(false))
    });
    let (icon, note) = match snap.selected.cloud() {
        None => (Glyph::Lock, t(Key::SettingsEngineLocalNote).to_owned()),
        Some(pr) => (Glyph::Cloud, fill(t(Key::SettingsEnginePrivacy), &[("name", pr.display_name())])),
    };
    let note = HStack::new(views![
        glyph(icon, 14.0, 1.4, p.ac),
        css_lh(
            Text::new(note.as_str()).font(ui_font(12.0, FontWeight::Regular)).foreground(p.tx2).fixed_size_axes(false, true),
            12.0,
            FontWeight::Regular,
            BODY_LH,
        ),
        Spacer::min_length(0.0),
    ])
    .spacing(8.0)
    .padding_insets(EdgeInsets { top: 11.0, leading: 18.0, bottom: 13.0, trailing: 18.0 })
    .id("engine-note");
    vec![card_head(t(Key::SettingsEngineTitle), None), CardItem::row(tiles), CardItem::row(note)]
}

/// One local-model row in Settings (state-dependent control; delete asks inline first).
fn settings_llm_row(ui: &EngineUi, spec: &'static ModelSpec, snap: &EngineSnapshot) -> View {
    let ui = ui.clone();
    let selected = spec.id == snap.local.model_id;
    let id = spec.id;
    stateful(move |scope| {
        let confirm = scope.state(|| false);
        let models = ui.store.models().clone();
        let r = llm_row(spec, &models.state(id), selected, kit_platform::hw::physical_memory());
        let mut status = Some(Status { text: r.status.clone(), error: r.error });
        let trailing: View = match &r.action {
            LlmAction::Selected => selected_mark(t(Key::SettingsSelected)),
            LlmAction::Use if confirm.get() => {
                status = Some(Status { text: fill(t(Key::ModelsDeleteConfirm), &[("name", spec.name)]), error: true });
                let (m, c1, c2) = (models.clone(), confirm.clone(), confirm.clone());
                HStack::new(views![
                    btn(t(Key::CommonDelete), BtnKind::GhostDanger, None, move || {
                        c1.set(false);
                        let _ = m.delete(id);
                    }),
                    btn(t(Key::CommonCancel), BtnKind::Ghost, None, move || c2.set(false)),
                ])
                .spacing(6.0)
                .into_view()
            }
            LlmAction::Use => {
                let (store, c) = (ui.store.clone(), confirm.clone());
                HStack::new(views![
                    btn(t(Key::SettingsUse), BtnKind::Normal, None, move || store.set_local_model(id)),
                    icon_btn(Glyph::Trash, t(Key::CommonDelete), move || c.set(true)),
                ])
                .spacing(6.0)
                .into_view()
            }
            LlmAction::Download => {
                let m = models.clone();
                btn(t(Key::SettingsDownload), BtnKind::Normal, Some(Glyph::Download), move || m.download(id))
            }
            LlmAction::Cancel => {
                let m = models.clone();
                btn(t(Key::CommonCancel), BtnKind::Ghost, None, move || m.cancel(id))
            }
            LlmAction::Verifying => spinner(14.0),
            LlmAction::Retry(msg) => {
                let m = models.clone();
                btn(t(Key::ModelsRetry), BtnKind::Normal, Some(Glyph::Refresh), move || m.download(id)).help(msg)
            }
        };
        model_row(ModelRow {
            tile: Tile::Letters(spec.name.chars().next().map(String::from).unwrap_or_default()),
            name: spec.name.to_owned(),
            badge: r.badge.map(str::to_owned),
            desc: (!r.desc.is_empty()).then(|| r.desc.to_owned()),
            status,
            progress: r.progress.clone(),
            trailing: Some(trailing),
            on: r.action == LlmAction::Selected,
            dim: false,
        })
    })
    .id(("llm", id))
}

/// Card 2: «Модели на Mac» — new generation (recommended first), then «Прошлое поколение» with the
/// installed / selected / busy Qwen3 models and «Ещё N моделей Qwen3» for the rest.
fn local_models_card(ui: &EngineUi, snap: &EngineSnapshot) -> Vec<CardItem> {
    let models = ui.store.models();
    let catalog = models.config().catalog;
    let mut next: Vec<&'static ModelSpec> = catalog.iter().filter(|m| !m.is_previous_gen()).collect();
    next.sort_by_key(|m| m.group != ModelGroup::Recommended);
    let mut items = vec![
        card_head(t(Key::SettingsEngineLocalModels), Some(t(Key::SettingsEngineLocalModelsSub))),
        sub_head(t(Key::ModelsGroupNext), None),
    ];
    items.extend(next.into_iter().map(|m| CardItem::row(settings_llm_row(ui, m, snap))));
    items.push(sub_head(t(Key::ModelsGroupPrevious), Some(t(Key::ModelsGroupPreviousSub))));
    let expanded = prev_expanded();
    let (shown, hidden): (Vec<&'static ModelSpec>, Vec<&'static ModelSpec>) = catalog.iter().filter(|m| m.is_previous_gen()).partition(|m| {
        expanded.get() || m.id == snap.local.model_id || !matches!(models.state(m.id), ModelState::NotInstalled)
    });
    items.extend(shown.into_iter().map(|m| CardItem::row(settings_llm_row(ui, m, snap))));
    if !hidden.is_empty() {
        let e = expanded.clone();
        items.push(CardItem::row(more_row(&plural(Key::ModelsMoreQwen3, hidden.len() as i64), move || e.set(true)).id("more-qwen3")));
    } else if expanded.get() {
        let e = expanded.clone();
        items.push(CardItem::row(more_row(t(Key::ModelsShowLess), move || e.set(false)).id("less-qwen3")));
    }
    items
}

/// Card 3: «Облако» — DeepSeek and GLM key blocks.
fn cloud_card(ui: &EngineUi, snap: &EngineSnapshot) -> Vec<CardItem> {
    let _ = snap;
    vec![
        card_head(t(Key::SettingsEngineCloud), Some(t(Key::SettingsEngineCloudSub))),
        CardItem::row(cloud_block(ui, CloudProvider::DeepSeek)),
        CardItem::row(cloud_block(ui, CloudProvider::Glm)),
    ]
}

/// Text under a key field after a failed «Проверить и сохранить».
fn key_error_text(p: CloudProvider, e: &ClientError) -> String {
    match e {
        ClientError::Http(code, _) if e.is_auth() => fill(t(Key::SettingsEngineKeyRejected), &[("code", &code.to_string())]),
        ClientError::Transport(_) | ClientError::Cancelled => fill(t(Key::EngineUnreachable), &[("name", p.display_name())]),
        _ => format!("{} ({e})", fill(t(Key::EngineServiceError), &[("name", p.display_name())])),
    }
}

/// `.cb-lab` + value line (margin-top 10).
fn cb_line(label: &str, value: View) -> View {
    let p = palette();
    HStack::new(views![
        css_lh(Text::new(label).font(ui_font(12.5, FontWeight::Regular)).foreground(p.tx2).fixed_size(), 12.5, FontWeight::Regular, BODY_LH)
            .frame(FrameSpec::new().width(64.0).alignment(Alignment::LEADING)),
        value,
        Spacer::min_length(0.0),
    ])
    .spacing(8.0)
    .alignment(VAlign::Center)
    .padding_edges(Edges::TOP, 10.0)
    .into_view()
}

/// Model select of a provider with a key: listed models (+ the stored one), «Загружаю модели…»
/// while listing, the connection error otherwise.
fn cloud_model_value(ui: &EngineUi, c: &CloudEngineState) -> View {
    let p = palette();
    let mut models = c.models.clone();
    if let Some(m) = &c.model
        && !models.contains(m)
    {
        models.insert(0, m.clone());
    }
    if models.is_empty() {
        let text = match &c.list_error {
            Some(_) if !c.checking => fill(t(Key::EngineUnreachable), &[("name", c.provider.display_name())]),
            _ => t(Key::EngineModelsLoading).to_owned(),
        };
        return css_lh(Text::new(text.as_str()).font(ui_font(12.5, FontWeight::Regular)).foreground(p.tx3).fixed_size(), 12.5, FontWeight::Regular, BODY_LH);
    }
    let current = c.effective_model();
    let value = current.clone().unwrap_or_else(|| t(Key::SettingsEngineAutoModel).to_owned());
    let options = models.into_iter().map(|m| (m.clone(), m)).collect();
    let (store, provider) = (ui.store.clone(), c.provider);
    select_field(&value, options, current, move |m: String| store.set_cloud_model(provider, &m))
}

/// `.cb`: tile + name + pill, then the stored key (masked) with «Удалить ключ», model and GLM region —
/// or the key field with «Проверить и сохранить» (validated on a worker; GLM region auto-detected).
fn cloud_block(ui: &EngineUi, provider: CloudProvider) -> View {
    let ui = ui.clone();
    stateful(move |scope| {
        let text = scope.state(String::new);
        let error = scope.state(|| None::<String>);
        let busy = scope.state(|| false);
        let p = palette();
        let snap = ui.store.snapshot();
        let c = snap.cloud(provider).clone();
        let checking = busy.get() || c.checking;
        let letters = match provider {
            CloudProvider::DeepSeek => "DS",
            CloudProvider::Glm => "Z",
        };
        let state_pill = if c.has_key {
            pill(t(Key::SettingsEngineKeyActive), true)
        } else if checking {
            HStack::new(views![spinner(12.0), pill(t(Key::SettingsEngineChecking), false)]).spacing(6.0).into_view()
        } else {
            pill(t(Key::SettingsEngineNoKey), false)
        };
        let head = HStack::new(views![
            chrome_tile(letters),
            Text::new(provider.display_name()).font(ui_font(13.5, FontWeight::Semibold)).foreground(p.tx).fixed_size(),
            Spacer::min_length(8.0),
            state_pill,
        ])
        .spacing(10.0)
        .alignment(VAlign::Center);
        let mut lines: Vec<View> = vec![head.into_view()];
        if c.has_key {
            let store = ui.store.clone();
            lines.push(
                HStack::new(views![
                    glyph(Glyph::Key, 13.0, 1.4, p.tx3),
                    Text::new(c.key_hint.clone().unwrap_or_default().as_str())
                        .font(Font::system_mono(12.0, FontWeight::Regular))
                        .foreground(p.tx2)
                        .fixed_size(),
                    Spacer::min_length(8.0),
                    btn(t(Key::SettingsEngineRemoveKey), BtnKind::GhostDanger, None, move || store.remove_key(provider)),
                ])
                .spacing(7.0)
                .alignment(VAlign::Center)
                .padding_edges(Edges::TOP, 10.0)
                .into_view(),
            );
            lines.push(cb_line(t(Key::SettingsEngineModel), cloud_model_value(&ui, &c)));
            if provider == CloudProvider::Glm {
                let region = match c.region {
                    CloudRegion::China => t(Key::SettingsEngineRegionChina),
                    CloudRegion::Global => t(Key::SettingsEngineRegionGlobal),
                };
                lines.push(cb_line(
                    t(Key::SettingsEngineRegion),
                    css_lh(Text::new(region).font(ui_font(12.5, FontWeight::Regular)).foreground(p.tx).fixed_size(), 12.5, FontWeight::Regular, BODY_LH),
                ));
            }
        } else {
            let placeholder = match provider {
                CloudProvider::DeepSeek => t(Key::SettingsDeepseekPlaceholder),
                CloudProvider::Glm => t(Key::SettingsEngineKeyPlaceholderGlm),
            };
            let (store, text2, error2, busy2) = (ui.store.clone(), text.clone(), error.clone(), busy.clone());
            let verify = move || {
                let key = text2.get().trim().to_owned();
                if key.is_empty() || busy2.get() {
                    return;
                }
                busy2.set(true);
                error2.set(None);
                let (store, text3, error3, busy3) = (store.clone(), text2.clone(), error2.clone(), busy2.clone());
                spawn_then(
                    "sage-engine-key",
                    move || store.set_key(provider, &key, &CancelToken::new()),
                    move |res| {
                        busy3.set(false);
                        match res {
                            Ok(_) => text3.set(String::new()),
                            Err(e) => error3.set(Some(key_error_text(provider, &e))),
                        }
                    },
                );
            };
            let label = if checking { t(Key::SettingsEngineChecking) } else { t(Key::SettingsDeepseekCheck) };
            lines.push(
                HStack::new(views![
                    field(text.binding(), placeholder, true, true, error.get().is_some()).id(("key-field", provider.display_name())),
                    btn(label, BtnKind::Normal, None, verify).id(("key-verify", provider.display_name())),
                ])
                .spacing(8.0)
                .alignment(VAlign::Center)
                .padding_edges(Edges::TOP, 10.0)
                .into_view(),
            );
            let hint = match (error.get(), provider) {
                (Some(e), _) => Some((e, true)),
                (None, CloudProvider::Glm) => Some((t(Key::SettingsEngineRegionHint).to_owned(), false)),
                (None, CloudProvider::DeepSeek) => None,
            };
            if let Some((h, err)) = hint {
                lines.push(
                    css_lh(
                        Text::new(h.as_str()).font(ui_font(11.5, FontWeight::Regular)).foreground(if err { p.error } else { p.tx3 }).fixed_size_axes(false, true),
                        11.5,
                        FontWeight::Regular,
                        BODY_LH,
                    )
                        .padding_edges(Edges::TOP, 6.0)
                        .id(("key-hint", provider.display_name())),
                );
            }
        }
        VStack::new(lines)
            .alignment(HAlign::Leading)
            .spacing(0.0)
            .padding_edges(Edges::VERTICAL, 13.0)
            .padding_edges(Edges::HORIZONTAL, 18.0)
            .frame(FrameSpec::new().max_width(f64::INFINITY).alignment(Alignment::LEADING))
    })
    .id(("cloud", provider.display_name()))
}

/// `.cb .tile`: 28 pt, r7, `bg3`, Cabinet 11.5 `tx2`.
fn chrome_tile(letters: &str) -> View {
    crate::ui::settings::chrome::tile(Tile::Letters(letters.to_owned()), false, 28.0, 7.0, 11.5)
}
