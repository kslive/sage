//! `kit-mcp`: MCP (Model Context Protocol) framework — the stdio [`Server`] (newline-delimited
//! JSON-RPC 2.0 loop, protocol version negotiation, JSON-RPC errors) and the in-process
//! [`Dispatcher`] (same shapes, no transport), the [`ToolSet`] trait apps implement and argument
//! helpers. API reference: `crates/kit-mcp/API.md`. Ported from ember-rs `crates/ember-mcp`.

pub mod dispatcher;
pub mod server;
pub mod tools;

pub use dispatcher::{Dispatcher, RpcError};
pub use server::{Server, ServerInfo};
pub use tools::{Args, ToolError, ToolOutput, ToolResult, ToolSet, call_result};

use kit_platform::identity::AppIdentity;

/// The identity of the app a bundled helper binary belongs to: the candidate whose `bundle_id`
/// equals the enclosing bundle's id (`<App>.app/Contents/MacOS/<bin>` runs with the app's main
/// bundle), else `fallback` (unbundled `cargo run`). Install the result with
/// `kit_platform::identity::install` first thing in `main`.
pub fn bundle_identity(candidates: &[&'static AppIdentity], fallback: &'static AppIdentity) -> &'static AppIdentity {
    pick_identity(kit_platform::workspace::main_bundle_id().as_deref(), candidates, fallback)
}

/// [`bundle_identity`] for an explicit running bundle id.
pub fn pick_identity(
    running_bundle_id: Option<&str>,
    candidates: &[&'static AppIdentity],
    fallback: &'static AppIdentity,
) -> &'static AppIdentity {
    running_bundle_id
        .and_then(|id| candidates.iter().copied().find(|c| c.bundle_id == id))
        .unwrap_or(fallback)
}

#[cfg(test)]
mod tests {
    use super::*;

    static PROD: AppIdentity = AppIdentity { bundle_id: "dev.kslive.kit.mcp-tests", ..kit_platform::identity::TEST_IDENTITY };
    static DEV: AppIdentity =
        AppIdentity { bundle_id: "dev.kslive.kit.mcp-tests.dev", is_dev: true, ..kit_platform::identity::TEST_IDENTITY };

    #[test]
    fn picks_enclosing_bundle_else_fallback() {
        let c = [&PROD, &DEV];
        assert!(std::ptr::eq(pick_identity(Some("dev.kslive.kit.mcp-tests"), &c, &DEV), &PROD));
        assert!(std::ptr::eq(pick_identity(Some("dev.kslive.kit.mcp-tests.dev"), &c, &PROD), &DEV));
        assert!(std::ptr::eq(pick_identity(Some("com.example.other"), &c, &DEV), &DEV));
        assert!(std::ptr::eq(pick_identity(None, &c, &PROD), &PROD));
        // A test binary is unbundled (or bundled as something else): fallback.
        assert!(std::ptr::eq(bundle_identity(&c, &DEV), &DEV));
    }
}
