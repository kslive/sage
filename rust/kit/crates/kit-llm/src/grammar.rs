//! Grammar-constrained sampling for local tool calls (specs/02 R17).
//!
//! * Mode **decide** (before a call): any text token or the format's call opener (an added token);
//!   stray closers (`</tool_call>`, `<tool_response>`) are banned, the opener too under
//!   [`CallPolicy::None`]. The host samples this mode on the GPU, pipelined, with a static mask
//!   ([`GrammarMask::decide_bans`]).
//! * Mode **call** (after the opener): a byte-level matcher ([`CallMatcher`]) of the native syntax
//!   ([`ToolFormat`]) — tool name ∈ registered names, parameter names ∈ the tool's remaining schema
//!   keys, enum / integer / number / boolean values by their grammar, path parameters by a
//!   [`PathTrie`] of existing paths, required parameters before the call may close, free text
//!   (`content`-like strings) unconstrained until its closing quote / `</parameter>`. Allowed tokens
//!   are enumerated by walking the byte-sorted vocabulary with the matcher ([`GrammarMask::allowed`]);
//!   in free-text states the host samples from the top candidates and validates them with
//!   [`CallMatcher::accepts`] instead (nearly every token is valid there).
//!
//! JSON calls (Hermes / GigaChat) are matched in the canonical `json.dumps` layout the templates render
//! (`{"name": "x", "arguments": {"k": v}}`, ", " / ": " separators); Qwen3-Coder XML exactly as the
//! Qwen3.5 template renders it.
use crate::chat::{ToolDef, ToolFormat};
use serde_json::Value;
use std::sync::Arc;

// ------------------------------------------------------------------------------------------------
// Vocabulary
// ------------------------------------------------------------------------------------------------

/// Raw bytes of every token id + the byte-sorted order used for enumeration.
pub struct VocabIndex {
    bytes: Vec<Box<[u8]>>,
    added: Vec<bool>,
    /// Non-added, non-empty ids sorted by bytes.
    sorted: Vec<u32>,
    /// Added tokens (matched atomically: only where the grammar expects exactly their text).
    added_ids: Vec<u32>,
    /// `sorted` range of the tokens starting with each byte.
    first: Vec<(u32, u32)>,
}

impl VocabIndex {
    /// From a `tokenizers` tokenizer (byte-level BPE mapped back to raw bytes; `<0xHH>` pieces and
    /// `▁` handled for SentencePiece-style vocabularies).
    pub fn new(tok: &tokenizers::Tokenizer) -> Self {
        let byte_level =
            tok.get_decoder().and_then(|d| serde_json::to_string(d).ok()).is_some_and(|json| json.contains("\"ByteLevel\""));
        let alphabet = byte_level.then(crate::script_guard::byte_level_alphabet);
        let added: std::collections::HashMap<u32, String> =
            tok.get_added_tokens_decoder().into_iter().map(|(id, t)| (id, t.content)).collect();
        let mut tokens = Vec::new();
        for (token, id) in tok.get_vocab(true) {
            if let Some(content) = added.get(&id) {
                tokens.push((id, content.as_bytes().to_vec(), true));
                continue;
            }
            let bytes = if let Some(b) = crate::script_guard::byte_fallback(&token) {
                vec![b]
            } else if let Some(alphabet) = &alphabet
                && token.chars().all(|c| alphabet.contains_key(&c))
            {
                token.chars().map(|c| alphabet[&c]).collect()
            } else {
                token.replace('\u{2581}', " ").into_bytes()
            };
            tokens.push((id, bytes, false));
        }
        Self::from_tokens(tokens)
    }

    /// From `(id, bytes, is_added)` triples (tests, synthetic vocabularies).
    pub fn from_tokens(tokens: impl IntoIterator<Item = (u32, Vec<u8>, bool)>) -> Self {
        let tokens: Vec<(u32, Vec<u8>, bool)> = tokens.into_iter().collect();
        let n = tokens.iter().map(|t| t.0 as usize + 1).max().unwrap_or(0);
        let mut bytes: Vec<Box<[u8]>> = vec![Box::from([] as [u8; 0]); n];
        let mut added = vec![false; n];
        for (id, b, a) in tokens {
            bytes[id as usize] = b.into_boxed_slice();
            added[id as usize] = a;
        }
        let mut sorted: Vec<u32> = (0..n as u32).filter(|&i| !added[i as usize] && !bytes[i as usize].is_empty()).collect();
        sorted.sort_by(|a, b| bytes[*a as usize].cmp(&bytes[*b as usize]));
        let added_ids = (0..n as u32).filter(|&i| added[i as usize] && !bytes[i as usize].is_empty()).collect();
        let mut first = vec![(0u32, 0u32); 256];
        let mut i = 0;
        while i < sorted.len() {
            let b = bytes[sorted[i] as usize][0];
            let j = i + sorted[i..].partition_point(|&t| bytes[t as usize][0] <= b);
            first[b as usize] = (i as u32, j as u32);
            i = j;
        }
        VocabIndex { bytes, added, sorted, added_ids, first }
    }

    /// Number of ids (max id + 1).
    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    pub fn bytes(&self, id: u32) -> &[u8] {
        self.bytes.get(id as usize).map(|b| &b[..]).unwrap_or(&[])
    }

    pub fn is_added(&self, id: u32) -> bool {
        self.added.get(id as usize).copied().unwrap_or(false)
    }

    /// Id of the added token whose text is exactly `text`.
    pub fn added_id(&self, text: &str) -> Option<u32> {
        self.added_ids.iter().copied().find(|&i| self.bytes(i) == text.as_bytes())
    }
}

// ------------------------------------------------------------------------------------------------
// Path trie
// ------------------------------------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
struct TrieNode {
    children: Vec<(u8, u32)>,
    terminal: bool,
    folder: bool,
}

/// Existing vault-relative paths in scope (folders end with `/`; a folder is accepted with or
/// without its trailing slash; `""` = the vault root). Paths containing `"`, `\` or control
/// characters are skipped (not expressible in every call syntax). The tool-layer folder aliases
/// `"/"` (vault root) and `"."` (current folder) are always accepted, as existing paths and as
/// destinations (new-path parameters, e.g. "move to the vault root").
#[derive(Clone, Debug)]
pub struct PathTrie {
    nodes: Vec<TrieNode>,
    entries: usize,
    /// Nodes of the `"/"` and `"."` aliases.
    aliases: [u32; 2],
}

impl PathTrie {
    pub fn new<I, S>(paths: I) -> PathTrie
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut t = PathTrie { nodes: vec![TrieNode { folder: true, ..TrieNode::default() }], entries: 0, aliases: [0; 2] };
        for p in paths {
            let p = p.as_ref().trim_start_matches('/');
            if p.bytes().any(|b| b == b'"' || b == b'\\' || b < 0x20) {
                continue;
            }
            t.entries += 1;
            if p.is_empty() {
                t.nodes[0].terminal = true;
                continue;
            }
            let end = t.insert(p.as_bytes());
            t.nodes[end as usize].terminal = true;
            if let Some(stem) = p.strip_suffix('/') {
                t.nodes[end as usize].folder = true;
                if !stem.is_empty() {
                    let n = t.insert(stem.as_bytes());
                    t.nodes[n as usize].terminal = true;
                }
            }
        }
        for (k, alias) in [&b"/"[..], b"."].into_iter().enumerate() {
            let n = t.insert(alias);
            t.nodes[n as usize].terminal = true;
            t.aliases[k] = n;
        }
        t
    }

    fn insert(&mut self, s: &[u8]) -> u32 {
        let mut n = 0u32;
        for &b in s {
            n = match self.child(n, b) {
                Some(c) => c,
                None => {
                    let id = self.nodes.len() as u32;
                    self.nodes.push(TrieNode::default());
                    let ch = &mut self.nodes[n as usize].children;
                    let at = ch.partition_point(|(k, _)| *k < b);
                    ch.insert(at, (b, id));
                    id
                }
            };
        }
        n
    }

    fn child(&self, n: u32, b: u8) -> Option<u32> {
        let ch = &self.nodes[n as usize].children;
        ch.binary_search_by_key(&b, |(k, _)| *k).ok().map(|i| ch[i].1)
    }

    /// Number of accepted entries.
    pub fn len(&self) -> usize {
        self.entries
    }

    pub fn is_empty(&self) -> bool {
        self.entries == 0
    }

    /// `s` is an accepted existing path.
    pub fn contains(&self, s: &str) -> bool {
        let mut n = 0;
        for &b in s.as_bytes() {
            match self.child(n, b) {
                Some(c) => n = c,
                None => return false,
            }
        }
        self.nodes[n as usize].terminal
    }

    /// `s` is a valid NEW path: an existing folder prefix (or none) + a non-empty leaf without '/'.
    pub fn accepts_new(&self, s: &str) -> bool {
        let mut st = PathState::start(true);
        s.bytes().all(|b| st.feed(self, b)) && st.complete(self)
    }
}

/// NFA position in a path value: a trie node (existing prefix) and/or a new-leaf run.
#[derive(Clone, Debug)]
struct PathState {
    node: Option<u32>,
    leaf: bool,
    new: bool,
}

impl PathState {
    fn start(new: bool) -> Self {
        PathState { node: Some(0), leaf: false, new }
    }

    fn feed(&mut self, t: &PathTrie, b: u8) -> bool {
        let leaf_ok = b != b'/' && b != b'"' && b != b'\\' && b >= 0x20;
        // A new leaf never starts with a space or a dot (no hidden files, no "..").
        let starts = self.node.is_some_and(|n| t.nodes[n as usize].folder) && b != b' ' && b != b'.';
        let leaf = self.new && leaf_ok && (self.leaf || starts);
        self.node = self.node.and_then(|n| t.child(n, b));
        self.leaf = leaf;
        self.node.is_some() || self.leaf
    }

    fn complete(&self, t: &PathTrie) -> bool {
        if self.new {
            self.leaf || self.node.is_some_and(|n| t.aliases.contains(&n))
        } else {
            self.node.is_some_and(|n| t.nodes[n as usize].terminal)
        }
    }

    /// Nearly any next byte is valid (a new leaf can start or continue).
    fn free(&self, t: &PathTrie) -> bool {
        self.new && (self.leaf || self.node.is_some_and(|n| t.nodes[n as usize].folder))
    }
}

// ------------------------------------------------------------------------------------------------
// Compiled grammar
// ------------------------------------------------------------------------------------------------

/// What the model may do in decide mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum CallPolicy {
    /// Text or a call.
    #[default]
    Auto,
    /// The answer must start with a call.
    Required,
    /// Text only (the opener is banned).
    None,
}

#[derive(Clone, Debug)]
enum VTy {
    Str,
    Set(u32),
    Path { new: bool },
    Int,
    Num,
    Bool,
    Arr(Arc<VTy>),
    Any,
}

struct CParam {
    name: Vec<u8>,
    ty: Arc<VTy>,
    required: bool,
}

struct CTool {
    name: Vec<u8>,
    params: Vec<CParam>,
}

struct Compiled {
    fmt: ToolFormat,
    tools: Vec<CTool>,
    sets: Vec<Vec<Vec<u8>>>,
    trie: Option<Arc<PathTrie>>,
    vocab: Arc<VocabIndex>,
}

/// The compiled call grammar for one (vocabulary, tool subset, path trie); cheap to clone.
#[derive(Clone)]
pub struct GrammarMask {
    inner: Arc<Compiled>,
    policy: CallPolicy,
}

const MAX_CALLS: u32 = 8;
const MAX_STACK: usize = 48;

impl GrammarMask {
    /// Contract constructor: the tokenizer's cached [`VocabIndex`].
    pub fn new(tok: &crate::tokenizer::ChatTokenizer, fmt: ToolFormat, tools: &[ToolDef], paths: Option<&PathTrie>) -> Self {
        Self::from_vocab(tok.vocab_index(), fmt, tools, paths.cloned().map(Arc::new))
    }

    pub fn from_vocab(vocab: Arc<VocabIndex>, fmt: ToolFormat, tools: &[ToolDef], trie: Option<Arc<PathTrie>>) -> Self {
        let mut sets: Vec<Vec<Vec<u8>>> = Vec::new();
        let ctools = tools
            .iter()
            .map(|t| {
                let required: Vec<&str> = t
                    .parameters
                    .get("required")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Value::as_str).collect())
                    .unwrap_or_default();
                let params = t
                    .parameters
                    .get("properties")
                    .and_then(Value::as_object)
                    .map(|props| {
                        props
                            .iter()
                            .map(|(k, s)| {
                                let path = if t.new_path_params.iter().any(|p| p == k) {
                                    Some(true)
                                } else if t.path_params.iter().any(|p| p == k) {
                                    Some(false)
                                } else {
                                    None
                                };
                                CParam {
                                    name: k.as_bytes().to_vec(),
                                    ty: Arc::new(compile_type(s, path.filter(|_| trie.is_some()), &mut sets)),
                                    required: required.contains(&k.as_str()),
                                }
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                CTool { name: t.name.as_bytes().to_vec(), params }
            })
            .collect();
        GrammarMask { inner: Arc::new(Compiled { fmt, tools: ctools, sets, trie, vocab }), policy: CallPolicy::Auto }
    }

    pub fn with_policy(mut self, policy: CallPolicy) -> Self {
        self.policy = policy;
        self
    }

    pub fn policy(&self) -> CallPolicy {
        self.policy
    }

    pub fn format(&self) -> ToolFormat {
        self.inner.fmt
    }

    pub fn vocab(&self) -> &Arc<VocabIndex> {
        &self.inner.vocab
    }

    /// The opener's added-token id (`<tool_call>` / `<|function_call|>`).
    pub fn opener_id(&self) -> Option<u32> {
        self.inner.vocab.added_id(self.inner.fmt.opener())
    }

    /// Ids banned in decide mode: stray closers / tool-response tags, plus the opener under
    /// [`CallPolicy::None`] or when no tool is exposed.
    pub fn decide_bans(&self) -> Vec<u32> {
        let v = &self.inner.vocab;
        let mut bans: Vec<u32> =
            ["</tool_call>", "<tool_response>", "</tool_response>"].iter().filter_map(|t| v.added_id(t)).collect();
        if (self.policy == CallPolicy::None || self.inner.tools.is_empty())
            && let Some(o) = self.opener_id()
        {
            bans.push(o);
        }
        bans
    }

    /// Matcher state right after the opener token.
    pub fn start(&self) -> CallMatcher {
        let mut m = CallMatcher { g: self.inner.clone(), stack: Vec::with_capacity(16), tool: None, used: 0, calls: 0 };
        m.stack.push(Frame::AfterCall);
        m.push_call_start();
        m
    }

    /// Every token id the matcher accepts next (constrained states; see [`CallMatcher::is_free`]).
    pub fn allowed(&self, m: &CallMatcher) -> Vec<u32> {
        let v = &self.inner.vocab;
        let mut out = Vec::new();
        for &id in &v.added_ids {
            if m.may_accept(v.bytes(id)[0]) && m.accepts(id) {
                out.push(id);
            }
        }
        for b in 0..=255u8 {
            let (lo, hi) = v.first[b as usize];
            if lo == hi || !m.may_accept(b) {
                continue;
            }
            let mut m2 = m.clone();
            if m2.feed_byte(b) {
                walk(v, &v.sorted[lo as usize..hi as usize], 1, &m2, &mut out);
            }
        }
        out
    }
}

/// Depth-first walk over the byte-sorted vocabulary range `toks` sharing a `depth`-byte prefix that
/// `m` has already consumed.
fn walk(v: &VocabIndex, toks: &[u32], depth: usize, m: &CallMatcher, out: &mut Vec<u32>) {
    let mut i = 0;
    while i < toks.len() {
        let tb = v.bytes(toks[i]);
        if tb.len() == depth {
            out.push(toks[i]);
            i += 1;
            continue;
        }
        let b = tb[depth];
        let j = i + toks[i..].partition_point(|&t| v.bytes(t)[depth] <= b);
        if m.may_accept(b) {
            let mut m2 = m.clone();
            if m2.feed_byte(b) {
                walk(v, &toks[i..j], depth + 1, &m2, out);
            }
        }
        i = j;
    }
}

fn compile_type(s: &Value, path: Option<bool>, sets: &mut Vec<Vec<Vec<u8>>>) -> VTy {
    if let Some(e) = s.get("enum").and_then(Value::as_array) {
        let opts: Vec<Vec<u8>> = e.iter().filter_map(Value::as_str).map(|x| x.as_bytes().to_vec()).collect();
        if !opts.is_empty() && opts.len() == e.len() && opts.iter().all(|o| !o.iter().any(|&b| b == b'"' || b == b'\\' || b < 0x20)) {
            sets.push(opts);
            return VTy::Set(sets.len() as u32 - 1);
        }
    }
    let ty = match s.get("type") {
        Some(Value::String(t)) => t.as_str(),
        Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).find(|t| *t != "null").unwrap_or("any"),
        _ => "any",
    };
    match ty {
        "string" => match path {
            Some(new) => VTy::Path { new },
            None => VTy::Str,
        },
        "integer" => VTy::Int,
        "number" => VTy::Num,
        "boolean" => VTy::Bool,
        "array" => VTy::Arr(Arc::new(s.get("items").map(|i| compile_type(i, None, sets)).unwrap_or(VTy::Any))),
        _ => VTy::Any,
    }
}

// ------------------------------------------------------------------------------------------------
// Matcher
// ------------------------------------------------------------------------------------------------

#[derive(Clone, Debug)]
enum Atom {
    Set { set: u32, prefix: Vec<u8> },
    Path(PathState),
    Num { int_only: bool, neg: bool, digits: u8, zero: bool, dot: bool, frac: u8 },
    Bool { prefix: Vec<u8>, py: bool },
}

const BOOLS: [&[u8]; 2] = [b"true", b"false"];
const PY_BOOLS: [&[u8]; 4] = [b"true", b"false", b"True", b"False"];

impl Atom {
    fn num(int_only: bool) -> Atom {
        Atom::Num { int_only, neg: false, digits: 0, zero: false, dot: false, frac: 0 }
    }

    fn feed(&mut self, g: &Compiled, b: u8) -> bool {
        match self {
            Atom::Set { set, prefix } => {
                prefix.push(b);
                let ok = g.sets[*set as usize].iter().any(|o| o.starts_with(prefix));
                if !ok {
                    prefix.pop();
                }
                ok
            }
            Atom::Path(p) => match &g.trie {
                Some(t) => {
                    let saved = p.clone();
                    let ok = p.feed(t, b);
                    if !ok {
                        *p = saved;
                    }
                    ok
                }
                None => false,
            },
            Atom::Num { int_only, neg, digits, zero, dot, frac } => match b {
                b'-' if !*neg && *digits == 0 => {
                    *neg = true;
                    true
                }
                b'0'..=b'9' if !*dot => {
                    if *zero || *digits >= 15 || (*int_only && *neg && *digits == 0 && b == b'0') {
                        return false;
                    }
                    if *digits == 0 && b == b'0' {
                        *zero = true;
                    }
                    *digits += 1;
                    true
                }
                b'0'..=b'9' if *frac < 10 => {
                    *frac += 1;
                    true
                }
                b'.' if !*int_only && !*dot && *digits > 0 => {
                    *dot = true;
                    true
                }
                _ => false,
            },
            Atom::Bool { prefix, py } => {
                prefix.push(b);
                let opts: &[&[u8]] = if *py { &PY_BOOLS } else { &BOOLS };
                let ok = opts.iter().any(|o| o.starts_with(prefix));
                if !ok {
                    prefix.pop();
                }
                ok
            }
        }
    }

    fn complete(&self, g: &Compiled) -> bool {
        match self {
            Atom::Set { set, prefix } => g.sets[*set as usize].iter().any(|o| o == prefix),
            Atom::Path(p) => g.trie.as_ref().is_some_and(|t| p.complete(t)),
            Atom::Num { digits, dot, frac, .. } => *digits > 0 && (!*dot || *frac > 0),
            Atom::Bool { prefix, py } => {
                let opts: &[&[u8]] = if *py { &PY_BOOLS } else { &BOOLS };
                opts.iter().any(|o| *o == &prefix[..])
            }
        }
    }

    fn free(&self, g: &Compiled) -> bool {
        matches!(self, Atom::Path(p) if g.trie.as_ref().is_some_and(|t| p.free(t)))
    }
}

#[derive(Clone, Debug)]
enum Frame {
    /// Exact bytes (`i` already matched).
    Lit { s: &'static [u8], i: u8 },
    /// Tool name, then `term`.
    Name { prefix: Vec<u8>, term: u8 },
    /// Parameter name (remaining keys of the chosen tool), then `term`.
    Key { prefix: Vec<u8>, term: u8 },
    /// XML: `<parameter=` or `</function>\n</tool_call>`.
    XmlParams { lt: bool },
    /// JSON arguments object after `{`.
    ObjStart,
    /// JSON arguments object after a member.
    ObjNext,
    /// `"atom"`.
    Quoted { atom: Atom, open: bool },
    /// Unquoted atom ending at the first byte it rejects.
    Bare(Atom),
    /// JSON string with escapes.
    StrFree { open: bool, esc: u8 },
    /// Qwen3-Coder free value through `</parameter>`.
    XmlFree { m: u8 },
    ArrStart(Arc<VTy>),
    ArrFirst(Arc<VTy>),
    ArrNext(Arc<VTy>),
    AnyVal,
    AnyObjStart,
    AnyObjNext,
    /// A call is complete: stop, or (Qwen) `\n<tool_call>` for another one.
    AfterCall,
    /// Opener of another call consumed: start its body.
    Reopen,
}

const XML_OPEN: &[u8] = b"\n<function=";
const NL: &[u8] = b"\n";
const HERMES_OPEN: &[u8] = b"\n{\"name\": \"";
const GIGA_OPEN: &[u8] = b"{\"name\": \"";
const ARGS: &[u8] = b", \"arguments\": {";
const HERMES_CLOSE: &[u8] = b"}\n</tool_call>";
const GIGA_CLOSE: &[u8] = b"}";
const COLON: &[u8] = b": ";
const COMMA_QUOTE: &[u8] = b" \"";
const SPACE: &[u8] = b" ";
const PARAM_OPEN: &[u8] = b"<parameter=";
const PARAM_CLOSE: &[u8] = b"</parameter>";
const PARAM_CLOSE_NL: &[u8] = b"\n</parameter>\n";
const XML_END: &[u8] = b"</function>\n</tool_call>";
const NULL: &[u8] = b"null";
const QWEN_OPENER: &[u8] = b"<tool_call>";

enum Step {
    Consumed,
    /// The frame ended without consuming the byte; retry on the next frame.
    Pass,
    Reject,
}

/// Byte-level matcher of the call syntax (see the module docs). Clone = snapshot.
#[derive(Clone)]
pub struct CallMatcher {
    g: Arc<Compiled>,
    stack: Vec<Frame>,
    tool: Option<usize>,
    used: u64,
    calls: u32,
}

impl CallMatcher {
    /// Feeds one token; returns false (state unchanged) when the grammar forbids it.
    pub fn feed_token(&mut self, id: u32) -> bool {
        let mut c = self.clone();
        if c.feed_token_in_place(id) {
            *self = c;
            true
        } else {
            false
        }
    }

    /// Whether `id` may come next.
    pub fn accepts(&self, id: u32) -> bool {
        self.clone().feed_token_in_place(id)
    }

    fn feed_token_in_place(&mut self, id: u32) -> bool {
        let g = self.g.clone();
        let bytes = g.vocab.bytes(id);
        if bytes.is_empty() {
            return false;
        }
        if g.vocab.is_added(id) {
            // Added tokens only where a literal expects exactly their text.
            return match self.stack.last() {
                Some(Frame::Lit { s, i }) if s[*i as usize..].starts_with(bytes) => bytes.iter().all(|&b| self.feed_byte(b)),
                _ => false,
            };
        }
        bytes.iter().all(|&b| self.feed_byte(b))
    }

    /// The generation may end here (no call open).
    pub fn can_stop(&self) -> bool {
        match self.stack.last() {
            Some(Frame::AfterCall) => true,
            Some(Frame::Lit { s, i: 0 }) => *s == QWEN_OPENER,
            _ => false,
        }
    }

    /// A free-text position (string content, a new path leaf): almost every token is valid, so
    /// sample-and-validate instead of enumerating.
    pub fn is_free(&self) -> bool {
        match self.stack.last() {
            Some(Frame::XmlFree { .. }) | Some(Frame::StrFree { open: true, .. }) => true,
            Some(Frame::Quoted { atom, open: true }) | Some(Frame::Bare(atom)) => atom.free(&self.g),
            _ => false,
        }
    }

    /// Calls completed so far.
    pub fn completed_calls(&self) -> u32 {
        self.calls
    }

    fn push_call_start(&mut self) {
        self.tool = None;
        self.used = 0;
        match self.g.fmt {
            ToolFormat::Qwen3CoderXml => self.push_seq(vec![Frame::Lit { s: XML_OPEN, i: 0 }, Frame::Name { prefix: Vec::new(), term: b'>' }]),
            ToolFormat::HermesJson => self.push_seq(vec![Frame::Lit { s: HERMES_OPEN, i: 0 }, Frame::Name { prefix: Vec::new(), term: b'"' }]),
            ToolFormat::GigaChatFunctionCall => {
                self.push_seq(vec![Frame::Lit { s: GIGA_OPEN, i: 0 }, Frame::Name { prefix: Vec::new(), term: b'"' }])
            }
        }
    }

    /// Pushes frames so that `seq[0]` is on top.
    fn push_seq(&mut self, seq: Vec<Frame>) {
        self.stack.extend(seq.into_iter().rev());
    }

    fn tool(&self) -> &CTool {
        &self.g.tools[self.tool.unwrap_or(0)]
    }

    fn keys_remain(&self) -> bool {
        self.tool.is_some() && (0..self.tool().params.len()).any(|i| self.used & (1 << i) == 0)
    }

    fn required_ok(&self) -> bool {
        self.tool.is_some() && self.tool().params.iter().enumerate().all(|(i, p)| !p.required || self.used & (1 << i) != 0)
    }

    fn json_value(&self, ty: &Arc<VTy>) -> Vec<Frame> {
        vec![match &**ty {
            VTy::Str => Frame::StrFree { open: false, esc: 0 },
            VTy::Set(s) => Frame::Quoted { atom: Atom::Set { set: *s, prefix: Vec::new() }, open: false },
            VTy::Path { new } => Frame::Quoted { atom: Atom::Path(PathState::start(*new)), open: false },
            VTy::Int => Frame::Bare(Atom::num(true)),
            VTy::Num => Frame::Bare(Atom::num(false)),
            VTy::Bool => Frame::Bare(Atom::Bool { prefix: Vec::new(), py: false }),
            VTy::Arr(item) => Frame::ArrStart(item.clone()),
            VTy::Any => Frame::AnyVal,
        }]
    }

    fn xml_value(&self, ty: &Arc<VTy>) -> Vec<Frame> {
        let close = Frame::Lit { s: PARAM_CLOSE_NL, i: 0 };
        match &**ty {
            VTy::Str => vec![Frame::XmlFree { m: 0 }, Frame::Lit { s: NL, i: 0 }],
            VTy::Set(s) => vec![Frame::Bare(Atom::Set { set: *s, prefix: Vec::new() }), close],
            VTy::Path { new } => vec![Frame::Bare(Atom::Path(PathState::start(*new))), close],
            VTy::Int => vec![Frame::Bare(Atom::num(true)), close],
            VTy::Num => vec![Frame::Bare(Atom::num(false)), close],
            VTy::Bool => vec![Frame::Bare(Atom::Bool { prefix: Vec::new(), py: true }), close],
            VTy::Arr(_) | VTy::Any => {
                let mut v = self.json_value(ty);
                v.push(close);
                v
            }
        }
    }

    /// Cheap conservative pre-check of the next byte (false = certainly rejected), so the
    /// vocabulary walk clones the matcher only for viable bytes.
    fn may_accept(&self, b: u8) -> bool {
        let g = &self.g;
        match self.stack.last() {
            Some(Frame::Lit { s, i }) => s[*i as usize] == b,
            Some(Frame::Name { prefix, term }) => {
                let n = prefix.len();
                g.tools.iter().any(|t| t.name.starts_with(prefix) && (t.name.get(n) == Some(&b) || (b == *term && t.name.len() == n)))
            }
            Some(Frame::Key { prefix, term }) => {
                let n = prefix.len();
                self.tool.is_some_and(|ti| {
                    g.tools[ti].params.iter().enumerate().any(|(i, p)| {
                        self.used & (1 << i) == 0
                            && p.name.starts_with(prefix)
                            && (p.name.get(n) == Some(&b) || (b == *term && p.name.len() == n))
                    })
                })
            }
            Some(Frame::XmlParams { lt: false }) => b == b'<',
            Some(Frame::XmlParams { lt: true }) => b == b'p' || b == b'/',
            Some(Frame::ObjStart) => b == b'}' || b == b'"',
            Some(Frame::ObjNext) => b == b'}' || b == b',',
            Some(Frame::Quoted { open: false, .. }) | Some(Frame::StrFree { open: false, .. }) => b == b'"',
            Some(Frame::AfterCall) => b == b'\n',
            _ => true,
        }
    }

    fn feed_byte(&mut self, b: u8) -> bool {
        loop {
            let Some(top) = self.stack.pop() else { return false };
            match self.step(top, b) {
                Step::Consumed => return true,
                Step::Pass => continue,
                Step::Reject => return false,
            }
        }
    }

    fn step(&mut self, f: Frame, b: u8) -> Step {
        let g = self.g.clone();
        match f {
            Frame::Lit { s, i } => {
                if s[i as usize] != b {
                    return Step::Reject;
                }
                if (i as usize) + 1 < s.len() {
                    self.stack.push(Frame::Lit { s, i: i + 1 });
                }
                Step::Consumed
            }
            Frame::Name { mut prefix, term } => {
                if b == term {
                    let Some(t) = g.tools.iter().position(|t| t.name == prefix) else { return Step::Reject };
                    self.tool = Some(t);
                    self.used = 0;
                    match g.fmt {
                        ToolFormat::Qwen3CoderXml => self.push_seq(vec![Frame::Lit { s: NL, i: 0 }, Frame::XmlParams { lt: false }]),
                        ToolFormat::HermesJson => self.push_seq(vec![
                            Frame::Lit { s: ARGS, i: 0 },
                            Frame::ObjStart,
                            Frame::Lit { s: HERMES_CLOSE, i: 0 },
                        ]),
                        ToolFormat::GigaChatFunctionCall => {
                            self.push_seq(vec![Frame::Lit { s: ARGS, i: 0 }, Frame::ObjStart, Frame::Lit { s: GIGA_CLOSE, i: 0 }])
                        }
                    }
                    return Step::Consumed;
                }
                prefix.push(b);
                if g.tools.iter().any(|t| t.name.starts_with(&prefix)) {
                    self.stack.push(Frame::Name { prefix, term });
                    Step::Consumed
                } else {
                    Step::Reject
                }
            }
            Frame::Key { mut prefix, term } => {
                let tool = self.tool();
                let free = |i: usize| self.used & (1 << i) == 0;
                if b == term {
                    let Some(i) = tool.params.iter().enumerate().position(|(i, p)| free(i) && p.name == prefix) else {
                        return Step::Reject;
                    };
                    let ty = tool.params[i].ty.clone();
                    self.used |= 1 << i;
                    match g.fmt {
                        ToolFormat::Qwen3CoderXml => {
                            let mut seq = vec![Frame::Lit { s: NL, i: 0 }];
                            seq.extend(self.xml_value(&ty));
                            seq.push(Frame::XmlParams { lt: false });
                            self.push_seq(seq);
                        }
                        _ => {
                            let mut seq = vec![Frame::Lit { s: COLON, i: 0 }];
                            seq.extend(self.json_value(&ty));
                            seq.push(Frame::ObjNext);
                            self.push_seq(seq);
                        }
                    }
                    return Step::Consumed;
                }
                prefix.push(b);
                if tool.params.iter().enumerate().any(|(i, p)| free(i) && p.name.starts_with(&prefix)) {
                    self.stack.push(Frame::Key { prefix, term });
                    Step::Consumed
                } else {
                    Step::Reject
                }
            }
            Frame::XmlParams { lt } => {
                if !lt {
                    if b == b'<' && (self.keys_remain() || self.required_ok()) {
                        self.stack.push(Frame::XmlParams { lt: true });
                        return Step::Consumed;
                    }
                    return Step::Reject;
                }
                if b == b'p' && self.keys_remain() {
                    self.push_seq(vec![Frame::Lit { s: PARAM_OPEN, i: 2 }, Frame::Key { prefix: Vec::new(), term: b'>' }]);
                    Step::Consumed
                } else if b == b'/' && self.required_ok() {
                    self.stack.push(Frame::Lit { s: XML_END, i: 2 });
                    Step::Consumed
                } else {
                    Step::Reject
                }
            }
            Frame::ObjStart | Frame::ObjNext => {
                let start = matches!(f, Frame::ObjStart);
                if b == b'}' && self.required_ok() {
                    return Step::Consumed;
                }
                if start && b == b'"' && self.keys_remain() {
                    self.stack.push(Frame::Key { prefix: Vec::new(), term: b'"' });
                    return Step::Consumed;
                }
                if !start && b == b',' && self.keys_remain() {
                    self.push_seq(vec![Frame::Lit { s: COMMA_QUOTE, i: 0 }, Frame::Key { prefix: Vec::new(), term: b'"' }]);
                    return Step::Consumed;
                }
                Step::Reject
            }
            Frame::Quoted { mut atom, open } => {
                if !open {
                    if b == b'"' {
                        self.stack.push(Frame::Quoted { atom, open: true });
                        return Step::Consumed;
                    }
                    return Step::Reject;
                }
                if b == b'"' {
                    return if atom.complete(&g) { Step::Consumed } else { Step::Reject };
                }
                if b == b'\\' || b < 0x20 {
                    return Step::Reject;
                }
                if atom.feed(&g, b) {
                    self.stack.push(Frame::Quoted { atom, open: true });
                    Step::Consumed
                } else {
                    Step::Reject
                }
            }
            Frame::Bare(mut atom) => {
                if b != b'\n' && atom.feed(&g, b) {
                    self.stack.push(Frame::Bare(atom));
                    Step::Consumed
                } else if atom.complete(&g) {
                    Step::Pass
                } else {
                    Step::Reject
                }
            }
            Frame::StrFree { open, esc } => {
                if !open {
                    if b == b'"' {
                        self.stack.push(Frame::StrFree { open: true, esc: 0 });
                        return Step::Consumed;
                    }
                    return Step::Reject;
                }
                let esc = match esc {
                    0 => match b {
                        b'"' => return Step::Consumed,
                        b'\\' => 1,
                        _ if b < 0x20 => return Step::Reject,
                        _ => 0,
                    },
                    1 => match b {
                        b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't' => 0,
                        b'u' => 2,
                        _ => return Step::Reject,
                    },
                    n => {
                        if !b.is_ascii_hexdigit() {
                            return Step::Reject;
                        }
                        if n == 5 { 0 } else { n + 1 }
                    }
                };
                self.stack.push(Frame::StrFree { open: true, esc });
                Step::Consumed
            }
            Frame::XmlFree { m } => {
                let m = if PARAM_CLOSE[m as usize] == b {
                    m + 1
                } else if b == b'<' {
                    1
                } else {
                    0
                };
                if m as usize == PARAM_CLOSE.len() {
                    return Step::Consumed;
                }
                self.stack.push(Frame::XmlFree { m });
                Step::Consumed
            }
            Frame::ArrStart(item) => {
                if b == b'[' && self.stack.len() < MAX_STACK {
                    self.stack.push(Frame::ArrFirst(item));
                    Step::Consumed
                } else {
                    Step::Reject
                }
            }
            Frame::ArrFirst(item) => {
                if b == b']' {
                    return Step::Consumed;
                }
                let mut seq = self.json_value(&item);
                seq.push(Frame::ArrNext(item));
                self.push_seq(seq);
                Step::Pass
            }
            Frame::ArrNext(item) => match b {
                b',' => {
                    let mut seq = vec![Frame::Lit { s: SPACE, i: 0 }];
                    seq.extend(self.json_value(&item));
                    seq.push(Frame::ArrNext(item));
                    self.push_seq(seq);
                    Step::Consumed
                }
                b']' => Step::Consumed,
                _ => Step::Reject,
            },
            Frame::AnyVal => match b {
                b'"' => {
                    self.stack.push(Frame::StrFree { open: false, esc: 0 });
                    Step::Pass
                }
                b'{' if self.stack.len() < MAX_STACK => {
                    self.stack.push(Frame::AnyObjStart);
                    Step::Consumed
                }
                b'[' if self.stack.len() < MAX_STACK => {
                    self.stack.push(Frame::ArrFirst(Arc::new(VTy::Any)));
                    Step::Consumed
                }
                b'-' | b'0'..=b'9' => {
                    self.stack.push(Frame::Bare(Atom::num(false)));
                    Step::Pass
                }
                b't' | b'f' => {
                    self.stack.push(Frame::Bare(Atom::Bool { prefix: Vec::new(), py: false }));
                    Step::Pass
                }
                b'n' => {
                    self.stack.push(Frame::Lit { s: NULL, i: 1 });
                    Step::Consumed
                }
                _ => Step::Reject,
            },
            Frame::AnyObjStart | Frame::AnyObjNext => {
                let start = matches!(f, Frame::AnyObjStart);
                match b {
                    b'}' => Step::Consumed,
                    b'"' if start => {
                        self.push_seq(vec![
                            Frame::StrFree { open: true, esc: 0 },
                            Frame::Lit { s: COLON, i: 0 },
                            Frame::AnyVal,
                            Frame::AnyObjNext,
                        ]);
                        Step::Consumed
                    }
                    b',' if !start => {
                        self.push_seq(vec![
                            Frame::Lit { s: SPACE, i: 0 },
                            Frame::StrFree { open: false, esc: 0 },
                            Frame::Lit { s: COLON, i: 0 },
                            Frame::AnyVal,
                            Frame::AnyObjNext,
                        ]);
                        Step::Consumed
                    }
                    _ => Step::Reject,
                }
            }
            Frame::AfterCall => {
                // Entered when the call body is complete; counted once.
                if b == b'\n' && g.fmt != ToolFormat::GigaChatFunctionCall && self.calls + 1 < MAX_CALLS {
                    self.calls += 1;
                    self.push_seq(vec![Frame::Lit { s: QWEN_OPENER, i: 0 }, Frame::Reopen]);
                    return Step::Consumed;
                }
                self.stack.push(Frame::AfterCall);
                Step::Reject
            }
            Frame::Reopen => {
                self.stack.push(Frame::AfterCall);
                self.push_call_start();
                Step::Pass
            }
        }
    }

    /// The tool name chosen for the current call, if already determined.
    pub fn current_tool(&self) -> Option<&str> {
        self.tool.and_then(|t| std::str::from_utf8(&self.g.tools[t].name).ok())
    }

    /// True once the current call body is complete (only stop / another call may follow).
    pub fn call_complete(&self) -> bool {
        self.can_stop()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool_parser::{ParseEvent, ToolCallParser};
    use serde_json::json;

    pub(crate) fn tools() -> Vec<ToolDef> {
        let mut list = ToolDef::new(
            "list",
            "List a folder",
            json!({"type": "object", "properties": {"path": {"type": "string"}, "limit": {"type": "integer"}}, "required": ["path"]}),
        );
        list.path_params = vec!["path".into()];
        let mut create = ToolDef::new(
            "create_note",
            "Create a note",
            json!({"type": "object", "properties": {"path": {"type": "string"}, "content": {"type": "string"}, "open": {"type": "boolean"}}, "required": ["path", "content"]}),
        );
        create.new_path_params = vec!["path".into()];
        let search = ToolDef::new(
            "search",
            "Search",
            json!({"type": "object", "properties": {"query": {"type": "string"}, "sort": {"enum": ["date", "relevance"]}, "tags": {"type": "array", "items": {"type": "string"}}, "min_score": {"type": "number"}}, "required": ["query"]}),
        );
        vec![list, create, search]
    }

    pub(crate) fn trie() -> PathTrie {
        PathTrie::new(["", "Work/", "Work/W/", "Work/W/Meetings/", "Work/U/Meetings/", "Work/W/Meetings/2026-12-11.md", "Inbox.md", "Личное/"])
    }

    /// Synthetic byte-level vocabulary: all bytes, Cyrillic letters, structural pieces, added tokens.
    pub(crate) fn vocab() -> Arc<VocabIndex> {
        let mut toks: Vec<(u32, Vec<u8>, bool)> = (0..=255u8).map(|b| (b as u32, vec![b], false)).collect();
        let mut id = 256u32;
        let mut add = |s: &str, added: bool, toks: &mut Vec<(u32, Vec<u8>, bool)>| {
            toks.push((id, s.as_bytes().to_vec(), added));
            id += 1;
        };
        for s in [
            "<tool_call>", "</tool_call>", "<|im_end|>", "<|function_call|>", "<|message_sep|>",
        ] {
            add(s, true, &mut toks);
        }
        for s in [
            "\n", "\n<", "<function=", "<parameter=", "</parameter>", "</function>", "\n</", ">\n", "list", "li", "create", "_note",
            "search", "path", "content", "query", "Work", "/W", "/U", "Meet", "ings", "Meetings/", "2026", "-12", ".md", "{\"",
            "\"name\"", "\": \"", "\", \"", "arguments", "\": {\"", "\"}}", "\"}", "}}", ", ", "\": ", " \"", "true", "false",
            "True", "12", "0", "date", "relevance", "[\"", "\"]", "\\n", "\\\"", "Привет", "Личное", " мир", "abc", "a<b", "\"\n",
            "{", "}", "[", "]", ":", "\"", "<", "</", "p", "op", "en", "limit",
        ] {
            add(s, false, &mut toks);
        }
        for c in "абвгдеёжзийклмнопрстуфхцчшщъыьэюя".chars() {
            add(&c.to_string(), false, &mut toks);
        }
        Arc::new(VocabIndex::from_tokens(toks))
    }

    fn validate(call: &crate::chat::ToolCall, tools: &[ToolDef], trie: &PathTrie) -> Result<(), String> {
        let t = tools.iter().find(|t| t.name == call.name).ok_or("unknown tool")?;
        let props = t.parameters["properties"].as_object().unwrap();
        for r in t.parameters["required"].as_array().unwrap() {
            if !call.arguments.contains_key(r.as_str().unwrap()) {
                return Err(format!("missing {r}"));
            }
        }
        for (k, v) in &call.arguments {
            let s = props.get(k).ok_or(format!("unknown key {k}"))?;
            let ok = if let Some(e) = s.get("enum") {
                e.as_array().unwrap().contains(v)
            } else {
                match s["type"].as_str().unwrap() {
                    "string" => v.is_string(),
                    "integer" => v.is_i64(),
                    "number" => v.is_number(),
                    "boolean" => v.is_boolean(),
                    "array" => v.as_array().is_some_and(|a| a.iter().all(Value::is_string)),
                    _ => true,
                }
            };
            if !ok {
                return Err(format!("bad value {k}={v}"));
            }
            if t.path_params.contains(k) && !trie.contains(v.as_str().unwrap()) {
                return Err(format!("path not in trie: {v}"));
            }
            if t.new_path_params.contains(k) && !trie.accepts_new(v.as_str().unwrap()) {
                return Err(format!("bad new path: {v}"));
            }
        }
        Ok(())
    }

    #[test]
    fn path_trie_semantics() {
        let t = trie();
        assert!(t.contains("Work/W/Meetings") && t.contains("Work/W/Meetings/") && t.contains("") && t.contains("Inbox.md"));
        assert!(!t.contains("Work/X") && !t.contains("Work/W/Meet"));
        assert!(t.accepts_new("Work/W/new.md") && t.accepts_new("new.md") && t.accepts_new("Личное/заметка.md"));
        assert!(!t.accepts_new("Work/X/new.md") && !t.accepts_new("Work/") && !t.accepts_new(""));
        // Tool aliases: "/" = vault root, "." = current folder — existing paths and destinations; never a hidden leaf.
        assert!(t.contains("/") && t.contains(".") && t.accepts_new("/") && t.accepts_new(".") && !t.accepts_new(".hidden"));
    }

    #[test]
    fn xml_matcher_accepts_canonical_and_rejects_hallucinated_paths() {
        let g = GrammarMask::from_vocab(vocab(), ToolFormat::Qwen3CoderXml, &tools(), Some(Arc::new(trie())));
        let ok = "\n<function=list>\n<parameter=path>\nWork/W/Meetings\n</parameter>\n</function>\n</tool_call>";
        let mut m = g.start();
        assert!(ok.bytes().all(|b| m.feed_byte(b)), "canonical call rejected");
        assert!(m.can_stop());
        for bad in [
            "\n<function=list>\n<parameter=path>\nWork/X\n",
            "\n<function=lst>",
            "\n<function=list>\n</function>",
            "\n<function=list>\n<parameter=path>\nWork\n</parameter>\n<parameter=path>",
            "\n<function=list>\n<parameter=limit>\nten",
        ] {
            let mut m = g.start();
            assert!(!bad.bytes().all(|b| m.feed_byte(b)), "accepted {bad:?}");
        }
        let free = "\n<function=create_note>\n<parameter=content>\nif a < b </p> ok\n</parameter>\n<parameter=path>\nWork/W/x.md\n</parameter>\n<parameter=open>\nTrue\n</parameter>\n</function>\n</tool_call>\n<tool_call>";
        let mut m = g.start();
        assert!(free.bytes().all(|b| m.feed_byte(b)));
    }

    #[test]
    fn json_matcher_hermes_and_gigachat() {
        for (fmt, s) in [
            (ToolFormat::HermesJson, "\n{\"name\": \"search\", \"arguments\": {\"query\": \"a \\\"b\\\" \\u0041\", \"sort\": \"date\", \"tags\": [\"x\", \"y\"], \"min_score\": -0.5}}\n</tool_call>"),
            (ToolFormat::GigaChatFunctionCall, "{\"name\": \"list\", \"arguments\": {\"path\": \"Work/U/Meetings/\"}}"),
        ] {
            let g = GrammarMask::from_vocab(vocab(), fmt, &tools(), Some(Arc::new(trie())));
            let mut m = g.start();
            assert!(s.bytes().all(|b| m.feed_byte(b)), "{fmt:?}");
            assert!(m.can_stop(), "{fmt:?}");
        }
        let g = GrammarMask::from_vocab(vocab(), ToolFormat::HermesJson, &tools(), Some(Arc::new(trie())));
        let mut m = g.start();
        assert!(!"\n{\"name\": \"search\", \"arguments\": {}".bytes().all(|b| m.feed_byte(b)), "missing required accepted");
    }

    #[test]
    fn enumeration_matches_brute_force() {
        let v = vocab();
        for fmt in [ToolFormat::Qwen3CoderXml, ToolFormat::HermesJson, ToolFormat::GigaChatFunctionCall] {
            let g = GrammarMask::from_vocab(v.clone(), fmt, &tools(), Some(Arc::new(trie())));
            let mut m = g.start();
            for _ in 0..12 {
                let mut a = g.allowed(&m);
                a.sort();
                let b: Vec<u32> = (0..v.len() as u32).filter(|&i| m.accepts(i)).collect();
                assert_eq!(a, b, "{fmt:?}");
                let Some(&next) = a.iter().max_by_key(|&&i| v.bytes(i).len()) else { break };
                assert!(m.feed_token(next));
            }
        }
    }

    fn xorshift(seed: &mut u64) -> u64 {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 7;
        *seed ^= *seed << 17;
        *seed
    }

    /// R17 property: 10k random-logit samplings in call mode always yield a schema-valid call with
    /// existing paths (per format), parsed by [`ToolCallParser`].
    #[test]
    fn random_sampling_always_yields_valid_calls() {
        let v = vocab();
        let tools = tools();
        let trie = trie();
        let mut seed = 0x2545_F491_4F6C_DD1Du64;
        let mut done = 0;
        for fmt in [ToolFormat::Qwen3CoderXml, ToolFormat::HermesJson, ToolFormat::GigaChatFunctionCall] {
            let g = GrammarMask::from_vocab(v.clone(), fmt, &tools, Some(Arc::new(trie.clone())));
            let closers: Vec<u32> = (0..v.len() as u32).filter(|&i| v.bytes(i).iter().any(|b| matches!(b, b'"' | b'<' | b'\n'))).collect();
            let n = if fmt == ToolFormat::GigaChatFunctionCall { 3334 } else { 3333 };
            for _ in 0..n {
                let mut m = g.start();
                let mut text = String::from(fmt.opener());
                let mut bytes = Vec::new();
                let mut steps = 0;
                while !m.can_stop() {
                    steps += 1;
                    assert!(steps < 4000, "no termination");
                    let pick = if m.is_free() {
                        // Random logits: mostly any token (validated), sometimes a closing piece.
                        let pool: Vec<u32> = if xorshift(&mut seed).is_multiple_of(4) {
                            closers.iter().copied().filter(|&i| m.accepts(i)).collect()
                        } else {
                            (0..40).map(|_| (xorshift(&mut seed) % v.len() as u64) as u32).filter(|&i| m.accepts(i)).collect()
                        };
                        if pool.is_empty() {
                            let a = g.allowed(&m);
                            assert!(!a.is_empty(), "dead end in free state");
                            a[(xorshift(&mut seed) % a.len() as u64) as usize]
                        } else {
                            pool[(xorshift(&mut seed) % pool.len() as u64) as usize]
                        }
                    } else {
                        let a = g.allowed(&m);
                        assert!(!a.is_empty(), "dead end at {:?}", String::from_utf8_lossy(&bytes));
                        a[(xorshift(&mut seed) % a.len() as u64) as usize]
                    };
                    assert!(m.feed_token(pick));
                    bytes.extend_from_slice(v.bytes(pick));
                }
                text.push_str(&String::from_utf8_lossy(&bytes));
                let mut p = ToolCallParser::new(fmt).with_tools(&tools);
                let mut ev = p.push(&text);
                ev.extend(p.finish());
                let calls: Vec<_> = ev.iter().filter_map(|e| if let ParseEvent::Call(c) = e { Some(c) } else { None }).collect();
                assert_eq!(calls.len(), 1, "{fmt:?} {text:?} → {ev:?}");
                validate(calls[0], &tools, &trie).unwrap_or_else(|e| panic!("{fmt:?} {e}: {text:?}"));
                assert!(!ev.iter().any(|e| matches!(e, ParseEvent::Malformed(_))));
                done += 1;
            }
        }
        assert_eq!(done, 10_000);
    }
}
