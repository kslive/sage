//! Compact unified diff for change cards.

use similar::{ChangeTag, TextDiff};

use crate::types::{DiffKind, DiffLine, DiffPreview};

/// Max lines kept in a preview (the UI collapses to 12, expands to all kept lines).
pub const PREVIEW_MAX_LINES: usize = 400;

/// Unified diff `before` → `after` with 2 lines of context.
pub fn preview(before: &str, after: &str) -> DiffPreview {
    let diff = TextDiff::from_lines(before, after);
    let mut lines = Vec::new();
    let (mut added, mut removed, mut total) = (0u32, 0u32, 0u32);
    for group in diff.grouped_ops(2) {
        let (Some(first), Some(last)) = (group.first(), group.last()) else { continue };
        let (o, n) = (first.old_range(), first.new_range());
        let (o2, n2) = (last.old_range(), last.new_range());
        total += 1;
        if lines.len() < PREVIEW_MAX_LINES {
            lines.push(DiffLine {
                kind: DiffKind::Hunk,
                text: format!("@@ -{},{} +{},{} @@", o.start + 1, o2.end - o.start, n.start + 1, n2.end - n.start),
            });
        }
        for op in &group {
            for change in diff.iter_changes(op) {
                let kind = match change.tag() {
                    ChangeTag::Equal => DiffKind::Context,
                    ChangeTag::Insert => {
                        added += 1;
                        DiffKind::Added
                    }
                    ChangeTag::Delete => {
                        removed += 1;
                        DiffKind::Removed
                    }
                };
                total += 1;
                if lines.len() < PREVIEW_MAX_LINES {
                    let text = change.value().strip_suffix('\n').unwrap_or(change.value());
                    lines.push(DiffLine { kind, text: text.strip_suffix('\r').unwrap_or(text).to_string() });
                }
            }
        }
    }
    DiffPreview { truncated: (total as usize) > lines.len(), lines, added, removed, total_lines: total }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_and_hunks() {
        let p = preview("a\nb\nc\nd\n", "a\nB\nc\nd\ne\n");
        assert_eq!((p.added, p.removed), (2, 1));
        assert_eq!(p.lines[0].kind, DiffKind::Hunk);
        assert!(p.lines.iter().any(|l| l.kind == DiffKind::Added && l.text == "B"));
        assert!(!p.truncated);
        let created = preview("", "x\ny\n");
        assert_eq!((created.added, created.removed), (2, 0));
    }
}
