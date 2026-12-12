//! Streaming filter for local-model output (`ThinkStripper.swift`): drops a leading `<think>…</think>`
//! block and the whitespace before the first real content; inner whitespace is kept. State carries
//! across chunks; [`ThinkStripper::push`] never returns an empty string.

#[derive(Clone, Debug, Default)]
pub struct ThinkStripper {
    raw: String,
    past_think: bool,
    started: bool,
}

fn is_ws(c: char) -> bool {
    matches!(c, ' ' | '\n' | '\r' | '\t')
}

impl ThinkStripper {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feeds the next piece; returns text to emit, or `None` while there is nothing yet.
    pub fn push(&mut self, piece: &str) -> Option<String> {
        if piece.is_empty() {
            return None;
        }
        if self.past_think {
            let mut p = piece;
            if !self.started {
                p = p.trim_start_matches(is_ws);
                if p.is_empty() {
                    return None;
                }
                self.started = true;
            }
            return Some(p.to_owned());
        }
        self.raw.push_str(piece);
        let trimmed = self.raw.trim_start_matches(is_ws);
        if trimmed.starts_with("<think>") {
            if let Some(r) = self.raw.find("</think>") {
                let after = self.raw[r + "</think>".len()..]
                    .trim_start_matches(is_ws)
                    .to_owned();
                self.past_think = true;
                if !after.is_empty() {
                    self.started = true;
                    return Some(after);
                }
            }
            None
        } else if "<think>".starts_with(trimmed) {
            None
        } else {
            self.past_think = true;
            if trimmed.is_empty() {
                return None;
            }
            self.started = true;
            Some(trimmed.to_owned())
        }
    }
}

#[cfg(test)]
mod tests {
    //! Port of `CoreKit/Tests/ThinkStripperTests.swift` (7 tests).
    use super::*;

    fn strip(pieces: &[&str]) -> String {
        let mut s = ThinkStripper::new();
        pieces.iter().filter_map(|p| s.push(p)).collect()
    }

    #[test]
    fn test_empty_think_block_and_leading_newline_trimmed() {
        assert_eq!(strip(&["\n<think></think>\nHello"]), "Hello");
    }

    #[test]
    fn test_no_think_leading_newline_trimmed() {
        assert_eq!(strip(&["\nHello world"]), "Hello world");
        assert_eq!(strip(&["\n", "Hello"]), "Hello");
    }

    #[test]
    fn test_split_exactly_on_think_close() {
        assert_eq!(strip(&["<think>рассуждение", "</think>ответ"]), "ответ");
    }

    #[test]
    fn test_think_content_never_leaks() {
        let out = strip(&["<think>секрет</think>видно"]);
        assert_eq!(out, "видно");
        assert!(!out.contains("секрет"));
    }

    #[test]
    fn test_streaming_think_open_char_by_char() {
        assert_eq!(
            strip(&["<", "th", "ink>", "размышление", "</think>", "готово"]),
            "готово"
        );
    }

    #[test]
    fn test_internal_spaces_preserved() {
        assert_eq!(strip(&["<think></think>a  b"]), "a  b");
        assert_eq!(strip(&["<think></think>x", "  y"]), "x  y");
    }

    #[test]
    fn test_plain_multi_piece() {
        assert_eq!(strip(&["Hello", " world"]), "Hello world");
    }
}
