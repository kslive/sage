//! Synthetic note text (ru/en). Deterministic per seed; no real content ever enters the replica.

use crate::util::Rng;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    Ru,
    En,
}

impl Lang {
    /// Latin-majority titles get English bodies, everything else Russian.
    pub fn of_title(title: &str) -> Lang {
        let (mut cyr, mut lat) = (0, 0);
        for c in title.chars() {
            if ('\u{0400}'..='\u{04FF}').contains(&c) {
                cyr += 1;
            } else if c.is_ascii_alphabetic() {
                lat += 1;
            }
        }
        if lat > cyr { Lang::En } else { Lang::Ru }
    }
}

/// (subject, feminine) — the verb form follows the subject's gender.
const RU_SUBJ: &[(&str, bool)] = &[
    ("Команда", true), ("Продуктовая группа", true), ("Отдел аналитики", false), ("Бэкенд", false),
    ("Мобильная команда", true), ("Дизайн-группа", true), ("Группа поддержки", true), ("Платформенная команда", true),
    ("Руководитель направления", false), ("Отдел продаж", false),
];
const RU_VERB: &[&str] = &[
    "обсудил", "согласовал", "отложил", "проверил", "оценил", "зафиксировал", "пересмотрел", "уточнил", "подготовил",
    "разобрал",
];
const RU_OBJ: &[&str] = &[
    "сроки релиза", "план на квартал", "метрики воронки", "бюджет на инфраструктуру", "требования к поиску",
    "статус интеграции", "риски миграции", "приоритеты бэклога", "нагрузку на поддержку", "схему онбординга",
    "отчёт по качеству", "дорожную карту", "формат еженедельного синка", "критерии найма", "план обучения",
];
const RU_TAIL: &[&str] = &[
    "до конца недели", "на следующем синке", "с учётом отзывов клиентов", "без изменений", "после ревью",
    "к пятнице", "в рамках текущего спринта", "с запасом на тестирование", "по итогам демо", "вместе с партнёрами",
];
const EN_SUBJ: &[&str] = &[
    "The team", "Product", "Analytics", "Backend", "The mobile team", "Design", "Support", "Platform", "The lead",
    "Sales",
];
const EN_VERB: &[&str] = &[
    "discussed", "agreed on", "postponed", "reviewed", "estimated", "recorded", "revisited", "clarified", "prepared",
    "broke down",
];
const EN_OBJ: &[&str] = &[
    "the release dates", "the quarterly plan", "funnel metrics", "the infrastructure budget", "search requirements",
    "integration status", "migration risks", "backlog priorities", "support load", "the onboarding flow",
    "the quality report", "the roadmap", "the weekly sync format", "hiring criteria", "the training plan",
];
const EN_TAIL: &[&str] = &[
    "by the end of the week", "at the next sync", "based on customer feedback", "with no changes", "after review",
    "by Friday", "within the current sprint", "leaving time for testing", "after the demo", "together with partners",
];

pub fn sentence(rng: &mut Rng, lang: Lang) -> String {
    match lang {
        Lang::Ru => {
            let (subj, fem) = *rng.pick(RU_SUBJ);
            let verb = rng.pick(RU_VERB);
            let end = if fem { "а" } else { "" };
            format!("{subj} {verb}{end} {} {}.", rng.pick(RU_OBJ), rng.pick(RU_TAIL))
        }
        Lang::En => {
            format!("{} {} {} {}.", rng.pick(EN_SUBJ), rng.pick(EN_VERB), rng.pick(EN_OBJ), rng.pick(EN_TAIL))
        }
    }
}

pub fn paragraph(rng: &mut Rng, lang: Lang, min: usize, max: usize) -> String {
    let n = rng.range(min, max);
    (0..n).map(|_| sentence(rng, lang)).collect::<Vec<_>>().join(" ")
}

pub fn task(rng: &mut Rng, lang: Lang) -> String {
    let (v, o, t): (&[&str], &[&str], &[&str]) = match lang {
        Lang::Ru => (
            &["Подготовить", "Проверить", "Согласовать", "Отправить", "Обновить", "Собрать"],
            RU_OBJ,
            RU_TAIL,
        ),
        Lang::En => (&["Prepare", "Check", "Approve", "Send", "Update", "Collect"], EN_OBJ, EN_TAIL),
    };
    format!("{} {} {}", rng.pick(v), rng.pick(o), rng.pick(t))
}

pub struct Headings {
    pub agenda: &'static str,
    pub discussion: &'static str,
    pub decisions: &'static str,
    pub actions: &'static str,
    pub participants: &'static str,
    pub see_also: &'static str,
    pub calendar: &'static str,
}

pub fn headings(lang: Lang) -> Headings {
    match lang {
        Lang::Ru => Headings {
            agenda: "Повестка",
            discussion: "Обсуждение",
            decisions: "Решения",
            actions: "Задачи",
            participants: "Участники",
            see_also: "См. также",
            calendar: "календарь дня",
        },
        Lang::En => Headings {
            agenda: "Agenda",
            discussion: "Discussion",
            decisions: "Decisions",
            actions: "Action items",
            participants: "Participants",
            see_also: "See also",
            calendar: "day calendar",
        },
    }
}

/// A long note made of uniquely marked paragraphs (`П-0001.` / `P-0001.`) so anchored edits and tail checks are exact.
pub fn long_body(rng: &mut Rng, lang: Lang, target_chars: usize) -> String {
    let (mark, section) = match lang {
        Lang::Ru => ("П", "Раздел"),
        Lang::En => ("P", "Section"),
    };
    let mut out = String::new();
    let mut i = 1;
    while out.chars().count() < target_chars {
        if i % 8 == 1 {
            out.push_str(&format!("## {section} {}\n\n", i / 8 + 1));
        }
        out.push_str(&format!("**{mark}-{i:04}.** {}\n\n", paragraph(rng, lang, 3, 5)));
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_body_reaches_target_and_markers_are_unique() {
        let mut rng = Rng::new(7);
        let body = long_body(&mut rng, Lang::Ru, 20_000);
        assert!(body.chars().count() >= 20_000);
        assert_eq!(body.matches("**П-0010.**").count(), 1);
        assert_eq!(Lang::of_title("Weekly sync"), Lang::En);
        assert_eq!(Lang::of_title("2026-11-12 — Обзор"), Lang::Ru);
    }
}
