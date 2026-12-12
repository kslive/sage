# kit-llm / kit-mlx — porting notes (T14)

Source: mlx-swift-lm 3.31.4 (`bd4b743`), mlx-swift 0.31.6 (MLX `ce45c52`, mlx-c `0726ca9`), Ember `Services/Summary/ModelIO.swift`.

## Quirks kept as-is
- Prefill = mlx-swift-lm 3.31.4 `LLMModel.prepare`: chunks of `prefill_step_size` with `asyncEval(cache)`, one `eval`, then **all remaining tokens** in one step (no `clearCache` between chunks — the research doc's "clearCache" was from an older version).
- Logits are computed for every position and the last row is sliced (Swift `logits[0..., -1, 0...]`), not "slice before norm".
- `TokenIterator.next` computes step N+1 before returning token N; the cache therefore also contains the stop token / one extra step (matters for the live prefix cache).
- Repetition ring is seeded with the *input* tokens of that call (for live: only the delta).
- `quantizedScaledDotProductAttention` masks with `Float.leastNormalMagnitude` (tiny positive, not -inf), softmax `precise: false`; scalars promote bf16 → f32 exactly like mlx-swift 0-d arrays.
- `maybeQuantizeKVCache`: if any simple cache has `offset > quantizedKVStart`, all are converted (Swift slices to offset before quantizing).
- `NaiveStreamingDetokenizer`: grapheme-based; `"\r\n"` does not reset the segment (Swift `hasSuffix` is Character-based). Negative suffix (Swift trap) saturates to 0.
- `ToolCallProcessor(.json)` ported (Qwen3 infers `.json`): `<tool_call>…</tool_call>` and bare leading JSON tool objects are diverted; a chunk ending in a partial `<tool…` tag drops the text before `<` (Swift returns nil with the local leading token).
- Chat template: swift Jinja and minijinja both drop the template's final `\n` (ChatML fallback ends in `assistant`). Template context = messages, add_generation_prompt, additionalContext, then tokenizer_config special tokens (which override). Known divergence `".\r\n"` tokenization (research §2.6).
- EOS = config.json ids **replaced** by generation_config.json ids, + tokenizer eos; unknown token stops too.
- HubFetch: no status check on the listing, exact 200 for files, equal-size skip, no checksums. User-visible error text mirrors Swift's `localizedDescription`: network errors = NSError description without the code; non-200 file = `URLError(.badServerResponse)` text "The operation couldn’t be completed. (NSURLErrorDomain error -1011.)"; listing decode errors = `DecodingError` texts ("…because it is missing." / "…isn’t in the correct format."); file create/move errors = Foundation-style approximations ("You don’t have permission to save the file “X” in the folder “Y”.", "The file “X” couldn’t be saved in the folder “Y”.") — exact NSCocoaError wording for every errno is not reproduced.

## Deviations (unavoidable / deliberate)
- Process-wide MLX lock (`kit_mlx::exclusive`) in `load`/`perform`: MLX crashes on concurrent use from two threads (observed SIGSEGV in parallel tests). Swift only relied on never doing it. Every kit-mlx op/eval errors if the calling thread does not hold the lock; nested acquisition on one thread panics (instead of deadlocking). Array drops (refcount release) are not locked.
- Abort is also honoured before generation and between prefill chunks (`Err(Cancelled)`), so a LiveLLM load/prewarm never waits out a 12k-token prefill holding the lock (Swift could not abort a prefill).
- A missing default GPU stream (e.g. no metallib) is returned as an error from the first op and retried on the next call (not cached).
- Not ported (Ember never uses them): RotatingKVCache/`maxKVSize`, presence/frequency penalties, `kvScheme`, scaled RoPE variants other than `default`/`linear` (`RoPEUtils.swift:427-434`; others → Config error), speculative decoding.
- Weight verification = `update(parameters:verify: .all)` for keys: missing and unused weights are load errors (shape verification is left to MLX's ops).
- Abort is checked at the top of each loop iteration (Swift: Task cancellation after Ember breaks its `for await`).
- Unseeded RNG seed = `clock_gettime_nsec_np(CLOCK_UPTIME_RAW)` (= `DispatchTime.now().uptimeNanoseconds`).

## Build
See kit-mlx `PORTING_NOTES.md` (shared MLX cache, `scripts/build-mlx.sh`, `KIT_MLX_INSTALL`).

## kit changes vs ember-llm (Ember 2.0)
- Renamed `ember-llm` → `kit-llm`; `EmberTokenizer` → `tokenizer::ChatTokenizer` (same behaviour);
  `memory::EMBER_CACHE_LIMIT` → `memory::DEFAULT_CACHE_LIMIT` (same 128 MB); ignored-test env
  `EMBER_TEST_TOKENIZERS` → `KIT_TEST_TOKENIZERS`.
- Model storage is owned by the app: `hub::download(repo, dest_root, revision, cancel, in_flight) -> PathBuf`
  (and `download_from(endpoint, repo, dest_root, …)`) download into `hub::model_dir(dest_root, repo)` =
  `<dest_root>/<repo>` and return it. Ember's callers computed the dir via `ember_platform::paths::mlx_model_dir`
  (removed from kit-platform); Sage passes `<AS>/Sage/models/llm/models` (03 §8), so 1.x downloads are reused.
  `is_downloaded(dir)` still takes the model dir (`model_dir(root, repo)`).
- Hub temp files come from kit-platform `http` (`$TMPDIR/<identity temp_prefix>-dl-<UUID>`); no user agent / app
  strings in this crate. No model catalog lives here (it was in ember-core; apps own theirs).
- Model code (Qwen3, Qwen3.5, DeepSeek-V3/GigaChat), sampling, generation and the CJK `script_guard` are unchanged.
- `ChatMessage` gained `role: Role` (enum) + tool fields; plain messages still render `{"role","content"}`.
- Template rendering = transformers semantics (`jinja.rs`): Python `tojson` (", "/": ", raw non-ASCII, kwargs) and
  `string` (`True`/`False`/`None`) replace minijinja's builtins, `raise_exception` added, maps keep insertion order
  (minijinja `preserve_order`). Schema `default` booleans render `True`/`False` through `~` (GigaChat TypeScript
  tools) like Python. Plain-chat renders are unchanged (Ember's prompts use neither filter). Verified byte-equal to
  transformers 4.57.3 on 24 renders (Qwen3.5, Qwen3 2507, Qwen3 8B, GigaChat 3.1 @ 8b02853 × 6 cases).
- New: `chat`, `jinja`, `tool_parser`, `grammar`, `host` (see API.md "Local tool calling"); `LlmError::{OutOfMemory,
  Grammar, NotLoaded}` (MLX allocation errors map to `OutOfMemory`).
- GigaChat 3.1 @ 8b02853 tool format (from its `chat_template.jinja`): tools rendered as a TypeScript `namespace
  functions` in a `function descriptions` turn; an assistant call = `<|function_call|>` (added id 128012) + `{"name": …,
  "arguments": {…}}` with no end tag, then `<|message_sep|>`; results come back as `function result` turns; only the
  first call of a message is rendered. (The older `function call<|role_sep|>` form is not used by this revision.)
