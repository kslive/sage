//! @-mentions (specs/06 §6.2–6.3): the search behind the popover (notes, folders, tags — title + path
//! match, recent first; runs on a worker), the popover itself, the `MentionPill`s of the context strip,
//! and the shared popover chrome (`.pop` / `.mrow` of the concept B mockup) used by the slash menu and
//! the scope picker.

use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

use kit_ui::prelude::*;
use sage_ai::Mention;
use sage_core::localization::{Key, plural, t};
use sage_design::prelude::*;
use sage_vault::search::SearchIndex;
use sage_vault::{RelPath, TreeSnapshot, Vault};

/// specs/06 §6.2.
pub const MAX_MENTIONS: usize = 10;
const MAX_NOTES: usize = 6;
const MAX_FOLDERS: usize = 4;
const MAX_TAGS: usize = 4;

#[derive(Clone, Debug, PartialEq)]
pub struct MentionItem {
    pub mention: Mention,
    /// Display title (note stem, folder name, `#tag`).
    pub title: String,
    /// Right-hand detail: parent folder of a note, folder path · notes, «N заметок» for a tag.
    pub detail: String,
    /// Byte range of the match inside `title` (accent highlight).
    pub hit: Option<(usize, usize)>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MentionResults {
    pub query: String,
    pub notes: Vec<MentionItem>,
    pub folders: Vec<MentionItem>,
    pub tags: Vec<MentionItem>,
}

impl MentionResults {
    /// Keyboard order: notes, folders, tags.
    pub fn flat(&self) -> impl Iterator<Item = &MentionItem> {
        self.notes.iter().chain(&self.folders).chain(&self.tags)
    }

    pub fn len(&self) -> usize {
        self.notes.len() + self.folders.len() + self.tags.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn get(&self, i: usize) -> Option<&MentionItem> {
        self.flat().nth(i)
    }
}

/// Match rank of `hay` for the lowercase query `q`: 0 = prefix, 1 = word start, 2 = substring.
fn rank(hay: &str, q: &str) -> Option<(u8, usize)> {
    if q.is_empty() {
        return Some((0, 0));
    }
    let lower = hay.to_lowercase();
    // Byte offsets of `lower` map 1:1 onto `hay` only when lowercasing keeps lengths; otherwise the
    // highlight is skipped (rank still valid).
    let pos = lower.find(q)?;
    let r = if pos == 0 {
        0
    } else if lower[..pos].ends_with([' ', '-', '_', '.', '/']) {
        1
    } else {
        2
    };
    Some((r, pos))
}

fn hit_range(hay: &str, q: &str, pos: usize) -> Option<(usize, usize)> {
    (!q.is_empty() && hay.to_lowercase().len() == hay.len()).then(|| (pos, pos + q.len()))
}

/// Notes/folders from the tree snapshot and tags from the index for `query` (the text typed after `@`).
/// Order inside a group: match rank (prefix > word start > substring; name before path), then most
/// recently modified first.
pub fn search(snapshot: &TreeSnapshot, tags: &[(String, u32)], query: &str) -> MentionResults {
    let q = query.trim().trim_start_matches('#').to_lowercase();
    let tag_query = query.trim_start().starts_with('#');
    let mut notes: Vec<(u8, SystemTime, MentionItem)> = Vec::new();
    let mut folders: Vec<(u8, SystemTime, MentionItem)> = Vec::new();
    if !tag_query {
        for (_, n) in snapshot.nodes() {
            if n.path.is_root() || n.path.is_hidden() {
                continue;
            }
            let title = n.display_name();
            let (r, hit) = match rank(title, &q) {
                Some((r, pos)) => (r, hit_range(title, &q, pos)),
                None => match rank(n.path.as_str(), &q) {
                    Some(_) => (3, None),
                    None => continue,
                },
            };
            if n.is_note() {
                let parent = n.path.parent().map(|p| p.as_str().to_owned()).unwrap_or_default();
                let item = MentionItem {
                    mention: Mention::Note(n.path.clone()),
                    title: title.to_owned(),
                    detail: if parent.is_empty() { "/".into() } else { parent },
                    hit,
                };
                notes.push((r, n.modified, item));
            } else {
                let item = MentionItem {
                    mention: Mention::Folder(n.path.clone()),
                    title: title.to_owned(),
                    detail: format!("{} · {}", n.path.as_str(), n.recursive_notes),
                    hit,
                };
                folders.push((r, n.newest_descendant, item));
            }
        }
    }
    let mut tag_hits: Vec<(u8, u32, MentionItem)> = tags
        .iter()
        .filter_map(|(tag, count)| {
            let (r, pos) = rank(tag, &q)?;
            let title = format!("#{tag}");
            Some((r, *count, MentionItem {
                mention: Mention::Tag(tag.clone()),
                hit: hit_range(tag, &q, pos).map(|(a, b)| (a + 1, b + 1)),
                title,
                detail: plural(Key::ChatMentionTagNotes, i64::from(*count)),
            }))
        })
        .collect();
    let by_rank_recent = |a: &(u8, SystemTime, MentionItem), b: &(u8, SystemTime, MentionItem)| a.0.cmp(&b.0).then(b.1.cmp(&a.1));
    notes.sort_by(by_rank_recent);
    folders.sort_by(by_rank_recent);
    tag_hits.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)).then(a.2.title.cmp(&b.2.title)));
    MentionResults {
        query: query.to_owned(),
        notes: notes.into_iter().take(MAX_NOTES).map(|x| x.2).collect(),
        folders: folders.into_iter().take(MAX_FOLDERS).map(|x| x.2).collect(),
        tags: tag_hits.into_iter().take(if tag_query { MAX_NOTES } else { MAX_TAGS }).map(|x| x.2).collect(),
    }
}

/// Worker-side runner: every request bumps the generation; only the newest result is delivered (on main).
#[derive(Clone, Default)]
pub struct MentionSearcher {
    generation: Arc<AtomicU64>,
}

impl MentionSearcher {
    pub fn request(&self, vault: &Vault, index: &SearchIndex, query: String, deliver: impl FnOnce(MentionResults) + Send + 'static) {
        let gen_no = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let generation = self.generation.clone();
        let (vault, index) = (vault.clone(), index.clone());
        let spawned = std::thread::Builder::new().name("sage-chat-mentions".into()).spawn(move || {
            if generation.load(Ordering::SeqCst) != gen_no {
                return;
            }
            let snapshot = vault.snapshot();
            let tags = index.tags(None);
            let results = search(&snapshot, &tags, &query);
            kit_platform::main_thread::run_on_main(move || {
                if generation.load(Ordering::SeqCst) == gen_no {
                    deliver(results);
                }
            });
        });
        if let Err(e) = spawned {
            kit_platform::log::Logger::new("chat").error(&format!("mention search thread: {e}"));
        }
    }

    /// Drops any result still in flight (popover closed).
    pub fn cancel(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
    }
}

// ---- token ids (ComposerField pills) ----

/// Stable token id of a mention inside the composer field.
pub fn token_id(m: &Mention) -> String {
    match m {
        Mention::Note(p) => format!("note:{}", p.as_str()),
        Mention::Folder(p) => format!("folder:{}", p.as_str()),
        Mention::Tag(t) => format!("tag:{t}"),
    }
}

pub fn mention_from_token_id(id: &str) -> Option<Mention> {
    let (kind, rest) = id.split_once(':')?;
    match kind {
        "note" => RelPath::new(rest).ok().map(Mention::Note),
        "folder" => RelPath::new(rest).ok().map(Mention::Folder),
        "tag" => Some(Mention::Tag(rest.to_owned())),
        _ => None,
    }
}

/// Label of a mention token/pill: note stem, folder name, `#tag`.
pub fn mention_label(m: &Mention) -> String {
    match m {
        Mention::Note(p) => p.stem().to_owned(),
        Mention::Folder(p) => if p.is_root() { t(Key::ChatCtxVault).to_owned() } else { p.name().to_owned() },
        Mention::Tag(t) => format!("#{t}"),
    }
}

pub fn mention_glyph(m: &Mention) -> SageGlyph {
    match m {
        Mention::Note(_) => SageGlyph::FileDoc,
        Mention::Folder(_) => SageGlyph::FolderClosed,
        Mention::Tag(_) => SageGlyph::Tag,
    }
}

// ---- shared popover chrome ----

/// `.pop` card: bg2 (#131417 dark), 1 pt bd2 border, radius 11, elevation shadow, padding 6.
pub fn popover_card(content: impl IntoView, width: f64) -> View {
    let p = palette();
    let bg = if p.is_dark { rgb(0x131417) } else { p.bg2 };
    content
        .padding(6.0)
        .frame(FrameSpec::new().width(width).alignment(Alignment::TOP_LEADING))
        .background(RoundedRectangle::new(11.0).fill(bg))
        .overlay(RoundedRectangle::new(11.0).stroke_border(p.bd2, 1.0))
        .sage_elevation(&p)
        .content_shape(RoundedRectangle::new(11.0))
}

/// Uppercase section caption (`.cap`).
pub fn popover_caption(text: &str) -> View {
    let p = palette();
    Text::new(text)
        .font(sage_font(11.0, FontWeight::Semibold))
        .tracking(0.44)
        .text_case(Some(TextCase::Uppercase))
        .foreground(p.tx3)
        .padding_insets(EdgeInsets { top: 6.0, leading: 8.0, bottom: 3.0, trailing: 8.0 })
        .frame(FrameSpec::new().max_width(f64::INFINITY).alignment(Alignment::LEADING))
}

/// `.mfoot` keyboard hint «↑↓ выбрать · ↩ вставить · Esc закрыть».
pub fn popover_hint() -> View {
    let p = palette();
    VStack::new(views![
        Rectangle::new().fill(p.bd).frame(FrameSpec::new().height(1.0)).padding_edges(Edges::HORIZONTAL, -6.0),
        Text::new(t(Key::ChatMentionHint))
            .font(sage_font(11.0, FontWeight::Regular))
            .foreground(p.tx3)
            .padding_insets(EdgeInsets { top: 7.0, leading: 8.0, bottom: 3.0, trailing: 8.0 })
            .frame(FrameSpec::new().max_width(f64::INFINITY).alignment(Alignment::LEADING)),
    ])
    .spacing(0.0)
    .padding_edges(Edges::TOP, 4.0)
}

/// `.mrow`: icon, title, trailing detail; selected = accent-soft fill + accent icon.
pub fn menu_row(icon: Option<SageGlyph>, title: View, trailing: Option<View>, selected: bool, on_pick: impl Fn() + 'static) -> View {
    let p = palette();
    let icon_view = icon.map(|g| glyph_icon(g, 14.0, if selected { p.ac } else { p.tx2 }));
    let row = HStack::new(views![icon_view, title, Spacer::min_length(8.0), trailing]).spacing(9.0).alignment(VAlign::Center);
    Button::new(on_pick, row.padding_insets(EdgeInsets { top: 6.0, leading: 8.0, bottom: 6.0, trailing: 8.0 }))
        .button_style(ButtonStyle::Plain)
        .background(RoundedRectangle::new(7.0).fill(if selected { p.acs } else { Color::CLEAR }))
        .content_shape(Rectangle::new())
}

/// Title with the matched part in accent semibold (`mark`).
fn highlighted(title: &str, hit: Option<(usize, usize)>) -> View {
    let p = palette();
    let base = sage_font(12.5, FontWeight::Regular);
    match hit {
        Some((a, b)) if b <= title.len() && title.is_char_boundary(a) && title.is_char_boundary(b) && a < b => {
            let hl = Text::new(&title[a..b]).font(sage_font(12.5, FontWeight::Semibold)).foreground(p.ac);
            let text = Text::new(&title[..a]).font(base.clone()).foreground(p.tx) + hl + Text::new(&title[b..]).font(base).foreground(p.tx);
            text.line_limit(Some(1)).truncation_mode(TruncationMode::Tail).into_view()
        }
        _ => Text::new(title).font(base).foreground(p.tx).line_limit(Some(1)).truncation_mode(TruncationMode::Tail).into_view(),
    }
}

/// Width of the @-popover card (`.mpop`).
pub const MENTION_POPOVER_WIDTH: f64 = 360.0;

/// The @-popover (mockup `.mpop`, 360 wide): «Заметки / Папки / Теги» sections, keyboard selection,
/// hint footer. `on_pick(i)` = index into [`MentionResults::flat`].
pub fn mention_popover(results: &MentionResults, selected: usize, on_pick: Rc<dyn Fn(usize)>) -> View {
    let p = palette();
    let mut rows: Vec<View> = Vec::new();
    let mut i = 0usize;
    let sections = [
        (Key::ChatMentionNotes, &results.notes),
        (Key::ChatMentionFolders, &results.folders),
        (Key::ChatMentionTags, &results.tags),
    ];
    for (caption, items) in sections {
        if items.is_empty() {
            continue;
        }
        rows.push(popover_caption(t(caption)));
        for item in items.iter() {
            let idx = i;
            let pick = on_pick.clone();
            let mono = !matches!(item.mention, Mention::Tag(_));
            let detail = Text::new(item.detail.clone())
                .font(if mono { Font::system_mono(11.0, FontWeight::Regular) } else { sage_font(11.0, FontWeight::Regular) })
                .foreground(p.tx3)
                .line_limit(Some(1))
                .truncation_mode(TruncationMode::Head);
            rows.push(
                menu_row(Some(mention_glyph(&item.mention)), highlighted(&item.title, item.hit), Some(detail.into_view()), idx == selected, move || pick(idx))
                    .id(("mention", token_id(&item.mention))),
            );
            i += 1;
        }
    }
    if rows.is_empty() {
        rows.push(
            Text::new(t(Key::ChatMentionEmpty))
                .font(sage_font(12.5, FontWeight::Regular))
                .foreground(p.tx3)
                .padding_insets(EdgeInsets { top: 8.0, leading: 8.0, bottom: 6.0, trailing: 8.0 })
                .into_view(),
        );
    }
    rows.push(popover_hint());
    popover_card(VStack::new(rows).alignment(HAlign::Leading).spacing(0.0), MENTION_POPOVER_WIDTH)
}

/// `.pill` of the context strip: icon, label, ×. Height 24, radius 7, bg3.
pub fn mention_pill(m: &Mention, on_remove: impl Fn() + 'static) -> View {
    pill(mention_glyph(m), &mention_label(m), false, Some(Rc::new(on_remove)), None)
}

/// Shared pill (`.pill` / `.scope` when `scope`): optional click (scope picker) and ×.
pub fn pill(glyph: SageGlyph, label: &str, scope: bool, on_remove: Option<Rc<dyn Fn()>>, on_click: Option<Rc<dyn Fn()>>) -> View {
    let p = palette();
    let icon = glyph_icon(glyph, if scope { 13.0 } else { 12.0 }, if scope { p.ac } else { p.tx2 });
    let text = Text::new(label).font(sage_font(12.0, FontWeight::Regular)).foreground(p.tx).line_limit(Some(1)).truncation_mode(TruncationMode::Middle);
    let body: View = match on_click {
        Some(f) => Button::new(move || f(), HStack::new(views![icon, text]).spacing(if scope { 6.0 } else { 5.0 }))
            .button_style(ButtonStyle::Plain)
            .into_view(),
        None => HStack::new(views![icon, text]).spacing(if scope { 6.0 } else { 5.0 }).into_view(),
    };
    let close = on_remove.map(|f| {
        Button::new(move || f(), glyph_icon(SageGlyph::Close, 10.0, p.tx3).frame(FrameSpec::fixed(16.0, 16.0)).content_shape(Rectangle::new()))
            .button_style(ButtonStyle::Plain)
            .help(if scope { t(Key::ChatScopeClear) } else { t(Key::CommonDelete) })
    });
    let shape = RoundedRectangle::new(7.0);
    HStack::new(views![body, close])
        .spacing(if scope { 4.0 } else { 3.0 })
        .padding_insets(EdgeInsets { top: 0.0, leading: 8.0, bottom: 0.0, trailing: 4.0 })
        .frame(FrameSpec::new().height(24.0))
        .background(shape.clone().fill(if scope { p.acs } else { p.bg3 }))
        .overlay(if scope { shape.stroke_border(p.ac.opacity(0.28), 1.0) } else { shape.stroke_border(Color::CLEAR, 0.0) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_ids_round_trip() {
        for m in [
            Mention::Note(RelPath::new("Work/W/План.md").unwrap()),
            Mention::Folder(RelPath::new("Work/W/Meetings").unwrap()),
            Mention::Tag("бюджет".into()),
        ] {
            assert_eq!(mention_from_token_id(&token_id(&m)), Some(m));
        }
        assert_eq!(mention_from_token_id("bogus"), None);
        assert_eq!(mention_from_token_id("note:../x.md"), None);
    }

    #[test]
    fn rank_prefers_prefix_then_word_start() {
        assert_eq!(rank("Бюджет Q4", "бюд").map(|r| r.0), Some(0));
        assert_eq!(rank("2026-11-04 Бюджет Q4", "бюд").map(|r| r.0), Some(1));
        assert_eq!(rank("Предбюджет", "бюд").map(|r| r.0), Some(2));
        assert_eq!(rank("План", "бюд"), None);
    }

    #[test]
    fn labels() {
        assert_eq!(mention_label(&Mention::Note(RelPath::new("a/План.md").unwrap())), "План");
        assert_eq!(mention_label(&Mention::Folder(RelPath::new("a/Meetings").unwrap())), "Meetings");
        assert_eq!(mention_label(&Mention::Tag("x".into())), "#x");
    }
}
