//! Outline rail data (`EditorView.outlineRail`, `EditorViewModel.outline/wordCount`): headings and the
//! word count, computed on the editor worker for one text generation (ARCHITECTURE §6.12 «outline
//! computed off main»), plus the «Изменено» HH:mm label.

use std::time::SystemTime;

use sage_core::markdown::Heading;

/// Rail width clamp (`ResizeHandle(min: 180, max: 340)`).
pub const RAIL_MIN: f64 = 180.0;
pub const RAIL_MAX: f64 = 340.0;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Outline {
    /// Text generation this was computed for.
    pub generation: u64,
    pub headings: Vec<Heading>,
    pub words: usize,
}

impl Outline {
    pub fn compute(text: &str, generation: u64) -> Outline {
        Outline { generation, headings: sage_core::markdown::outline(text), words: sage_core::formatting::word_count(text) }
    }
}

/// `editedTime`: «HH:mm» in the local time zone, «—» without a date.
pub fn edited_time(modified: Option<SystemTime>) -> String {
    match modified {
        Some(t) => chrono::DateTime::<chrono::Local>::from(t).format("%H:%M").to_string(),
        None => "—".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_headings_and_words() {
        let o = Outline::compute("# Title\n\nsome words here\n\n## Sub\ntext", 7);
        assert_eq!(o.generation, 7);
        assert_eq!(o.headings.iter().map(|h| (h.level, h.text.as_str())).collect::<Vec<_>>(), [(1, "Title"), (2, "Sub")]);
        assert_eq!(o.words, sage_core::formatting::word_count("# Title\n\nsome words here\n\n## Sub\ntext"));
    }

    #[test]
    fn edited_time_format() {
        assert_eq!(edited_time(None), "—");
        let s = edited_time(Some(SystemTime::now()));
        assert_eq!(s.len(), 5);
        assert_eq!(&s[2..3], ":");
    }
}
