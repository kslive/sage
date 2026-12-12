//! Local engines: model snapshot resolution and one resident kit-llm `ModelHost` per run.
//!
//! Snapshots are looked up as `<models root>/<catalog repo>` (the catalog's pinned repo layout, as the app's models
//! service stores them). Root: `SAGE_EVAL_MODELS`, default `rust/target/models-shared` (APFS clones, never re-downloaded).
//! `SAGE_EVAL_MODEL_DIR` overrides the snapshot dir of the engine being run.

use crate::metrics::EngineSpec;
use sage_ai::Provider;
use std::path::PathBuf;
use std::sync::Arc;

pub fn models_root() -> PathBuf {
    std::env::var_os("SAGE_EVAL_MODELS")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../target/models-shared")))
}

/// Catalog spec + snapshot dir of a local engine (the dir must hold `config.json`).
pub fn model(spec: &EngineSpec) -> Result<(&'static sage_ai::models::ModelSpec, PathBuf), String> {
    let id = spec.model.ok_or_else(|| format!("{}: not a local engine", spec.id))?;
    let m = sage_ai::models::catalog::spec(id).ok_or_else(|| format!("{}: unknown catalog model {id}", spec.id))?;
    let dir = std::env::var_os("SAGE_EVAL_MODEL_DIR").map(PathBuf::from).unwrap_or_else(|| models_root().join(m.repo));
    if !dir.join("config.json").is_file() {
        return Err(format!("{}: no model snapshot at {} (set SAGE_EVAL_MODELS / SAGE_EVAL_MODEL_DIR)", spec.id, dir.display()));
    }
    Ok((m, dir))
}

/// Loads the model once (load + kernel warm-up are not counted in any scenario's latency); the returned provider is
/// shared by every scenario of the run, so the model stays resident.
#[cfg(feature = "local")]
pub(crate) fn provider(spec: &'static EngineSpec) -> Result<Arc<dyn Provider>, String> {
    use kit_llm::{HostConfig, ModelHost};
    use sage_ai::provider::local::LocalProvider;
    let (m, dir) = model(spec)?;
    let host = ModelHost::new(HostConfig { idle_unload: None, ..Default::default() });
    let t0 = std::time::Instant::now();
    host.ensure_loaded(&kit_llm::ModelSpec { id: m.id.to_string(), dir: dir.clone() })
        .map_err(|e| format!("{}: load {}: {e}", spec.id, dir.display()))?;
    eprintln!("{}: loaded {} in {:.1} s", spec.id, dir.display(), t0.elapsed().as_secs_f64());
    Ok(Arc::new(LocalProvider::new(host, m, dir)))
}

#[cfg(not(feature = "local"))]
pub(crate) fn provider(spec: &'static EngineSpec) -> Result<Arc<dyn Provider>, String> {
    model(spec)?;
    Err(format!("{}: local engines need `--features local` (sage-ai LocalProvider over kit-llm ModelHost)", spec.id))
}
