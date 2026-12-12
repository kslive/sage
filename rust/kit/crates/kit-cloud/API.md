# kit-cloud API

Cloud LLM providers (DeepSeek, GLM) shared by the kslive apps. Ported from ember-rs `ember-core/src/cloud.rs`
(provider/region/engine), the cloud part of `ember-core/src/settings.rs` (persisted choice) and
`ember-summary/src/cloud.rs` (client, itself a port of the Swift `DeepSeekClient`). No secrets, no app keys: the API
key is passed in per call, every defaults key / secret account name comes from the app ([`CloudKeys`]).

## provider — pure values

```rust
pub enum CloudProvider { DeepSeek, Glm }            // ALL; id() "deepseek"|"glm"; from_id(); display_name() "DeepSeek"|"GLM"
pub enum CloudRegion { Global /*default, api.z.ai*/, China /*open.bigmodel.cn*/ }  // raw_value() ""|"cn"; from_raw()
pub enum Engine { Local, Cloud(CloudProvider) }     // ALL; raw_value() "local"|"deepseek"|"glm"; from_raw()
Engine::resolve(stored: Option<&str>, has_key: impl Fn(CloudProvider) -> bool) -> Engine
    // stored engine; nothing/invalid stored (every 1.x install) → DeepSeek if it has a key, else Local
Engine::active_cloud(stored, has_key) -> Option<CloudProvider>   // resolved provider only while it has a key
```

## settings — persisted choice under app-owned key names

```rust
pub struct CloudKeys {                    // all &'static str, supplied by the app
    engine, deepseek_model, glm_model, glm_region,   // defaults keys
    deepseek_account, glm_account,                   // secret-store accounts of the API keys
}
CloudKeys::model_key(p) / account(p)

pub struct CloudPrefs<'a> { keys: CloudKeys, defaults: &'a kit_platform::prefs::Defaults }
CloudPrefs::new(keys, defaults)
  stored_engine() -> Option<String>
  engine(has_key) -> Engine                  set_engine(Engine)
  active_provider(has_key) -> Option<CloudProvider>
  model_id(p) -> Option<String>  /* "" = auto → None */   set_model_id(p, &str)
  region(p) -> CloudRegion  /* DeepSeek always Global */   set_region(p, r)  /* no-op for DeepSeek */
  forget_provider(p)          // prefs half of "delete key": removes model + (GLM) region; app deletes the secret
  active_credential(key: impl Fn(CloudProvider) -> Option<String>) -> Option<CloudCredential>  // "" key = absent
```
Reading never writes. Values are shared by both apps; only the key names differ (the app's own constants; the
Ember 2.0 names are listed in PORTING_NOTES.md).

## client — blocking OpenAI-compatible HTTP (worker threads only)

```rust
pub struct CloudCredential { provider, key: String, region }   // Debug redacts the key; ::new(p, key) = Global
pub struct CloudEndpoints { deepseek, glm_global, glm_china }   // Default = production; ::all(base); base(p, region)
pub const DEEPSEEK_BASE, GLM_GLOBAL_BASE, GLM_CHINA_BASE: &str; pub const SESSION_TIMEOUT: Duration (300 s);

CloudClient::default() | with_endpoints(CloudEndpoints) | with_base(base /* mock server: every provider+region */)
  list_models(&cred, &CancelToken) -> Result<Vec<String>, ClientError>      // GET {base}/models; GLM → glm_chat_models
  validate_key(provider, key, &CancelToken) -> Result<(CloudRegion, Vec<String>), ClientError>
      // GLM: 401/403 on Z.ai → retried on BigModel China; returns the accepting region (store it)
  chat(&cred, model, system, user, max_tokens, timeout: Option<Duration>, &CancelToken) -> Result<String, ClientError>
  chat_stream(&cred, model, system, user, max_tokens, &CancelToken, on_text: &mut dyn FnMut(&str /*full text so far*/))
      -> Result<String, ClientError>
  resolve_model(&cred, stored: Option<&str>, prefer_fast, &CancelToken) -> Result<Option<String>, ClientError>
  endpoints() -> &CloudEndpoints

pub enum ClientError { Http(u16, String), EmptyResponse, OutputTokenLimit, IncompleteResponse(String),
                       Transport(String), Decode(String), Cancelled }   // is_auth(): 401/403; Display shows API error.message (+code)
pub enum StreamEvent { Delta(String), Done, Ignore, Abort(String) }

// pure helpers
pick_model(models, stored, prefer_fast) -> Option<String>; is_thinking(id); is_fast(id);
glm_chat_models(ids) -> Vec<String> /* text chat models, GLM_PREFERRED order first */; glm_thinking_mandatory(model);
stream_event(line) -> StreamEvent; decode_models(&[u8]); decode_chat(&[u8]);
GLM_PREFERRED, GLM_STREAM_REASONING_ALLOWANCE (1024), DECODE_ERROR_TEXT
```

Request shape: `Authorization: Bearer <key>`, JSON body `{model, messages:[system,user], max_tokens, temperature 0.6,
stream}`; DeepSeek streamed → `thinking: disabled`; GLM ≥ 5.3 → `reasoning_effort: low` (+1024 max_tokens when
streamed), older GLM → `thinking: disabled`; GLM requests send `Accept-Language: en-US,en`. `finish_reason: length` →
`OutputTokenLimit` (retrying with a bigger budget is the caller's policy).

Mock servers / benches: `CloudClient::with_base("http://127.0.0.1:<port>")` or `with_endpoints(..)`; the crate reads an
environment variable only when the app calls `CloudEndpoints::from_env(<app's variable name>)`.

## chat — agent path: streamed chat with native tool calling (worker threads only)

```rust
CloudClient::chat_stream_tools(&cred, &ChatRequest, &CancelToken, on: &mut dyn FnMut(CloudEvent)) -> Result<(), ChatError>
pub struct ChatRequest { model, messages: Vec<CloudMessage>, tools: Vec<Value> /*OpenAI shape or bare {name,description,
    parameters|inputSchema}*/, tool_choice: ToolChoice /*Auto|None|Required|Function(name)*/, thinking: bool /*«think harder»*/,
    max_tokens, temperature, timeouts: StreamTimeouts }       // ::new(model, messages): no tools, auto, off, 4096, 0.3
pub struct CloudMessage { role: CloudRole /*System|User|Assistant|Tool*/, content, reasoning_content: Option<String>,
    tool_calls: Vec<CloudToolCall { id, name, arguments: String }>, tool_call_id: Option<String> }  // ::system/user/assistant/tool
pub enum CloudEvent { Text(String), Reasoning(String), ToolCallDelta { index, id: Option, name: Option, args_fragment },
    Done { finish: FinishReason /*Stop|Length|ToolCalls|ContentFilter|Other*/, usage: Option<Usage> }, Abort(String) }
pub struct StreamTimeouts { connect /*15 s to head*/, first_token /*60 s head → first delta*/, idle /*30 s between deltas*/ }
pub enum ChatError { Auth, Quota, RateLimited { retry_after, message }, Unreachable, Timeout(TimeoutKind /*Connect|
    FirstToken|Idle*/), ContextTooLong, Server(u16, String), Decode, Cancelled }   // .user_message(provider, Lang::{En,Ru})
ToolCallAccumulator::push(&ev) -> Option<(index, name)> /*first time a name is known*/; .finish() -> Vec<CloudToolCall>
TurnCollector::push(&ev); .message() -> CloudMessage   // assistant message for history, incl. reasoning_content
request_body(provider, &req) -> Value; decode_sse(body, on) /*replay a recorded SSE body*/; classify_error(status, body, retry_after) /*5xx → Server first; then GLM business codes, then status*/
dsml::extract_calls(text) -> Option<(visible, Vec<CloudToolCall>)>; DsmlFilter /*streaming guard*/
CloudEndpoints::under(base) /*{base}/deepseek, /glm, /glm-cn*/; CloudEndpoints::from_env(var) -> Option<Self>
```
Request shape: DeepSeek `thinking:{type:disabled}` (thinking on → `enabled` + `reasoning_effort:high`; every assistant
message then carries `reasoning_content`, `""` when absent), `tool_choice`, `stream_options.include_usage`. GLM
`tool_choice:"auto"` only (`None` drops the tools), `tool_stream:true` on GLM ≥ 4.6, GLM ≥ 5.3 `reasoning_effort` low/high
(+1024 max_tokens), older `thinking:{type:disabled|enabled}`. Stream: SSE comments ignored; GLM/DeepSeek abort
`finish_reason`s (`sensitive`, `network_error`, `model_context_window_exceeded`, `insufficient_system_resource`) → `Abort`
event and `Ok(())` without `Done`; in-stream `{"error":…}` → typed error; EOF without `finish_reason`/`[DONE]` →
`Unreachable`. DSML in `content` is held back and converted into `ToolCallDelta`s (ids `dsml_<n>`, after the native
indices; `Stop` → `ToolCalls`); unparseable DSML is dropped, never shown. Each deadline fires once and ends the call with
`Timeout(kind)`; retry policy is the caller's. Cancel → `Err(Cancelled)` (never another class), nothing emitted after.

## mock (feature `mock`) — scripted DeepSeek/GLM server

```rust
MockServer::start(MockScript) / bind(addr, script) -> io::Result<MockServer>; .base() .endpoints() .client()
    .requests() -> Vec<MockRequest { method, path, provider, region, endpoint, key, headers, body }> .clear_requests() .set_script()
MockScript { rules: Vec<MockRule { when: MockWhen, reply: MockReply, times: Option<u32> }> }   // JSON-deserializable
MockWhen { provider, region, endpoint, key, key_prefix, model, last_role, last_user_contains, last_tool_contains,
           tool_results, has_tools, offers_tool, thinking }
MockReply { status, body, headers, models, reasoning, text, tool_calls: Vec<MockCall { id, name, arguments }>, finish,
            chunk_chars, sse, fixture, delay_ms, first_token_ms, chunk_delay_ms, stall_after, stall_ms, keepalive_ms, close_early }
FIXTURES / fixture(name)   // fixtures/sse/*.sse, goldens fixtures/sse/*.events.json
```
Without a matching rule: magic keys `mock-401|402|429|500|503|context|close|abort|dsml|tools|stall-connect|stall-first|
stall-idle`, GLM `cn-…` keys valid only on `/glm-cn` (region auto-detect), anything else → `Mock answer: <user text>`.
Control routes: `GET|DELETE /__mock/requests`, `POST /__mock/script`, `GET /__mock/health`. CLI:
`cargo run -p kit-cloud --features mock --example mock_server -- [--port N] [--script rules.json]` prints
`SAGE_CLOUD_BASE=http://127.0.0.1:<port>`. The SSE fixtures are hand-written from the DeepSeek / Z.ai API docs (no real
calls were allowed when they were made); replace them with recorded streams once real-key smoke runs are approved.

## kit changes vs ember-summary `cloud.rs`
New: `chat` (streamed tool calling, `ChatError`, deadlines), `dsml`, `error`, `mock` + `examples/mock_server.rs`,
`CloudEndpoints::{under, from_env}`. The blocking client (`ClientError`, `chat`, `chat_stream`, …) is unchanged.

## App wiring (example)

```rust
const CLOUD_KEYS: kit_cloud::CloudKeys = kit_cloud::CloudKeys { engine: "<app>.engine", /* … */ };
let prefs = kit_cloud::CloudPrefs::new(CLOUD_KEYS, kit_platform::prefs::standard());
let cred = prefs.active_credential(|p| kit_secrets::get(CLOUD_KEYS.account(p)));
// on a worker thread:
let text = kit_cloud::CloudClient::default().chat(&cred?, &model, system, user, 8000, None, &cancel)?;
```
