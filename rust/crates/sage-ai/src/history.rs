//! Multi-turn history for the model (specs/02 R3, specs/06 §6.5): real messages (user / assistant +
//! tool calls / tool results), bounded by a token budget that keeps the MOST RECENT turns, plus the
//! compaction plan (summary of the oldest turns once the context is ≥ 80 % full).

use crate::provider::{ChatMsg, MsgRole};
use crate::sessions::{Attachment, Message, Role};
use crate::tokens;

/// Tool results of turns older than the last [`FULL_TURNS`] are cut to this many chars.
const OLD_TOOL_CHARS: usize = 600;
const FULL_TURNS: usize = 2;
/// Max transcript chars sent to the summarizer (the newest part of the range wins).
const SUMMARY_INPUT_CHARS: usize = 16_000;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct History {
    pub msgs: Vec<ChatMsg>,
    /// Latest compaction summary (goes into the system prompt).
    pub summary: Option<String>,
    /// Turns left out by the budget (oldest first).
    pub dropped_turns: usize,
    pub tokens: usize,
}

/// Latest `Summary` part → (messages it covers from the session start, text).
pub fn latest_summary(messages: &[Message]) -> Option<(usize, String)> {
    messages.iter().rev().find_map(|m| m.summary().map(|(n, t)| (n as usize, t.to_string())))
}

/// User message content as the model sees it (quotes travel with their message, specs/06 §6.4).
pub fn user_content(m: &Message) -> String {
    let mut s = m.text.clone();
    for a in &m.attachments {
        if let Attachment::Quote { note, lines, text } = a {
            s.push_str(&format!("\n\n[Quote from {} lines {}–{}]\n", note.as_str(), lines.0, lines.1));
            for l in text.lines() {
                s.push_str("> ");
                s.push_str(l);
                s.push('\n');
            }
        }
    }
    s
}

/// Messages grouped into turns (a user message + the assistant messages after it), from `from`.
fn turns(messages: &[Message], from: usize) -> Vec<Vec<&Message>> {
    let mut out: Vec<Vec<&Message>> = Vec::new();
    for m in messages.iter().skip(from) {
        if m.role == Role::User || out.is_empty() {
            out.push(vec![m]);
        } else {
            out.last_mut().unwrap().push(m);
        }
    }
    out
}

fn cut(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut t: String = s.chars().take(max).collect();
    t.push_str("\n… (older tool output shortened)");
    t
}

fn turn_msgs(turn: &[&Message], full: bool) -> Vec<ChatMsg> {
    let mut out = Vec::new();
    for m in turn {
        match m.role {
            Role::User => out.push(ChatMsg::user(user_content(m))),
            Role::Assistant => {
                for w in &m.wire {
                    let mut w = w.clone();
                    if !full && w.role == MsgRole::Tool {
                        w.content = cut(&w.content, OLD_TOOL_CHARS);
                    }
                    w.reasoning = None;
                    out.push(w);
                }
                let text = m.text.trim();
                if !text.is_empty() {
                    out.push(ChatMsg::assistant(text));
                }
            }
        }
    }
    out
}

/// History for a request: messages after the latest summary, most recent turns first within `budget`.
pub fn build(messages: &[Message], budget: usize) -> History {
    let (from, summary) = match latest_summary(messages) {
        Some((n, t)) => (n.min(messages.len()), Some(t)),
        None => (0, None),
    };
    build_from(messages, from, summary, budget)
}

/// [`build`] with an explicit summary boundary (a compaction that happened in the current turn).
pub fn build_from(messages: &[Message], from: usize, summary: Option<String>, budget: usize) -> History {
    let from = from.min(messages.len());
    let ts = turns(messages, from);
    let n = ts.len();
    let mut kept: Vec<Vec<ChatMsg>> = Vec::new();
    let mut used = 0usize;
    let mut dropped = 0usize;
    for (i, t) in ts.iter().enumerate().rev() {
        let full = n - i <= FULL_TURNS;
        let msgs = turn_msgs(t, full);
        let cost = tokens::estimate_msgs(&msgs);
        if used + cost > budget && !kept.is_empty() {
            dropped = i + 1;
            break;
        }
        if used + cost > budget {
            // The newest turn alone is over budget: keep it with every tool output shortened.
            let short = turn_msgs(t, false);
            let c = tokens::estimate_msgs(&short);
            if c > budget {
                dropped = i + 1;
                break;
            }
            used += c;
            kept.push(short);
            continue;
        }
        used += cost;
        kept.push(msgs);
    }
    kept.reverse();
    History { msgs: kept.into_iter().flatten().collect(), summary, dropped_turns: dropped, tokens: used }
}

/// Tokens of the whole un-summarized history (context meter / compaction trigger).
pub fn full_tokens(messages: &[Message]) -> usize {
    let from = latest_summary(messages).map(|(n, _)| n.min(messages.len())).unwrap_or(0);
    let mut t: usize = turns(messages, from).iter().map(|t| tokens::estimate_msgs(&turn_msgs(t, true))).sum();
    if let Some((_, s)) = latest_summary(messages) {
        t += tokens::estimate(&s);
    }
    t
}

/// Compaction plan: summarize `messages[from..split]` and keep `messages[split..]` verbatim, where
/// `split` is a turn start and the kept part fits `keep_tokens`. None when < 2 messages would be summarized.
pub fn compaction_split(messages: &[Message], keep_tokens: usize) -> Option<(usize, usize)> {
    let from = latest_summary(messages).map(|(n, _)| n.min(messages.len())).unwrap_or(0);
    let mut starts: Vec<usize> = Vec::new();
    for (i, m) in messages.iter().enumerate().skip(from) {
        if m.role == Role::User || i == from {
            starts.push(i);
        }
    }
    let mut split = messages.len();
    let mut kept = 0usize;
    for &s in starts.iter().rev() {
        let end = starts.iter().find(|&&x| x > s).copied().unwrap_or(messages.len());
        let refs: Vec<&Message> = messages[s..end].iter().collect();
        let cost = tokens::estimate_msgs(&turn_msgs(&refs, true));
        if kept + cost > keep_tokens {
            break;
        }
        kept += cost;
        split = s;
    }
    // Always summarize at least the oldest turn when the newest turns alone fill the window.
    if split == from {
        split = starts.get(1).copied().unwrap_or(messages.len());
    }
    if split.saturating_sub(from) < 2 { None } else { Some((from, split)) }
}

/// Plain transcript of `messages[from..split]` (+ previous summary) for the summarizer.
pub fn summary_input(messages: &[Message], from: usize, split: usize) -> String {
    let mut s = String::new();
    if let Some((_, prev)) = latest_summary(messages) {
        s.push_str("Earlier summary:\n");
        s.push_str(&prev);
        s.push_str("\n\n");
    }
    for m in &messages[from..split] {
        let who = if m.role == Role::User { "User" } else { "Sage" };
        let text = if m.role == Role::User { user_content(m) } else { m.text.clone() };
        if text.trim().is_empty() {
            continue;
        }
        s.push_str(who);
        s.push_str(": ");
        s.push_str(text.trim());
        s.push('\n');
    }
    let n = s.chars().count();
    if n > SUMMARY_INPUT_CHARS { s.chars().skip(n - SUMMARY_INPUT_CHARS).collect() } else { s }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::Part;

    fn convo(n: usize, len: usize) -> Vec<Message> {
        let mut v = Vec::new();
        for i in 0..n {
            v.push(Message::user(format!("q{i} {}", "x".repeat(len)), vec![]));
            let mut a = Message::assistant();
            a.text = format!("a{i} {}", "y".repeat(len));
            v.push(a);
        }
        v
    }

    #[test]
    fn keeps_most_recent_turns_under_budget() {
        let m = convo(50, 400); // ≈ 100 tokens per message
        let h = build(&m, 1000);
        assert!(h.tokens <= 1000);
        assert!(h.dropped_turns > 0);
        // The newest answer is always present, in order, last.
        assert!(h.msgs.last().unwrap().content.starts_with("a49 "));
        assert!(h.msgs.iter().any(|x| x.content.starts_with("q49 ")));
        assert!(!h.msgs.iter().any(|x| x.content.starts_with("q0 ")));
        // Real alternating messages, not a flattened system string.
        assert_eq!(h.msgs[0].role, MsgRole::User);
    }

    #[test]
    fn summary_boundary_respected() {
        let mut m = convo(10, 10);
        m[13].parts.push(Part::Summary { compacted: 12, text: "• earlier facts".into() });
        let h = build(&m, 100_000);
        assert_eq!(h.summary.as_deref(), Some("• earlier facts"));
        assert!(h.msgs[0].content.starts_with("q6 "));
    }

    #[test]
    fn compaction_split_keeps_recent_turns() {
        let m = convo(30, 400);
        let (from, split) = compaction_split(&m, 1200).unwrap();
        assert_eq!(from, 0);
        assert_eq!(m[split].role, Role::User);
        assert!(split >= 2 && split < m.len());
        let input = summary_input(&m, from, split);
        assert!(input.starts_with("User: q") || input.contains("Sage: a"));
    }
}
