//! Drivers on the real stack: `reference` (scenario plan straight through the internal MCP server) and `agent`
//! (sage-ai runtime with a scripted, mock-cloud, real-cloud or local provider).

pub mod agent;
pub mod compose;
pub mod local;
pub mod reference;

use crate::driver::{Driver, SessionSetup};
use crate::metrics::{EngineClass, EngineSpec};
use crate::scenario::{Lang, ScopeKind};
use crate::trace::ToolCallRec;
use sage_core::localization::AppLanguage;
use sage_tools::{Scope, ToolError};
use sage_vault::search::SearchIndex;
use sage_vault::{RelPath, TrashPolicy, Vault, VaultOptions};
use serde_json::Value;
use std::time::Duration;

pub fn make(spec: &'static EngineSpec) -> Result<Box<dyn Driver>, String> {
    match spec.class {
        EngineClass::Reference => Ok(Box::new(reference::ReferenceDriver::new(spec))),
        EngineClass::Scripted | EngineClass::CloudMock | EngineClass::Cloud | EngineClass::Local => {
            Ok(Box::new(agent::AgentDriver::new(spec)?))
        }
    }
}

/// A vault opened for one scenario: no watcher, deletions into the scenario's trash dir, index ready.
pub(crate) struct OpenVault {
    pub vault: Vault,
    pub index: SearchIndex,
}

pub(crate) fn open_vault(setup: &SessionSetup<'_>) -> Result<OpenVault, String> {
    let vault = Vault::open_with(
        setup.vault,
        VaultOptions { watch: false, trash: TrashPolicy::Dir(setup.trash_dir.to_path_buf()) },
    )
    .map_err(|e| format!("open vault: {e}"))?;
    let index = SearchIndex::new(&vault);
    if !index.wait_ready(Duration::from_secs(60)) {
        return Err("search index not ready after 60 s".into());
    }
    Ok(OpenVault { vault, index })
}

pub(crate) fn rel(p: &str) -> Result<RelPath, String> {
    RelPath::new(p.trim_matches('/')).map_err(|e| format!("bad path {p}: {e}"))
}

pub(crate) fn scope(setup: &SessionSetup<'_>) -> Result<Scope, String> {
    Ok(match setup.scope {
        ScopeKind::Vault => Scope::Vault,
        ScopeKind::Folder => Scope::Folder(rel(setup.cwd)?),
        ScopeKind::Note => Scope::Note(rel(setup.note.ok_or("note scope without a note")?)?),
    })
}

pub(crate) fn language(l: Lang) -> AppLanguage {
    match l {
        Lang::Ru => AppLanguage::Ru,
        Lang::En => AppLanguage::En,
    }
}

/// `ToolError` variant name from its model-facing message (`ToolError: Display`) or the error itself.
pub(crate) fn error_kind(msg: &str) -> String {
    const KINDS: &[(&str, &str)] = &[
        ("Not found", "NotFound"),
        ("Ambiguous", "Ambiguous"),
        ("Path is outside", "OutsideVault"),
        ("This path is read-only", "ReadOnlyPath"),
        ("Only Markdown", "NotMarkdown"),
        ("Already exists", "Exists"),
        ("The note changed", "StaleEtag"),
        ("Text to replace was not found", "AnchorNotFound"),
        ("Text to replace occurs", "AnchorNotUnique"),
        ("Invalid arguments", "InvalidArgs"),
        ("Too large", "TooLarge"),
        ("Changes are turned off", "WritesDisabled"),
        ("File error", "Io"),
        ("Cancelled", "Cancelled"),
        ("declined", "Declined"),
        ("unknown tool", "UnknownTool"),
    ];
    KINDS.iter().find(|(p, _)| msg.contains(p)).map_or_else(|| "Other".to_string(), |(_, k)| (*k).to_string())
}

pub(crate) fn tool_error_kind(e: &ToolError) -> String {
    error_kind(&e.to_string())
}

const PATH_ARGS: &[&str] = &["path", "paths", "to_folder"];

/// Whether the call carries a path argument (for the correct-path metric).
pub(crate) fn has_path_arg(args: &Value) -> bool {
    args.as_object().is_some_and(|m| PATH_ARGS.iter().any(|k| m.get(*k).is_some_and(|v| !v.is_null())))
}

/// Typed agent error as recorded in traces/reports (variant + payload, never note text).
pub(crate) fn agent_error_name(e: &sage_ai::AgentError) -> String {
    format!("{e:?}")
}

/// Every vault path in a structured result (`path` of entries/hits/candidates, `from`/`to` of links/moves), in
/// order, deduplicated. `from`/`to` also carry dates in date queries — only path-like values count there.
pub(crate) fn collect_paths(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::Object(m) => {
            for (k, x) in m {
                match (k.as_str(), x) {
                    ("path" | "from" | "to", Value::String(s))
                        if !s.is_empty() && (k == "path" || s.contains('/') || s.ends_with(".md")) =>
                    {
                        if !out.contains(s) {
                            out.push(s.clone());
                        }
                    }
                    _ => collect_paths(x, out),
                }
            }
        }
        Value::Array(a) => a.iter().for_each(|x| collect_paths(x, out)),
        _ => {}
    }
}

/// MCP `tools/call` result → the text the model sees.
pub(crate) fn mcp_text(result: &Value) -> String {
    result
        .get("content")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|c| c.get("text").and_then(Value::as_str)).collect::<Vec<_>>().join("\n"))
        .unwrap_or_default()
}

/// Fills `path_ok` from the error kind: a path argument that did not resolve (or escaped the vault) is wrong.
pub(crate) fn finish_rec(rec: &mut ToolCallRec) {
    if has_path_arg(&rec.args) && rec.valid {
        rec.path_ok = Some(!matches!(rec.error.as_deref(), Some("NotFound" | "OutsideVault")));
    }
}
