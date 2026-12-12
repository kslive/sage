//! `SageImageSchemeHandler` (`WebEditorView.swift:93-128`): serves the note's local images to the web
//! view as `sageimg://local/<percent-encoded absolute path>` (index.html is loaded from the bundle, so
//! relative `assets/…` would not resolve). 2.0 (ARCHITECTURE §6.12): paths outside the vault are
//! refused, files larger than 256 KB are read off the main thread.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use kit_ui::appkit::{SchemeHandlerFn, SchemeResponder};

pub const SCHEME: &str = "sageimg";
pub const PREFIX: &str = "sageimg://local/";
/// Reads above this size run on a worker thread.
pub const MAIN_READ_LIMIT: u64 = 256 * 1024;
/// `NSError(domain: "sageimg", code: 404)` / `-1`.
pub const NOT_FOUND: i64 = 404;
pub const BAD_URL: i64 = -1;

/// The 1.1.0 MIME table (`mime(for:)`).
pub fn mime_for(ext: &str) -> &'static str {
    match ext.to_ascii_lowercase().as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "heic" => "image/heic",
        _ => "application/octet-stream",
    }
}

/// Absolute path of a `sageimg://local/…` URL (percent-decoded like `removingPercentEncoding`, the raw
/// string when decoding fails). None for another prefix or an empty path.
pub fn decode_url(url: &str) -> Option<PathBuf> {
    let encoded = url.strip_prefix(PREFIX)?;
    let path = sage_core::text::removing_percent_encoding(encoded).unwrap_or_else(|| encoded.to_owned());
    (!path.is_empty()).then(|| PathBuf::from(path))
}

/// Resolves symlinks and requires the file to live under the (canonical) vault root.
pub fn resolve_inside(path: &Path, vault_root: &Path) -> Option<PathBuf> {
    let canon = path.canonicalize().ok()?;
    (canon.starts_with(vault_root) && canon.is_file()).then_some(canon)
}

/// What a request should do (pure part, testable without WebKit).
#[derive(Debug, PartialEq, Eq)]
pub enum Plan {
    Fail(i64),
    /// Small file: read inline (main).
    ReadNow { path: PathBuf, mime: &'static str },
    /// Large file: read on a worker.
    ReadOffMain { path: PathBuf, mime: &'static str },
}

pub fn plan(url: &str, vault_root: Option<&Path>) -> Plan {
    let Some(path) = decode_url(url) else {
        return if url.starts_with(PREFIX) { Plan::Fail(NOT_FOUND) } else { Plan::Fail(BAD_URL) };
    };
    let Some(root) = vault_root else { return Plan::Fail(NOT_FOUND) };
    let Some(path) = resolve_inside(&path, root) else { return Plan::Fail(NOT_FOUND) };
    let mime = mime_for(path.extension().and_then(|e| e.to_str()).unwrap_or(""));
    let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    if size > MAIN_READ_LIMIT { Plan::ReadOffMain { path, mime } } else { Plan::ReadNow { path, mime } }
}

fn read_and_respond(path: &Path, mime: &str, r: SchemeResponder) {
    if r.is_cancelled() {
        return;
    }
    match std::fs::read(path) {
        Ok(bytes) => r.respond(mime, bytes),
        Err(_) => r.fail(NOT_FOUND),
    }
}

/// The handler registered on the shared web view; `vault_root` follows the open vault.
pub fn handler(vault_root: Rc<RefCell<Option<PathBuf>>>) -> SchemeHandlerFn {
    Rc::new(move |url: &str, r: SchemeResponder| {
        let root = vault_root.borrow().clone();
        match plan(url, root.as_deref()) {
            Plan::Fail(code) => r.fail(code),
            Plan::ReadNow { path, mime } => read_and_respond(&path, mime, r),
            Plan::ReadOffMain { path, mime } => {
                let spawned = std::thread::Builder::new().name("sage-editor-img".into()).spawn(move || read_and_respond(&path, mime, r));
                if spawned.is_err() {
                    kit_platform::log::Logger::new("editor").error("image read thread failed to start");
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mime_table_matches_1_1_0() {
        assert_eq!(mime_for("PNG"), "image/png");
        assert_eq!(mime_for("jpeg"), "image/jpeg");
        assert_eq!(mime_for("JPG"), "image/jpeg");
        assert_eq!(mime_for("gif"), "image/gif");
        assert_eq!(mime_for("webp"), "image/webp");
        assert_eq!(mime_for("svg"), "image/svg+xml");
        assert_eq!(mime_for("heic"), "image/heic");
        assert_eq!(mime_for("bmp"), "application/octet-stream");
    }

    #[test]
    fn decodes_js_encode_uri_component() {
        // core.js imgSrcToScheme: "sageimg://local/" + encodeURIComponent(abs)
        let url = "sageimg://local/%2FUsers%2Fme%2F%D0%97%D0%B0%D0%BC%D0%B5%D1%82%D0%BA%D0%B8%2Fassets%2Fimage%201.png";
        assert_eq!(decode_url(url).unwrap(), PathBuf::from("/Users/me/Заметки/assets/image 1.png"));
        assert_eq!(decode_url("sageimg://local/"), None);
        assert_eq!(decode_url("https://x/y.png"), None);
    }

    #[test]
    fn plans_reads_and_refuses_outside_the_vault() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let vault = root.join("vault");
        std::fs::create_dir_all(vault.join("assets")).unwrap();
        std::fs::write(vault.join("assets/small.png"), [1u8; 10]).unwrap();
        std::fs::write(vault.join("assets/big.jpg"), vec![0u8; 300 * 1024]).unwrap();
        std::fs::write(root.join("secret.png"), [2u8; 4]).unwrap();
        std::os::unix::fs::symlink(root.join("secret.png"), vault.join("assets/link.png")).unwrap();
        let url = |p: &Path| format!("{PREFIX}{}", p.to_str().unwrap().replace(' ', "%20"));

        assert_eq!(
            plan(&url(&vault.join("assets/small.png")), Some(&vault)),
            Plan::ReadNow { path: vault.join("assets/small.png"), mime: "image/png" }
        );
        assert_eq!(
            plan(&url(&vault.join("assets/big.jpg")), Some(&vault)),
            Plan::ReadOffMain { path: vault.join("assets/big.jpg"), mime: "image/jpeg" }
        );
        assert_eq!(plan(&url(&root.join("secret.png")), Some(&vault)), Plan::Fail(NOT_FOUND));
        assert_eq!(plan(&url(&vault.join("assets/link.png")), Some(&vault)), Plan::Fail(NOT_FOUND), "symlink escaping the vault");
        assert_eq!(plan(&url(&vault.join("assets/../../secret.png")), Some(&vault)), Plan::Fail(NOT_FOUND));
        assert_eq!(plan(&url(&vault.join("assets/missing.png")), Some(&vault)), Plan::Fail(NOT_FOUND));
        assert_eq!(plan(&url(&vault.join("assets/small.png")), None), Plan::Fail(NOT_FOUND));
        assert_eq!(plan("other://x", Some(&vault)), Plan::Fail(BAD_URL));
    }
}
