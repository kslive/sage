# kit-llm — API

Port of the mlx-swift-lm 3.31.4 subset Ember 1.7.1 uses (Qwen3, Qwen3.5, DeepSeek-V3/GigaChat, KV caches,
sampling, generation loop, streaming detokenizer) + `Services/Summary/ModelIO.swift` (HubFetch, the
tokenizer loader) on top of `kit-mlx` (static MLX 0.31.1 JIT + mlx-c); ported from ember-llm. Build
prerequisite: see kit-mlx `API.md` (shared MLX cache / `KIT_MLX_INSTALL`).

```rust
use kit_llm::*;

// ---- generation parameters (== MLXLMCommon.GenerateParameters, same defaults) ----
#[derive(Clone, Debug)]
pub struct GenerateParameters {
    pub max_tokens: Option<usize>,        // None = unlimited
    pub max_kv_size: Option<usize>,       // unsupported (rotating cache not ported) -> must be None
    pub kv_bits: Option<i32>,             // e.g. Some(8) for long one-shot passes
    pub kv_group_size: i32,               // 64
    pub quantized_kv_start: usize,        // 0
    pub temperature: f32,                 // 0.6
    pub top_p: f32,                       // 1.0
    pub top_k: i32,                       // 0
    pub min_p: f32,                       // 0.0
    pub repetition_penalty: Option<f32>,  // None
    pub repetition_context_size: usize,   // 20
    pub prefill_step_size: usize,         // 512
    pub seed: Option<u64>,                // None = unseeded (MLX global RNG)
    pub suppress_cjk: bool,               // false; Rust-port: -inf logit mask on CJK-emitting ids (script_guard)
}
impl Default for GenerateParameters { /* the mlx-swift-lm defaults above */ }

pub struct ChatMessage { pub role: String, pub content: String }
impl ChatMessage { pub fn system(s) -> Self; pub fn user(s) -> Self; pub fn assistant(s) -> Self; }

/// Extra template variables (Swift `additionalContext`), e.g. `{"enable_thinking": false}` on live.
pub type AdditionalContext = serde_json::Map<String, serde_json::Value>;

// ---- container (== ModelContainer; access is serialized, like `container.perform`) ----
#[derive(Clone)] // Send + Sync; cheap clone (Arc)
pub struct ModelContainer;
impl ModelContainer {
    /// LLMModelFactory.loadContainer(from: dir, using: <Swift tokenizer loader>). Reads config.json,
    /// all *.safetensors, tokenizer.json (+ tokenizer_config.json, chat_template.jinja,
    /// generation_config.json). Blocking; call off the main thread.
    pub fn load(dir: &Path) -> Result<ModelContainer, LlmError>;
    pub fn directory(&self) -> &Path;
    /// Runs `f` with exclusive access (blocks while another perform runs). Call from a worker
    /// thread (Swift: Task.detached(priority: .utility)); never from the main thread.
    pub fn perform<R>(&self, f: impl FnOnce(&mut ModelContext) -> R) -> R;
}

pub struct ModelContext { /* model + tokenizer + stop set */ }
impl ModelContext {
    /// TokenizerBridge.applyChatTemplate(messages, tools: nil, additionalContext) -> token ids.
    /// add_generation_prompt is always true. `None` = Swift `additionalContext: nil`.
    pub fn apply_chat_template(&self, messages: &[ChatMessage], additional_context: Option<&AdditionalContext>)
        -> Result<Vec<u32>, LlmError>;
    pub fn encode(&self, text: &str) -> Result<Vec<u32>, LlmError>;
    pub fn decode(&self, ids: &[u32]) -> String;
    /// [vocab] f32 additive mask (-inf at `tokenizer.cjk_token_ids()`), built once per loaded model;
    /// `generate` applies it after the repetition processor when `params.suppress_cjk`.
    pub fn cjk_mask(&mut self) -> Result<&kit_mlx::Array, LlmError>;
    /// model.newCache(parameters:) -> one KVCacheSimple per layer.
    pub fn new_cache(&self, params: &GenerateParameters) -> PromptCache;
    /// MLXLMCommon.generate(input:cache:parameters:context:) + the Swift apps' chunk loop.
    /// `cache: None` = fresh cache. Calls `on_chunk(text_delta)` for every detokenized chunk
    /// (= Swift `.chunk`); returns the concatenated text. Stops on EOS set / unknown token /
    /// max_tokens, or when `abort` is set (checked between tokens, like `abortRequested`).
    pub fn generate(&mut self, input_tokens: &[u32], cache: Option<&mut PromptCache>,
        params: &GenerateParameters, abort: &AtomicBool, on_chunk: &mut dyn FnMut(&str))
        -> Result<GenerateOutput, LlmError>;
    /// Convenience: apply_chat_template + generate with a fresh cache.
    pub fn generate_chat(&mut self, messages: &[ChatMessage], additional_context: Option<&AdditionalContext>,
        params: &GenerateParameters, abort: &AtomicBool, on_chunk: &mut dyn FnMut(&str))
        -> Result<GenerateOutput, LlmError>;
}
pub struct GenerateOutput { pub text: String, pub tokens: Vec<u32>, pub prompt_tokens: usize,
    pub prompt_time: Duration, pub generate_time: Duration, pub stop_reason: StopReason }
pub enum StopReason { Stop, Length, Cancelled }

/// Per-layer KV caches retained across calls (LiveLLM prefix cache). Send.
pub struct PromptCache;
impl PromptCache {
    pub fn offset(&self) -> usize;            // cache[0].offset
    pub fn is_trimmable(&self) -> bool;
}
/// MLXLMCommon.trimPromptCache(cache, numTokens:) -> number actually trimmed.
pub fn trim_prompt_cache(cache: &mut PromptCache, num_tokens: usize) -> usize;

// ---- text helpers ----
pub mod think_stripper { pub fn strip(text: &str) -> String; }   // SummaryService.swift:358-367
pub struct NaiveStreamingDetokenizer; // internal to generate, exported for tests

// ---- memory policy (MLX.Memory) ----
pub mod memory {
    pub const DEFAULT_CACHE_LIMIT: usize = 128 * 1024 * 1024; // what the Swift apps set before every load
    pub fn set_cache_limit(bytes: usize) -> usize;   // returns previous
    pub fn clear_cache();
    pub fn active_memory() -> usize; pub fn peak_memory() -> usize; pub fn reset_peak_memory();
    pub fn physical_memory_gb() -> f64;              // hw.memsize / 2^30
    pub fn has_enough_ram(min_gb: i64, physical_gb: f64) -> bool; // physical >= min - 0.5
    pub fn with_utility_qos<R>(f: impl FnOnce() -> R) -> R; // runs f at QOS_CLASS_UTILITY, restores the previous class (Swift .utility)
}

// ---- downloads (ModelIO.swift HubFetch) + presence; the app owns the models root ----
pub mod hub {
    /// `<dest_root>/<repo>` (swift-transformers HubApi layout; Sage: `<AS>/Sage/models/llm/models`).
    pub fn model_dir(dest_root: &Path, repo: &str) -> PathBuf;
    /// GET https://huggingface.co/api/models/<repo>[/revision/<sha>]?blobs=true, skip ".*"/"readme*",
    /// skip equal-size, sequential downloads of resolve/<sha|main>/<file>, atomic replace, into
    /// `model_dir(dest_root, repo)` (created; returned). Checks `cancel` between files. Rust-port: a
    /// pinned `revision` must match the listing's `sha`; every transferred file is verified (listed
    /// size; LFS SHA-256) before it enters the model dir. `in_flight(bytes)` = bytes of the file in
    /// transfer (temp file `$TMPDIR/<identity temp_prefix>-dl-<UUID>` via kit-platform http), 0 when placed.
    pub fn download(repo: &str, dest_root: &Path, revision: Option<&str>, cancel: &CancelToken,
        in_flight: &(dyn Fn(u64) + Sync)) -> Result<PathBuf, LlmError>;
    pub fn download_from(endpoint: &str, repo: &str, dest_root: &Path, /* same args */)
        -> Result<PathBuf, LlmError>; // other Hub-compatible endpoints / mock servers
    pub fn files(repo: &str, revision: Option<&str>, cancel: &CancelToken) -> Result<Vec<RepoFile>, LlmError>;
    /// config.json + any *.safetensors at top level of a model dir (SummaryService.swift:43-47).
    pub fn is_downloaded(dir: &Path) -> bool;
}

// ---- script guard (Rust-port addition) ----
pub mod script_guard {
    pub fn is_cjk(cp: u32) -> bool;                    // Han, kana, Hangul, CJK punct., fullwidth forms
    pub fn bytes_contain_cjk(bytes: &[u8]) -> bool;    // also an incomplete trailing CJK-only UTF-8 prefix
    pub fn cjk_token_ids(t: &tokenizers::Tokenizer) -> Vec<u32>; // cached by tokenizer::ChatTokenizer::cjk_token_ids
}

#[derive(Debug, thiserror::Error)]
pub enum LlmError { Mlx(String), Io(..), Config(String), Tokenizer(String), Template(String),
    MissingChatTemplate, BadServerResponse /* URLError(.badServerResponse) text */,
    Http(String) /* NSError localizedDescription only, no code */, Cancelled, Unsupported(String),
    OutOfMemory(String) /* MLX allocation failure */, Grammar(String) /* never expected */, NotLoaded /* ModelHost */ }
```

Unloading = drop every `ModelContainer` clone, then `memory::clear_cache()` (Swift `container = nil; clearCache()`).
Typical summary pass (SummaryService.generateOnce):
```rust
let p = GenerateParameters { max_tokens: Some(1536), kv_bits: Some(8), quantized_kv_start: 256,
    temperature: 0.5, top_p: 0.95, repetition_penalty: Some(1.1), repetition_context_size: 128,
    prefill_step_size: 1024, ..Default::default() };
let out = container.perform(|ctx| ctx.generate_chat(&[ChatMessage::system(sys), ChatMessage::user(format!("{user}\n\n/no_think"))], None, &p, &abort, &mut |_| {}))?;
```

## Threading
`ModelContainer::{load, perform}` take the process-wide `kit_mlx::exclusive()` lock first (MLX is not
thread-safe; every kit-mlx op errors without it). They block while another generation runs, so call
them from a worker thread, never the main thread: `memory::with_utility_qos(|| container.perform(...))`.
Nested `perform`/`load` from inside a `perform` closure panics with a clear message (it would deadlock).
`abort` is checked before generation, between prefill chunks (→ `Err(LlmError::Cancelled)`; the cache
passed in is then partially filled — discard it) and between tokens (→ `StopReason::Cancelled`).
A `PromptCache` whose layer count differs from the model's is an error.

## Verified (2026-12-11, lab model copies)
Greedy ids bit-identical to the T05 spike on 6 cases (4B/1.7B × short/5k-token/400-token); fp, 8-bit KV
and seeded sampling (top-p, top-k, repetition 1.1/128) bit-identical to python mlx-lm built from the same
patched MLX source, driven like mlx-swift-lm. Dev tool: `cargo run --release -p kit-llm --example llm_bench`.

## Local tool calling (kit addition for Sage 2.0 agents)

```rust
// ---- chat with tools (chat.rs; rendering = transformers `apply_chat_template(messages, tools=…)`) ----
pub enum Role { System, User, Assistant, Tool }
pub struct ChatMessage { pub role: Role, pub content: String, pub tool_calls: Vec<ToolCall>,
    pub tool_call_id: Option<String>, pub name: Option<String>, pub reasoning: Option<String> }
impl ChatMessage { fn new(Role, content); fn system/user/assistant(content); fn assistant_calls(content, Vec<ToolCall>);
    fn tool(&ToolCall, result) }               // plain messages render as {"role","content"} (Ember parity)
pub struct ToolCall { pub id: String /*"call_<n>" for local*/, pub name: String, pub arguments: Map<String, Value> }
pub struct ToolDef { pub name, pub description, pub parameters: Value /*JSON Schema*/,
    pub path_params: Vec<String> /*must name an existing path*/, pub new_path_params: Vec<String> /*existing folder + new leaf*/ }
pub enum ToolFormat { HermesJson /*Qwen3*/, Qwen3CoderXml /*Qwen3.5*/, GigaChatFunctionCall /*GigaChat 3.x*/ }
impl ToolFormat { fn detect(template) -> Option<Self>; fn opener(); fn closer(); fn end_of_message() }
pub struct TemplateOpts { pub add_generation_prompt: bool /*true*/, pub enable_thinking: Option<bool>, pub extra: AdditionalContext }
impl ChatTokenizer {
    fn apply_chat_template_with_tools(&self, &[ChatMessage], &[ToolDef], &TemplateOpts) -> Result<String, LlmError>;
    fn tool_format(&self) -> Option<ToolFormat>; fn template(&self) -> Option<String>;
    fn ensure_tool_template(&mut self) -> bool; // Qwen vocab without any template (1.x snapshots) → built-in Qwen3 2507 template
    fn vocab_index(&self) -> Arc<grammar::VocabIndex>; // token bytes, cached
}
pub mod chat { fn render_chat(template, tokenizer_config, msgs, tools, opts); fn template_context_json(...) /*Python goldens*/ }
pub mod jinja { /* env: trim/lstrip blocks, pycompat, Python tojson(ensure_ascii/indent/separators/sort_keys), str(), raise_exception */ }

// ---- streaming parser (tool_parser.rs) ----
pub enum ParseEvent { Text(String) /*never markup*/, Reasoning(String), CallStart { index: u32, name: String },
    Call(ToolCall), Malformed(String) /*raw, for a repair round*/ }
impl ToolCallParser { fn new(ToolFormat); fn with_tools(self, &[ToolDef]) /*XML values typed by schema*/;
    fn in_thinking(self, bool); fn push(&mut self, &str) -> Vec<ParseEvent>; fn finish(&mut self) -> Vec<ParseEvent> }

// ---- grammar-constrained sampling (grammar.rs) ----
pub struct PathTrie; impl PathTrie { fn new(paths /*folders end with '/', "" = root*/); fn contains(&str); fn accepts_new(&str) }
pub enum CallPolicy { Auto, Required, None }
pub struct GrammarMask; impl GrammarMask {
    fn new(&ChatTokenizer, ToolFormat, &[ToolDef], Option<&PathTrie>) -> Self; fn from_vocab(Arc<VocabIndex>, fmt, tools, Option<Arc<PathTrie>>);
    fn with_policy(self, CallPolicy); fn opener_id(); fn decide_bans() -> Vec<u32>; fn start() -> CallMatcher; fn allowed(&CallMatcher) -> Vec<u32> }
impl CallMatcher { fn feed_token(&mut self, id) -> bool; fn accepts(&self, id) -> bool; fn can_stop(); fn is_free(); fn current_tool() }

// ---- resident model host (host.rs) ----
pub struct ModelSpec { pub id: String, pub dir: PathBuf }
pub struct HostConfig { pub idle_unload: Option<Duration> /*600 s*/, pub watch_memory_pressure: bool /*true*/,
    pub prefix_cache: bool /*true*/, pub prefill_step: usize /*512*/ }
pub struct GrammarOpts { pub policy: CallPolicy, pub paths: Option<Arc<PathTrie>> }
pub struct GenRequest { pub messages, pub tools, pub grammar: Option<GrammarOpts> /*Some(Auto)*/, pub max_tokens: u32 /*2048*/,
    pub temperature: f32 /*0.3*/, pub top_p: f32 /*0.9*/, pub enable_thinking: bool /*false*/, pub cjk_guard: bool /*true*/, pub seed: Option<u64> }
pub enum GenFinish { Stop, ToolCalls, Length, Cancelled }
pub struct GenStats { prompt_tokens, reused_tokens, prefill_tokens, generated_tokens, ttft, prefill_time, decode_time, total,
    tok_per_s, finish, calls, malformed, grammar_time, grammar_tokens, peak_memory }
#[derive(Clone)] pub struct ModelHost; impl ModelHost {   // Send + Sync; every call blocks → worker thread
    fn new(HostConfig) -> Self; fn ensure_loaded(&self, &ModelSpec) -> Result<(), LlmError> /*loads + warms kernels*/;
    fn generate(&self, GenRequest, &CancelToken, &mut dyn FnMut(ParseEvent)) -> Result<GenStats, LlmError>;
    fn count_tokens(&self, &[ChatMessage], &[ToolDef]) -> Result<usize, LlmError>; fn tool_format(); fn loaded() -> Option<ModelSpec>;
    fn unload(); fn reset_prefix_cache(); fn handle_memory_pressure() /*what the dispatch source calls*/ }
```
- **Decide mode** (before a call) samples on the GPU, pipelined like `TokenIterator`, with a static mask (CJK guard +
  stray `</tool_call>`/`<tool_response>` + the opener under `CallPolicy::None`). Sampling the opener token switches to
  **call mode**: token-by-token, allowed ids enumerated by walking the byte-sorted vocabulary with the matcher (structural
  states: names, keys, enums, numbers, booleans, existing paths) or the top-64 logits validated by the matcher (free text:
  `content`, new path leaves), sampled on the CPU with temperature/top-p. The next step's forward is queued before the
  grammar walk (overlap).
- **Prefix cache**: longest common token prefix with what the cache holds. Attention caches trim to it; Qwen3.5's
  recurrent state is restored from snapshots taken at the end of each prompt and at the boundary before the generation
  prompt (the latest user-turn boundary is kept: Qwen3.5 re-renders older assistant turns without `<think>`, so a new
  turn diverges there). Tool-call arguments render in serde_json key order (sorted), so history may diverge at a call
  whose generated argument order differed (a few dozen tokens).
- Stops: EOS ids, unknown id, GigaChat `<|message_sep|>`; GigaChat stops right after the call's JSON closes.
- Dev tools: `cargo run --release -p kit-llm --example agent_bench -- <model_dir> [steps|decode|validity|residency]`;
  ignored tests `host_live` (`KIT_TEST_MODEL_DIR`), `grammar_real` (`KIT_TEST_TOKENIZERS`); template goldens
  `tests/chat_templates.rs` (regenerate: `dump_contexts` + `tests/fixtures/chat_templates/render_goldens.py`).
