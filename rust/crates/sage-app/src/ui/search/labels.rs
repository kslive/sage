//! The first page is ready to display when the query lands. Prepare only
//! non-selectable labels, not the row, its buttons or interaction state.
//! Theme and backing-scale mismatches use the regular Text views immediately.

use std::rc::Rc;

use kit_platform::http::CancelToken;
use kit_ui::prelude::*;
use kit_ui::text::PreparedLine;
use sage_design::prelude::*;

use super::PaletteRow;

pub const PANEL_WIDTH: f64 = 600.0;
// List insets 7, row insets 11, icon 22, three gaps of 13, spacer 8, chip insets 8.
const AVAILABLE: f64 = PANEL_WIDTH - 2.0 * (7.0 + 11.0 + 8.0) - 22.0 - 3.0 * 13.0 - 8.0;
const FIRST_PAGE: usize = 10;

#[derive(Clone, Copy, PartialEq)]
pub struct Style {
    pub scale: f64,
    pub scheme: ColorScheme,
    pub title: Color,
    pub secondary: Color,
}

struct Labels<T> {
    title: T,
    snippet: Option<T>,
    folder: T,
}

pub struct Prepared {
    style: Style,
    rows: Vec<Labels<PreparedLine>>,
}

#[derive(Clone, Copy, PartialEq)]
enum Role {
    Folder,
    Title,
    Snippet,
}

struct Line {
    role: Role,
    text: String,
    width: f64,
    image: PreparedLine,
}

/// Worker-local and bounded to two generations of the first ten rows. The
/// previous generation also owns the old surfaces while the new results are
/// being installed, so disposal normally happens on the worker. Dismissal
/// releases both pages, including snippets from the last search.
#[derive(Default)]
pub struct PageCache {
    style: Option<Style>,
    newest: Vec<Line>,
    older: Vec<Line>,
}

impl PageCache {
    fn line(&mut self, role: Role, text: &str, width: f64, style: Style) -> Option<PreparedLine> {
        let matches = |l: &Line| l.role == role && l.width == width && l.text == text;
        if let Some(line) = self.newest.iter().find(|l| matches(l)) {
            return Some(line.image.clone());
        }
        let image = if let Some(line) = self.older.iter().find(|l| matches(l)) {
            line.image.clone()
        } else {
            let (size, weight, color, mode) = match role {
                Role::Folder => (11.5, FontWeight::Regular, style.secondary, TruncationMode::Middle),
                Role::Title => (13.5, FontWeight::Medium, style.title, TruncationMode::Tail),
                Role::Snippet => (12.0, FontWeight::Regular, style.secondary, TruncationMode::Tail),
            };
            PreparedLine::prepare(text, sage_font(size, weight), color, style.scheme, width, style.scale, mode)?
        };
        self.newest.push(Line { role, text: text.to_owned(), width, image: image.clone() });
        Some(image)
    }

    pub fn build(&mut self, rows: &[PaletteRow], style: Option<Style>, cancel: Option<&CancelToken>) -> Option<Prepared> {
        let style = style?;
        if self.style != Some(style) {
            self.newest.clear();
            self.style = Some(style);
        }
        std::mem::swap(&mut self.newest, &mut self.older);
        self.newest.clear();
        let mut lines = Vec::with_capacity(rows.len().min(FIRST_PAGE));
        for row in rows.iter().take(FIRST_PAGE) {
            if cancel.is_some_and(CancelToken::is_cancelled) {
                return None;
            }
            let folder = self.line(Role::Folder, &row.folder, 174.0, style)?;
            let width = AVAILABLE - folder.measured_size().width;
            let title = self.line(Role::Title, &row.title, width, style)?;
            let snippet = if row.snippet.is_empty() {
                None
            } else {
                Some(self.line(Role::Snippet, &row.snippet, width, style)?)
            };
            lines.push(Labels { title, snippet, folder });
        }
        Some(Prepared { style, rows: lines })
    }
}

/// Keep each set of labels paired with exactly the rows it represents.
#[derive(Clone, Default)]
pub struct Page {
    pub rows: Rc<[PaletteRow]>,
    /// Distinguish an empty response from a list waiting for its first page.
    pub received: bool,
    prepared: Option<(Style, Rc<[Labels<View>]>)>,
}

impl Page {
    pub fn new(rows: Vec<PaletteRow>, prepared: Option<Prepared>) -> Self {
        let prepared = prepared.map(|page| {
            let views = page
                .rows
                .into_iter()
                .map(|row| Labels {
                    title: row.title.into_view(),
                    snippet: row.snippet.map(IntoView::into_view),
                    folder: row.folder.into_view(),
                })
                .collect();
            (page.style, views)
        });
        Self {
            rows: rows.into(),
            received: true,
            prepared,
        }
    }

    pub fn labels(&self, style: Option<Style>, i: usize) -> Option<(View, Option<View>, View)> {
        let (original, labels) = self.prepared.as_ref()?;
        if *original != style? {
            return None;
        }
        let row = labels.get(i)?;
        Some((row.title.clone(), row.snippet.clone(), row.folder.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::search::RowKind;
    use sage_vault::RelPath;

    #[test]
    fn reuse_is_bounded_and_respects_style_and_line_role() {
        objc2::rc::autoreleasepool(|_| {
            let style = Style {
                scale: 2.0,
                scheme: ColorScheme::Dark,
                title: Color::WHITE,
                secondary: Color::hex("#98999B"),
            };
            let mut rows: Vec<_> = (0..20)
                .map(|i| PaletteRow {
                    kind: RowKind::Note,
                    path: RelPath::new(&format!("Work/n{i}.md")).unwrap(),
                    title: format!("Тема {i}"),
                    folder: "Work".into(),
                    snippet: format!("Тема {i}"),
                })
                .collect();
            let mut cache = PageCache::default();
            let first = cache.build(&rows, Some(style), None).unwrap();
            // Same folder on all ten rows. Equal strings used for a title
            // and snippet still need distinct fonts and colors.
            assert_eq!(first.rows.len(), FIRST_PAGE);
            assert_eq!(cache.newest.len(), 1 + 2 * FIRST_PAGE);
            let page = Page::new(rows.clone(), Some(first));
            rows[0].snippet = "Заменили строку".into();
            cache.build(&rows, Some(style), None).unwrap();
            assert!(cache.newest.iter().any(|l| l.text == "Заменили строку"));
            assert!(!cache.newest.iter().any(|l| l.role == Role::Snippet && l.text == "Тема 0"));
            assert_eq!(cache.older.len(), 1 + 2 * FIRST_PAGE);
            let other = Style { scheme: ColorScheme::Light, ..style };
            cache.build(&rows, Some(other), None).unwrap();
            assert!(cache.older.is_empty());
            assert!(page.labels(Some(style), 0).is_some());
            assert!(page.labels(Some(other), 0).is_none());
            assert!(page.labels(Some(Style { scale: 1.0, ..style }), 0).is_none());
            assert!(page.labels(Some(style), FIRST_PAGE).is_none());
            let token = CancelToken::new();
            token.cancel();
            assert!(cache.build(&rows, Some(other), Some(&token)).is_none());
        });
    }
}
