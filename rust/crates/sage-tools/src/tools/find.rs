//! search, find_by_date, links, tags, notes_with_tag (index-backed).

use chrono::NaiveDate;
use sage_vault::RelPath;
use sage_vault::search::{DateRange, DateSource, SearchMode, SearchQuery, dates};
use serde_json::json;

use super::{A, Done, R, Res};
use crate::ctx::ToolCtx;
use crate::resolve::{Want, resolve, resolve_folder, resolve_note};
use crate::specs::{DATE_LIMIT, LIST_LIMIT, LIST_MAX, SEARCH_LIMIT, SEARCH_MAX};
use crate::types::ToolError;
use crate::workspace::fmt_day;

fn shown(p: &RelPath) -> String {
    if p.is_root() { "/".into() } else { p.to_string() }
}

fn not_ready(ctx: &ToolCtx) -> &'static str {
    if ctx.index.ready() { "" } else { "\n(note: the search index is still being built; results may be incomplete)" }
}

/// Folder filter: explicit `path` (folder or note), else the chat's folder scope, else everything.
fn under(ctx: &ToolCtx, a: &A) -> Result<Option<RelPath>, ToolError> {
    match a.str("path") {
        Some(p) => {
            let r = resolve(ctx, p, Want::Any)?;
            Ok((!r.is_root()).then_some(r))
        }
        None => Ok(ctx.scope_folder()),
    }
}

fn parse_day(s: &str, ctx: &ToolCtx) -> Result<NaiveDate, ToolError> {
    NaiveDate::parse_from_str(s.trim(), "%Y-%m-%d")
        .ok()
        .or_else(|| dates::date_in_text(s))
        .or_else(|| DateRange::parse(s, ctx.now).map(|r| r.from))
        .ok_or_else(|| ToolError::invalid(format!("`{s}` is not a date"), "YYYY-MM-DD"))
}

pub fn search(ctx: &ToolCtx, a: &A) -> R {
    let query = a.str("query").unwrap_or_default().to_string();
    let under = under(ctx, a)?;
    let mode = match a.str("mode") {
        Some("regex") => SearchMode::Regex,
        Some("title") => SearchMode::Title,
        _ => SearchMode::Fts,
    };
    let mut q = SearchQuery::new(query.clone());
    q.mode = mode;
    q.under = under.clone();
    q.tags = a.strs("tags");
    q.date_from = a.str("date_from").map(|s| parse_day(s, ctx)).transpose()?;
    q.date_to = a.str("date_to").map(|s| parse_day(s, ctx)).transpose()?;
    q.offset = a.uint("offset").unwrap_or(0);
    q.limit = a.uint("limit").unwrap_or(SEARCH_LIMIT).clamp(1, SEARCH_MAX);
    q.tz_offset_secs = ctx.now.offset().local_minus_utc();
    let page = ctx.index.search(&q, ctx.cancel);
    if ctx.cancel.is_cancelled() {
        return Err(ToolError::Cancelled);
    }
    if let Some(e) = page.error {
        return Err(ToolError::invalid(e, "search(query: string, mode?: fts|regex|title, …)"));
    }
    let off = *ctx.now.offset();
    let where_ = under.as_ref().map(|u| format!(" in {u}")).unwrap_or_default();
    let mut text = format!("Search «{query}»{where_}: {} notes found", page.total);
    if page.partial_match {
        text.push_str(" (no note has all the words; these match some of them)");
    }
    if !page.hits.is_empty() {
        text.push_str(&format!(", showing {}–{}", q.offset + 1, q.offset + page.hits.len()));
    }
    text.push('.');
    for (i, h) in page.hits.iter().enumerate() {
        text.push_str(&format!("\n{}. [{}]({}) · {}\n   {}", q.offset + i + 1, h.title, h.path, fmt_day(h.modified, off), h.snippet));
    }
    let next = q.offset + page.hits.len();
    if page.has_more {
        text.push_str(&format!("\n… {} more — call search again with offset={next}", page.total - next));
    }
    if page.total == 0 && under.is_some() && a.str("path").is_none() {
        text.push_str("\nNothing in the chat scope; search the whole vault with path=\"/\".");
    }
    text.push_str(not_ready(ctx));
    let data = json!({
        "query": query, "path": under.as_ref().map(shown), "mode": format!("{mode:?}").to_lowercase(),
        "total": page.total, "offset": q.offset, "has_more": page.has_more, "partial_match": page.partial_match,
        "next_offset": if page.has_more { Some(next) } else { None },
        "hits": page.hits.iter().map(|h| json!({
            "path": h.path, "title": h.title, "snippet": h.snippet, "highlights": h.highlights,
            "score": h.score, "modified": fmt_day(h.modified, off),
        })).collect::<Vec<_>>(),
    });
    let mut d = Done::new(text, data);
    d.truncated = page.has_more;
    d.next_offset = page.has_more.then_some(next);
    Ok(Res::Done(d))
}

pub fn find_by_date(ctx: &ToolCtx, a: &A) -> R {
    let off = *ctx.now.offset();
    let range = match (a.str("date"), a.str("from"), a.str("to")) {
        (Some(d), _, _) => DateRange::parse(d, ctx.now).ok_or_else(|| {
            ToolError::invalid(format!("cannot understand the date `{d}`"), "date: 2026-12-11, 2026-11, yesterday, вчера, за ноябрь, last 7 days")
        })?,
        (None, Some(f), t) => {
            let from = parse_day(f, ctx)?;
            let to = t.map(|t| parse_day(t, ctx)).transpose()?.unwrap_or(ctx.now.date_naive());
            DateRange::new(from, to, off)
        }
        (None, None, Some(t)) => {
            let to = parse_day(t, ctx)?;
            DateRange::new(to, to, off)
        }
        (None, None, None) => return Err(ToolError::invalid("give `date` or `from`/`to`", "find_by_date(date?: string, from?: string, to?: string, path?: string)")),
    };
    let under = match a.str("path") {
        Some(p) => Some(resolve_folder(ctx, p)?).filter(|p| !p.is_root()),
        None => ctx.scope_folder(),
    };
    let hits = ctx.index.find_by_date(range, under.as_ref());
    let limit = a.uint("limit").unwrap_or(DATE_LIMIT).clamp(1, 200);
    let offset = a.uint("offset").unwrap_or(0).min(hits.len());
    let next = (offset + limit).min(hits.len());
    let page = &hits[offset..next];
    let where_ = under.as_ref().map(|u| format!(" in {u}")).unwrap_or_default();
    let mut text = format!("Notes dated {}{where_}: {}", range.label(), hits.len());
    for h in page {
        let src = match h.source {
            DateSource::Filename => "from name",
            DateSource::Frontmatter => "from frontmatter",
            DateSource::Modified => "modified",
        };
        text.push_str(&format!("\n📄 {} · {} ({src})", h.path, h.date));
    }
    if next < hits.len() {
        text.push_str(&format!("\n… {} more (continue with offset={next})", hits.len() - next));
    }
    if hits.is_empty() && under.is_some() && a.str("path").is_none() {
        text.push_str("\nNothing in the chat scope; try path=\"/\".");
    }
    text.push_str(not_ready(ctx));
    let data = json!({
        "from": range.from.to_string(), "to": range.to.to_string(), "path": under.as_ref().map(shown), "total": hits.len(),
        "offset": offset, "next_offset": (next < hits.len()).then_some(next), "has_more": next < hits.len(),
        "hits": page.iter().map(|h| json!({"path": h.path, "title": h.title, "date": h.date.to_string(), "source": h.source})).collect::<Vec<_>>(),
    });
    let mut d = Done::new(text, data);
    d.truncated = next < hits.len();
    d.next_offset = d.truncated.then_some(next);
    Ok(Res::Done(d))
}

pub fn links(ctx: &ToolCtx, a: &A) -> R {
    let note = resolve_note(ctx, a.str("path").unwrap_or_default())?;
    let l = ctx.index.links(&note);
    let mut text = format!("Links of {note}: {} outgoing, {} incoming.", l.outgoing.len(), l.incoming.len());
    for o in &l.outgoing {
        match &o.path {
            Some(p) => text.push_str(&format!("\n→ {p} (line {})", o.line)),
            None => text.push_str(&format!("\n→ {} (broken link, line {})", o.target, o.line)),
        }
    }
    for i in &l.incoming {
        text.push_str(&format!("\n← {} (line {})", i.from, i.line));
    }
    let data = json!({"path": note, "outgoing": l.outgoing, "incoming": l.incoming});
    Ok(Res::Done(Done::new(text, data)))
}

pub fn tags(ctx: &ToolCtx, a: &A) -> R {
    let under = match a.str("path") {
        Some(p) => Some(resolve_folder(ctx, p)?).filter(|p| !p.is_root()),
        None => None,
    };
    let all = ctx.index.tags(under.as_ref());
    let limit = a.uint("limit").unwrap_or(100).clamp(1, 500);
    let offset = a.uint("offset").unwrap_or(0).min(all.len());
    let next = (offset + limit).min(all.len());
    let page = &all[offset..next];
    let where_ = under.as_ref().map(|u| format!(" in {u}")).unwrap_or_default();
    let mut text = format!("Tags{where_}: {}", all.len());
    if !page.is_empty() {
        text.push('\n');
        text.push_str(&page.iter().map(|(t, n)| format!("#{t} ({n})")).collect::<Vec<_>>().join(", "));
    }
    if next < all.len() {
        text.push_str(&format!("\n… {} more (continue with offset={next})", all.len() - next));
    }
    let data = json!({
        "path": under.as_ref().map(shown), "total": all.len(), "offset": offset,
        "has_more": next < all.len(), "next_offset": (next < all.len()).then_some(next),
        "tags": page.iter().map(|(t, n)| json!({"tag": t, "notes": n})).collect::<Vec<_>>()
    });
    let mut d = Done::new(text, data);
    d.truncated = next < all.len();
    d.next_offset = d.truncated.then_some(next);
    Ok(Res::Done(d))
}

pub fn notes_with_tag(ctx: &ToolCtx, a: &A) -> R {
    let tag = a.str("tag").unwrap_or_default().trim_start_matches('#').to_string();
    let under = match a.str("path") {
        Some(p) => Some(resolve_folder(ctx, p)?).filter(|p| !p.is_root()),
        None => None,
    };
    let all: Vec<RelPath> = ctx.index.notes_with_tag(&tag).into_iter().filter(|p| under.as_ref().is_none_or(|u| p.starts_with(u))).collect();
    let offset = a.uint("offset").unwrap_or(0).min(all.len());
    let limit = a.uint("limit").unwrap_or(LIST_LIMIT).clamp(1, LIST_MAX);
    let page = &all[offset..(offset + limit).min(all.len())];
    let mut text = format!("Notes tagged #{tag}: {}", all.len());
    for p in page {
        text.push_str(&format!("\n📄 {p}"));
    }
    let end = offset + page.len();
    let has_more = end < all.len();
    if has_more {
        text.push_str(&format!("\n… {} more — offset={end}", all.len() - end));
    }
    let data = json!({"tag": tag, "path": under.as_ref().map(shown), "total": all.len(), "offset": offset, "has_more": has_more, "next_offset": has_more.then_some(end), "notes": page.iter().map(|p| json!({"path": p})).collect::<Vec<_>>()});
    let mut d = Done::new(text, data);
    d.truncated = has_more;
    d.next_offset = has_more.then_some(end);
    Ok(Res::Done(d))
}
