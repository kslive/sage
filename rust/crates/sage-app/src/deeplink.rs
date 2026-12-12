//! Deep link `<scheme>://open?path=<file>[&root=<dir>]` (`SageApp.swift:97-135`; specs/05 §5.7). Prod
//! registers `sage`, the dev flavor `sage-rs` (never `sage`, so it can't steal the installed app's links).
//! Rules: only an existing file opens; inside the current vault → select + editor; outside → switch the
//! vault to `root` when it is an existing directory containing the file, else to the file's folder, and
//! open the file after the switch. The filesystem checks run off the main thread.

use std::path::{Component, Path, PathBuf};

/// Parsed `open` link.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenLink {
    pub path: String,
    pub root: Option<String>,
}

/// What to do with a validated link.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// The file is inside the current vault.
    OpenInVault(PathBuf),
    /// Switch the vault to `root`, then open `file`.
    SwitchVault { file: PathBuf, root: PathBuf },
}

fn hex(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// `URLComponents.queryItems` value decoding: `%XX` → bytes (UTF-8), `+` kept as is.
pub fn percent_decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let (h, l) = (b.get(i + 1).copied().and_then(hex)?, b.get(i + 2).copied().and_then(hex)?);
            out.push(h * 16 + l);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// `url.scheme == <scheme>`, host `open`, first `path` item (and first `root` item).
pub fn parse(url: &str, scheme: &str) -> Option<OpenLink> {
    let (s, rest) = url.split_once("://")?;
    if !s.eq_ignore_ascii_case(scheme) {
        return None;
    }
    let (host_path, query) = rest.split_once('?').unwrap_or((rest, ""));
    let query = query.split('#').next().unwrap_or("");
    let host = host_path.split('/').next().unwrap_or("");
    if host != "open" {
        return None;
    }
    let mut path = None;
    let mut root = None;
    for item in query.split('&').filter(|i| !i.is_empty()) {
        let (k, v) = item.split_once('=').unwrap_or((item, ""));
        let (Some(k), Some(v)) = (percent_decode(k), percent_decode(v)) else { continue };
        match k.as_str() {
            "path" if path.is_none() => path = Some(v),
            "root" if root.is_none() => root = Some(v),
            _ => {}
        }
    }
    Some(OpenLink { path: path?, root })
}

/// `URL.standardizedFileURL.path`: resolves `.`/`..` lexically (no symlinks).
pub fn standardize(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Decides the action (blocking: `fileExists` checks). `vault_root` = the open vault's root.
pub fn resolve(link: &OpenLink, vault_root: Option<&Path>) -> Option<Action> {
    if link.path.is_empty() || !Path::new(&link.path).exists() {
        return None;
    }
    let file = standardize(Path::new(&link.path));
    let in_vault = vault_root.is_some_and(|r| {
        let r = standardize(r);
        !r.as_os_str().is_empty() && (file == r || file.starts_with(&r))
    });
    if in_vault {
        return Some(Action::OpenInVault(file));
    }
    let parent = file.parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("/"));
    let root = link
        .root
        .as_deref()
        .map(|r| standardize(Path::new(r)))
        .filter(|r| r.is_dir() && file.starts_with(r) && file != *r)
        .unwrap_or(parent);
    Some(Action::SwitchVault { file, root })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_open_links_of_the_flavor_scheme_only() {
        let l = parse("sage://open?path=%2FUsers%2Fme%2FV%2Fa%20b.md&root=%2FUsers%2Fme%2FV", "sage").unwrap();
        assert_eq!(l.path, "/Users/me/V/a b.md");
        assert_eq!(l.root.as_deref(), Some("/Users/me/V"));
        assert_eq!(parse("sage://open?path=/x.md", "sage-rs"), None);
        assert_eq!(parse("sage://other?path=/x.md", "sage"), None);
        assert_eq!(parse("sage://open?root=/x", "sage"), None);
        assert_eq!(parse("sage-rs://open?path=/x.md", "sage-rs").unwrap().path, "/x.md");
        // Cyrillic, first item wins.
        assert_eq!(parse("sage://open?path=%D0%B9.md&path=/b", "sage").unwrap().path, "й.md");
    }

    #[test]
    fn resolves_in_vault_and_external_roots() {
        let d = tempfile::tempdir().unwrap();
        let v = d.path().join("V");
        std::fs::create_dir_all(v.join("2026-01-02")).unwrap();
        let f = v.join("2026-01-02/meeting.md");
        std::fs::write(&f, "x").unwrap();
        let link = |root: Option<&Path>| OpenLink { path: f.to_string_lossy().into(), root: root.map(|r| r.to_string_lossy().into()) };
        assert_eq!(resolve(&link(None), Some(&v)), Some(Action::OpenInVault(f.clone())));
        // Outside the current vault: valid root wins, else the file's folder.
        let other = d.path().join("Other");
        std::fs::create_dir_all(&other).unwrap();
        assert_eq!(resolve(&link(Some(&v)), Some(&other)), Some(Action::SwitchVault { file: f.clone(), root: v.clone() }));
        assert_eq!(
            resolve(&link(Some(&other)), Some(&other)),
            Some(Action::SwitchVault { file: f.clone(), root: v.join("2026-01-02") })
        );
        assert_eq!(resolve(&link(None), None), Some(Action::SwitchVault { file: f.clone(), root: v.join("2026-01-02") }));
        // Missing file → nothing.
        assert_eq!(resolve(&OpenLink { path: "/nope/x.md".into(), root: None }, Some(&v)), None);
    }

    #[test]
    fn standardize_is_lexical() {
        assert_eq!(standardize(Path::new("/a/b/../c/./d.md")), PathBuf::from("/a/c/d.md"));
    }
}
