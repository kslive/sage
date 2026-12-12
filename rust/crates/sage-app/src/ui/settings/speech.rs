//! Речь (specs/04 §7.5; mockup `speech` / `speech-alt`): the speech models from `SpeechService::rows`
//! (TinyASR, GigaAM v3, «Без голосового ввода») as model rows with honest download progress, cancel,
//! retry, select and delete (confirmation, `SettingsView.swift:60-70`), and the TinyASR recognition
//! language. Intel: TinyASR dimmed «Только для Apple Silicon», no actions; GigaAM recommended.

use kit_ui::prelude::*;
use sage_core::localization::{Key, fill};
use sage_speech::{RowState, Selection, SpeechLanguage, SpeechRow, SpeechService, failure_text};

use super::chrome::{BtnKind, CardItem, ModelRow, Status, Tile, btn, card, card_head, icon_btn, model_row, row, select_field, selected_mark};
use super::glyphs::Glyph;
use super::{Ctx, PendingDelete};

pub(crate) fn speech_tab(cx: &Ctx) -> Vec<View> {
    let Some(speech) = cx.deps.speech.clone() else { return Vec::new() };
    let rows = speech.rows();
    let mut items = vec![card_head(cx.t(Key::SettingsWhisperSection), None)];
    for r in &rows.models {
        items.push(CardItem::row(model_row(speech_row(cx, &speech, r))));
    }
    items.push(CardItem::row(model_row(off_row(cx, &speech, rows.off_selected))));

    let lang = rows.language;
    let options = SpeechLanguage::ALL.iter().map(|&l| (l, cx.t(l.label()).to_owned())).collect();
    let s = speech.clone();
    let picker = select_field(cx.t(lang.label()), options, Some(lang), move |l| {
        s.set_language(l);
        kit_ui::invalidate();
    });
    vec![
        card(items),
        card(vec![CardItem::row(row(cx.t(Key::SpeechLanguageTitle), Some(cx.t(Key::SpeechLanguageNote)), picker))]),
    ]
}

/// One model row: status, progress and actions by state.
fn speech_row(cx: &Ctx, speech: &SpeechService, r: &SpeechRow) -> ModelRow {
    let id = r.spec.id;
    let mut status = Some(Status { text: cx.size(r.spec.size_bytes), error: false });
    let mut progress = None;
    let trailing: Option<View> = if !r.available {
        status = Some(Status { text: cx.t(Key::SpeechAppleSiliconOnly).to_owned(), error: false });
        None
    } else {
        let s = speech.clone();
        match &r.state {
            RowState::Downloading { done, total } => {
                let total = (*total).max(*done);
                status = Some(Status {
                    text: fill(cx.t(Key::SettingsDownloadingOf), &[("done", &cx.size(*done)), ("total", &cx.size(total))]),
                    error: false,
                });
                let f = if total > 0 { *done as f64 / total as f64 } else { 0.0 };
                progress = Some((f, format!("{} %", (f * 100.0).floor() as i64)));
                Some(btn(cx.t(Key::CommonCancel), BtnKind::Ghost, None, move || s.cancel(id)))
            }
            RowState::Failed(e) => {
                status = Some(Status { text: failure_text(e, cx.lang), error: true });
                Some(btn(cx.t(Key::ModelsRetry), BtnKind::Normal, Some(Glyph::Refresh), move || s.download(id)))
            }
            RowState::Ready if r.selected => Some(selected_mark(cx.t(Key::SettingsSelected))),
            RowState::Ready => {
                let pending = cx.vs.pending_delete.clone();
                let name = r.spec.name;
                Some(
                    HStack::new(views![
                        btn(cx.t(Key::SettingsUse), BtnKind::Normal, None, move || {
                            s.select(Selection::Model(id));
                            kit_ui::invalidate();
                        }),
                        icon_btn(Glyph::Trash, cx.t(Key::CommonDelete), move || pending.set(Some(PendingDelete { id, name }))),
                    ])
                    .spacing(6.0)
                    .into_view(),
                )
            }
            RowState::Absent => Some(btn(cx.t(Key::SettingsDownload), BtnKind::Normal, Some(Glyph::Download), move || s.download(id))),
        }
    };
    ModelRow {
        tile: Tile::Glyph(Glyph::Wave),
        name: r.spec.name.to_owned(),
        badge: r.recommended.then(|| cx.t(Key::ModelsRecommended).to_owned()),
        desc: Some(cx.t(r.spec.description).to_owned()),
        status,
        progress,
        trailing,
        on: r.selected && r.state == RowState::Ready,
        dim: !r.available,
    }
}

/// «Без голосового ввода» (`sage.speech.model = off`, the mic button is hidden).
fn off_row(cx: &Ctx, speech: &SpeechService, selected: bool) -> ModelRow {
    let s = speech.clone();
    ModelRow {
        tile: Tile::Glyph(Glyph::MicOff),
        name: cx.t(Key::ModelsWhisperNone).to_owned(),
        badge: None,
        desc: Some(cx.t(Key::SettingsSpeechOffDesc).to_owned()),
        status: None,
        progress: None,
        trailing: Some(if selected {
            selected_mark(cx.t(Key::SettingsSelectedOff))
        } else {
            btn(cx.t(Key::SettingsUse), BtnKind::Normal, None, move || {
                s.select(Selection::Off);
                kit_ui::invalidate();
            })
        }),
        on: selected,
        dim: false,
    }
}
