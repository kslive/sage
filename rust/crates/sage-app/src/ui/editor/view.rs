//! Editor screen views (`EditorView.swift` body): empty/no-selection states, the web editor surface
//! with its loading skeleton, the ⌘J pill ↔ inline AI bar morph, the AI status/answer cards, the
//! «✦ Применено» capsule, the link insert panel and the outline rail.

use std::rc::Rc;

use kit_ui::geometry::Proposal;
use kit_ui::prelude::*;
use objc2::rc::Retained;
use objc2::{MainThreadMarker, Message};
use objc2_app_kit::{NSAutoresizingMaskOptions, NSView};
use sage_core::localization::{Key, t};
use sage_core::markdown::render_with_ids;
use sage_design::prelude::*;

use super::host::{Inner, LinkField};
use super::inline_ai::{LoadingLabel, loading_label};
use super::link_insert::LinkMode;
use super::outline::{RAIL_MAX, RAIL_MIN, edited_time};

/// Skeleton line widths (`editorLoadingPlaceholder.fracs`).
const SKELETON_FRACS: [f64; 10] = [0.97, 0.87, 0.76, 0.94, 0.81, 0.53, 0.90, 0.68, 0.79, 0.87];

pub(crate) fn editor_view(h: Rc<Inner>) -> View {
    stateful(move |scope| {
        let ns = scope.namespace();
        let p = palette();
        let has_note = h.has_note();
        let outline_open = h.ui.borrow().outline_open;
        let surface = editor_surface(&h, &p, ns, has_note).opacity(if has_note { 1.0 } else { 0.0 }).allows_hit_testing(has_note);
        let rail = (has_note && outline_open).then(|| outline_rail(&h, &p));
        let empty = (!has_note).then(|| if h.ui.borrow().vault_has_notes { no_selection_state(&h, &p) } else { empty_state(&h, &p) });
        // The web view stays mounted (warm) under the empty states: same structural position always.
        ZStack::new(views![HStack::new(views![surface, rail]).spacing(0.0), empty])
    })
}

// MARK: - fixed-state entry points (visual diff, `preview.rs`)

pub(crate) fn surface_preview(h: Rc<Inner>) -> View {
    stateful(move |scope| {
        let ns = scope.namespace();
        editor_surface(&h, &palette(), ns, true)
    })
}

pub(crate) fn outline_rail_preview(h: Rc<Inner>) -> View {
    outline_rail(&h, &palette())
}

pub(crate) fn empty_preview(h: Rc<Inner>, vault_has_notes: bool) -> View {
    let p = palette();
    if vault_has_notes { no_selection_state(&h, &p) } else { empty_state(&h, &p) }
}

// MARK: - the shared web view in a per-mount container

/// Hosts the shared `WKWebView` in a plain container view per mount (Ember 2.0 `EditorHostSpec`):
/// the engine removes an unmounted native view from its superview after mounting the new one; with
/// the web view reused across mounts, removing the OLD container (not the web view) keeps it where
/// the new mount put it. Empty until the pre-warm created the web view.
struct EditorHostSpec {
    web: Option<Retained<NSView>>,
    visible: bool,
}

impl EditorHostSpec {
    fn adopt(&self, container: &NSView) {
        let Some(web) = &self.web else { return };
        // An alpha-zero ancestor does not retire WebKit's AppKit cursor rects.
        // Hide the web view itself while covered, keeping its document,
        // selections and JS bridge alive in the same container.
        if web.isHidden() == self.visible {
            web.setHidden(!self.visible);
        }
        // SAFETY: plain view-hierarchy query on the main thread.
        let here = unsafe { web.superview() }.is_some_and(|s| std::ptr::eq(&*s, container));
        if !here {
            web.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable);
            web.setFrame(container.bounds());
            container.addSubview(web);
        }
    }
}

impl NativeSpec for EditorHostSpec {
    fn kind(&self) -> &'static str {
        "sage.editor-web"
    }
    fn make(&self, _cx: &NativeCx) -> Retained<NSView> {
        let container = NSView::new(MainThreadMarker::new().expect("main thread"));
        container.setAutoresizesSubviews(true);
        self.adopt(&container);
        container
    }
    fn update(&self, view: &NSView, _cx: &NativeCx) {
        self.adopt(view);
    }
    fn size_that_fits(&self, p: Proposal, _env: &Env) -> Size {
        Size::new(p.width.filter(|w| w.is_finite()).unwrap_or(10.0), p.height.filter(|h| h.is_finite()).unwrap_or(10.0))
    }
}

fn web_host(h: &Rc<Inner>, visible: bool) -> View {
    let web = h.web().map(|w| {
        let v: &NSView = w.ns_view();
        v.retain()
    });
    NativeView::new(Rc::new(EditorHostSpec { web, visible }))
}

// MARK: - surface

fn editor_surface(h: &Rc<Inner>, p: &ThemePalette, ns: Namespace, has_note: bool) -> View {
    let (ready, link_open, show_applied, visible) = {
        let ui = h.ui.borrow();
        (ui.ready_shown, ui.link_open, ui.show_applied, ui.visible)
    };
    // Hidden under chat/Settings: no skeleton, pill or AI cards — their repeat-forever CA loops (shimmer, pill
    // border, AI glow, typing dots) would keep the render server busy (idle-cost rule). The state lives in the
    // models, so it is rebuilt unchanged when the editor is shown again.
    let live = has_note && visible;
    let bar_open = h.inline.borrow().cur.bar_open;
    let overlay: View = if bar_open {
        ai_overlay(h, p, ns).transition(Transition::opacity())
    } else {
        let h2 = h.clone();
        ask_sage_pill(t(Key::AppAskInline), Some("⌘J"), move || h2.open_ai())
            .matched_geometry_effect("aibar", ns)
            .padding_edges(Edges::BOTTOM, 20.0)
            .transition(Transition::opacity())
    };
    ZStack::new(views![
        p.bg,
        web_host(h, live),
        // Only while a note is actually waiting for the editor: the shimmer is a repeat-forever CA loop,
        // so it must not run under the empty state (idle-cost rule, live QA S1/S7/S12).
        (live && !ready).then(|| loading_skeleton(p).transition(Transition::opacity())),
        live.then_some(overlay),
        link_open.then(|| link_panel(h, p).transition(Transition::opacity())),
    ])
    .alignment(Alignment::BOTTOM)
    .animation(Animation::spring(0.4, 0.72), bar_open)
    .overlay_aligned(show_applied.then(|| applied_toast(p)), Alignment::TOP)
}

/// `editorLoadingPlaceholder`: adaptive column `max(180, min(620, w − 120))`, title bar + 10 lines.
fn loading_skeleton(p: &ThemePalette) -> View {
    let bg = p.bg;
    GeometryReader::new(move |geo: &GeometryProxy| {
        let col = (geo.size().width - 120.0).clamp(180.0, 620.0);
        let mut lines = vec![skeleton_bar(Some(col * 0.42), 24.0, true), Color::CLEAR.height(10.0)];
        lines.extend(SKELETON_FRACS.iter().map(|f| skeleton_bar(Some((col * f).max(40.0)), 12.0, true)));
        ZStack::new(views![
            bg,
            VStack::new(lines).alignment(HAlign::Leading).spacing(13.0).frame(FrameSpec::new().width(col).alignment(Alignment::LEADING)).max_width_infinity().padding_edges(Edges::TOP, 52.0),
        ])
        .alignment(Alignment::TOP)
        .max_width_infinity()
        .max_height_infinity()
    })
}

fn applied_toast(p: &ThemePalette) -> View {
    HStack::new(views![spark_mark(12.0, p.ac), Text::new(t(Key::AppAiApplied)).font(sage_font(12.0, FontWeight::Medium)).foreground(p.tx)])
        .spacing(6.0)
        .padding_edges(Edges::VERTICAL, 7.0)
        .padding_edges(Edges::HORIZONTAL, 12.0)
        .background(Capsule::new().fill(p.bg2))
        .overlay(Capsule::new().stroke_border(p.ac, 1.0))
        .sage_elevation(p)
        .padding_edges(Edges::TOP, 12.0)
        .transition(Transition::move_edge(Edge::Top).combined(Transition::opacity()))
}

// MARK: - inline AI overlay (`aiOverlay`)

fn card(content: View, p: &ThemePalette, streaming: bool) -> View {
    ai_glow_border(
        content.padding_edges(Edges::VERTICAL, 12.0).padding_edges(Edges::HORIZONTAL, 18.0).frame(FrameSpec::new().max_width(660.0)).background(RoundedRectangle::new(Radius::LG).fill(p.bg2)),
        streaming,
        Radius::LG,
    )
    .sage_elevation(p)
}

fn ai_overlay(h: &Rc<Inner>, p: &ThemePalette, ns: Namespace) -> View {
    let (cur, action) = {
        let m = h.inline.borrow();
        (m.cur.clone(), m.last_action)
    };
    let empty_result = cur.result.trim().is_empty();
    let status = (cur.error || (cur.streaming && empty_result)).then(|| {
        let row: View = if cur.error {
            HStack::new(views![
                Image::system("exclamationmark.triangle").font(Font::system(12.0, FontWeight::Regular)).foreground(p.tx2),
                Text::new(t(Key::AppAiFailed)).font(sage_font(12.5, FontWeight::Regular)).foreground(p.tx2),
                Spacer::min_length(0.0),
            ])
            .spacing(8.0)
            .into_view()
        } else {
            let label = match loading_label(action) {
                LoadingLabel::Thinking => Key::AppAiThinking,
                LoadingLabel::Improving => Key::AppAiImproving,
                LoadingLabel::Continuing => Key::AppAiContinuing,
                LoadingLabel::Summarizing => Key::AppAiSummarizing,
            };
            HStack::new(views![typing_dots(Some(p.ac)), Text::new(t(label)).font(sage_font(12.5, FontWeight::Regular)).foreground(p.ac), Spacer::min_length(0.0)])
                .spacing(8.0)
                .into_view()
        };
        card(row, p, cur.streaming)
    });
    let answer = (!empty_result).then(|| {
        let body: View = if cur.streaming {
            streaming_text(cur.result.clone(), true, sage_font(14.0, FontWeight::Regular), p.tx, || {})
        } else {
            markdown_blocks_view(&render_with_ids(&cur.result), None)
        };
        let height = h.ui.borrow().answer_height;
        let h2 = h.clone();
        let measured = body.frame(FrameSpec::new().max_width(f64::INFINITY).alignment(Alignment::LEADING)).on_geometry_change(move |s| {
            let changed = {
                let mut ui = h2.ui.borrow_mut();
                let old = ui.answer_height;
                ui.answer_height = s.height;
                (old - s.height).abs() > 0.5
            };
            if changed {
                invalidate();
            }
        });
        card(ScrollView::vertical(measured).shows_indicators(false).height(height.clamp(24.0, 300.0)), p, cur.streaming)
    });
    let h_submit = h.clone();
    let h_esc = h.clone();
    let h_close = h.clone();
    let inline = h.inline.clone();
    let inline_get = h.inline.clone();
    let prompt = Binding::new(
        move || inline_get.borrow().cur.prompt.clone(),
        move |v: String| {
            // The `.sagePlaceholder` overlay follows emptiness: re-render only when it flips.
            let flip = inline.borrow().cur.prompt.is_empty() != v.is_empty();
            inline.borrow_mut().cur.prompt = v;
            if flip {
                invalidate();
            }
        },
    );
    let focused = h.ui.borrow().ai_focused.binding();
    let bar = HStack::new(views![
        spark_mark(15.0, p.ac),
        sage_placeholder(
            TextField::new("", prompt)
                .foreground(p.tx)
                .focused(focused)
                .on_submit(move || h_submit.submit_ai())
                .on_key_press(kit_ui::prelude::Key::Escape, move || {
                    h_esc.close_ai();
                    KeyPressResult::Handled
                }),
            t(Key::SlashAiAsk),
            cur.prompt.is_empty(),
        ),
        Button::new(move || h_close.close_ai(), Image::system("xmark").font(Font::system(12.0, FontWeight::Regular)).foreground(p.tx3)).button_style(ButtonStyle::Plain),
    ])
    .spacing(9.0)
    .padding_edges(Edges::VERTICAL, 11.0)
    .padding_edges(Edges::HORIZONTAL, 18.0)
    .frame(FrameSpec::new().max_width(660.0))
    .background(RoundedRectangle::new(Radius::XL).fill(p.bg2))
    .overlay(RoundedRectangle::new(Radius::XL).stroke_border(p.bd2, 1.0))
    .sage_elevation(p)
    .matched_geometry_effect("aibar", ns);
    let h_cancel = h.clone();
    VStack::new(views![status, answer, bar])
        .spacing(10.0)
        .padding_edges(Edges::HORIZONTAL, 24.0)
        .padding_edges(Edges::BOTTOM, 20.0)
        .background(Button::new(move || h_cancel.close_ai(), EmptyView::new()).keyboard_shortcut_cancel().opacity(0.0).frame(FrameSpec::fixed(0.0, 0.0)))
}

// MARK: - link panel (`linkPopover`)

/// `linkField`: plain field in `.sage(13.5)`; the placeholder is `.sagePlaceholder` (tx3 overlay in the default body
/// font, outside the field's font — 1.1.0), not the NSTextField placeholder.
fn link_field(placeholder: &str, text: Binding<String>, show_placeholder: bool, focused: Binding<bool>, on_submit: impl Fn() + 'static, p: &ThemePalette) -> View {
    let field = TextField::new("", text).font(sage_font(13.5, FontWeight::Regular)).foreground(p.tx).focused(focused).on_submit(on_submit);
    sage_placeholder(field, placeholder, show_placeholder)
        .padding_edges(Edges::VERTICAL, 9.0)
        .padding_edges(Edges::HORIZONTAL, 12.0)
        .background(RoundedRectangle::new(Radius::SM).fill(p.inp))
        .overlay(RoundedRectangle::new(Radius::SM).stroke_border(p.bd, 1.0))
}

/// `.focused($linkFocus, equals: field)`.
fn link_focus(h: &Rc<Inner>, field: LinkField) -> Binding<bool> {
    let state = h.ui.borrow().link_focus.clone();
    let s2 = state.clone();
    Binding::new(
        move || state.get() == Some(field),
        move |on: bool| {
            if on {
                s2.set(Some(field));
            } else if s2.get() == Some(field) {
                s2.set(None);
            }
        },
    )
}

fn link_binding(h: &Rc<Inner>, get: fn(&super::link_insert::LinkInsertModel) -> String, set: fn(&mut super::link_insert::LinkInsertModel, String)) -> Binding<String> {
    let (hg, hs) = (h.clone(), h.clone());
    Binding::new(
        move || hg.ui.borrow().link.as_ref().map(get).unwrap_or_default(),
        move |v: String| {
            if let Some(m) = hs.ui.borrow_mut().link.as_mut() {
                set(m, v);
            }
            invalidate();
        },
    )
}

fn link_panel(h: &Rc<Inner>, p: &ThemePalette) -> View {
    let Some(model) = h.ui.borrow().link.clone() else { return EmptyView::new().into_view() };
    let (hm_get, hm_set) = (h.clone(), h.clone());
    let mode = Binding::new(
        move || hm_get.ui.borrow().link.as_ref().map(|m| m.mode).unwrap_or(LinkMode::Url),
        move |v: LinkMode| {
            if let Some(m) = hm_set.ui.borrow_mut().link.as_mut() {
                m.mode = v;
            }
            invalidate();
        },
    );
    let segmented = sage_segmented(vec![SegmentItem::new(LinkMode::Url, t(Key::SlashLinkURL)), SegmentItem::new(LinkMode::Note, t(Key::SlashLinkNote))], mode, true);
    let submit = |h: &Rc<Inner>| {
        let h = h.clone();
        move || h.submit_link()
    };
    let text_field = link_field(t(Key::SlashLinkText), link_binding(h, |m| m.text.clone(), |m, v| m.text = v), model.text.is_empty(), link_focus(h, LinkField::Text), submit(h), p);
    let body: View = if model.mode == LinkMode::Url {
        let (hc, ha) = (h.clone(), h.clone());
        let can_add = model.can_add_url();
        VStack::new(views![
            link_field("URL", link_binding(h, |m| m.url.clone(), |m, v| m.url = v), model.url.is_empty(), link_focus(h, LinkField::Url), submit(h), p),
            HStack::new(views![
                Spacer::new(),
                SageButton::new(t(Key::CommonCancel), move || hc.close_link_picker()).kind(SageButtonKind::Secondary),
                SageButton::new(t(Key::SlashLinkAdd), move || ha.submit_link()),
            ])
            .spacing(8.0)
            .opacity(if can_add { 1.0 } else { 0.6 })
            .allows_hit_testing(can_add),
        ])
        .alignment(HAlign::Leading)
        .spacing(12.0)
        .into_view()
    } else {
        let hits = model.filtered_notes();
        let mut rows: Vec<View> = hits
            .into_iter()
            .map(|hit| {
                let link = model.note_link(&hit.path);
                let hh = h.clone();
                Button::new(
                    move || hh.insert_link_text(&link),
                    HStack::new(views![
                        glyph_icon(SageGlyph::FileDoc, 14.0, p.tx3),
                        Text::new(hit.title.clone()).font(sage_font(13.0, FontWeight::Medium)).foreground(p.tx).line_limit(Some(1)),
                        Spacer::min_length(8.0),
                        Text::new(hit.rel_path.clone()).font(Font::system_mono(11.5, FontWeight::Regular)).foreground(p.tx3).line_limit(Some(1)),
                    ])
                    .spacing(8.0)
                    .padding_edges(Edges::VERTICAL, 7.0)
                    .padding_edges(Edges::HORIZONTAL, 10.0)
                    .content_shape(Rectangle::new()),
                )
                .button_style(ButtonStyle::Plain)
                .hover_highlight(p.bgh, Radius::XS)
                .id(hit.rel_path)
            })
            .collect();
        if let Some(create) = model.create_suggestion() {
            let hh = h.clone();
            rows.push(
                Button::new(
                    move || hh.create_and_link(),
                    HStack::new(views![
                        Image::system("plus.circle").font(Font::system(13.0, FontWeight::Regular)).foreground(p.ac),
                        Text::new(format!("{} «{create}»", t(Key::SlashLinkCreate))).font(sage_font(12.5, FontWeight::Regular)).foreground(p.ac),
                        Spacer::min_length(0.0),
                    ])
                    .spacing(8.0)
                    .padding_edges(Edges::VERTICAL, 8.0)
                    .padding_edges(Edges::HORIZONTAL, 10.0)
                    .content_shape(Rectangle::new()),
                )
                .button_style(ButtonStyle::Plain)
                .hover_highlight(p.bgh, Radius::XS)
                .id("create"),
            );
        }
        VStack::new(views![
            link_field(t(Key::NavSearch), link_binding(h, |m| m.query.clone(), |m, v| m.query = v), model.query.is_empty(), link_focus(h, LinkField::Query), submit(h), p),
            ScrollView::vertical(VStack::new(rows).spacing(1.0)).frame(FrameSpec::new().max_height(220.0)),
        ])
        .alignment(HAlign::Leading)
        .spacing(12.0)
        .into_view()
    };
    let (h_scrim, h_esc) = (h.clone(), h.clone());
    let card = VStack::new(views![segmented, text_field, body])
        .alignment(HAlign::Leading)
        .spacing(12.0)
        .padding(16.0)
        .width(440.0)
        .background(RoundedRectangle::new(Radius::LG).fill(p.bg2))
        .overlay(RoundedRectangle::new(Radius::LG).stroke_border(p.bd2, 1.0))
        .sage_elevation(p);
    ZStack::new(views![
        Color::BLACK.opacity(if p.is_dark { 0.18 } else { 0.07 }).content_shape(Rectangle::new()).on_tap(move || h_scrim.close_link_picker()),
        Button::new(move || h_esc.close_link_picker(), EmptyView::new()).keyboard_shortcut_cancel().opacity(0.0).frame(FrameSpec::fixed(0.0, 0.0)),
        card,
    ])
    .max_width_infinity()
    .max_height_infinity()
}

// MARK: - outline rail (decision: a simple toggle; 1.1.0 variant B)

fn outline_rail(h: &Rc<Inner>, p: &ThemePalette) -> View {
    let outline = h.outline.borrow().clone();
    let width = h.ui.borrow().outline_width;
    let headings: Vec<View> = outline
        .headings
        .iter()
        .map(|item| {
            let hh = h.clone();
            let text = item.text.clone();
            Button::new(
                move || hh.scroll_to_heading(&text),
                Text::new(item.text.clone())
                    .font(sage_font(12.5, FontWeight::Regular))
                    .foreground(if item.level == 1 { p.tx } else { p.tx2 })
                    .line_limit(Some(1))
                    .padding_edges(Edges::LEADING, f64::from(item.level.saturating_sub(1)) * 12.0)
                    .padding_edges(Edges::VERTICAL, 5.0)
                    .padding_edges(Edges::HORIZONTAL, 8.0)
                    .frame(FrameSpec::new().max_width(f64::INFINITY).alignment(Alignment::LEADING))
                    .content_shape(Rectangle::new()),
            )
            .button_style(ButtonStyle::Plain)
            .hover_highlight(p.bgh, Radius::XS)
            .id(item.id)
        })
        .collect();
    let info_row = |label: &str, value: String| {
        HStack::new(views![
            Text::new(label).font(sage_font(12.0, FontWeight::Regular)).foreground(p.tx2),
            Spacer::new(),
            Text::new(value).font(Font::system(12.0, FontWeight::Regular).monospaced_digit()).foreground(p.tx),
        ])
        .padding_edges(Edges::VERTICAL, 3.0)
    };
    let (hg, hs) = (h.clone(), h.clone());
    let width_binding = Binding::new(move || hg.ui.borrow().outline_width, move |w: f64| hs.set_outline_width(w));
    VStack::new(views![
        Text::new(t(Key::AppOutline).to_uppercase()).sage_type(SageTextStyle::Caption).foreground(p.tx3).padding_edges(Edges::BOTTOM, 12.0),
        VStack::new(headings).alignment(HAlign::Leading).spacing(0.0),
        Divider::new().overlay(p.bd).padding_edges(Edges::VERTICAL, 14.0),
        Text::new(t(Key::AppInfo).to_uppercase()).sage_type(SageTextStyle::Caption).foreground(p.tx3).padding_edges(Edges::BOTTOM, 10.0),
        info_row(t(Key::AppWords), outline.words.to_string()),
        info_row(t(Key::AppEdited), edited_time(h.modified())),
        Spacer::new(),
    ])
    .alignment(HAlign::Leading)
    .spacing(0.0)
    .padding_edges(Edges::HORIZONTAL, 16.0)
    .padding_edges(Edges::VERTICAL, 20.0)
    .width(width)
    .overlay_aligned(Rectangle::new().fill(p.bd).width(1.0), Alignment::LEADING)
    .overlay_aligned(resize_handle(width_binding, RAIL_MIN, RAIL_MAX, true), Alignment::LEADING)
}

/// The titlebar toggle for the outline rail (placed by the shell; tooltip «Оглавление»).
pub fn outline_toggle_button(host: &super::EditorHost) -> View {
    let p = palette();
    let on = host.outline_open();
    let h = host.clone();
    Button::new(
        move || h.toggle_outline(),
        Image::system("sidebar.right")
            .font(Font::system(13.0, FontWeight::Regular))
            .foreground(if on { p.ac } else { p.tx2 })
            .frame(FrameSpec::fixed(26.0, 26.0))
            .content_shape(Rectangle::new()),
    )
    .button_style(ButtonStyle::Plain)
    .hover_highlight(p.bgh, Radius::XS)
    .help(t(Key::EditorOutlineToggle))
}

// MARK: - states

fn empty_state(h: &Rc<Inner>, p: &ThemePalette) -> View {
    let (hn, hf) = (h.callbacks.on_new_note.clone(), h.callbacks.on_open_folder.clone());
    VStack::new(views![
        RoundedRectangle::new(Radius::XL)
            .fill(p.bg2)
            .frame(FrameSpec::fixed(64.0, 64.0))
            .overlay(Text::new("📄").font(sage_font(28.0, FontWeight::Regular)))
            .overlay(RoundedRectangle::new(Radius::XL).stroke_border(p.bd, 1.0))
            .padding_edges(Edges::BOTTOM, 18.0),
        Text::new(t(Key::AppEmptyVaultTitle)).sage_type(SageTextStyle::H2).foreground(p.tx).padding_edges(Edges::BOTTOM, 7.0),
        Text::new(t(Key::AppEmptyVaultBody))
            .sage_type(SageTextStyle::Body)
            .foreground(p.tx2)
            .multiline_text_alignment(TextAlignment::Center)
            .frame(FrameSpec::new().max_width(360.0))
            .padding_edges(Edges::BOTTOM, 22.0),
        HStack::new(views![
            SageButton::new(t(Key::AppNewNote), move || hn()).icon("plus"),
            SageButton::new(t(Key::AppOpenFolder), move || hf()).kind(SageButtonKind::Secondary).icon("folder"),
        ])
        .spacing(10.0),
    ])
    .spacing(0.0)
    .max_width_infinity()
    .max_height_infinity()
}

fn no_selection_state(h: &Rc<Inner>, p: &ThemePalette) -> View {
    let hn = h.callbacks.on_new_note.clone();
    VStack::new(views![
        spark_logo(30.0, p.ac).opacity(0.7).padding_edges(Edges::BOTTOM, 18.0),
        Text::new(t(Key::AppNoSelectionTitle)).sage_type(SageTextStyle::H2).foreground(p.tx).padding_edges(Edges::BOTTOM, 7.0),
        Text::new(t(Key::AppNoSelectionBody))
            .sage_type(SageTextStyle::Body)
            .foreground(p.tx2)
            .multiline_text_alignment(TextAlignment::Center)
            .frame(FrameSpec::new().max_width(360.0))
            .padding_edges(Edges::BOTTOM, 22.0),
        SageButton::new(t(Key::AppNewNote), move || hn()).icon("plus"),
    ])
    .spacing(0.0)
    .max_width_infinity()
    .max_height_infinity()
}
