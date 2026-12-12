//! `CodeBlock` of chat answers (specs/06 §3.2): language label + «Копировать», syntax highlighting with
//! `syntect` (pure-Rust `fancy-regex`) over bat's syntax set (`two-face`: adds Swift, TypeScript, TOML…)
//! on ONE worker thread. The view shows plain mono text first and swaps colours in when the worker is
//! done — 0 ms of highlighting on the main thread.
//!
//! Results hold token *classes*, not colours, so the palette (dark/light, accent) is applied at view
//! build time and one result serves both schemes. Finished blocks are keyed by `(lang, code)` hash.
//! A streaming block also passes a stable `stream` key: the worker keeps syntect's parse state at the
//! last complete line per stream and only parses new lines, and the view keeps showing the previous
//! (prefix) result for the lines it covers while the next one is computed — no flash to plain text.

use std::cell::RefCell;
use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use kit_ui::prelude::*;
use sage_core::localization::{Key, t};
use sage_design::prelude::*;
use syntect::parsing::{ParseState, Scope, ScopeStack, ScopeStackOp, SyntaxReference, SyntaxSet};

use super::blocks::{MD_LINE_HEIGHT, css_leading};
use super::trace::{Glyph, glyph};

/// Highlighted token class (colours come from the palette, [`class_color`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TokenClass {
    Plain,
    Keyword,
    String,
    Number,
    Comment,
    Punct,
}

/// One highlighted line: `(byte length, class)` runs covering the line (without its `'\n'`).
pub type LineTokens = Vec<(u32, TokenClass)>;

#[derive(Debug, PartialEq, Eq)]
pub struct Highlighted {
    pub lines: Vec<LineTokens>,
    /// Bytes of `code` this result covers (a streaming prefix may be shorter than the current code).
    pub covered: usize,
}

/// Finished-block key.
pub fn code_key(lang: Option<&str>, code: &str) -> u64 {
    let mut h = DefaultHasher::new();
    lang.unwrap_or("").to_ascii_lowercase().hash(&mut h);
    code.hash(&mut h);
    h.finish()
}

// ----------------------------------------------------------------------------------------- worker

struct Job {
    key: u64,
    stream: Option<u64>,
    lang: String,
    code: Arc<str>,
}

/// The worker's queue; the thread starts on first use.
static WORKER: LazyLock<Mutex<Sender<Job>>> = LazyLock::new(|| {
    let (tx, rx) = channel::<Job>();
    std::thread::Builder::new().name("sage-chat-highlight".into()).spawn(move || run_worker(rx)).expect("spawn highlight worker");
    Mutex::new(tx)
});

/// Result → main-thread cache, then one coalesced re-render.
fn deliver(key: u64, stream: Option<u64>, res: Arc<Highlighted>) {
    kit_platform::main_thread::run_on_main(move || {
        CACHE.with(|c| c.borrow_mut().insert(key, stream, res));
        kit_ui::invalidate();
    })
}

/// bat's syntax set with `'\n'`-terminated lines (loaded on the worker at first use, ~20 ms once).
static SYNTAXES: LazyLock<SyntaxSet> = LazyLock::new(two_face::syntax::extra_newlines);

fn syntaxes() -> &'static SyntaxSet {
    &SYNTAXES
}

/// Fence info string → syntax (aliases for the bundled set of specs/06 §3.2).
pub fn find_syntax<'a>(ss: &'a SyntaxSet, lang: &str) -> Option<&'a SyntaxReference> {
    let l = lang.trim().to_ascii_lowercase();
    let token = match l.as_str() {
        "rs" | "rust" => "rs",
        "py" | "python" | "python3" => "py",
        "js" | "javascript" | "jsx" | "mjs" | "node" => "js",
        "ts" | "typescript" => "ts",
        "tsx" => "tsx",
        "sh" | "bash" | "shell" | "zsh" | "console" | "terminal" => "sh",
        "yml" | "yaml" => "yaml",
        "md" | "markdown" => "md",
        "golang" | "go" => "go",
        "c++" | "cpp" => "cpp",
        "objc" | "objective-c" => "m",
        other => other,
    };
    ss.find_syntax_by_token(token).or_else(|| ss.find_syntax_by_extension(token))
}

struct Classes {
    comment: Scope,
    string: Scope,
    numeric: Scope,
    language: Scope,
    character: Scope,
    keyword: Scope,
    storage: Scope,
    tag: Scope,
    json_key: Scope,
    support_type: Scope,
    punct: Scope,
}

impl Classes {
    fn new() -> Classes {
        let s = |x: &str| Scope::new(x).expect("scope");
        Classes {
            comment: s("comment"),
            string: s("string"),
            numeric: s("constant.numeric"),
            language: s("constant.language"),
            character: s("constant.character"),
            keyword: s("keyword"),
            storage: s("storage"),
            tag: s("entity.name.tag"),
            json_key: s("meta.mapping.key.json"),
            support_type: s("support.type"),
            punct: s("punctuation"),
        }
    }

    /// Innermost scope that maps to a class wins (a `punctuation` inside a string stays a string).
    /// Mapping keys are keys even where the grammar nests them in a plain scalar (YAML
    /// `string.unquoted.plain … entity.name.tag`, JSON `meta.mapping.key.json … string`):
    /// mockup `.k` blue, not string green.
    fn of(&self, stack: &ScopeStack) -> TokenClass {
        let mut found = TokenClass::Plain;
        for sc in stack.as_slice() {
            if self.json_key.is_prefix_of(*sc) && found != TokenClass::Comment {
                return TokenClass::Keyword;
            }
            let key = self.tag.is_prefix_of(*sc) || self.support_type.is_prefix_of(*sc);
            let c = if self.comment.is_prefix_of(*sc) {
                TokenClass::Comment
            } else if self.string.is_prefix_of(*sc) {
                TokenClass::String
            } else if self.numeric.is_prefix_of(*sc) || self.language.is_prefix_of(*sc) || self.character.is_prefix_of(*sc) {
                TokenClass::Number
            } else if key || self.keyword.is_prefix_of(*sc) || self.storage.is_prefix_of(*sc) {
                TokenClass::Keyword
            } else if self.punct.is_prefix_of(*sc) {
                TokenClass::Punct
            } else {
                continue;
            };
            // Comments and strings dominate anything nested inside them — except keys.
            if found == TokenClass::Comment || (found == TokenClass::String && !key) {
                continue;
            }
            found = c;
        }
        found
    }
}

/// Per-stream incremental state: everything up to `done` bytes (complete lines) is final.
struct StreamState {
    lang: String,
    done: usize,
    prefix_hash: u64,
    parse: ParseState,
    stack: ScopeStack,
    lines: Vec<LineTokens>,
}

fn hash_bytes(s: &str) -> u64 {
    let mut h = DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}

fn tokens_of(line: &str, ops: &[(usize, ScopeStackOp)], stack: &mut ScopeStack, cls: &Classes) -> LineTokens {
    let body_len = line.trim_end_matches('\n').len();
    let mut out: LineTokens = Vec::new();
    let mut last = 0usize;
    let push = |from: usize, to: usize, class: TokenClass, out: &mut LineTokens| {
        let (from, to) = (from.min(body_len), to.min(body_len));
        if to <= from {
            return;
        }
        match out.last_mut() {
            Some((len, c)) if *c == class => *len += (to - from) as u32,
            _ => out.push(((to - from) as u32, class)),
        }
    };
    for (pos, op) in ops {
        push(last, *pos, cls.of(stack), &mut out);
        last = last.max(*pos);
        let _ = stack.apply(op);
    }
    push(last, line.len(), cls.of(stack), &mut out);
    out
}

/// Highlights `code` (all of it), continuing `st` when it holds a prefix of `code`.
fn highlight(code: &str, lang: &str, st: &mut Option<StreamState>, cls: &Classes) -> Highlighted {
    let ss = syntaxes();
    let Some(syntax) = find_syntax(ss, lang) else {
        return Highlighted { lines: code.split('\n').map(|l| vec![(l.len() as u32, TokenClass::Plain)]).collect(), covered: code.len() };
    };
    let reuse = st.as_ref().is_some_and(|s| s.lang == lang && code.len() >= s.done && code.is_char_boundary(s.done) && hash_bytes(&code[..s.done]) == s.prefix_hash);
    if !reuse {
        *st = Some(StreamState { lang: lang.to_string(), done: 0, prefix_hash: hash_bytes(""), parse: ParseState::new(syntax), stack: ScopeStack::new(), lines: Vec::new() });
    }
    let s = st.as_mut().expect("state");
    // Complete lines become final.
    let mut pos = s.done;
    while let Some(nl) = code[pos..].find('\n') {
        let line = &code[pos..pos + nl + 1];
        let ops = s.parse.parse_line(line, ss).unwrap_or_default();
        let toks = tokens_of(line, &ops, &mut s.stack, cls);
        s.lines.push(toks);
        pos += nl + 1;
    }
    s.done = pos;
    s.prefix_hash = hash_bytes(&code[..pos]);
    let mut lines = s.lines.clone();
    // The trailing line (no '\n' yet, or the last line of a finished block): from a copy of the state.
    let tail = &code[pos..];
    let mut parse = s.parse.clone();
    let mut stack = s.stack.clone();
    let owned = format!("{tail}\n");
    let ops = parse.parse_line(&owned, ss).unwrap_or_default();
    lines.push(tokens_of(&owned, &ops, &mut stack, cls));
    Highlighted { lines, covered: code.len() }
}

fn run_worker(rx: Receiver<Job>) {
    let cls = Classes::new();
    let mut streams: HashMap<u64, Option<StreamState>> = HashMap::new();
    while let Ok(first) = rx.recv() {
        // Coalesce: only the newest job per stream / key matters.
        let mut jobs = vec![first];
        while let Ok(j) = rx.recv_timeout(Duration::from_millis(0)) {
            jobs.push(j);
        }
        let mut latest: Vec<Job> = Vec::new();
        for j in jobs.into_iter().rev() {
            let dup = latest.iter().any(|l| (j.stream.is_some() && l.stream == j.stream) || l.key == j.key);
            if !dup {
                latest.push(j);
            }
        }
        for j in latest.into_iter().rev() {
            let res = match j.stream {
                Some(sk) => {
                    let st = streams.entry(sk).or_insert(None);
                    highlight(&j.code, &j.lang, st, &cls)
                }
                None => highlight(&j.code, &j.lang, &mut None, &cls),
            };
            if streams.len() > 64 {
                streams.clear();
            }
            deliver(j.key, j.stream, Arc::new(res));
        }
    }
}

// ------------------------------------------------------------------------------------- main cache

#[derive(Default)]
struct Cache {
    done: HashMap<u64, Arc<Highlighted>>,
    order: Vec<u64>,
    latest: HashMap<u64, Arc<Highlighted>>,
    pending: HashMap<u64, ()>,
}

impl Cache {
    const MAX: usize = 512;

    fn insert(&mut self, key: u64, stream: Option<u64>, res: Arc<Highlighted>) {
        self.pending.remove(&key);
        if let Some(s) = stream {
            self.latest.insert(s, res.clone());
        }
        if self.done.insert(key, res).is_none() {
            self.order.push(key);
            if self.order.len() > Self::MAX {
                let old = self.order.remove(0);
                self.done.remove(&old);
            }
        }
    }
}

thread_local! {
    static CACHE: RefCell<Cache> = RefCell::new(Cache::default());
}

/// Best available highlighting for a block (main thread): the exact result, else the stream's latest
/// prefix result; schedules the worker when the exact one is missing. `None` = render plain.
pub fn highlighted(lang: &str, code: &str, stream: Option<u64>) -> Option<Arc<Highlighted>> {
    let key = code_key(Some(lang), code);
    let (exact, fallback, pending) = CACHE.with(|c| {
        let c = c.borrow();
        (c.done.get(&key).cloned(), stream.and_then(|s| c.latest.get(&s).cloned()), c.pending.contains_key(&key))
    });
    if let Some(e) = exact {
        return Some(e);
    }
    if !pending {
        CACHE.with(|c| c.borrow_mut().pending.insert(key, ()));
        let job = Job { key, stream, lang: lang.to_string(), code: Arc::from(code) };
        let _ = WORKER.lock().expect("highlight tx").send(job);
    }
    fallback.filter(|f| f.covered <= code.len())
}

/// Number of results cached on main (tests / bench).
pub fn cache_len() -> usize {
    CACHE.with(|c| c.borrow().done.len())
}

/// Synchronous highlighting (tests, bench: the worker's exact computation, on the calling thread).
pub fn highlight_now(lang: &str, code: &str) -> Highlighted {
    highlight(code, lang, &mut None, &Classes::new())
}

// ------------------------------------------------------------------------------------------- view

/// Theme colours derived from the palette (mockup `--c-*`).
pub fn class_color(p: &ThemePalette, c: TokenClass) -> Color {
    match c {
        TokenClass::Plain => p.tx,
        TokenClass::Keyword => if p.is_dark { hex("#7FB7FF") } else { hex("#2563C7") },
        TokenClass::String => p.ac,
        TokenClass::Number => if p.is_dark { hex("#E6B673") } else { hex("#9C6B3C") },
        TokenClass::Comment => p.tx3,
        TokenClass::Punct => p.tx2,
    }
}

pub const CODE_FONT_SIZE: f64 = 12.0;

fn code_font() -> Font {
    Font::system_mono(CODE_FONT_SIZE, FontWeight::Regular)
}

/// Spans for `code`: highlighted lines where `hl` covers them, plain after.
pub fn code_spans(p: &ThemePalette, code: &str, hl: Option<&Highlighted>) -> Vec<TextSpan> {
    let mut spans: Vec<TextSpan> = Vec::new();
    let plain = |s: &str| TextSpan { text: s.to_string(), color: Some(p.tx), ..Default::default() };
    let Some(hl) = hl else {
        return vec![plain(code)];
    };
    let mut pos = 0usize;
    for (i, line) in code.split('\n').enumerate() {
        if i > 0 {
            spans.push(plain("\n"));
        }
        let toks = hl.lines.get(i).filter(|_| pos + line.len() <= hl.covered || i + 1 < hl.lines.len());
        match toks {
            Some(toks) if toks.iter().map(|t| t.0 as usize).sum::<usize>() == line.len() => {
                let mut o = 0usize;
                for (len, class) in toks {
                    let end = o + *len as usize;
                    if !line.is_char_boundary(o) || !line.is_char_boundary(end) {
                        spans.push(plain(&line[o..]));
                        break;
                    }
                    spans.push(TextSpan {
                        text: line[o..end].to_string(),
                        color: Some(class_color(p, *class)),
                        italic: *class == TokenClass::Comment,
                        ..Default::default()
                    });
                    o = end;
                }
            }
            _ => spans.push(plain(line)),
        }
        pos += line.len() + 1;
    }
    // Merge neighbours of the same colour (fewer Core Text runs).
    let mut merged: Vec<TextSpan> = Vec::with_capacity(spans.len());
    for s in spans {
        match merged.last_mut() {
            Some(m) if m.color == s.color && m.italic == s.italic => m.text.push_str(&s.text),
            _ => merged.push(s),
        }
    }
    merged
}

/// Copy button with a 1.5 s «Скопировано» confirmation.
pub fn copy_button(p: &ThemePalette, text: Rc<str>) -> View {
    let p = *p;
    stateful(move |scope| {
        let copied = scope.state(|| false);
        let timer = scope.retained(|| RefCell::new(None::<Timer>));
        let (c2, text) = (copied.clone(), text.clone());
        let t2 = timer.clone();
        let label = if copied.get() { t(Key::ChatAnswerCopied) } else { t(Key::ChatCopy) };
        Button::new(
            move || {
                super::transcript::copy_to_clipboard(&text);
                c2.set(true);
                let c3 = c2.clone();
                *t2.borrow_mut() = Some(Timer::once(1.5, move || c3.set(false)));
            },
            HStack::new(views![
                glyph(if copied.get() { Glyph::Check } else { Glyph::Copy }, 12.0, p.tx2),
                Text::verbatim(label).font(sage_font(11.0, FontWeight::Regular)).foreground(p.tx2),
            ])
            .spacing(4.0)
            .padding_edges(Edges::HORIZONTAL, 6.0)
            // `.cp`: padding 2, the 11 px label in the `.md` 1.58 line.
            .padding_edges(Edges::VERTICAL, 2.0 + css_leading(&sage_font(11.0, FontWeight::Regular), 11.0 * MD_LINE_HEIGHT).1)
            .hover_highlight(p.bgh, 5.0)
            .content_shape(Rectangle::new()),
        )
        .button_style(ButtonStyle::Plain)
    })
}

/// The code block (mockup `.code`): header (language, «Копировать») over the code, horizontally
/// scrollable, mono 12 / line height 1.6. The highlight lookup runs at layout (`stateful`), so a
/// cached block view picks the worker's result up on the render it arrives with.
pub fn code_block_view(p: &ThemePalette, lang: Option<&str>, code: &str, stream: Option<u64>) -> View {
    let header_bg = if p.is_dark { p.bg2 } else { p.bg1 };
    let body_bg = if p.is_dark { p.bg1 } else { hex("#FAFAF9") };
    let code: Rc<str> = Rc::from(code);
    // `.code-h`: padding 5, the copy button's 11 px label in a 1.58 line + 2 pt padding → 31.4 pt.
    let header = HStack::new(views![
        Text::verbatim(lang.unwrap_or("")).font(sage_font(10.5, FontWeight::Regular)).foreground(p.tx3),
        Spacer::new(),
        copy_button(p, code.clone()),
    ])
    .spacing(6.0)
    .padding_insets(EdgeInsets { top: 5.0, leading: 11.0, bottom: 5.0, trailing: 8.0 })
    .background(header_bg);
    // Light: `border-bottom: 1px` below the header (adds to its height).
    let header = if p.is_dark { header } else { VStack::new(views![header, Rectangle::new().fill(p.bd).height(1.0)]).spacing(0.0).into_view() };
    let (pc, lang) = (*p, lang.filter(|l| !l.is_empty()).map(str::to_string));
    // `pre`: 12 px mono, line-height 1.6, padding 10 11.
    let (spacing, half) = css_leading(&code_font(), CODE_FONT_SIZE * 1.6);
    let text = stateful(move |_| {
        let hl = lang.as_deref().and_then(|l| highlighted(l, &code, stream));
        Text::spans(code_spans(&pc, &code, hl.as_deref()))
            .font(code_font())
            .line_spacing(spacing)
            .fixed_size()
            .padding_insets(EdgeInsets { top: 10.0 + half, leading: 11.0, bottom: 10.0 + half, trailing: 11.0 })
    });
    VStack::new(views![
        header,
        ScrollView::horizontal(text)
            .shows_indicators(false)
            .frame(FrameSpec::new().max_width(f64::INFINITY).alignment(Alignment::LEADING))
            .background(body_bg),
    ])
    .alignment(HAlign::Leading)
    .spacing(0.0)
    // CSS `border: 1px` outside the header and the code: inset them so the stroke covers neither.
    .padding(1.0)
    .clip_shape(RoundedRectangle::new(Radius::MD))
    .overlay(RoundedRectangle::new(Radius::MD).stroke_border(p.bd, 1.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rust_tokens_classified() {
        let h = highlight_now("rust", "fn main() {\n    // hi\n    let s = \"x\"; 42\n}");
        assert_eq!(h.lines.len(), 4);
        assert_eq!(h.lines[0][0], (2, TokenClass::Keyword));
        assert!(h.lines[1].iter().any(|t| t.1 == TokenClass::Comment));
        assert!(h.lines[2].iter().any(|t| t.1 == TokenClass::String));
        assert!(h.lines[2].iter().any(|t| t.1 == TokenClass::Number));
        for (line, toks) in "fn main() {\n    // hi\n    let s = \"x\"; 42\n}".split('\n').zip(&h.lines) {
            assert_eq!(toks.iter().map(|t| t.0 as usize).sum::<usize>(), line.len());
        }
    }

    /// Mockup yaml: keys `.k` (blue), `:` `.p`, numbers `.n`, plain values `.s`, comments `.c`.
    #[test]
    fn yaml_classes_match_mockup() {
        let code = "budget:\n  total: 1240000\n  status: частично  # подрядчики ждут подписи";
        let h = highlight_now("yaml", code);
        let class_of = |line: usize, needle: &str| {
            let l = code.split('\n').nth(line).unwrap();
            let at = l.find(needle).unwrap();
            let mut o = 0usize;
            h.lines[line].iter().find(|(len, _)| {
                o += *len as usize;
                o > at
            }).unwrap().1
        };
        assert_eq!(class_of(0, "budget"), TokenClass::Keyword);
        assert_eq!(class_of(0, ":"), TokenClass::Punct);
        assert_eq!(class_of(1, "total"), TokenClass::Keyword);
        assert_eq!(class_of(1, "1240000"), TokenClass::Number);
        assert_eq!(class_of(2, "status"), TokenClass::Keyword);
        assert_eq!(class_of(2, "частично"), TokenClass::String);
        assert_eq!(class_of(2, "# подрядчики"), TokenClass::Comment);
        // JSON keys are keys too; their values stay strings.
        let j = highlight_now("json", "{\"a\": \"b\"}");
        assert_eq!(j.lines[0], [
            (1, TokenClass::Punct), (3, TokenClass::Keyword), (1, TokenClass::Punct),
            (1, TokenClass::Plain), (3, TokenClass::String), (1, TokenClass::Punct),
        ]);
    }

    #[test]
    fn bundled_languages_resolve() {
        let ss = syntaxes();
        for l in ["rust", "swift", "python", "js", "ts", "json", "yaml", "toml", "bash", "sql", "go", "markdown", "html", "css"] {
            assert!(find_syntax(ss, l).is_some(), "{l}");
        }
    }

    #[test]
    fn incremental_stream_equals_full() {
        let code = "budget:\n  total: 1240000\n  status: частично # ждут\nlist:\n  - a\n  - \"b\"\n";
        let full = highlight_now("yaml", code);
        let mut st = None;
        let cls = Classes::new();
        let mut last = None;
        for cut in (1..=code.len()).filter(|c| code.is_char_boundary(*c)) {
            last = Some(highlight(&code[..cut], "yaml", &mut st, &cls));
        }
        assert_eq!(last.unwrap(), full);
    }

    #[test]
    fn two_hundred_lines_under_budget() {
        let code: String = (0..200).map(|i| format!("    let v{i} = compute({i}, \"s{i}\"); // note {i}\n")).collect();
        let _ = highlight_now("rust", "fn x() {}"); // load the syntax set once
        let t0 = std::time::Instant::now();
        let h = highlight_now("rust", &code);
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(h.lines.len(), 201);
        eprintln!("highlight 200 lines: {ms:.1} ms");
        // The budget is for release builds (debug syntect is ~10× slower).
        if !cfg!(debug_assertions) {
            assert!(ms < 50.0, "{ms} ms");
        }
    }
}
