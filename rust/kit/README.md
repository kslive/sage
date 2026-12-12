# kit

Shared Rust crates of the kslive macOS apps (Sage 2.0; Ember later), extracted from Ember 2.0's Rust workspace.
Sage includes the source at `rust/kit/`. The app links the crates through relative paths. This workspace has its own lockfile and tests.

| Crate | What |
|---|---|
| kit-platform | app identity, paths, UserDefaults, NSURLSession, main thread, logging, OS integrations |
| kit-ui | SwiftUI-shaped declarative UI on AppKit + Core Animation + Core Text |
| kit-mlx / kit-llm | MLX 0.31.1 FFI; local LLMs (Qwen3.5, GigaChat, CJK guard), tokenizer + chat template, Hub downloads |
| kit-cloud | DeepSeek / GLM clients and engine resolution |
| kit-secrets | AES-GCM device-bound secret files |
| kit-asr / kit-audio | TinyASR + GigaAM speech recognition; microphone capture and conversion |
| kit-updater | GitHub-release OTA updater (1.x-feed compatible) |
| kit-mcp | MCP stdio protocol layer |
| kit-visual-diff / kit-qa | visual parity engine; live-QA / mem-bench mechanics |

Each crate documents its API in `API.md` and its provenance/decisions in `PORTING_NOTES.md`.

## Using kit from an app
1. First statement of `main`: `kit_platform::identity::install(&MY_IDENTITY)` (tests: `identity::install_for_tests()`).
2. Pass app-specific settings through the crate configs (secret salt, updater repo/keys, model roots, …).
3. Set `MACOSX_DEPLOYMENT_TARGET` for the host app. See [the build guide](../../README.md#build-from-source) for the static libraries and environment variables.

## Native prerequisites (shared caches, built once per machine)
- MLX: `scripts/build-mlx.sh` → `~/Library/Caches/kit-rs/mlx-0.31.1/mlx-install` (or point `KIT_MLX_INSTALL` at an
  existing install).
- sherpa-onnx: `crates/kit-asr/scripts/prepare-sherpa-libs.sh` → `~/Library/Caches/kit-rs/sherpa-1.13.2/lib`.

## Tests
`cargo test --workspace` — hardware/network/model-dependent tests are `#[ignore = "needs …"]`; UI tests run in
offscreen windows only.
