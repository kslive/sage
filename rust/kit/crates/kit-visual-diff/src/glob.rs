//! Case-name filters (`--cases`).

/// `*` / `?` wildcard match; `pats` is a comma-separated list (any match wins).
pub fn matches(pats: &str, name: &str) -> bool {
    fn one(p: &[u8], s: &[u8]) -> bool {
        let (mut pi, mut si, mut star, mut mark) = (0, 0, None, 0);
        while si < s.len() {
            if pi < p.len() && (p[pi] == b'?' || p[pi] == s[si]) {
                pi += 1;
                si += 1;
            } else if pi < p.len() && p[pi] == b'*' {
                star = Some(pi);
                pi += 1;
                mark = si;
            } else if let Some(sp) = star {
                pi = sp + 1;
                mark += 1;
                si = mark;
            } else {
                return false;
            }
        }
        p[pi..].iter().all(|&c| c == b'*')
    }
    pats.split(',').map(str::trim).filter(|p| !p.is_empty()).any(|p| one(p.as_bytes(), name.as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::matches;

    #[test]
    fn glob_matching() {
        assert!(matches("*", "anything"));
        assert!(matches("text_*", "text_wrap_ru"));
        assert!(!matches("text_*", "shape_fill"));
        assert!(matches("ds_*_dark,shadow_?ard", "shadow_card"));
        assert!(matches("*_light", "ds_toggle_on_light"));
        assert!(!matches("", "x"));
    }
}
