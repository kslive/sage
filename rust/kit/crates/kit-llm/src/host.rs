//! `ModelHost` — one resident local model for the agent runtime (specs/02 R14, R17):
//! * stays loaded across agent steps and turns; unloads after an idle timeout or on a memory-pressure
//!   notification (`DISPATCH_SOURCE_TYPE_MEMORYPRESSURE`, warn + critical) — never after a message;
//! * keeps a KV **prefix cache** across steps: the next prompt's longest common token prefix with what
//!   the cache holds is reused, only the rest is prefilled. Attention caches (Qwen3, GigaChat MLA) rewind
//!   to any point; Qwen3.5's recurrent Gated-DeltaNet state cannot rewind, so it is snapshotted
//!   (immutable MLX arrays, a handle copy) at the end of every prompt and at the boundary before the
//!   generation prompt, and restored from the best snapshot;
//! * renders the model's own template with tools, samples with the CJK guard, constrains calls with a
//!   [`GrammarMask`] (decide mode pipelined on the GPU, call mode token by token), and streams
//!   [`ParseEvent`]s (text, reasoning, call start, call) as they are decoded.
use crate::chat::{ChatMessage, Role, TemplateOpts, ToolDef, ToolFormat};
use crate::container::{ModelContainer, ModelContext};
use crate::grammar::{CallMatcher, CallPolicy, GrammarMask, PathTrie};
use crate::kv_cache::{KVCache, PromptCache};
use crate::model::LanguageModel;
use crate::sample::Sampler;
use crate::text::NaiveStreamingDetokenizer;
use crate::tool_parser::{ParseEvent, ToolCallParser};
use crate::{GenerateParameters, LlmError, memory};
use kit_mlx::{Array, Dtype, ops, transforms};
use kit_platform::http::CancelToken;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// A local model to host: a stable id (catalog id) + its snapshot directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelSpec {
    pub id: String,
    pub dir: PathBuf,
}

/// Host policy.
#[derive(Clone, Debug)]
pub struct HostConfig {
    /// Unload after this long without a generation (`None` = never on idle).
    pub idle_unload: Option<Duration>,
    /// Unload on the system memory-pressure notification (warn or critical).
    pub watch_memory_pressure: bool,
    /// Reuse the KV prefix across requests (off = always a full prefill; for measurements).
    pub prefix_cache: bool,
    /// Prefill chunk (tokens).
    pub prefill_step: usize,
}

impl Default for HostConfig {
    fn default() -> Self {
        HostConfig {
            idle_unload: Some(Duration::from_secs(600)),
            watch_memory_pressure: true,
            prefix_cache: true,
            prefill_step: 512,
        }
    }
}

/// Grammar-constrained decoding options.
#[derive(Clone, Debug, Default)]
pub struct GrammarOpts {
    pub policy: CallPolicy,
    /// Existing paths in scope (path / new-path parameters are constrained to them).
    pub paths: Option<Arc<PathTrie>>,
}

/// One generation (one agent step).
#[derive(Clone, Debug)]
pub struct GenRequest {
    pub messages: Vec<ChatMessage>,
    pub tools: Vec<ToolDef>,
    /// `None` = unconstrained (calls are still parsed).
    pub grammar: Option<GrammarOpts>,
    /// ≥ 2048 when write tools are exposed (R14).
    pub max_tokens: u32,
    pub temperature: f32,
    pub top_p: f32,
    pub enable_thinking: bool,
    /// Ban CJK-emitting tokens in free text (always on in Sage).
    pub cjk_guard: bool,
    pub seed: Option<u64>,
}

impl Default for GenRequest {
    fn default() -> Self {
        GenRequest {
            messages: Vec::new(),
            tools: Vec::new(),
            grammar: Some(GrammarOpts::default()),
            max_tokens: 2048,
            temperature: 0.3,
            top_p: 0.9,
            enable_thinking: false,
            cjk_guard: true,
            seed: None,
        }
    }
}

/// Why a generation ended.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GenFinish {
    #[default]
    Stop,
    /// Stopped after one or more calls.
    ToolCalls,
    /// `max_tokens` reached.
    Length,
    Cancelled,
}

/// Per-generation numbers.
#[derive(Clone, Debug, Default)]
pub struct GenStats {
    pub prompt_tokens: usize,
    /// Prompt tokens served from the prefix cache.
    pub reused_tokens: usize,
    /// Prompt tokens actually prefilled.
    pub prefill_tokens: usize,
    pub generated_tokens: usize,
    /// Request start → first generated token (template + tokenize + prefill + first step).
    pub ttft: Duration,
    pub prefill_time: Duration,
    pub decode_time: Duration,
    pub total: Duration,
    /// Decode tokens per second (after the first token).
    pub tok_per_s: f64,
    pub finish: GenFinish,
    pub calls: u32,
    pub malformed: u32,
    /// CPU time spent in the grammar (enumeration / validation / matcher), and the tokens it decided.
    pub grammar_time: Duration,
    pub grammar_tokens: usize,
    /// MLX peak memory during this generation (bytes).
    pub peak_memory: usize,
}

// ------------------------------------------------------------------------------------------------

/// Recurrent-state snapshot (Qwen3.5): per layer `(conv, ssm)` of `Arrays` caches at `pos` tokens.
struct Snapshot {
    pos: usize,
    anchor: bool,
    layers: Vec<Option<(Option<Array>, Option<Array>)>>,
}

#[derive(Default)]
struct Session {
    cache: Option<PromptCache>,
    /// Tokens the cache has consumed (`cache.offset()`).
    tokens: Vec<u32>,
    snapshots: Vec<Snapshot>,
    /// Decide-mode mask cache: (bans, cjk) → additive [vocab] mask.
    decide_mask: Option<(Vec<u32>, bool, Array)>,
    /// Compiled grammar cache keyed by the tool set + trie identity.
    grammar: Option<(String, usize, GrammarMask)>,
}

impl Session {
    fn reset(&mut self) {
        self.cache = None;
        self.tokens.clear();
        self.snapshots.clear();
    }
}

struct Loaded {
    spec: ModelSpec,
    container: ModelContainer,
    format: Option<ToolFormat>,
    session: Session,
}

struct Inner {
    cfg: HostConfig,
    slot: Mutex<Option<Loaded>>,
    /// Mirror of the loaded spec readable without waiting for a running generation.
    loaded: Mutex<Option<ModelSpec>>,
    last_used: Mutex<Instant>,
    busy: AtomicBool,
    pressure: AtomicBool,
    watcher: Mutex<Option<JoinHandle<()>>>,
    source: Mutex<Option<pressure::Source>>,
}

impl Drop for Inner {
    fn drop(&mut self) {
        if let Some(s) = self.source.lock().unwrap_or_else(|p| p.into_inner()).take() {
            s.cancel();
        }
    }
}

/// The resident-model host (cheap clone; `Send + Sync`). Calls block; run them on a worker.
#[derive(Clone)]
pub struct ModelHost {
    inner: Arc<Inner>,
}

impl ModelHost {
    pub fn new(cfg: HostConfig) -> ModelHost {
        let inner = Arc::new(Inner {
            cfg,
            slot: Mutex::new(None),
            loaded: Mutex::new(None),
            last_used: Mutex::new(Instant::now()),
            busy: AtomicBool::new(false),
            pressure: AtomicBool::new(false),
            watcher: Mutex::new(None),
            source: Mutex::new(None),
        });
        if inner.cfg.watch_memory_pressure {
            *inner.source.lock().unwrap() = pressure::Source::install(Arc::downgrade(&inner));
        }
        if let Some(idle) = inner.cfg.idle_unload {
            let weak = Arc::downgrade(&inner);
            let tick = (idle / 4).clamp(Duration::from_millis(20), Duration::from_secs(5));
            let h = std::thread::Builder::new()
                .name("kit-llm-host-idle".into())
                .spawn(move || idle_loop(weak, idle, tick))
                .ok();
            *inner.watcher.lock().unwrap() = h;
        }
        ModelHost { inner }
    }

    /// Loads `spec` unless it is already resident (another model is unloaded first). Blocks while
    /// a generation runs.
    pub fn ensure_loaded(&self, spec: &ModelSpec) -> Result<(), LlmError> {
        let mut slot = self.inner.slot.lock().unwrap_or_else(|p| p.into_inner());
        if slot.as_ref().is_some_and(|l| l.spec == *spec) {
            self.touch();
            return Ok(());
        }
        if slot.take().is_some() {
            *self.inner.loaded.lock().unwrap() = None;
            memory::clear_cache();
        }
        memory::set_cache_limit(memory::DEFAULT_CACHE_LIMIT);
        let container = ModelContainer::load(&spec.dir)?;
        let format = container.perform(|ctx| -> Result<Option<ToolFormat>, LlmError> {
            ctx.tokenizer.ensure_tool_template();
            // Warm-up off the first answer's critical path: token tables for the CJK guard and the
            // grammar, and the Metal kernels of a prefill chunk + a decode step (JIT on first use).
            ctx.tokenizer.cjk_token_ids();
            ctx.tokenizer.vocab_index();
            let mut cache = ctx.model.new_cache();
            let ids = ctx.tokenizer.encode("Hello, world! Привет, мир! 1 2 3 4 5 6 7 8", false)?;
            if ids.len() > 1 {
                let l = last_logits(&ctx.model, &mut cache, &ids[..ids.len() - 1])?;
                let l2 = last_logits(&ctx.model, &mut cache, &ids[ids.len() - 1..])?;
                transforms::eval(&[&l, &l2])?;
            }
            Ok(ctx.tokenizer.tool_format())
        })?;
        *slot = Some(Loaded { spec: spec.clone(), container, format, session: Session::default() });
        *self.inner.loaded.lock().unwrap() = Some(spec.clone());
        self.inner.pressure.store(false, Ordering::SeqCst);
        self.touch();
        Ok(())
    }

    /// The resident model, if any (never blocks on a running generation).
    pub fn loaded(&self) -> Option<ModelSpec> {
        self.inner.loaded.lock().unwrap().clone()
    }

    /// The resident model's native tool format.
    pub fn tool_format(&self) -> Option<ToolFormat> {
        self.inner.slot.lock().unwrap_or_else(|p| p.into_inner()).as_ref().and_then(|l| l.format)
    }

    /// Drops the model and its caches (blocks while a generation runs).
    pub fn unload(&self) {
        let mut slot = self.inner.slot.lock().unwrap_or_else(|p| p.into_inner());
        *self.inner.loaded.lock().unwrap() = None;
        if slot.take().is_some() {
            memory::clear_cache();
        }
    }

    /// Test hook for app load/unload policies: reports `spec` as resident ([`ModelHost::loaded`])
    /// without loading weights; [`ModelHost::unload`] clears it. Generation still needs a real load.
    #[doc(hidden)]
    pub fn testing_mark_loaded(&self, spec: ModelSpec) {
        *self.inner.loaded.lock().unwrap() = Some(spec);
    }

    /// Forgets the prefix cache (the model stays loaded).
    pub fn reset_prefix_cache(&self) {
        if let Some(l) = self.inner.slot.lock().unwrap_or_else(|p| p.into_inner()).as_mut() {
            l.session.reset();
        }
    }

    /// What the memory-pressure source calls: unload now, or right after the running generation.
    pub fn handle_memory_pressure(&self) {
        on_pressure(&self.inner);
    }

    /// Prompt tokens of `messages` + `tools` with the resident model's template.
    pub fn count_tokens(&self, messages: &[ChatMessage], tools: &[ToolDef]) -> Result<usize, LlmError> {
        let slot = self.inner.slot.lock().unwrap_or_else(|p| p.into_inner());
        let l = slot.as_ref().ok_or(LlmError::NotLoaded)?;
        l.container.perform(|ctx| {
            let s = ctx.tokenizer.apply_chat_template_with_tools(messages, tools, &TemplateOpts::default())?;
            Ok(ctx.tokenizer.encode(&s, false)?.len())
        })
    }

    /// One agent step: streams [`ParseEvent`]s through `on_event`. Cancel → `Ok` with
    /// [`GenFinish::Cancelled`] (events already sent stay valid).
    pub fn generate(
        &self,
        req: GenRequest,
        cancel: &CancelToken,
        on_event: &mut dyn FnMut(ParseEvent),
    ) -> Result<GenStats, LlmError> {
        let mut slot = self.inner.slot.lock().unwrap_or_else(|p| p.into_inner());
        let l = slot.as_mut().ok_or(LlmError::NotLoaded)?;
        self.inner.busy.store(true, Ordering::SeqCst);
        let cfg = self.inner.cfg.clone();
        let container = l.container.clone();
        let format = l.format;
        let session = &mut l.session;
        let r = container.perform(|ctx| run(ctx, session, format, &cfg, &req, cancel, on_event));
        if r.is_err() {
            session.reset();
        }
        self.inner.busy.store(false, Ordering::SeqCst);
        self.touch();
        if self.inner.pressure.swap(false, Ordering::SeqCst) {
            slot.take();
            *self.inner.loaded.lock().unwrap() = None;
            memory::clear_cache();
        }
        r
    }

    fn touch(&self) {
        *self.inner.last_used.lock().unwrap() = Instant::now();
    }
}

fn on_pressure(inner: &Inner) {
    inner.pressure.store(true, Ordering::SeqCst);
    if let Ok(mut slot) = inner.slot.try_lock()
        && inner.pressure.swap(false, Ordering::SeqCst)
        && slot.take().is_some()
    {
        *inner.loaded.lock().unwrap() = None;
        memory::clear_cache();
    }
    // else: the running generation unloads when it returns.
}

fn idle_loop(weak: Weak<Inner>, idle: Duration, tick: Duration) {
    loop {
        std::thread::sleep(tick);
        let Some(inner) = weak.upgrade() else { return };
        if inner.busy.load(Ordering::SeqCst) {
            continue;
        }
        let since = inner.last_used.lock().unwrap().elapsed();
        if since >= idle
            && let Ok(mut slot) = inner.slot.try_lock()
            && slot.take().is_some()
        {
            *inner.loaded.lock().unwrap() = None;
            memory::clear_cache();
        }
    }
}

// ------------------------------------------------------------------------------------------------
// Generation

fn last_logits(model: &LanguageModel, cache: &mut PromptCache, toks: &[u32]) -> Result<Array, LlmError> {
    let ids: Vec<i32> = toks.iter().map(|&t| t as i32).collect();
    let x = Array::from_i32(&ids, &[1, ids.len() as i32]);
    let logits = model.forward(&x, cache)?;
    let s = logits.shape();
    let (l, v) = (s[1], s[2]);
    Ok(ops::reshape(&ops::slice(&logits, &[0, l - 1, 0], &[1, l, v])?, &[1, v])?)
}

fn take_snapshot(cache: &PromptCache, pos: usize, anchor: bool) -> Snapshot {
    Snapshot {
        pos,
        anchor,
        layers: cache
            .layers
            .iter()
            .map(|c| match c {
                KVCache::Arrays(a) => Some((a.conv_state.clone(), a.ssm_state.clone())),
                _ => None,
            })
            .collect(),
    }
}

/// Rewinds `cache` (offset = `from`) to `snap.pos`.
fn restore(cache: &mut PromptCache, from: usize, snap: &Snapshot) {
    let back = (from - snap.pos) as i32;
    for (c, s) in cache.layers.iter_mut().zip(&snap.layers) {
        match (c, s) {
            (KVCache::Arrays(a), Some((conv, ssm))) => {
                a.conv_state = conv.clone();
                a.ssm_state = ssm.clone();
                a.offset = snap.pos as i32;
            }
            (c, _) => {
                c.trim(back);
            }
        }
    }
}

fn keep_snapshots(s: &mut Vec<Snapshot>) {
    // Latest turn anchor + the two most recent others.
    let last_anchor = s.iter().rposition(|x| x.anchor);
    let mut keep_other = 2;
    let mut i = s.len();
    let mut keep = vec![false; s.len()];
    while i > 0 {
        i -= 1;
        if Some(i) == last_anchor {
            keep[i] = true;
        } else if keep_other > 0 {
            keep[i] = true;
            keep_other -= 1;
        }
    }
    let mut it = keep.into_iter();
    s.retain(|_| it.next().unwrap_or(false));
}

/// xorshift64* for CPU-side sampling.
struct Rng(u64);

impl Rng {
    fn new(seed: Option<u64>) -> Rng {
        let s = seed.unwrap_or_else(|| {
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(1)
        });
        Rng(s.max(1).wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }
    fn next_f32(&mut self) -> f32 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        ((self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 40) as f32) / (1u64 << 24) as f32
    }
}

/// Temperature + top-p sampling over `(id, logit)` candidates on the CPU.
fn cpu_sample(cands: &[(u32, f32)], temp: f32, top_p: f32, rng: &mut Rng) -> u32 {
    if temp <= 0.0 || cands.len() == 1 {
        return cands.iter().max_by(|a, b| a.1.total_cmp(&b.1)).map(|c| c.0).unwrap_or(0);
    }
    let max = cands.iter().map(|c| c.1).fold(f32::NEG_INFINITY, f32::max);
    let mut p: Vec<(u32, f32)> = cands.iter().map(|&(i, l)| (i, ((l - max) / temp).exp())).collect();
    p.sort_by(|a, b| b.1.total_cmp(&a.1));
    let total: f32 = p.iter().map(|x| x.1).sum();
    if top_p > 0.0 && top_p < 1.0 {
        let mut acc = 0.0;
        let mut cut = p.len();
        for (k, x) in p.iter().enumerate() {
            acc += x.1 / total;
            if acc >= top_p {
                cut = k + 1;
                break;
            }
        }
        p.truncate(cut);
    }
    let total: f32 = p.iter().map(|x| x.1).sum();
    let mut r = rng.next_f32() * total;
    for &(i, w) in &p {
        if r < w {
            return i;
        }
        r -= w;
    }
    p.last().map(|x| x.0).unwrap_or(0)
}

struct Emitter<'a> {
    parser: ToolCallParser,
    on_event: &'a mut dyn FnMut(ParseEvent),
    calls: u32,
    malformed: u32,
}

impl Emitter<'_> {
    fn send(&mut self, events: Vec<ParseEvent>) {
        for e in events {
            match &e {
                ParseEvent::Call(_) => self.calls += 1,
                ParseEvent::Malformed(_) => self.malformed += 1,
                _ => {}
            }
            (self.on_event)(e);
        }
    }
    fn push(&mut self, s: &str) {
        let ev = self.parser.push(s);
        self.send(ev);
    }
}

const TOPK: i32 = 64;

#[allow(clippy::too_many_arguments)]
fn run(
    ctx: &mut ModelContext,
    session: &mut Session,
    format: Option<ToolFormat>,
    cfg: &HostConfig,
    req: &GenRequest,
    cancel: &CancelToken,
    on_event: &mut dyn FnMut(ParseEvent),
) -> Result<GenStats, LlmError> {
    let t0 = Instant::now();
    memory::reset_peak_memory();
    let mut stats = GenStats::default();
    if !req.tools.is_empty() && format.is_none() {
        return Err(LlmError::Unsupported("this model's chat template has no tool calling".into()));
    }
    let tok = &ctx.tokenizer;
    let opts = TemplateOpts { enable_thinking: Some(req.enable_thinking), ..TemplateOpts::default() };
    let prompt = tok.apply_chat_template_with_tools(&req.messages, &req.tools, &opts)?;
    let ids = tok.encode(&prompt, false)?;
    if ids.is_empty() {
        return Err(LlmError::Template("empty prompt".into()));
    }
    let n = ids.len();
    stats.prompt_tokens = n;
    let in_think = prompt.ends_with("<think>\n");
    let fmt = format.unwrap_or(ToolFormat::HermesJson);
    let vocab_index = tok.vocab_index();
    let think_close = vocab_index.added_id("</think>");

    // Stop ids: EOS set + unknown + the format's end-of-message markers.
    let mut stops: HashSet<u32> = ctx.eos_token_ids().clone();
    if let Some(u) = tok.unknown_token_id() {
        stops.insert(u);
    }
    for m in fmt.end_of_message() {
        for id in 0..vocab_index.len() as u32 {
            if vocab_index.is_added(id) && vocab_index.bytes(id).starts_with(m.as_bytes()) {
                stops.insert(id);
            }
        }
    }

    // Grammar (compiled once per tool set + trie).
    let grammar: Option<GrammarMask> = match (&req.grammar, format) {
        (Some(g), Some(f)) => {
            let key = serde_json::to_string(
                &req.tools.iter().map(|t| (&t.name, &t.parameters, &t.path_params, &t.new_path_params)).collect::<Vec<_>>(),
            )
            .unwrap_or_default();
            let trie_id = g.paths.as_ref().map(|p| Arc::as_ptr(p) as usize).unwrap_or(0);
            let gm = match &session.grammar {
                Some((k, t, gm)) if *k == key && *t == trie_id => gm.clone(),
                _ => {
                    let gm = GrammarMask::from_vocab(vocab_index.clone(), f, &req.tools, g.paths.clone());
                    session.grammar = Some((key, trie_id, gm.clone()));
                    gm
                }
            };
            Some(gm.with_policy(g.policy))
        }
        _ => None,
    };

    // ---- prefix reuse ----
    let model = &ctx.model;
    let limit = n - 1;
    let mut start = 0usize;
    if cfg.prefix_cache
        && let Some(cache) = session.cache.as_mut()
    {
        let common = session.tokens.iter().zip(&ids).take_while(|(a, b)| a == b).count().min(limit);
        let offset = session.tokens.len();
        if cache.is_trimmable() {
            if common > 0 {
                crate::kv_cache::trim_prompt_cache(cache, offset - common);
                start = common;
            }
        } else if offset <= common {
            start = offset;
        } else if let Some(s) = session.snapshots.iter().filter(|s| s.pos <= common && s.pos > 0).max_by_key(|s| s.pos) {
            restore(cache, offset, s);
            start = s.pos;
        }
        if start > 0 {
            session.tokens.truncate(start);
            session.snapshots.retain(|s| s.pos <= start);
        }
    }
    if start == 0 {
        session.reset();
        session.cache = Some(model.new_cache());
    }
    stats.reused_tokens = start;
    stats.prefill_tokens = n - start;
    let recurrent = !session.cache.as_ref().expect("set").is_trimmable();

    // Recurrent models: snapshot at the boundary before the generation prompt too.
    let boundary = if recurrent && cfg.prefix_cache {
        let no_gen = TemplateOpts { add_generation_prompt: false, ..opts.clone() };
        tok.apply_chat_template_with_tools(&req.messages, &req.tools, &no_gen)
            .ok()
            .and_then(|s| tok.encode(&s, false).ok())
            .map(|b| b.len())
            .filter(|&b| b > start && b < n && b > 0)
    } else {
        None
    };
    let anchor = req.messages.last().is_some_and(|m| m.role == Role::User);

    // ---- prefill ----
    let tp = Instant::now();
    {
        let cache = session.cache.as_mut().expect("set");
        let step = cfg.prefill_step.max(1);
        let mut pos = start;
        while pos < limit {
            if cancel.is_cancelled() {
                session.reset();
                stats.finish = GenFinish::Cancelled;
                stats.total = t0.elapsed();
                return Ok(stats);
            }
            let mut end = (pos + step).min(limit);
            if let Some(b) = boundary
                && pos < b
                && end > b
            {
                end = b;
            }
            let chunk: Vec<i32> = ids[pos..end].iter().map(|&t| t as i32).collect();
            let _ = model.forward(&Array::from_i32(&chunk, &[1, chunk.len() as i32]), cache)?;
            transforms::async_eval(&cache.inner_state())?;
            pos = end;
            if Some(pos) == boundary {
                session.snapshots.push(take_snapshot(cache, pos, anchor));
            }
        }
    }
    let cache = session.cache.as_mut().expect("set");
    let mut logits = last_logits(model, cache, &ids[limit..])?;
    session.tokens.extend_from_slice(&ids[start..]);
    if recurrent && cfg.prefix_cache {
        session.snapshots.push(take_snapshot(cache, n, false));
        keep_snapshots(&mut session.snapshots);
    }

    // ---- decode ----
    let vocab = model.vocab_size();
    let mut detok = NaiveStreamingDetokenizer::new(|t: &[u32]| tok.decode(t));
    let parser = ToolCallParser::new(fmt).with_tools(&req.tools).in_thinking(in_think);
    let mut em = Emitter { parser, on_event, calls: 0, malformed: 0 };
    let mut rng = Rng::new(req.seed);
    let max_tokens = req.max_tokens.max(1) as usize;
    let mut generated = 0usize;
    let mut first: Option<Instant> = None;
    let mut thinking = in_think;
    let finish: GenFinish;

    // Decide-mode mask (CJK + bans), cached per (bans, cjk).
    let bans = grammar.as_ref().map(|g| g.decide_bans()).unwrap_or_default();
    let decide_mask = if req.cjk_guard || !bans.is_empty() {
        match &session.decide_mask {
            Some((b, c, m)) if *b == bans && *c == req.cjk_guard => Some(m.clone()),
            _ => {
                let mut m = vec![0f32; vocab.max(0) as usize];
                if req.cjk_guard {
                    for &id in tok.cjk_token_ids() {
                        if let Some(x) = m.get_mut(id as usize) {
                            *x = f32::NEG_INFINITY;
                        }
                    }
                }
                for &id in &bans {
                    if let Some(x) = m.get_mut(id as usize) {
                        *x = f32::NEG_INFINITY;
                    }
                }
                let a = Array::from_f32(&m, &[vocab]);
                transforms::eval(&[&a])?;
                session.decide_mask = Some((bans.clone(), req.cjk_guard, a.clone()));
                Some(a)
            }
        }
    } else {
        None
    };
    let cjk_only: Option<Array> = if req.cjk_guard {
        let mut m = vec![0f32; vocab.max(0) as usize];
        for &id in tok.cjk_token_ids() {
            if let Some(x) = m.get_mut(id as usize) {
                *x = f32::NEG_INFINITY;
            }
        }
        Some(Array::from_f32(&m, &[vocab]))
    } else {
        None
    };
    let params = GenerateParameters { temperature: req.temperature, top_p: req.top_p, seed: req.seed, ..Default::default() };
    let mut sampler = Sampler::from_parameters(&params)?;
    let opener = grammar.as_ref().and_then(|g| g.opener_id());

    // Required: the answer starts with the opener.
    let mut matcher: Option<CallMatcher> = None;
    if let (Some(g), Some(o)) = (&grammar, opener)
        && g.policy() == CallPolicy::Required
        && !thinking
    {
        first = Some(Instant::now());
        generated += 1;
        detok.append(o);
        if let Some(c) = detok.next_chunk() {
            em.push(&c);
        }
        logits = last_logits(model, cache, &[o])?;
        session.tokens.push(o);
        matcher = Some(g.start());
    }

    let td = Instant::now();
    'outer: loop {
        if matcher.is_none() {
            // ---- decide mode: pipelined GPU sampling ----
            let masked = |l: &Array| -> Result<Array, LlmError> {
                Ok(match &decide_mask {
                    Some(m) => ops::add(l, m)?,
                    None => l.clone(),
                })
            };
            let mut y = sampler.sample(&masked(&logits)?)?;
            transforms::async_eval(&[&y])?;
            loop {
                let x = ops::reshape(&y, &[1, 1])?;
                let next_logits = {
                    let l = model.forward(&x, cache)?;
                    let s = l.shape();
                    ops::reshape(&l, &[1, s[2]])?
                };
                let y_next = sampler.sample(&masked(&next_logits)?)?;
                transforms::async_eval(&[&y_next])?;
                let t = match y.dtype() {
                    Dtype::Uint32 => y.item_u32()?,
                    _ => y.item_i32()? as u32,
                };
                session.tokens.push(t);
                if first.is_none() {
                    first = Some(Instant::now());
                }
                if stops.contains(&t) {
                    finish = GenFinish::Stop;
                    break 'outer;
                }
                generated += 1;
                if Some(t) == think_close {
                    thinking = false;
                }
                detok.append(t);
                if let Some(c) = detok.next_chunk() {
                    em.push(&c);
                }
                if cancel.is_cancelled() {
                    finish = GenFinish::Cancelled;
                    break 'outer;
                }
                if generated >= max_tokens {
                    finish = GenFinish::Length;
                    break 'outer;
                }
                if let (Some(g), Some(o)) = (&grammar, opener)
                    && t == o
                    && !thinking
                {
                    matcher = Some(g.start());
                    logits = next_logits;
                    continue 'outer;
                }
                y = y_next;
            }
        }
        // ---- call mode: token by token, grammar-constrained ----
        let g = grammar.as_ref().expect("call mode needs a grammar");
        let m = matcher.as_mut().expect("set");
        // Grammar CPU time only (the logits read waits for the GPU and is not counted).
        let mut gcpu = Duration::ZERO;
        let stop_ok = m.can_stop();
        let t: u32 = if m.is_free() {
            let l = ops::astype(&logits, Dtype::Float32)?;
            let l = match &cjk_only {
                Some(c) => ops::add(&l, c)?,
                None => l,
            };
            let idx = ops::slice(&ops::argpartition_axis(&ops::negative(&l)?, TOPK - 1, -1)?, &[0, 0], &[1, TOPK])?;
            let vals = ops::take_along_axis(&l, &idx, -1)?;
            let (ids_k, vals_k) = (idx.to_vec_i32()?, vals.to_vec_f32()?);
            let tg = Instant::now();
            let mut cands: Vec<(u32, f32)> = ids_k
                .iter()
                .zip(&vals_k)
                .map(|(&i, &v)| (i as u32, v))
                .filter(|&(i, v)| v.is_finite() && (m.accepts(i) || (stop_ok && stops.contains(&i))))
                .collect();
            gcpu += tg.elapsed();
            if cands.is_empty() {
                let tg = Instant::now();
                let allowed = g.allowed(m);
                gcpu += tg.elapsed();
                cands = gather(&l, &allowed, vocab)?;
            }
            if cands.is_empty() {
                return Err(LlmError::Grammar("no valid continuation in a free-text value".into()));
            }
            cpu_sample(&cands, req.temperature, req.top_p, &mut rng)
        } else {
            let tg = Instant::now();
            let mut allowed = g.allowed(m);
            if stop_ok {
                allowed.extend(stops.iter().copied());
            }
            allowed.retain(|&i| (i as i32) < vocab);
            gcpu += tg.elapsed();
            match allowed.len() {
                0 => return Err(LlmError::Grammar("no allowed token".into())),
                1 => allowed[0],
                _ => {
                    let l = ops::astype(&logits, Dtype::Float32)?;
                    let cands = gather(&l, &allowed, vocab)?;
                    cpu_sample(&cands, req.temperature, req.top_p, &mut rng)
                }
            }
        };
        stats.grammar_time += gcpu;
        stats.grammar_tokens += 1;
        if first.is_none() {
            first = Some(Instant::now());
        }
        if stops.contains(&t) {
            finish = GenFinish::Stop;
            break;
        }
        if !m.feed_token(t) {
            return Err(LlmError::Grammar(format!("sampled token {t} rejected")));
        }
        generated += 1;
        detok.append(t);
        if let Some(c) = detok.next_chunk() {
            em.push(&c);
        }
        // GigaChat: after the call only the end of the message may follow — stop without a step.
        if m.can_stop() && fmt == ToolFormat::GigaChatFunctionCall {
            finish = GenFinish::Stop;
            break;
        }
        if cancel.is_cancelled() {
            finish = GenFinish::Cancelled;
            break;
        }
        if generated >= max_tokens {
            finish = GenFinish::Length;
            break;
        }
        logits = last_logits(model, cache, &[t])?;
        // Start the step on the GPU while the CPU walks the grammar for the next token.
        transforms::async_eval(&[&logits])?;
        session.tokens.push(t);
    }
    if let Some(c) = detok.next_chunk() {
        em.push(&c);
    }
    let ev = em.parser.finish();
    em.send(ev);
    transforms::synchronize()?;

    let now = Instant::now();
    let first = first.unwrap_or(now);
    stats.ttft = first - t0;
    stats.prefill_time = td - tp;
    stats.decode_time = now - first;
    stats.total = now - t0;
    stats.generated_tokens = generated;
    stats.tok_per_s = if generated > 1 { (generated - 1) as f64 / stats.decode_time.as_secs_f64().max(1e-9) } else { 0.0 };
    stats.calls = em.calls;
    stats.malformed = em.malformed;
    stats.finish = match finish {
        GenFinish::Stop if em.calls > 0 => GenFinish::ToolCalls,
        f => f,
    };
    stats.peak_memory = memory::peak_memory();
    debug_assert_eq!(cache.offset(), session.tokens.len());
    Ok(stats)
}

/// `(id, logit)` for `ids` from `[1, vocab]` f32 logits.
fn gather(l: &Array, ids: &[u32], vocab: i32) -> Result<Vec<(u32, f32)>, LlmError> {
    let ids: Vec<u32> = ids.iter().copied().filter(|&i| (i as i32) < vocab).collect();
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let idx = Array::from_i32(&ids.iter().map(|&i| i as i32).collect::<Vec<_>>(), &[ids.len() as i32]);
    let row = ops::reshape(l, &[vocab])?;
    let v = ops::take_axis(&row, &idx, 0)?.to_vec_f32()?;
    Ok(ids.into_iter().zip(v).filter(|(_, x)| x.is_finite()).collect())
}

// ------------------------------------------------------------------------------------------------
// Memory pressure (libdispatch)

mod pressure {
    use super::Inner;
    use std::ffi::c_void;
    use std::sync::Weak;

    #[repr(C)]
    struct SourceType {
        _p: [u8; 0],
    }

    unsafe extern "C" {
        static _dispatch_source_type_memorypressure: SourceType;
        fn dispatch_source_create(t: *const SourceType, handle: usize, mask: usize, queue: *mut c_void) -> *mut c_void;
        fn dispatch_get_global_queue(identifier: isize, flags: usize) -> *mut c_void;
        fn dispatch_set_context(obj: *mut c_void, ctx: *mut c_void);
        fn dispatch_source_set_event_handler_f(src: *mut c_void, h: extern "C" fn(*mut c_void));
        fn dispatch_source_set_cancel_handler_f(src: *mut c_void, h: extern "C" fn(*mut c_void));
        fn dispatch_resume(obj: *mut c_void);
        fn dispatch_source_cancel(src: *mut c_void);
        fn dispatch_release(obj: *mut c_void);
    }

    const WARN: usize = 0x2;
    const CRITICAL: usize = 0x4;
    const QOS_CLASS_UTILITY: isize = 0x11;

    /// A `DISPATCH_SOURCE_TYPE_MEMORYPRESSURE` source calling the host's pressure handler.
    pub(super) struct Source(*mut c_void);

    // SAFETY: dispatch objects are thread-safe; the pointer is only used to cancel/release.
    unsafe impl Send for Source {}

    extern "C" fn fire(ctx: *mut c_void) {
        // SAFETY: ctx is the Box<Weak<Inner>> installed below, alive until the cancel handler.
        let weak = unsafe { &*(ctx as *const Weak<Inner>) };
        if let Some(inner) = weak.upgrade() {
            super::on_pressure(&inner);
        }
    }

    extern "C" fn free_ctx(ctx: *mut c_void) {
        // SAFETY: reclaims the Box leaked in `install` exactly once (cancel handler).
        drop(unsafe { Box::from_raw(ctx as *mut Weak<Inner>) });
    }

    impl Source {
        pub(super) fn install(weak: Weak<Inner>) -> Option<Source> {
            // SAFETY: plain libdispatch C API; the context box outlives the source (freed by the
            // cancel handler).
            unsafe {
                let q = dispatch_get_global_queue(QOS_CLASS_UTILITY, 0);
                let s = dispatch_source_create(&_dispatch_source_type_memorypressure, 0, WARN | CRITICAL, q);
                if s.is_null() {
                    return None;
                }
                let ctx = Box::into_raw(Box::new(weak)) as *mut c_void;
                dispatch_set_context(s, ctx);
                dispatch_source_set_event_handler_f(s, fire);
                dispatch_source_set_cancel_handler_f(s, free_ctx);
                dispatch_resume(s);
                Some(Source(s))
            }
        }

        pub(super) fn cancel(self) {
            // SAFETY: valid source created in `install`.
            unsafe {
                dispatch_source_cancel(self.0);
                dispatch_release(self.0);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_sampling_respects_greedy_and_top_p() {
        let mut rng = Rng::new(Some(7));
        let c = [(1u32, 0.0f32), (2, 5.0), (3, 1.0)];
        assert_eq!(cpu_sample(&c, 0.0, 1.0, &mut rng), 2);
        for _ in 0..200 {
            // top_p 0.5 keeps only the dominant candidate.
            assert_eq!(cpu_sample(&c, 1.0, 0.5, &mut rng), 2);
        }
        let mut seen = HashSet::new();
        for _ in 0..500 {
            seen.insert(cpu_sample(&[(1, 0.0), (2, 0.0)], 1.0, 1.0, &mut rng));
        }
        assert_eq!(seen.len(), 2);
    }

    #[test]
    fn snapshot_retention_keeps_anchor() {
        let mk = |pos, anchor| Snapshot { pos, anchor, layers: Vec::new() };
        let mut s = vec![mk(10, true), mk(20, false), mk(30, false), mk(40, false), mk(50, false)];
        keep_snapshots(&mut s);
        assert_eq!(s.iter().map(|x| x.pos).collect::<Vec<_>>(), vec![10, 40, 50]);
    }
}
