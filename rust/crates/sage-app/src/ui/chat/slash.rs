//! Slash commands of the composer (specs/06 §7): `/новая /сжать /кратко /найти … /сегодня /вчера /заметка
//! /область /модель` with English aliases. Typing `/` at the start of the composer opens [`slash_menu`];
//! submitting a text that starts with a known command runs it instead of sending (`ChatPanelModel::run_slash`).

use std::rc::Rc;

use kit_ui::prelude::*;
use sage_core::localization::{Key, t};
use sage_design::prelude::*;

use super::mentions::{menu_row, popover_card, popover_hint};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SlashCommand {
    /// New chat.
    New,
    /// Summarize the older part of the chat now (`Agent::compact`).
    Compact,
    /// Summarize the open note.
    Summary,
    /// Search notes about the argument.
    Find(String),
    /// Notes changed today.
    Today,
    /// Notes changed yesterday.
    Yesterday,
    /// Create a note from the last answer (scope folder).
    Note,
    /// Open the scope picker.
    Scope,
    /// Open the model menu of the header.
    Model,
}

/// One entry of the menu: Russian name, English alias, description key, takes an argument.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SlashSpec {
    pub ru: &'static str,
    pub en: &'static str,
    pub desc: Key,
    pub takes_arg: bool,
}

pub const COMMANDS: [SlashSpec; 9] = [
    SlashSpec { ru: "новая", en: "new", desc: Key::ChatSlashNew, takes_arg: false },
    SlashSpec { ru: "сжать", en: "compact", desc: Key::ChatSlashCompact, takes_arg: false },
    SlashSpec { ru: "кратко", en: "summary", desc: Key::ChatSlashSummary, takes_arg: false },
    SlashSpec { ru: "найти", en: "find", desc: Key::ChatSlashFind, takes_arg: true },
    SlashSpec { ru: "сегодня", en: "today", desc: Key::ChatSlashToday, takes_arg: false },
    SlashSpec { ru: "вчера", en: "yesterday", desc: Key::ChatSlashYesterday, takes_arg: false },
    SlashSpec { ru: "заметка", en: "note", desc: Key::ChatSlashNote, takes_arg: false },
    SlashSpec { ru: "область", en: "scope", desc: Key::ChatSlashScope, takes_arg: false },
    SlashSpec { ru: "модель", en: "model", desc: Key::ChatSlashModel, takes_arg: false },
];

impl SlashSpec {
    /// Name shown in the menu: the UI-language form.
    pub fn name(&self) -> &'static str {
        match sage_core::localization::language() {
            sage_core::localization::AppLanguage::Ru => self.ru,
            sage_core::localization::AppLanguage::En => self.en,
        }
    }

    fn command(&self, arg: &str) -> SlashCommand {
        match self.en {
            "new" => SlashCommand::New,
            "compact" => SlashCommand::Compact,
            "summary" => SlashCommand::Summary,
            "find" => SlashCommand::Find(arg.trim().to_owned()),
            "today" => SlashCommand::Today,
            "yesterday" => SlashCommand::Yesterday,
            "note" => SlashCommand::Note,
            "scope" => SlashCommand::Scope,
            _ => SlashCommand::Model,
        }
    }
}

/// A submitted composer text → command. `None` = ordinary message (also for unknown `/words`, so a
/// message like «/etc/hosts — что это?» is still sent).
pub fn parse(text: &str) -> Option<SlashCommand> {
    let rest = text.trim_start().strip_prefix('/')?;
    let (word, arg) = match rest.find(char::is_whitespace) {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    let word = word.to_lowercase();
    let spec = COMMANDS.iter().find(|c| c.ru == word || c.en == word)?;
    if !spec.takes_arg && !arg.trim().is_empty() {
        return None;
    }
    if spec.takes_arg && arg.trim().is_empty() {
        return None;
    }
    Some(spec.command(arg))
}

/// The command a menu row inserts/runs (argument commands insert `/найти ` and wait for the query).
pub fn command_of(spec: &SlashSpec) -> Option<SlashCommand> {
    (!spec.takes_arg).then(|| spec.command(""))
}

/// Menu entries for the query typed after `/` (prefix of either name, then substring of the
/// description), in the canonical order.
pub fn filter(query: &str) -> Vec<SlashSpec> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return COMMANDS.to_vec();
    }
    let mut out: Vec<SlashSpec> = COMMANDS.iter().filter(|c| c.ru.starts_with(&q) || c.en.starts_with(&q)).copied().collect();
    for c in &COMMANDS {
        if !out.contains(c) && t(c.desc).to_lowercase().contains(&q) {
            out.push(*c);
        }
    }
    out
}

/// The slash menu (same chrome as the @-popover, mockup `.mpop`).
pub fn slash_menu(items: &[SlashSpec], selected: usize, on_pick: Rc<dyn Fn(usize)>) -> View {
    let p = palette();
    let rows: Vec<View> = items
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let pick = on_pick.clone();
            let title = Text::new(format!("/{}", c.name())).font(sage_font(12.5, FontWeight::Medium)).foreground(p.tx);
            let desc = Text::new(t(c.desc)).font(sage_font(11.5, FontWeight::Regular)).foreground(p.tx3).line_limit(Some(1));
            menu_row(None, title.into_view(), Some(desc.into_view()), i == selected, move || pick(i)).id(("slash", c.en))
        })
        .collect();
    popover_card(
        VStack::new(views![VStack::new(rows).spacing(0.0), popover_hint()]).alignment(HAlign::Leading).spacing(0.0),
        300.0,
    )
    .accessibility_label(t(Key::ChatComposerCommands))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ru_and_en_names() {
        assert_eq!(parse("/новая"), Some(SlashCommand::New));
        assert_eq!(parse("  /NEW "), Some(SlashCommand::New));
        assert_eq!(parse("/сжать"), Some(SlashCommand::Compact));
        assert_eq!(parse("/summary"), Some(SlashCommand::Summary));
        assert_eq!(parse("/найти бюджет за ноябрь"), Some(SlashCommand::Find("бюджет за ноябрь".into())));
        assert_eq!(parse("/find meetings"), Some(SlashCommand::Find("meetings".into())));
        assert_eq!(parse("/сегодня"), Some(SlashCommand::Today));
        assert_eq!(parse("/yesterday"), Some(SlashCommand::Yesterday));
        assert_eq!(parse("/заметка"), Some(SlashCommand::Note));
        assert_eq!(parse("/область"), Some(SlashCommand::Scope));
        assert_eq!(parse("/model"), Some(SlashCommand::Model));
    }

    #[test]
    fn ordinary_messages_are_not_commands() {
        assert_eq!(parse("/etc/hosts — что это?"), None);
        assert_eq!(parse("привет /новая"), None);
        assert_eq!(parse("/найти"), None, "find needs a query");
        assert_eq!(parse("/новая и ещё текст"), None, "argument-less command with trailing text is a message");
        assert_eq!(parse(""), None);
    }

    #[test]
    fn filter_by_prefix_then_description() {
        assert_eq!(filter("").len(), COMMANDS.len());
        let f = filter("на");
        assert_eq!(f[0].en, "find");
        let f = filter("mo");
        assert_eq!(f[0].en, "model");
        assert!(filter("zzz").is_empty());
    }
}
