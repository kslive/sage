//! `SidebarView` (`AppShellFeature/Sources/SidebarView.swift`): traffic-light spacer, workspace switcher,
//! nav rows (Search ⌘F, Chat with Sage + task badge), the FILES header (sort / new menus), the file tree and
//! the engine footer. The tree is the cached flat list of `AppModel::flat` in a `LazyVStack` with
//! `ForEach::lazy` (rows materialise only near the viewport — specs/05 §5.2), row identity = path.
//! Rows: guides, chevron + folder/doc glyph, name, recursive note count / AI status slot, hover ✦ (pop),
//! accent bar, inline rename, context menu, ⌘/⇧ multi-select and a drag source (row → chat composer).

use std::path::{Path, PathBuf};
use std::rc::Rc;

use kit_ui::prelude::*;
use sage_core::localization::{Key, t};
use sage_core::sidebar_prefs::{SidebarSort, sidebar_reserves_status_slot, sidebar_shows_hover_ask};
use sage_core::tasks::{AITaskKey, AITaskPhase};
use sage_design::prelude::*;
use sage_design::tokens::{Radius, SageViewExt, Spacing, ThemePalette, palette};
use sage_design::typography::{SageTextStyle, SageTypeExt, sage_font};
use sage_vault::{NodeKind, RelPath, TreeSnapshot};
use serde_json::json;

use crate::model::tree::{FlatRow, row_indent, row_key};
use crate::model::{AppModel, AppView, SIDEBAR_MAX, SIDEBAR_MIN, chat_is_vault_level};

/// Fixed status slot of a row (`statusSlot` × `statusSlotH`).
const STATUS_SLOT: (f64, f64) = (26.0, 18.0);

/// A vault item dragged out of the sidebar (the chat composer turns it into a mention).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VaultItem {
    pub vault: PathBuf,
    pub path: RelPath,
    pub is_folder: bool,
}

/// `DragItem::object` string of a dragged row.
pub fn vault_item_object(vault: &Path, path: &RelPath, is_folder: bool) -> String {
    json!({"sage": "vault-item", "vault": vault.to_string_lossy(), "path": path.as_str(), "kind": if is_folder { "folder" } else { "note" }})
        .to_string()
}

/// Parses [`vault_item_object`] (drop targets: chat composer).
pub fn parse_vault_item(s: &str) -> Option<VaultItem> {
    let v: serde_json::Value = serde_json::from_str(s).ok()?;
    if v.get("sage")?.as_str()? != "vault-item" {
        return None;
    }
    Some(VaultItem {
        vault: PathBuf::from(v.get("vault")?.as_str()?),
        path: RelPath::new(v.get("path")?.as_str()?).ok()?,
        is_folder: v.get("kind")?.as_str()? == "folder",
    })
}

/// `abbreviated(path)`: home → `~`.
pub fn abbreviate_home(path: &Path) -> String {
    let s = path.to_string_lossy().into_owned();
    match std::env::var("HOME") {
        Ok(home) if !home.is_empty() && s.starts_with(&home) => format!("~{}", &s[home.len()..]),
        _ => s,
    }
}

pub fn sidebar(model: &Rc<AppModel>) -> View {
    let p = palette();
    let top = if model.fullscreen.get() { 6.0 } else { 28.0 };
    let width = model.sidebar.width.clone();
    let m = Rc::downgrade(model);
    let binding = Binding::new(
        {
            let w = width.clone();
            move || w.get()
        },
        move |v| {
            if let Some(m) = m.upgrade() {
                m.set_sidebar_width(v);
            }
        },
    );
    sidebar_column(&p, top, workspace_switcher(model, &p), nav_section(model, &p), file_tree(model, &p), footer(model, &p))
        .frame(FrameSpec::new().width(width.get()))
        .overlay_aligned(resize_handle(binding, SIDEBAR_MIN, SIDEBAR_MAX, false), Alignment::TRAILING)
}

/// `SidebarView.body` without the width / resize handle: traffic-light spacer (`top`), switcher, nav,
/// divider, tree (header + rows), footer on `bg1` with the trailing hairline.
pub fn sidebar_column(p: &ThemePalette, top: f64, switcher: View, nav: View, tree: View, footer: View) -> View {
    VStack::new(views![
        Color::CLEAR.frame(FrameSpec::new().height(top)),
        switcher,
        nav,
        Divider::new()
            .overlay(Rectangle::new().fill(p.bd))
            .padding_edges(Edges::HORIZONTAL, Spacing::SM)
            .padding_edges(Edges::VERTICAL, 6.0),
        tree,
        footer,
    ])
    .spacing(0.0)
    .frame(FrameSpec::new().max_width(f64::INFINITY).max_height(f64::INFINITY))
    .background(p.bg1)
    .overlay_aligned(Rectangle::new().fill(p.bd).frame(FrameSpec::new().width(1.0)), Alignment::TRAILING)
}

fn workspace_switcher(model: &Rc<AppModel>, p: &ThemePalette) -> View {
    let name = super::titlebar::workspace_name(model);
    let path = model.vault_root.get().map(|r| abbreviate_home(&r)).unwrap_or_else(|| "~/Documents/vault".to_owned());
    let m = Rc::downgrade(model);
    workspace_switcher_view(p, &name, &path, move || {
        if let Some(m) = m.upgrade() {
            m.change_vault();
        }
    })
}

/// `workspaceSwitcher`: logo tile, workspace name + abbreviated vault path, ⌃⌄ chevron.
pub fn workspace_switcher_view(p: &ThemePalette, name: &str, path: &str, action: impl Fn() + 'static) -> View {
    Button::new(
        action,
        HStack::new(views![
            RoundedRectangle::new(Radius::XS)
                .fill(LinearGradient::new(
                    Gradient::colors(vec![Color::hex("#1C2A22"), Color::hex("#11151A")]),
                    UnitPoint::TOP_LEADING,
                    UnitPoint::BOTTOM_TRAILING,
                ))
                .frame(FrameSpec::fixed(24.0, 24.0))
                .overlay(spark_logo(13.0, p.ac)),
            VStack::new(views![
                Text::new(name).sage_type(SageTextStyle::UiMedium).foreground(p.tx).line_limit(Some(1)),
                Text::new(path).font(sage_font(11.0, FontWeight::Regular)).foreground(p.tx3).line_limit(Some(1)),
            ])
            .alignment(HAlign::Leading)
            .spacing(1.0),
            Spacer::min_length(0.0),
            Image::system("chevron.up.chevron.down").font(Font::system(11.0, FontWeight::Regular)).foreground(p.tx3),
        ])
        .spacing(9.0)
        .padding_edges(Edges::HORIZONTAL, 12.0)
        .padding_edges(Edges::VERTICAL, 11.0)
        .content_shape(Rectangle::new()),
    )
    .button_style(ButtonStyle::Plain)
    .hover_highlight(p.bgh, Radius::SM)
    .padding_edges(Edges::HORIZONTAL, 8.0)
    .padding_edges(Edges::TOP, 4.0)
}

enum Trailing {
    Shortcut(&'static str),
    Status(Option<AITaskPhase>),
}

fn nav_row(p: &ThemePalette, icon: &str, title: &str, trailing: Trailing, active: bool, action: impl Fn() + 'static) -> View {
    let trailing = match trailing {
        Trailing::Shortcut(k) => Some(
            Text::new(k)
                .font(sage_font(10.5, FontWeight::Regular))
                .foreground(p.tx3)
                .padding_edges(Edges::HORIZONTAL, 5.0)
                .overlay(RoundedRectangle::new(4.0).stroke_border(p.bd, 1.0)),
        ),
        Trailing::Status(Some(phase)) => Some(task_badge(p, phase, false)),
        Trailing::Status(None) => active.then(|| status_dot(6.0, None)),
    };
    let fg = if active { p.tx } else { p.tx2 };
    Button::new(
        action,
        HStack::new(views![
            Image::system(icon).font(Font::system(13.0, FontWeight::Regular)).foreground(fg).frame(FrameSpec::new().width(16.0)),
            Text::new(title).sage_type(SageTextStyle::Ui).foreground(fg),
            Spacer::min_length(0.0),
            trailing,
        ])
        .spacing(9.0)
        .padding_edges(Edges::HORIZONTAL, 9.0)
        .padding_edges(Edges::VERTICAL, 7.0)
        .background(RoundedRectangle::new(Radius::XS).fill(if active { p.bgh } else { Color::CLEAR }))
        .content_shape(Rectangle::new()),
    )
    .button_style(ButtonStyle::Plain)
    .hover_highlight(p.bgh, Radius::SM)
}

fn nav_section(model: &Rc<AppModel>, p: &ThemePalette) -> View {
    let (ms, mc) = (Rc::downgrade(model), Rc::downgrade(model));
    let active = model.router.view.get() == AppView::Chat && chat_is_vault_level(&model.router.chat_context.get());
    let phase = model.tasks.with(|r| r.phase(&AITaskKey::chat(sage_core::chat_model::ChatContext::Vault)));
    nav_section_view(
        p,
        active,
        phase,
        move || {
            if let Some(m) = ms.upgrade() {
                m.open_search();
            }
        },
        move || {
            if let Some(m) = mc.upgrade() {
                m.open_chat(sage_core::chat_model::ChatContext::Vault);
            }
        },
    )
}

/// `navSection`: Search ⌘F and «Chat with Sage» (active = vault chat open; task badge / status dot).
pub fn nav_section_view(
    p: &ThemePalette,
    chat_active: bool,
    chat_phase: Option<AITaskPhase>,
    on_search: impl Fn() + 'static,
    on_chat: impl Fn() + 'static,
) -> View {
    VStack::new(views![
        nav_row(p, "magnifyingglass", t(Key::NavSearch), Trailing::Shortcut("⌘F"), false, on_search),
        nav_row(p, "bubble.left", t(Key::NavChat), Trailing::Status(chat_phase), chat_active, on_chat),
    ])
    .spacing(2.0)
    .padding_edges(Edges::HORIZONTAL, 8.0)
    .padding_edges(Edges::TOP, 4.0)
}

fn header_menu(p: &ThemePalette, symbol: &str, size: f64, help: &str, items: impl Fn() -> Vec<MenuItem> + 'static) -> View {
    Menu::new(MenuLabel::text("").symbol(symbol).font(Font::system(size, FontWeight::Medium)).color(p.tx3), items)
        .menu_style(MenuStyle::BorderlessButton)
        .menu_indicator(false)
        .frame(FrameSpec::fixed(24.0, 24.0))
        .content_shape(Rectangle::new())
        .fixed_size()
        .hover_highlight(p.bgh, Radius::XS)
        .help(help)
}

/// «FILES» + sort / new menus, pinned above the scrolling tree.
fn tree_header(model: &Rc<AppModel>, p: &ThemePalette) -> View {
    let (m_sort, m_new) = (Rc::downgrade(model), Rc::downgrade(model));
    let sort_menu = header_menu(p, "arrow.up.arrow.down", 12.0, t(Key::AppSortBy), move || {
        let Some(m) = m_sort.upgrade() else { return Vec::new() };
        let cur = m.sidebar.sort.get();
        let (a, b) = (Rc::downgrade(&m), Rc::downgrade(&m));
        vec![
            MenuItem::action(t(Key::AppSortByName), move || {
                if let Some(m) = a.upgrade() {
                    m.set_sort(SidebarSort::Name);
                }
            })
            .checked(cur == SidebarSort::Name),
            MenuItem::action(t(Key::AppSortByModified), move || {
                if let Some(m) = b.upgrade() {
                    m.set_sort(SidebarSort::Modified);
                }
            })
            .checked(cur == SidebarSort::Modified),
        ]
    });
    let new_menu = header_menu(p, "plus", 13.0, t(Key::AppNewNote), move || {
        let (a, b) = (m_new.clone(), m_new.clone());
        vec![
            MenuItem::action(t(Key::AppNewNote), move || {
                if let Some(m) = a.upgrade() {
                    m.create_note(None);
                }
            }),
            MenuItem::action(t(Key::AppNewFolder), move || {
                if let Some(m) = b.upgrade() {
                    m.create_folder(None);
                }
            }),
        ]
    });
    tree_header_view(p, sort_menu, new_menu)
}

/// `treeHeader`: «FILES» caption + the sort and new menus.
pub fn tree_header_view(p: &ThemePalette, sort_menu: View, new_menu: View) -> View {
    HStack::new(views![
        Text::new(t(Key::AppFiles).to_uppercase()).sage_type(SageTextStyle::Caption).foreground(p.tx3),
        Spacer::new(),
        sort_menu,
        new_menu,
    ])
    .spacing(4.0)
    .padding_edges(Edges::HORIZONTAL, 14.0)
    .padding_edges(Edges::BOTTOM, 6.0)
    .padding_edges(Edges::TOP, 8.0)
}

fn file_tree(model: &Rc<AppModel>, p: &ThemePalette) -> View {
    let model = model.clone();
    let header = tree_header(&model, p);
    let tree = stateful(move |scope| {
        let proxy = scope.scroll_proxy();
        let flat = model.flat();
        let highlighted = model.highlighted();
        let snap = flat.snapshot.clone();
        let m = model.clone();
        let rows = ForEach::lazy(flat.rows.clone(), |r: &FlatRow| r.key, move |r: &FlatRow| file_row(&m, &snap, r, highlighted.as_ref()));
        let request = model.sidebar.scroll_request.get();
        let pr = proxy.clone();
        ScrollView::vertical(
            LazyVStack::new(views![rows])
                .spacing(1.0)
                .padding_edges(Edges::HORIZONTAL, 8.0)
                .padding_edges(Edges::BOTTOM, 8.0)
                .animation(SageMotion::smooth(), model.sidebar.expanded.with(|e| e.len())),
        )
        // About ten file rows either side. At 24 pt per frame this leaves
        // six frames to replenish the cache after crossing its midpoint,
        // independent of the window height.
        .lazy_margin(288.0)
        .shows_indicators(false)
        .reader(&proxy)
        .on_change(request.as_ref().map(|r| r.1), move || {
            if let Some((p, _)) = &request {
                let key = row_key(p);
                with_animation(SageMotion::quick(), || pr.scroll_to(key, Some(UnitPoint::CENTER)));
            }
        })
    });
    VStack::new(views![header, tree]).spacing(0.0).max_height_infinity()
}

/// `AITaskBadge`: spinner / GlowRing (file) or «✦ ready» pill (folder) / ⚠.
fn task_badge(p: &ThemePalette, phase: AITaskPhase, folder: bool) -> View {
    match phase {
        AITaskPhase::Running => sage_spinner(11.0, None),
        AITaskPhase::ReadyUnread if folder => HStack::new(views![
            spark_mark(8.0, p.ac),
            Text::new(t(Key::AppReady)).font(sage_font(10.0, FontWeight::Semibold)).foreground(p.ac).line_limit(Some(1)),
        ])
        .spacing(4.0)
        .padding_edges(Edges::HORIZONTAL, 7.0)
        .padding_edges(Edges::VERTICAL, 1.0)
        .background(Capsule::new().fill(p.acs))
        .fixed_size(),
        AITaskPhase::ReadyUnread => glow_ring(13.0, 8.0, None),
        AITaskPhase::Error => {
            Image::system("exclamationmark.triangle.fill").font(Font::system(10.0, FontWeight::Regular)).foreground(p.error)
        }
    }
}

/// Everything a tree row shows (`FileRow`'s inputs + its `@State hovering`), for [`row_visual`].
#[derive(Clone, Copy, Debug)]
pub struct RowLook<'a> {
    pub display: &'a str,
    pub depth: u16,
    pub is_folder: bool,
    pub expanded: bool,
    pub selected: bool,
    pub phase: Option<AITaskPhase>,
    /// Recursive note count (folders).
    pub count: u32,
    pub hovering: bool,
    pub renaming: bool,
}

/// `FileRow.body` up to its overlays (no tap / hover / menu / drag — [`file_row`] adds those): chevron,
/// glyph, name (or `rename` while renaming), status slot, background, guides + accent bar, trailing ✦ /
/// «ready» pill. `ask` / `open_task` make the button actions when those buttons show.
pub fn row_visual(p: &ThemePalette, look: &RowLook<'_>, rename: Option<View>, ask: &dyn Fn() -> Rc<dyn Fn()>, open_task: &dyn Fn() -> Rc<dyn Fn()>) -> View {
    let RowLook { display, depth, is_folder, expanded, selected, phase, count, hovering, renaming } = *look;
    let file_ready = !is_folder && phase == Some(AITaskPhase::ReadyUnread);
    let show_hover = sidebar_shows_hover_ask(hovering, renaming, phase.is_some());
    let v_pad = if is_folder { 6.0 } else { 5.0 };
    let icon_color = if selected || file_ready { p.ac } else if is_folder { p.tx2 } else { p.tx3 };
    // Glyphs are decoration: the row's content shape takes the clicks, and hit-testing a stroked
    // path costs a CGPath stroke per row on every pointer event.
    let chevron: View = if is_folder {
        glyph_icon(SageGlyph::Chevron, 11.0, p.tx3)
            .rotation_effect(Angle::degrees(if expanded { 90.0 } else { 0.0 }))
            .allows_hit_testing(false)
    } else {
        Color::CLEAR.frame(FrameSpec::fixed(11.0, 11.0))
    };
    let icon = if is_folder {
        glyph_icon(if expanded { SageGlyph::FolderOpen } else { SageGlyph::FolderClosed }, 16.0, icon_color)
    } else {
        glyph_icon(SageGlyph::FileDoc, 15.0, icon_color)
    }
    .allows_hit_testing(false);
    let label: View = match rename {
        Some(field) if renaming => field,
        _ => {
            let weight = if file_ready {
                FontWeight::Semibold
            } else if selected {
                FontWeight::Medium
            } else {
                FontWeight::Regular
            };
            // `smallStatus.frame(width: hasTrailingContent ? 26 : 0, …)`: an empty zero-width slot
            // has nothing to fade or hide.
            let status = if sidebar_reserves_status_slot(phase.is_some(), is_folder, count as usize) {
                small_status(p, is_folder, phase, count, open_task)
                    .frame(FrameSpec::fixed(STATUS_SLOT.0, STATUS_SLOT.1).alignment(Alignment::TRAILING))
                    .opacity(if show_hover { 0.0 } else { 1.0 })
                    .allows_hit_testing(!show_hover)
            } else {
                EmptyView::new().frame(FrameSpec::new().width(0.0))
            };
            HStack::new(views![
                Text::new(display)
                    .font(sage_font(12.5, weight))
                    .foreground(if selected || file_ready { p.tx } else { p.tx2 })
                    .line_limit(Some(1)),
                Spacer::min_length(4.0),
                status,
            ])
            .spacing(8.0)
            .into_view()
        }
    };
    let content_h = (!renaming).then_some(if is_folder { 16.0 } else { 15.0 });
    let row_bg = if file_ready {
        p.ac.opacity(0.06)
    } else if selected {
        p.bgh
    } else {
        Color::CLEAR
    };
    let guides = (depth >= 1).then(|| {
        ZStack::new(
            (1..=depth.min(6))
                .map(|level| Rectangle::new().fill(p.bd).width(1.0).max_height_infinity().offset(f64::from(level - 1) * 16.0 + 15.0, 0.0))
                .collect(),
        )
        .alignment(Alignment::LEADING)
    });
    let accent_bar = (selected || file_ready)
        .then(|| RoundedRectangle::new(1.0).fill(p.ac).frame(FrameSpec::new().width(2.0)).padding_edges(Edges::VERTICAL, v_pad));
    let trailing_overlay: Option<View> = if show_hover {
        let action = ask();
        Some(
            Button::new(move || action(), spark_mark(14.0, p.ac).frame(FrameSpec::fixed(24.0, 24.0)).content_shape(Rectangle::new()))
                .button_style(ButtonStyle::Plain)
                .hover_highlight(p.bgh, Radius::XS)
                .padding_edges(Edges::TRAILING, 8.0)
                .transition(
                    Transition::scale_anchor(0.4, UnitPoint::TRAILING)
                        .combined(Transition::opacity())
                        .combined(Transition::move_edge(Edge::Trailing)),
                ),
        )
    } else if is_folder && phase == Some(AITaskPhase::ReadyUnread) {
        let action = open_task();
        Some(
            Button::new(
                move || action(),
                task_badge(p, AITaskPhase::ReadyUnread, true)
                    .padding_edges(Edges::HORIZONTAL, 4.0)
                    .padding_edges(Edges::VERTICAL, 3.0)
                    .content_shape(Rectangle::new()),
            )
            .button_style(ButtonStyle::Plain)
            .help(t(Key::AppOpen))
            .hover_highlight(p.bgh, Radius::SM)
            .padding_edges(Edges::TRAILING, 6.0),
        )
    } else {
        None
    };
    HStack::new(views![chevron, icon.frame(FrameSpec::new().width(16.0)), label])
        .spacing(8.0)
        .frame(match content_h {
            Some(h) => FrameSpec::new().height(h),
            None => FrameSpec::new(),
        })
        .padding_insets(EdgeInsets { top: v_pad, leading: row_indent(depth), bottom: v_pad, trailing: 10.0 })
        .background(RoundedRectangle::new(Radius::XS).fill(row_bg))
        // Guides under the accent bar, both leading (the two leading `.overlay`s of `FileRow`).
        .overlay_aligned(ZStack::new(views![guides, accent_bar]).alignment(Alignment::LEADING).allows_hit_testing(false), Alignment::LEADING)
        .overlay_aligned(Group::new(views![trailing_overlay]), Alignment::TRAILING)
}

/// `FileRow`: [`row_visual`] + tap (select / open / toggle), hover (✦), context menu, drag source.
fn file_row(model: &Rc<AppModel>, snap: &TreeSnapshot, row: &FlatRow, highlighted: Option<&RelPath>) -> View {
    let node = snap.node(row.id);
    let path = node.path.clone();
    let is_folder = node.kind == NodeKind::Folder;
    let selected = model.row_selected(&path, highlighted);
    let renaming = model.sidebar.renaming.with(|r| r.as_ref() == Some(&path));
    let phase = model.node_phase(&path, is_folder);
    let display = node.display_name().to_owned();
    let name = node.name.clone();
    let depth = node.depth;
    let count = node.recursive_notes;
    let expanded = row.expanded;
    let m = model.clone();
    stateful(move |scope| {
        let hovering = scope.state(|| false);
        let rename_text = scope.state(|| name.clone());
        let rename_focus = scope.state(|| true);
        let p = palette();
        let look = RowLook { display: &display, depth, is_folder, expanded, selected, phase, count, hovering: hovering.get(), renaming };
        let rename = renaming.then(|| rename_field(&m, &path, &rename_text, &rename_focus, &p));
        let ask = || -> Rc<dyn Fn()> {
            let (m, p) = (Rc::downgrade(&m), path.clone());
            Rc::new(move || {
                if let Some(m) = m.upgrade() {
                    m.ask_about(&p);
                }
            })
        };
        let open_task = || -> Rc<dyn Fn()> {
            let (m, p) = (Rc::downgrade(&m), path.clone());
            Rc::new(move || {
                if let Some(m) = m.upgrade() {
                    m.open_node_task(&p, is_folder);
                }
            })
        };
        let base = row_visual(&p, &look, rename, &ask, &open_task).content_shape(Rectangle::new());
        let (mt, pt) = (Rc::downgrade(&m), path.clone());
        let hv = hovering.clone();
        let (mm, pm) = (Rc::downgrade(&m), path.clone());
        let (md, pd) = (Rc::downgrade(&m), path.clone());
        let base = if renaming {
            base
        } else {
            base.cursor(Cursor::PointingHand).on_tap(move || {
                if let Some(m) = mt.upgrade() {
                    m.tap_row(&pt, kit_ui::events::current_modifiers());
                }
            })
        };
        base.on_hover(move |h| with_animation(SageMotion::pop(), || hv.set(h)))
            .context_menu(move || mm.upgrade().map(|m| row_menu(&m, &pm, is_folder)).unwrap_or_default())
            .drag_source(move || md.upgrade().map(|m| drag_payload(&m, &pd, is_folder)).unwrap_or_default())
    })
    .transition(Transition::opacity())
}

/// Status slot content: task badge or the recursive note count.
fn small_status(p: &ThemePalette, is_folder: bool, phase: Option<AITaskPhase>, count: u32, open_task: &dyn Fn() -> Rc<dyn Fn()>) -> View {
    match phase {
        Some(AITaskPhase::ReadyUnread) if is_folder => Color::CLEAR.into_view(),
        Some(phase) => {
            let action = open_task();
            Button::new(move || action(), task_badge(p, phase, false).frame(FrameSpec::fixed(22.0, STATUS_SLOT.1)).content_shape(Rectangle::new()))
                .button_style(ButtonStyle::Plain)
                .help(t(Key::AppOpen))
                .hover_highlight(p.bgh, Radius::XS)
        }
        None if is_folder && count > 0 => {
            Text::new(count.to_string()).font(sage_font(11.0, FontWeight::Regular)).foreground(p.tx3).into_view()
        }
        None => EmptyView::new().into_view(),
    }
}

/// Inline rename field: Enter commits, Esc cancels, losing focus commits.
fn rename_field(
    model: &Rc<AppModel>,
    path: &RelPath,
    text: &State<String>,
    focus: &State<bool>,
    p: &ThemePalette,
) -> View {
    let (ms, ps, ts) = (Rc::downgrade(model), path.clone(), text.clone());
    let (me, mf, pf, tf, ff) = (Rc::downgrade(model), Rc::downgrade(model), path.clone(), text.clone(), focus.clone());
    TextField::new("", text.binding())
        .font(sage_font(12.5, FontWeight::Regular))
        .focused(focus.binding())
        .on_submit(move || {
            if let Some(m) = ms.upgrade() {
                m.rename(&ps, &ts.get());
            }
        })
        .on_key_press(kit_ui::prelude::Key::Escape, move || {
            if let Some(m) = me.upgrade() {
                m.sidebar.renaming.set(None);
            }
            KeyPressResult::Handled
        })
        .on_change(focus.get(), move || {
            // Blur commits (`onChange(of: renameFocused)`), only while this row is still renaming.
            if !ff.get()
                && let Some(m) = mf.upgrade()
                && m.sidebar.renaming.with(|r| r.as_ref() == Some(&pf))
            {
                m.rename(&pf, &tf.get());
            }
        })
        .padding_edges(Edges::VERTICAL, 2.0)
        .padding_edges(Edges::HORIZONTAL, 6.0)
        .background(RoundedRectangle::new(5.0).fill(p.inp))
        .overlay(RoundedRectangle::new(5.0).stroke_border(p.ac, 1.0))
}

/// `rowMenuItems`.
pub fn row_menu(model: &Rc<AppModel>, path: &RelPath, is_folder: bool) -> Vec<MenuItem> {
    let weak = Rc::downgrade(model);
    let act = |f: Box<dyn Fn(&AppModel)>| {
        let w = weak.clone();
        move || {
            if let Some(m) = w.upgrade() {
                f(&m);
            }
        }
    };
    let mut items = Vec::new();
    let selected_count = model.sidebar.multi.with(Vec::len);
    if selected_count > 1 {
        items.push(MenuItem::destructive(
            &format!("{} ({selected_count})", t(Key::CommonDelete)),
            act(Box::new(|m| {
                let ps = m.sidebar.multi.get();
                m.sidebar.multi.set(Vec::new());
                m.delete_now(ps);
            })),
        ));
        items.push(MenuItem::separator());
    }
    let p1 = path.clone();
    let rename = MenuItem::action(t(Key::AppRename), act(Box::new(move |m| m.sidebar.renaming.set(Some(p1.clone())))));
    let abs = model.abs_of(path);
    let reveal = MenuItem::action(t(Key::AppRevealInFinder), move || {
        if let Some(a) = &abs {
            kit_platform::workspace::reveal(std::slice::from_ref(a));
        }
    });
    let p2 = path.clone();
    let delete_title = if is_folder { t(Key::AppDeleteFolder) } else { t(Key::CommonDelete) };
    let delete = MenuItem::destructive(delete_title, act(Box::new(move |m| m.request_delete(&p2))));
    if is_folder {
        let (p3, p4) = (path.clone(), path.clone());
        items.push(MenuItem::action(t(Key::AppNewNote), act(Box::new(move |m| m.create_note(Some(p3.clone()))))));
        items.push(MenuItem::action(t(Key::AppNewFolder), act(Box::new(move |m| m.create_folder(Some(p4.clone()))))));
        items.push(MenuItem::separator());
    }
    items.extend([rename, reveal, delete]);
    items
}

/// Drag payload of a row: the whole multi-selection when the row is part of it.
pub fn drag_payload(model: &AppModel, path: &RelPath, is_folder: bool) -> DragPayload {
    let Some(root) = model.vault_root.get() else { return DragPayload::default() };
    let multi = model.sidebar.multi.get();
    let snap = model.tree.get();
    let paths: Vec<(RelPath, bool)> = if multi.contains(path) {
        multi.iter().filter_map(|p| snap.find(p).map(|id| (p.clone(), snap.node(id).kind == NodeKind::Folder))).collect()
    } else {
        vec![(path.clone(), is_folder)]
    };
    DragPayload::new(
        paths
            .into_iter()
            .map(|(p, f)| DragItem::object(vault_item_object(&root, &p, f)).with_file(root.join(p.as_str())))
            .collect(),
    )
}

fn footer(model: &Rc<AppModel>, p: &ThemePalette) -> View {
    let m = Rc::downgrade(model);
    let on_settings = move || {
        if let Some(m) = m.upgrade() {
            m.open_settings(crate::model::SettingsTab::General);
        }
    };
    let custom = model.screens.borrow().engine_footer.clone();
    match custom {
        Some(f) => engine_footer_view(p, f(), on_settings),
        None => {
            let status = model.engine_status.get();
            footer_view(p, engine_label(p, &status.model, status.cloud), on_settings)
        }
    }
}

/// The 1.1.0 footer label: status dot, model name, «Running locally / in the cloud».
pub fn engine_label(p: &ThemePalette, model_name: &str, cloud: bool) -> View {
    HStack::new(views![
        status_dot(7.0, None),
        VStack::new(views![
            Text::new(model_name).font(sage_font(12.0, FontWeight::Medium)).foreground(p.tx).line_limit(Some(1)),
            Text::new(if cloud { t(Key::AppCloudRunning) } else { t(Key::AppLocalRunning) })
                .font(sage_font(10.5, FontWeight::Regular))
                .foreground(p.tx3),
        ])
        .alignment(HAlign::Leading)
        .spacing(1.0),
    ])
    .spacing(9.0)
    .into_view()
}

/// `footer`: the 1.1.0 engine label + the Settings gear (`HStack(spacing: 9)` with a spacer).
pub fn footer_view(p: &ThemePalette, label: View, on_settings: impl Fn() + 'static) -> View {
    footer_row(p, views![label, Spacer::min_length(0.0), settings_button(p, on_settings)], 9.0)
}

/// Footer horizontal padding.
pub const FOOTER_PAD_X: f64 = 12.0;
/// Settings gear button side.
pub const FOOTER_GEAR: f64 = 24.0;
/// Engine line ⇅ → gear gap (`.sw { gap: 2px }`).
pub const ENGINE_FOOTER_GAP: f64 = 2.0;

/// Footer with the engine switcher line (chat mockup B `.sb-foot`): the line fills the row up to its
/// ⇅, the gear follows [`ENGINE_FOOTER_GAP`] after it.
pub fn engine_footer_view(p: &ThemePalette, line: View, on_settings: impl Fn() + 'static) -> View {
    footer_row(p, views![line, settings_button(p, on_settings)], ENGINE_FOOTER_GAP)
}

fn settings_button(p: &ThemePalette, on_settings: impl Fn() + 'static) -> View {
    Button::new(on_settings, gear_icon(14.0, p.tx3).frame(FrameSpec::fixed(FOOTER_GEAR, FOOTER_GEAR)).content_shape(Rectangle::new()))
        .button_style(ButtonStyle::Plain)
        .hover_highlight(p.bgh, Radius::SM)
        .help(t(Key::SettingsTitle))
}

/// Footer chrome: padding 12 / 9 and the top hairline.
fn footer_row(p: &ThemePalette, items: Vec<View>, spacing: f64) -> View {
    HStack::new(items)
        .spacing(spacing)
        .padding_edges(Edges::HORIZONTAL, FOOTER_PAD_X)
        .padding_edges(Edges::VERTICAL, 9.0)
        .overlay_aligned(Rectangle::new().fill(p.bd).frame(FrameSpec::new().height(1.0)), Alignment::TOP)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vault_item_round_trip() {
        let s = vault_item_object(Path::new("/v"), &RelPath::new("A/b.md").unwrap(), false);
        let it = parse_vault_item(&s).unwrap();
        assert_eq!(it, VaultItem { vault: "/v".into(), path: RelPath::new("A/b.md").unwrap(), is_folder: false });
        assert!(parse_vault_item("{\"sage\":\"other\"}").is_none());
        assert!(parse_vault_item("notes/a.md").is_none());
    }

    #[test]
    fn home_is_abbreviated() {
        let home = std::env::var("HOME").unwrap();
        assert_eq!(abbreviate_home(&Path::new(&home).join("Notes")), "~/Notes");
        assert_eq!(abbreviate_home(Path::new("/Volumes/x")), "/Volumes/x");
    }
}
