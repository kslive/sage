//! Chats rail (specs/06 §2, §8; concept B `.rail`): 240 pt list left inside the chat — «+ Новый чат»,
//! search (title + message text, worker), sections «Закреплённые / Сегодня / Вчера / Ранее», rows with
//! context icon, title and relative time; hover: pin / rename / delete (delete asks in the dock); the
//! active row has an accent bar. At the minimum window the rail overlays the transcript.

use std::cell::RefCell;
use std::collections::HashSet;
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, SystemTime};

use chrono::{DateTime, Datelike, Local, NaiveDate, Utc};
use kit_platform::http::CancelToken;
use kit_ui::prelude::*;
use sage_ai::{Agent, SessionId, SessionMeta};
use sage_core::chat_model::{ChatContext, HistoryBucket, group_history};
use sage_core::localization::{AppLanguage, Key, fill, language, t};
use sage_design::prelude::*;

use super::panel::model::{ChatPanelHandle, ChatPanelModel, act};

/// Rail width (mockup `.rail`).
pub const RAIL_WIDTH: f64 = 240.0;
/// Below this chat width the rail overlays the transcript instead of pushing it (920×620 window).
pub const OVERLAY_BELOW: f64 = 900.0;
pub(super) const RAIL_DURATION: f64 = SageMotion::PANE_DURATION;

pub struct RailState {
    pub open: bool,
    /// Keep a closing pane mounted through its presentation animation. A rapid
    /// reversal invalidates the old completion without recreating the list.
    pub(super) sliding: bool,
    pub(super) generation: u64,
    items: RefCell<Option<(NaiveDate, Rc<[RailItem]>)>>,
    /// Overlay mode (narrow chat): set from the panel's measured width.
    pub overlay: bool,
    /// Keep a constant line measure when toggling history at a fixed window
    /// size. Only the viewport changes, so scrolling in the gutters still works.
    pub(super) column_max: f64,
    /// Sessions of the current vault, newest first.
    pub metas: Vec<SessionMeta>,
    /// Search hits (None = no search).
    pub hits: Option<Vec<SessionId>>,
    pub query: State<String>,
    pub search_focus: State<bool>,
    pub active: Option<SessionId>,
    pub cancel: CancelToken,
}

impl RailState {
    pub fn new(open: bool) -> RailState {
        RailState {
            open,
            sliding: false,
            generation: 0,
            items: RefCell::new(None),
            overlay: false,
            column_max: super::transcript::COLUMN_MAX,
            metas: Vec::new(),
            hits: None,
            query: State::new(String::new()),
            search_focus: State::new(false),
            active: None,
            cancel: CancelToken::new(),
        }
    }

    /// Re-reads the index rows of `vault` (in-memory, no I/O).
    pub fn refresh(&mut self, agent: &Agent, vault: &Path) {
        let mut metas = agent.sessions().list(vault);
        metas.retain(|m| m.message_count > 0 || m.pinned);
        metas.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        self.metas = metas;
        self.items.take();
    }

    pub(super) fn set_hits(&mut self, hits: Option<Vec<SessionId>>) {
        self.hits = hits;
        self.items.take();
    }

    /// Group once per index/search update or local day. Rendering a new token,
    /// moving the pointer and scrolling do not clone every session or call the
    /// calendar service once for each row.
    fn visible_items(&self, day: NaiveDate) -> Rc<[RailItem]> {
        if let Some((date, items)) = &*self.items.borrow() && *date == day {
            return items.clone();
        }
        let hits = self.hits.as_ref().map(|ids| ids.iter().copied().collect::<HashSet<_>>());
        let mut groups: [Vec<RailItem>; 4] = std::array::from_fn(|_| Vec::new());
        for (index, meta) in self.metas.iter().enumerate() {
            if hits.as_ref().is_some_and(|ids| !ids.contains(&meta.id)) {
                continue;
            }
            let group = if meta.pinned { 0 } else {
                let date = meta.updated_at.with_timezone(&Local).date_naive();
                if date == day { 1 } else if Some(date) == day.pred_opt() { 2 } else { 3 }
            };
            groups[group].push(RailItem::Row(index, meta.id));
        }
        let mut items = Vec::with_capacity(self.metas.len() + 4);
        let captions = [Key::ChatRailPinned, Key::ChatHistToday, Key::ChatHistYesterday, Key::ChatHistEarlier];
        for (caption, group) in captions.into_iter().zip(groups) {
            if !group.is_empty() {
                items.push(RailItem::Caption(caption));
                items.extend(group);
            }
        }
        if items.is_empty() && hits.is_some() {
            items.push(RailItem::Empty);
        }
        let items: Rc<[RailItem]> = items.into();
        *self.items.borrow_mut() = Some((day, items.clone()));
        items
    }
}

/// Rail sections: pinned first, then today / yesterday / earlier (1.1.0 `ChatHistory.group`).
pub fn sections(rows: &[SessionMeta], now: SystemTime) -> Vec<(Key, Vec<SessionMeta>)> {
    let mut out = Vec::new();
    let pinned: Vec<SessionMeta> = rows.iter().filter(|m| m.pinned).cloned().collect();
    if !pinned.is_empty() {
        out.push((Key::ChatRailPinned, pinned));
    }
    let rest = rows.iter().filter(|m| !m.pinned).cloned();
    for (bucket, items) in group_history(rest, |m| SystemTime::from(m.updated_at), now, None) {
        let key = match bucket {
            HistoryBucket::Today => Key::ChatHistToday,
            HistoryBucket::Yesterday => Key::ChatHistYesterday,
            HistoryBucket::Earlier => Key::ChatHistEarlier,
        };
        out.push((key, items));
    }
    out
}

const MONTHS_RU: [&str; 12] = ["янв", "февр", "мар", "апр", "мая", "июн", "июл", "авг", "сент", "окт", "нояб", "дек"];
const MONTHS_EN: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/// Row time (mockup): «сейчас», «12 мин», «1 ч» today, «вчера», «2 дек» / «Dec 2» (+ year when not
/// this year).
pub fn row_time(updated: DateTime<Utc>, now: DateTime<Utc>, lang: AppLanguage) -> String {
    let age = now.signed_duration_since(updated).to_std().unwrap_or(Duration::ZERO);
    let (l, n) = (updated.with_timezone(&Local), now.with_timezone(&Local));
    let bucket = if l.date_naive() == n.date_naive() {
        HistoryBucket::Today
    } else if Some(l.date_naive()) == n.date_naive().pred_opt() {
        HistoryBucket::Yesterday
    } else {
        HistoryBucket::Earlier
    };
    match bucket {
        HistoryBucket::Today if age < Duration::from_secs(60) => t(Key::ChatRailNow).to_owned(),
        HistoryBucket::Today if age < Duration::from_secs(3600) => fill(t(Key::ChatRailMinutes), &[("n", &(age.as_secs() / 60).to_string())]),
        HistoryBucket::Today => fill(t(Key::ChatRailHours), &[("n", &(age.as_secs() / 3600).to_string())]),
        HistoryBucket::Yesterday => t(Key::ChatRailYesterday).to_owned(),
        HistoryBucket::Earlier => {
            let m = l.month0() as usize;
            let mut s = match lang {
                AppLanguage::Ru => format!("{} {}", l.day(), MONTHS_RU[m]),
                AppLanguage::En => format!("{} {}", MONTHS_EN[m], l.day()),
            };
            if l.year() != n.year() {
                s.push_str(&format!(" {}", l.year()));
            }
            s
        }
    }
}

fn context_glyph(ctx: &ChatContext) -> Option<SageGlyph> {
    match ctx {
        ChatContext::Vault => None,
        ChatContext::File { .. } => Some(SageGlyph::FileDoc),
        ChatContext::Folder { .. } => Some(SageGlyph::FolderClosed),
        ChatContext::Selection { .. } => Some(SageGlyph::Quote),
    }
}

fn hover_action(glyph: SageGlyph, help: &str, action: impl Fn() + 'static, id: (&'static str, String)) -> View {
    let p = palette();
    Button::new(action, glyph_icon(glyph, 14.0, p.tx3).padding(3.0).frame(FrameSpec::fixed(20.0, 20.0)).content_shape(Rectangle::new()))
        .button_style(ButtonStyle::Plain)
        .help(help)
        .id(id)
}

fn row(h: &ChatPanelHandle, m: &ChatPanelModel, meta: &SessionMeta, now: DateTime<Utc>, running: bool, ns: Namespace) -> View {
    let p = palette();
    let id = meta.id;
    let active = m.rail.active == Some(id);
    let key = id.to_string();
    if m.renaming == Some(id) {
        let hc = h.clone();
        let he = h.clone();
        return TextField::new(t(Key::ChatHeaderRename), m.rename_text.binding())
            .font(sage_font(12.5, FontWeight::Medium))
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
            .padding_edges(Edges::HORIZONTAL, 10.0)
            .frame(FrameSpec::new().height(30.0))
            .max_width_infinity()
            .background(RoundedRectangle::new(6.0).fill(p.bgh))
            .overlay(RoundedRectangle::new(6.0).stroke_border(p.ac.opacity(0.28), 1.0))
            .id(("rail-rename", key));
    }
    let icon: View = match context_glyph(&meta.context) {
        Some(g) => glyph_icon(g, 14.0, if active { p.ac } else { p.tx3 }),
        None => spark_mark(12.0, if active { p.ac } else { p.tx3 }).frame(FrameSpec::fixed(14.0, 14.0)),
    };
    let title = Text::new(if meta.title.is_empty() { t(Key::ChatRailNewChat).to_owned() } else { meta.title.clone() })
        .font(sage_font(12.5, if active { FontWeight::Medium } else { FontWeight::Regular }))
        .foreground(if active { p.tx } else { p.tx2 })
        .line_limit(Some(1))
        .truncation_mode(TruncationMode::Tail)
        .frame(FrameSpec::new().max_width(f64::INFINITY).alignment(Alignment::LEADING));
    let time = Text::new(row_time(meta.updated_at, now, language())).font(sage_font(10.5, FontWeight::Regular)).foreground(p.tx3);
    let hovering = m.rail_hover == Some(id);
    let trailing: View = if hovering {
        HStack::new(views![
            hover_action(
                SageGlyph::Pin,
                if meta.pinned { t(Key::ChatHeaderUnpin) } else { t(Key::ChatHeaderPin) },
                act(h, move |m| m.toggle_pin(id)),
                ("rail-pin", key.clone())
            ),
            hover_action(SageGlyph::Pencil, t(Key::ChatHeaderRename), act(h, move |m| m.begin_rename(id)), ("rail-rename-btn", key.clone())),
            hover_action(SageGlyph::Trash, t(Key::CommonDelete), act(h, move |m| m.request_delete(id)), ("rail-delete", key.clone())),
        ])
        .spacing(0.0)
        .into_view()
    } else if running {
        Circle::new().fill(p.ac).frame(FrameSpec::fixed(6.0, 6.0)).shadow(p.ac, 4.0, 0.0, 0.0).into_view()
    } else {
        time.into_view()
    };
    let body = HStack::new(views![icon, title, trailing])
        .spacing(8.0)
        .padding_edges(Edges::HORIZONTAL, 10.0)
        .frame(FrameSpec::new().height(30.0))
        .max_width_infinity()
        .background(RoundedRectangle::new(6.0).fill(if active || hovering { p.bgh } else { Color::CLEAR }))
        .overlay_aligned(
            active.then(|| RoundedRectangle::new(1.0).fill(p.ac).frame(FrameSpec::fixed(2.0, 16.0))
                .matched_geometry_effect("active-chat", ns)),
            Alignment::LEADING,
        )
        .content_shape(Rectangle::new());
    let hv = Rc::downgrade(h);
    Button::new(act(h, move |m| m.open_session(id)), body)
        .button_style(ButtonStyle::Plain)
        .on_hover(move |inside| {
            if let Some(rc) = hv.upgrade() {
                if let Ok(mut m) = rc.try_borrow_mut() {
                    let next = if inside { Some(id) } else if m.rail_hover == Some(id) { None } else { m.rail_hover };
                    if next != m.rail_hover {
                        m.rail_hover = next;
                        invalidate();
                    }
                }
            }
        })
        .id(("rail-row", key))
}

/// One entry of the lazily built rail list.
enum RailItem {
    Empty,
    Caption(Key),
    Row(usize, SessionId),
}

fn caption_row(caption: Key) -> View {
    let p = palette();
    Text::new(t(caption))
        .font(sage_font(11.0, FontWeight::Semibold))
        .tracking(0.44)
        .text_case(Some(TextCase::Uppercase))
        .foreground(p.tx3)
        .padding_insets(EdgeInsets { top: 12.0, leading: 10.0, bottom: 4.0, trailing: 10.0 })
        .frame(FrameSpec::new().max_width(f64::INFINITY).alignment(Alignment::LEADING))
        .id(("rail-cap", caption.name()))
}

fn empty_row() -> View {
    let p = palette();
    Text::new(t(Key::ChatRailEmpty))
        .font(sage_font(12.0, FontWeight::Regular))
        .foreground(p.tx3)
        .padding_insets(EdgeInsets { top: 12.0, leading: 10.0, bottom: 0.0, trailing: 10.0 })
        .id("rail-empty")
}

/// The rail view (open state only; the panel decides push vs overlay).
pub(super) fn rail_view(h: &ChatPanelHandle, m: &ChatPanelModel, sliding: bool) -> View {
    let p = palette();
    let new_chat = Button::new(
        act(h, |m| m.new_chat()),
        HStack::new(views![
            glyph_icon(SageGlyph::Plus, 14.0, p.ac),
            Text::new(t(Key::ChatRailNewChat)).font(sage_font(12.5, FontWeight::Medium)).foreground(p.tx),
            Spacer::new(),
            kbd("⌘N"),
        ])
        .spacing(8.0)
        .padding_edges(Edges::HORIZONTAL, 10.0)
        .frame(FrameSpec::new().height(30.0))
        .max_width_infinity()
        .overlay(RoundedRectangle::new(8.0).stroke_border(p.bd, 1.0))
        .content_shape(Rectangle::new()),
    )
    .button_style(ButtonStyle::Plain)
    .padding_edges(Edges::HORIZONTAL, 2.0)
    .id("rail-new");

    let hq = h.clone();
    let qhash = m.rail.query.get();
    // Placeholder drawn by us (`.rsearch`: tx3, follows the palette on a dark/light switch) instead
    // of AppKit's `placeholderTextColor`.
    let field = TextField::new("", m.rail.query.binding())
        .font(sage_font(12.0, FontWeight::Regular))
        .focused(m.rail.search_focus.binding())
        .on_change(&qhash, move || {
            if let Ok(mut m) = hq.try_borrow_mut() {
                m.rail_query_changed();
            }
        })
        .id("rail-search-field");
    let search = HStack::new(views![
        glyph_icon(SageGlyph::Search, 13.0, p.tx3),
        sage_placeholder(field, t(Key::ChatRailSearch), qhash.is_empty()).font(sage_font(12.0, FontWeight::Regular)),
        kbd("⌘K"),
    ])
    .spacing(7.0)
    .padding_edges(Edges::HORIZONTAL, 9.0)
    .frame(FrameSpec::new().height(28.0))
    .padding_insets(EdgeInsets { top: 6.0, leading: 2.0, bottom: 0.0, trailing: 2.0 })
    .id("rail-search");

    let now = Utc::now();
    let running: Rc<[SessionId]> = m.running_sessions().collect();
    let items = m.rail.visible_items(now.with_timezone(&Local).date_naive());
    // Rows are built on demand (only those near the visible window): 500 chats stay cheap.
    let hh = h.clone();
    let open = m.rail.open;
    let active = m.rail.active;
    let select = (!m.rail.overlay && !m.reduce_motion.unwrap_or_else(kit_platform::workspace::reduce_motion))
        .then_some(Animation::timing_curve(0.24, 0.7, 0.24, 1.0, 0.18));
    let list = stateful(move |scope| {
        let ns = scope.namespace();
        let (hh, running) = (hh.clone(), running.clone());
        let rows = ForEach::lazy(
            items.clone(),
            |it| match it {
                RailItem::Empty => (None, None),
                RailItem::Caption(k) => (Some(*k), None),
                RailItem::Row(_, id) => (None, Some(*id)),
            },
            move |it| match it {
                RailItem::Empty => empty_row(),
                RailItem::Caption(k) => caption_row(*k),
                RailItem::Row(i, id) => hh.try_borrow().ok()
                    .and_then(|m| m.rail.metas.get(*i).filter(|meta| meta.id == *id)
                        .map(|meta| row(&hh, &m, meta, now, running.contains(id), ns)))
                    .unwrap_or_else(View::empty),
            },
        );
        // A single, slightly later reveal for the rows. The sheet, divider,
        // search and New Chat button stay solid even over a long answer.
        let reveal = if open {
            Animation::timing_curve(0.34, 0.0, 0.24, 1.0, RAIL_DURATION)
        } else {
            Animation::ease_out(0.17)
        };
        let content = LazyVStack::new(views![rows]).alignment(HAlign::Leading).spacing(0.0)
            .animation(select, active);
        ScrollView::vertical(content)
            .lazy_margin(144.0)
            .shows_indicators(false)
            .document_motion(kit_ui::view::DocumentMotion {
                phase: open as u8,
                viewport: false,
                anchor: 0.0,
                translation: 0.0,
                opacity: if open { 1.0 } else { 0.05 },
                enter_from: (open && sliding).then_some((0.0, 0.05)),
                animation: sliding.then_some(reveal),
            })
    });

    VStack::new(views![new_chat, search, list.max_height_infinity()])
        .alignment(HAlign::Leading)
        .spacing(0.0)
        .padding_insets(EdgeInsets { top: 10.0, leading: 8.0, bottom: 0.0, trailing: 8.0 })
        .frame(FrameSpec::new().width(RAIL_WIDTH))
        .frame(FrameSpec::new().max_height(f64::INFINITY).alignment(Alignment::TOP_LEADING))
        .background(p.bg1)
        .overlay_aligned(Rectangle::new().fill(if m.rail.overlay { p.bd2 } else { p.bd }).frame(FrameSpec::new().width(1.0)), Alignment::TRAILING)
        .id("rail")
}

/// `.kbd` shortcut hint.
pub fn kbd(s: &str) -> View {
    let p = palette();
    Text::new(s)
        .font(sage_font(10.5, FontWeight::Regular))
        .foreground(p.tx3)
        .padding_edges(Edges::HORIZONTAL, 5.0)
        .frame(FrameSpec::new().height(16.0))
        .overlay(RoundedRectangle::new(4.0).stroke_border(p.bd, 1.0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn row_times() {
        let now = Local.with_ymd_and_hms(2026, 12, 12, 15, 0, 0).unwrap().with_timezone(&Utc);
        let ru = AppLanguage::Ru;
        assert_eq!(row_time(now - chrono::Duration::seconds(20), now, ru), t(Key::ChatRailNow));
        assert_eq!(row_time(now - chrono::Duration::minutes(12), now, ru), fill(t(Key::ChatRailMinutes), &[("n", "12")]));
        assert_eq!(row_time(now - chrono::Duration::hours(2), now, ru), fill(t(Key::ChatRailHours), &[("n", "2")]));
        assert_eq!(row_time(now - chrono::Duration::days(1), now, ru), t(Key::ChatRailYesterday));
        let dec2 = Local.with_ymd_and_hms(2026, 12, 2, 10, 0, 0).unwrap().with_timezone(&Utc);
        assert_eq!(row_time(dec2, now, ru), "2 дек");
        assert_eq!(row_time(dec2, now, AppLanguage::En), "Dec 2");
        let old = Local.with_ymd_and_hms(2025, 11, 28, 10, 0, 0).unwrap().with_timezone(&Utc);
        assert_eq!(row_time(old, now, ru), "28 нояб 2025");
    }
}
