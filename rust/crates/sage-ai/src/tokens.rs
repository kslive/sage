//! Token estimates for budgets (history window, compaction at 80 %, context meter). Engines expose no
//! tokenizer to the runtime, so this is a script-aware character heuristic calibrated on the Qwen /
//! DeepSeek BPEs: ≈ 4 Latin chars, ≈ 2.5 Cyrillic chars, ≈ 1.5 other chars per token (rounded up),
//! plus a small per-message overhead for role/template markers.

use crate::provider::ChatMsg;

/// Template overhead per message (role markers, separators).
pub const MESSAGE_OVERHEAD: usize = 4;

pub fn estimate(text: &str) -> usize {
    let (mut ascii, mut cyr, mut other) = (0usize, 0usize, 0usize);
    for c in text.chars() {
        if c.is_ascii() {
            ascii += 1;
        } else if ('\u{0400}'..='\u{04FF}').contains(&c) {
            cyr += 1;
        } else {
            other += 1;
        }
    }
    // tokens = ascii/4 + cyr/2.5 + other/1.5, in tenths to stay integral.
    (ascii * 25 + cyr * 40 + other * 67).div_ceil(100)
}

pub fn estimate_msg(m: &ChatMsg) -> usize {
    let mut n = MESSAGE_OVERHEAD + estimate(&m.content);
    for c in &m.tool_calls {
        n += estimate(&c.name) + estimate(&c.args.to_string()) + MESSAGE_OVERHEAD;
    }
    if let Some(r) = &m.reasoning {
        n += estimate(r);
    }
    n
}

pub fn estimate_msgs(ms: &[ChatMsg]) -> usize {
    ms.iter().map(estimate_msg).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scripts_weighted() {
        assert_eq!(estimate(""), 0);
        assert_eq!(estimate("abcd"), 1);
        assert_eq!(estimate(&"a".repeat(400)), 100);
        assert_eq!(estimate(&"я".repeat(250)), 100);
        assert!(estimate("встреча в понедельник") > estimate("meeting on monday"));
    }
}
