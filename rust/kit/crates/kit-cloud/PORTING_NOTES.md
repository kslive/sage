# kit-cloud porting notes

Sources: ember-rs v2.0.0 `ember-core/src/cloud.rs`, the cloud part of `ember-core/src/settings.rs`
(`cloud_model/region/summary_engine` statics), `ember-store/src/secret_store.rs` (`delete_cloud_key` prefs half),
`ember-summary/src/cloud.rs` (Swift `DeepSeekClient` port). Tests: ember-core cloud unit tests, the cloud settings
tests, `ember-summary/src/cloud.rs` unit tests, `ember-summary/tests/cloud_mock.rs`.

Behaviour kept 1:1 with Ember 2.0 (DeepSeek requests byte-identical to the Swift 1.x client):
- Payload `{model, messages:[system,user], max_tokens, temperature 0.6, stream}`; streamed DeepSeek → `thinking:
  disabled`; GLM ≥ 5.3 → `reasoning_effort: low` (+1024 max_tokens streamed); older GLM → `thinking: disabled`;
  GLM sends `Accept-Language: en-US,en` (errors in English).
- `validate_key`: GLM auth failure on Z.ai is retried on BigModel China; network errors never trigger the retry.
- Non-2xx stream body: lines concatenated without separators until > 300 chars (as Swift).
- `ClientError::Display` provider-neutral, shows the API's `error.message` (+ GLM business `code`), 200 chars max.
- `Engine::resolve` keeps the 1.x rule: no stored engine + DeepSeek key → DeepSeek (both Ember 1.x and Sage 1.x
  treated "a DeepSeek key is set" as "use the cloud").
- No `User-Agent` header is set (as Ember): NSURLSession sends its default UA derived from the host bundle, so the
  identity is the app's own without any kit config.

## kit changes vs ember-core / ember-summary
- `SummaryEngine` → `Engine` (spec 05 §3); `CloudProvider::account()` / `model_key()` (hard-coded Ember account
  names and `ember.*` keys) → app-supplied `CloudKeys { engine, deepseek_model, glm_model, glm_region,
  deepseek_account, glm_account }`. Ember 2.0 values: `ember.summaryEngine`, `ember.deepseekModel`,
  `ember.glmModel`, `ember.glmRegion`, `deepseek-api-key`, `glm-api-key`.
- `SettingsStore::{active_cloud_provider, cloud_region_static, cloud_model_id}` (read `prefs::standard()` with
  Ember keys) → `CloudPrefs { keys, defaults }` methods on any `Defaults` (app standard or a test suite). The
  observable `SettingsStore` instance API (notify on set) stays app-side.
- `CloudCredential::active_with` / `active()` (read Ember's SettingsStore + SecretStore) →
  `CloudPrefs::active_credential(key_fn)`: the caller supplies the key lookup (no secret-store dependency).
- `ember_store::secret_store::delete_cloud_key` → app glue = `kit_secrets` delete of `keys.account(p)` +
  `CloudPrefs::forget_provider(p)`.
- Dropped (Ember summary pipeline, stays in ember-summary): `CloudProvider::max_transcript_chars`,
  `complete_summary` (16 384 → 65 536 retry) and their tests; `SummaryService::summarize_cloud` mock tests were
  rewritten as plain `chat` tests (length → `OutputTokenLimit`, pre-cancelled → `Cancelled`, GLM payload, GLM 400/429
  error text). `live_llm.rs` (MLX) and `live_engine.rs` (overlay pipeline) contain no provider-agnostic HTTP code;
  nothing taken from them.
- No env hooks: Ember's mock/bench seam was already `CloudClient::with_base` (the `EMBER_BENCH_DEEPSEEK` env var lives
  in ember-app), so kit reads no environment variables.

## Left for P1 (spec 02 R21)
- Tool calling: `tools` in the payload, streamed `tool_calls` deltas, DeepSeek DSML fallback, multi-turn `messages`.
  The current `system`/`user` signatures are the 1.x shape; P1 adds a messages-based request alongside (the private
  `payload` builder is the single place to extend).
