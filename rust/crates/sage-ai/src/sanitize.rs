//! Visible-text sanitizer (specs/02 R15, B2-15): the chat never shows raw protocol text.
//!
//! Strips, streaming-safe (markers split across chunks are held back until decided):
//! - blocks `<think>…</think>`, `<tool_call>…</tool_call>`, `<tool_response>…</tool_response>`,
//!   `<function=…>…</function>` (Qwen3-Coder XML);
//! - GigaChat `<|function_call|>` + bare JSON (no end tag → dropped to the end of the stream);
//! - DeepSeek DSML leaks `<｜DSML｜function_calls>…</｜DSML｜function_calls>` (also the doubled-bar form
//!   `<｜｜DSML｜｜ calls>` observed in 1.1.0, B1) — dropped to the closing tag or the end of the stream;
//! - special tokens `<|im_end|>`, `<|role_sep|>`, `<｜end▁of▁sentence｜>`, … and stray closing tags.
//!
//! Ordinary text (`a < b`, `<b>`, `<details>`, `<-`) passes through unchanged.

/// Blocks whose content is dropped up to a closing marker.
const BLOCKS: &[(&str, &str)] = &[
    ("<think>", "</think>"),
    ("<tool_call>", "</tool_call>"),
    ("<tool_response>", "</tool_response>"),
    ("<function=", "</function>"),
    ("<function_calls>", "</function_calls>"),
];

/// Stray closing tags (a block whose opener was never streamed, e.g. a template-opened `<think>`).
const STRAYS: &[&str] =
    &["</think>", "</tool_call>", "</tool_response>", "</function>", "</function_calls>", "</parameter>"];

/// GigaChat function-call opener: everything after it is the call.
const GIGACHAT_CALL: &str = "<|function_call|>";

/// Longest special token we wait for before deciding a `<|` / `<｜` is plain text.
const MAX_SPECIAL: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
enum State {
    Normal,
    /// Dropping until `closer` (`None` = until the end of the stream).
    Drop(Option<&'static str>),
    /// Inside a DSML block: dropping until a DSML closing tag that ends with `calls>`.
    Dsml,
}

/// Streaming sanitizer. `push` returns the visible delta; call `finish` at the end of the stream.
#[derive(Debug, Clone)]
pub struct Sanitizer {
    pending: String,
    state: State,
}

impl Default for Sanitizer {
    fn default() -> Self {
        Self::new()
    }
}

impl Sanitizer {
    pub fn new() -> Self {
        Sanitizer { pending: String::new(), state: State::Normal }
    }

    /// True while a protocol block is being swallowed (the UI keeps showing «Думаю…»).
    pub fn in_block(&self) -> bool {
        self.state != State::Normal
    }

    pub fn push(&mut self, chunk: &str) -> String {
        self.pending.push_str(chunk);
        self.drain(false)
    }

    pub fn finish(&mut self) -> String {
        let out = self.drain(true);
        self.pending.clear();
        self.state = State::Normal;
        out
    }

    fn drain(&mut self, eof: bool) -> String {
        let mut out = String::new();
        loop {
            match self.state.clone() {
                State::Drop(None) => {
                    self.pending.clear();
                    return out;
                }
                State::Drop(Some(closer)) => match self.pending.find(closer) {
                    Some(i) => {
                        self.pending.drain(..i + closer.len());
                        self.state = State::Normal;
                    }
                    None => {
                        keep_tail(&mut self.pending, closer.len() - 1);
                        return out;
                    }
                },
                State::Dsml => match find_dsml_close(&self.pending) {
                    Some(end) => {
                        self.pending.drain(..end);
                        self.state = State::Normal;
                    }
                    None => {
                        keep_tail(&mut self.pending, MAX_SPECIAL);
                        return out;
                    }
                },
                State::Normal => {
                    let Some(lt) = self.pending.find('<') else {
                        out.push_str(&self.pending);
                        self.pending.clear();
                        return out;
                    };
                    out.push_str(&self.pending[..lt]);
                    self.pending.drain(..lt);
                    match classify(&self.pending, eof) {
                        Tag::Text => {
                            out.push('<');
                            self.pending.drain(..1);
                        }
                        Tag::Undecided => {
                            if eof {
                                // An unfinished marker at the very end: protocol-looking prefixes are
                                // dropped, anything else is shown as typed.
                                if !looks_like_protocol(&self.pending) {
                                    out.push_str(&self.pending);
                                }
                                self.pending.clear();
                            }
                            return out;
                        }
                        Tag::Skip(n) => {
                            self.pending.drain(..n);
                        }
                        Tag::Open(n, state) => {
                            self.pending.drain(..n);
                            self.state = state;
                        }
                    }
                }
            }
        }
    }
}

/// One-shot form of [`Sanitizer`].
pub fn sanitize(text: &str) -> String {
    let mut s = Sanitizer::new();
    let mut out = s.push(text);
    out.push_str(&s.finish());
    out
}

/// True when `text` contains any marker the sanitizer would remove (used by tests and the eval
/// "raw protocol leak" metric).
pub fn has_protocol_markup(text: &str) -> bool {
    sanitize(text) != text
}

enum Tag {
    /// `<` is ordinary text.
    Text,
    /// Need more input to decide.
    Undecided,
    /// Drop `n` bytes (a complete special token or stray closer).
    Skip(usize),
    /// Drop `n` bytes and switch state.
    Open(usize, State),
}

/// `s` starts with '<'.
fn classify(s: &str, eof: bool) -> Tag {
    let mut undecided = false;
    for (open, close) in BLOCKS {
        if s.starts_with(open) {
            return Tag::Open(open.len(), State::Drop(Some(close)));
        }
        undecided |= open.starts_with(s);
    }
    if s.starts_with(GIGACHAT_CALL) {
        return Tag::Open(GIGACHAT_CALL.len(), State::Drop(None));
    }
    for stray in STRAYS {
        if s.starts_with(stray) {
            return Tag::Skip(stray.len());
        }
        undecided |= stray.starts_with(s);
    }
    // `<|token|>` (ASCII bars, Qwen/GigaChat specials).
    if let Some(rest) = s.strip_prefix("<|") {
        return special(rest, "|>", 2, eof);
    }
    // `<｜…｜>` (full-width bars, DeepSeek specials and DSML), `</｜…` DSML closers.
    if let Some(rest) = s.strip_prefix("<｜").or_else(|| s.strip_prefix("</｜")) {
        let head = s.len() - rest.len();
        let compact: String = rest.chars().take(12).filter(|c| *c != '｜' && !c.is_whitespace()).collect();
        if compact.starts_with("DSML") {
            return if s.starts_with("</") { Tag::Skip(close_end(s).unwrap_or(s.len())) } else { Tag::Open(head, State::Dsml) };
        }
        if "DSML".starts_with(compact.as_str()) && !eof && rest.chars().count() < 12 {
            return Tag::Undecided;
        }
        return special(rest, "｜>", head, eof);
    }
    if s == "<" || (undecided && !eof) || ("<|".starts_with(s)) || ("</｜".starts_with(s)) || ("<｜".starts_with(s)) {
        if s.len() == 1 && eof {
            return Tag::Text;
        }
        return Tag::Undecided;
    }
    Tag::Text
}

/// After an opener `<|` / `<｜` (`head` bytes): a complete token up to `end` within MAX_SPECIAL
/// chars without whitespace is dropped; otherwise the `<` is text.
fn special(rest: &str, end: &str, head: usize, eof: bool) -> Tag {
    match rest.find(end) {
        Some(i) if i <= MAX_SPECIAL && !rest[..i].contains(char::is_whitespace) => Tag::Skip(head + i + end.len()),
        Some(_) => Tag::Text,
        None => {
            if eof || rest.len() > MAX_SPECIAL || rest.contains(char::is_whitespace) {
                Tag::Text
            } else {
                Tag::Undecided
            }
        }
    }
}

fn close_end(s: &str) -> Option<usize> {
    s.find('>').map(|i| i + 1)
}

/// End (exclusive) of a DSML closing tag `</｜DSML｜function_calls>` / `</｜｜DSML｜｜ calls>`.
fn find_dsml_close(s: &str) -> Option<usize> {
    let mut from = 0;
    while let Some(i) = s[from..].find("</｜") {
        let start = from + i;
        let tail = &s[start..];
        let gt = tail.find('>')?;
        let tag = &tail[..=gt];
        if tag.contains("DSML") && tag.trim_end_matches('>').trim_end().ends_with("calls") {
            return Some(start + gt + 1);
        }
        from = start + gt + 1;
    }
    None
}

fn looks_like_protocol(s: &str) -> bool {
    s.starts_with("<|") || s.starts_with("<｜") || s.starts_with("</｜") || {
        BLOCKS.iter().any(|(o, _)| o.starts_with(s) && s.len() > 1) || s.starts_with(&GIGACHAT_CALL[..s.len().min(GIGACHAT_CALL.len())]) && s.len() > 2
    }
}

/// Keep at most `n` trailing bytes (rounded to a char boundary) of `s`.
fn keep_tail(s: &mut String, n: usize) {
    if s.len() > n {
        let mut cut = s.len() - n;
        while !s.is_char_boundary(cut) {
            cut += 1;
        }
        s.drain(..cut);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MARKERS: &[&str] =
        &["<think>", "</think>", "<tool_call>", "</tool_call>", "<function=", "</function>", "DSML", "<|", "|>", "｜>", "<｜"];

    fn stream(chunks: &[&str]) -> String {
        let mut s = Sanitizer::new();
        let mut out = String::new();
        for c in chunks {
            out.push_str(&s.push(c));
        }
        out.push_str(&s.finish());
        out
    }

    #[test]
    fn plain_text_untouched() {
        for t in ["a < b and c > d", "<b>bold</b>", "<details>x</details>", "x <- y", "<", "1 <2", "list<T>"] {
            assert_eq!(sanitize(t), t, "{t}");
        }
    }

    #[test]
    fn strips_think_and_tool_blocks() {
        assert_eq!(sanitize("<think>hmm</think>Ответ"), "Ответ");
        assert_eq!(sanitize("Смотрю.<tool_call>{\"name\":\"list\",\"arguments\":{}}</tool_call>"), "Смотрю.");
        assert_eq!(
            sanitize("A<tool_call>\n<function=list>\n<parameter=path>\na<b\n</parameter>\n</function>\n</tool_call>B"),
            "AB"
        );
        assert_eq!(sanitize("x<function=read><parameter=path>a.md</parameter></function>y"), "xy");
        assert_eq!(sanitize("reasoning tail</think>Answer"), "reasoning tailAnswer");
    }

    #[test]
    fn strips_gigachat_and_specials() {
        assert_eq!(sanitize("Сейчас<|function_call|>{\"name\": \"list\", \"arguments\": {}}"), "Сейчас");
        assert_eq!(sanitize("Hi<|im_end|>"), "Hi");
        assert_eq!(sanitize("Hi<｜end▁of▁sentence｜>"), "Hi");
        assert_eq!(sanitize("a <|not a token because spaces|> b"), "a <|not a token because spaces|> b");
    }

    #[test]
    fn strips_dsml_observed_in_1_1_0() {
        let raw = "Посмотрю.<｜｜DSML｜｜ calls><｜｜DSML｜｜ invoke name=\"list_folder\"><｜｜DSML｜｜ parameter name=\"args\" string=\"false\">{\"folder\": \"Work/W/Meetings\"}</｜｜DSML｜｜ parameter></｜｜DSML｜｜ invoke></｜｜DSML｜｜ calls>";
        assert_eq!(sanitize(raw), "Посмотрю.");
        let v4 = "x<｜DSML｜function_calls>\n<｜DSML｜invoke name=\"list\">\n<｜DSML｜parameter name=\"path\" string=\"true\">Work</｜DSML｜parameter>\n</｜DSML｜invoke>\n</｜DSML｜function_calls>y";
        assert_eq!(sanitize(v4), "xy");
        // Unterminated DSML: dropped to the end.
        assert_eq!(sanitize("ok<｜DSML｜function_calls><｜DSML｜invoke name=\"list\">"), "ok");
    }

    #[test]
    fn split_markers_are_held_back() {
        assert_eq!(stream(&["Отв", "<th", "ink>скрыто</th", "ink>ет"]), "Ответ");
        assert_eq!(stream(&["a<", "|im_", "end|>b"]), "ab");
        assert_eq!(stream(&["a <", " b"]), "a < b");
        assert_eq!(stream(&["x<｜", "DS", "ML｜function_calls>…</｜DSML｜function_", "calls>y"]), "xy");
    }

    /// Deterministic xorshift for the fuzz test (no extra dependency).
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn pick<'a>(&mut self, xs: &[&'a str]) -> &'a str {
            xs[(self.next() % xs.len() as u64) as usize]
        }
    }

    #[test]
    fn fuzz_streaming_equals_oneshot_and_never_leaks() {
        let fragments = [
            "Привет, ", "в папке ", "Work/W/Meetings ", "a < b ", "<b>x</b> ", "list<T> ", "\n", "12 заметок. ",
            "<think>думаю про <b></think>", "<tool_call>{\"name\":\"list\",\"arguments\":{\"path\":\"a<b\"}}</tool_call>",
            "<function=read><parameter=path>x.md</parameter></function>", "<|im_end|>", "<｜end▁of▁sentence｜>",
            "</think>", "<｜DSML｜function_calls><｜DSML｜invoke name=\"x\"></｜DSML｜invoke></｜DSML｜function_calls>",
            "😀 ", "ё", "<", "<|", "|>",
        ];
        let tails = ["", "<|function_call|>{\"name\":\"x\"}", "<tool_call>{\"name\":", "<｜｜DSML｜｜ calls>"];
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
        for _ in 0..4000 {
            let mut text = String::new();
            for _ in 0..(rng.next() % 12) {
                text.push_str(rng.pick(&fragments));
            }
            text.push_str(rng.pick(&tails));
            let whole = sanitize(&text);
            // Random char-boundary splits.
            let chars: Vec<(usize, char)> = text.char_indices().collect();
            let mut chunks = Vec::new();
            let mut start = 0;
            for (i, _) in chars.iter().skip(1) {
                if rng.next().is_multiple_of(4) {
                    chunks.push(&text[start..*i]);
                    start = *i;
                }
            }
            chunks.push(&text[start..]);
            assert_eq!(stream(&chunks), whole, "split mismatch for {text:?}");
            for m in MARKERS {
                // Bare `<|`/`|>` can legitimately appear from the plain fragments "<|" / "|>".
                if (*m == "<|" || *m == "|>") && (text.contains("<|<") || text.contains("|>") || text.contains("<|")) {
                    continue;
                }
                assert!(!whole.contains(m), "leaked {m:?} from {text:?} → {whole:?}");
            }
            for m in ["<think>", "<tool_call>", "<function=", "DSML", "function_call"] {
                assert!(!whole.contains(m), "leaked {m:?} from {text:?} → {whole:?}");
            }
        }
    }
}
