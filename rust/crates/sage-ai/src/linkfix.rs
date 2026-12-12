//! Streaming repair of vault links in visible answer text: a markdown link target that names no existing
//! note/folder but matches exactly ONE vault path up to spacing, `%20` encoding, case, Unicode normalization,
//! brackets and dashes (small models copy odd names like «Ideas- Board» as «Ideas-Board», or «Plan (draft)» as
//! «Plan - draft» because parentheses end a markdown link) is rewritten to that path, so chat links always open
//! the note the model cited. Anything else is left untouched: no fuzzy guessing, an invented name stays invented
//! (and visible as such).

use std::collections::HashMap;
use std::sync::Arc;

use sage_vault::{RelPath, TreeSnapshot, Vault};
use unicode_normalization::UnicodeNormalization;

/// A link target longer than this is not held back any further (streaming latency bound).
const MAX_TARGET: usize = 600;

pub(crate) struct LinkFixer {
    vault: Vault,
    cwd: RelPath,
    pending: String,
    snap: Option<Arc<TreeSnapshot>>,
    /// Folded path → the unique real path (`None` = several paths fold to the same key).
    index: Option<HashMap<String, Option<String>>>,
}

fn fold(s: &str) -> String {
    s.nfc().filter(|c| !c.is_whitespace() && !matches!(c, '(' | ')' | '[' | ']' | '-' | '–' | '—' | '%')).flat_map(char::to_lowercase).collect()
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && let Some(v) = s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| s.to_string())
}

/// End (byte index of the closing `)`) of a link target starting at `s[0]`; `<…>` targets and one level
/// of balanced parentheses (file names like «План (черновик).md»). `None` = not closed yet / not a target.
fn target_end(s: &str) -> Option<Result<usize, ()>> {
    if let Some(rest) = s.strip_prefix('<') {
        return match rest.find(['>', '\n']) {
            Some(j) if rest[j..].starts_with('>') => {
                if rest[j + 1..].starts_with(')') {
                    Some(Ok(j + 2))
                } else if rest.len() > j + 1 {
                    Some(Err(()))
                } else {
                    None
                }
            }
            Some(_) => Some(Err(())),
            None => None,
        };
    }
    let mut depth = 0usize;
    for (i, c) in s.char_indices() {
        match c {
            '\n' => return Some(Err(())),
            '(' => depth += 1,
            ')' if depth == 0 => return Some(Ok(i)),
            ')' => depth -= 1,
            _ => {}
        }
    }
    None
}

impl LinkFixer {
    pub(crate) fn new(vault: Vault, cwd: RelPath) -> LinkFixer {
        LinkFixer { vault, cwd, pending: String::new(), snap: None, index: None }
    }

    /// Text that can be shown now (an unfinished link target is held back until its `)`).
    pub(crate) fn push(&mut self, chunk: &str) -> String {
        self.pending.push_str(chunk);
        let mut out = String::new();
        loop {
            let Some(i) = self.pending.find("](") else {
                // A link may still start right after a trailing `]`.
                let cut = self.pending.len() - usize::from(self.pending.ends_with(']'));
                out.extend(self.pending.drain(..cut));
                return out;
            };
            let start = i + 2;
            match target_end(&self.pending[start..]) {
                Some(Ok(j)) => {
                    let target = self.pending[start..start + j].to_string();
                    out.extend(self.pending.drain(..start));
                    out.push_str(&self.fix(&target));
                    self.pending.drain(..j);
                }
                Some(Err(())) => out.extend(self.pending.drain(..start)),
                None if self.pending.len() - start > MAX_TARGET => out.extend(self.pending.drain(..start)),
                None => {
                    out.extend(self.pending.drain(..i));
                    return out;
                }
            }
        }
    }

    pub(crate) fn finish(&mut self) -> String {
        std::mem::take(&mut self.pending)
    }

    fn snapshot(&mut self) -> Arc<TreeSnapshot> {
        self.snap.get_or_insert_with(|| self.vault.snapshot()).clone()
    }

    fn exists(snap: &TreeSnapshot, p: &str) -> bool {
        RelPath::new(p).is_ok_and(|r| snap.find(&r).is_some())
    }

    /// The target as written, or the unique real path it folds to.
    fn fix(&mut self, target: &str) -> String {
        let (angle, inner) = match target.strip_prefix('<').and_then(|t| t.strip_suffix('>')) {
            Some(t) => (true, t),
            None => (false, target),
        };
        if inner.contains("://") || inner.starts_with('#') || inner.starts_with("mailto:") {
            return target.to_string();
        }
        let decoded = percent_decode(inner.trim());
        let folder = decoded.ends_with('/');
        let p = decoded.trim_start_matches("./").trim_matches('/');
        if p.is_empty() {
            return target.to_string();
        }
        let snap = self.snapshot();
        let in_cwd = if self.cwd.is_root() { p.to_string() } else { format!("{}/{p}", self.cwd.as_str()) };
        let candidates = [p.to_string(), format!("{p}.md"), in_cwd.clone(), format!("{in_cwd}.md")];
        if candidates.iter().any(|c| Self::exists(&snap, c)) {
            return target.to_string();
        }
        // Some providers prefix vault-relative paths with "vault/" or the vault's own
        // basename. Never erase a real directory, or match a missing target by its basename.
        if let Some((head, tail)) = p.split_once('/')
            && (head.eq_ignore_ascii_case("vault") || self.vault.root().file_name().is_some_and(|s| s == head))
            && !Self::exists(&snap, head)
            && !Self::exists(&snap, &format!("{}/{head}", self.cwd.as_str()))
            && Self::exists(&snap, tail)
            && let Some((_, raw)) = inner.trim().trim_start_matches('/').split_once('/')
        {
            return if angle { format!("<{raw}>") } else { raw.to_owned() };
        }
        let index = self.index.get_or_insert_with(|| {
            let mut m: HashMap<String, Option<String>> = HashMap::new();
            for (_, n) in snap.nodes().filter(|(id, _)| *id != snap.root) {
                m.entry(fold(n.path.as_str())).and_modify(|v| *v = None).or_insert_with(|| Some(n.path.as_str().to_string()));
            }
            m
        });
        let Some(real) = candidates.iter().find_map(|c| index.get(&fold(c)).cloned().flatten()) else {
            return target.to_string();
        };
        let real = if folder { format!("{real}/") } else { real };
        if angle {
            format!("<{real}>")
        } else if inner.contains("%20") {
            real.replace(' ', "%20")
        } else {
            real
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sage_vault::{TrashPolicy, VaultOptions};
    use std::time::Duration;

    fn vault() -> (tempfile::TempDir, Vault) {
        let d = tempfile::tempdir().unwrap();
        let w = d.path().join("v/Work/W/Meetings/20.11.2026");
        std::fs::create_dir_all(&w).unwrap();
        std::fs::write(w.join("MEETING Ideas- Board-Process.md"), "x").unwrap();
        std::fs::write(d.path().join("v/Work/План (черновик).md"), "x").unwrap();
        let v = Vault::open_with(&d.path().join("v"), VaultOptions { watch: false, trash: TrashPolicy::Dir(d.path().join("t")) }).unwrap();
        assert!(v.wait_ready(Duration::from_secs(10)));
        (d, v)
    }

    fn run(v: &Vault, cwd: &str, chunks: &[&str]) -> String {
        let mut f = LinkFixer::new(v.clone(), RelPath::new(cwd).unwrap());
        let mut s: String = chunks.iter().map(|c| f.push(c)).collect();
        s.push_str(&f.finish());
        s
    }

    #[test]
    fn vault_prefix_is_only_removed_for_a_real_exact_target() {
        let (dir, v) = vault();
        let link = "[w](vault/Work/W/)";
        assert_eq!(run(&v, "", &["[w](vault/","Work/W/)"]), "[w](Work/W/)");
        assert_eq!(run(&v, "", &["[x](vault/None.md)"]), "[x](vault/None.md)");
        std::fs::create_dir_all(dir.path().join("v/vault/Work/W")).unwrap();
        v.refresh();
        assert_eq!(run(&v, "", &[link]),link);
    }

    #[test]
    fn repairs_spacing_and_encoding_only_to_a_unique_existing_path() {
        let (_d, v) = vault();
        let fixed = run(&v, "", &["1. [M](Work/W/Meetings/20.11.2026/MEETING%20Ideas-", "Board-Process.md) — ok"]);
        assert_eq!(fixed, "1. [M](Work/W/Meetings/20.11.2026/MEETING%20Ideas-%20Board-Process.md) — ok");
        // Existing targets, parentheses in names, folders, cwd-relative and invented names stay as written.
        let text = "[П](Work/План (черновик).md) [W](Work/W/) [m](Meetings/) [x](Work/Нет такой.md) [u](https://a.b/c)";
        assert_eq!(run(&v, "Work/W", &[text]), text);
        assert_eq!(run(&v, "", &["[d](<work/w/meetings/>)"]), "[d](<Work/W/Meetings/>)");
        // Brackets/dashes dropped by the model still name exactly one note.
        assert_eq!(run(&v, "", &["[П](Work/План - черновик.md)"]), "[П](Work/План (черновик).md)");
        // Plain text with brackets streams through unchanged.
        assert_eq!(run(&v, "", &["a ]", "( b ] c"]), "a ]( b ] c");
    }
}
