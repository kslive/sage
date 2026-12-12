//! The first-run form has one active page. Its rows arrive into their final
//! layout without mounting two sets of controls or interpolating label bounds.

use std::rc::Rc;

use kit_cloud::{CloudProvider, CloudRegion};
use kit_ui::prelude::*;
use sage_ai::engine::{AiEngine, cloud_model_subtitle};
use sage_ai::models::ModelGroup;
use sage_core::localization::{AppLanguage, Key, fill, tr};
use sage_design::prelude::*;

use super::art::{self, BtnSize, Icon, caption, chip, icon, note, option_row, radio, size_text, tile};
use super::flow::{DlRow, ItemState, KeyCheck, KeyProblem, Step, Voice};
use super::Cx;

#[derive(Clone, Copy)]
struct En {
    motion: bool,
    first: bool,
    shown: bool,
    direction: f64,
}

impl En {
    fn row(&self, i: usize, v: impl IntoView) -> View {
        let v = v.into_view();
        if !self.motion {
            return v;
        }
        let delay = i.min(6) as f64 * if self.first { 0.024 } else { 0.012 };
        let duration = if self.first { 0.31 } else { 0.215 };
        let dx = if self.first { 0.0 } else { self.direction * 8.0 };
        v.opacity(if self.shown { 1.0 } else { 0.54 })
            .offset(if self.shown { 0.0 } else { dx }, if !self.shown && self.first { 9.0 } else { 0.0 })
            .animation(Animation::timing_curve(0.20, 0.72, 0.22, 1.0, duration).delay(delay), self.shown)
    }
}

/// Keep a single generation mounted from the first frame to the last. A
/// download turning ready is a real page change; a progress tick is not.
pub(super) fn pane(cx: &Cx, step: Step) -> View {
    let cx = cx.clone();
    let generation = cx.ctl.pane_gen();
    let ready = step == Step::Setup && cx.ctl.flow().is_ready();
    stateful(move |scope| {
        let motion = cx.ctl.motion();
        let shown = scope.state(|| !motion);
        let en = En { motion, first: generation == 0, shown: shown.get(), direction: f64::from(cx.ctl.flow().dir) };
        let ctl = cx.ctl.clone();
        content(&cx, step, &en).on_appear(move || {
            if !shown.get() && ctl.pane_gen() == generation {
                ctl.0.appeared_gen.set(Some(generation));
                shown.set(true);
            }
        })
    })
    .fixed_size_axes(false, true)
    .transition(Transition::identity().insertion_only())
    .id(("pane", generation, ready))
}

fn content(cx: &Cx, step: Step, en: &En) -> View {
    match step {
        Step::Language => language(cx, en),
        Step::Folder => folder(cx, en),
        Step::Ai => ai(cx, en),
        Step::Voice => voice(cx, en),
        Step::Setup => setup(cx, en),
    }
}

// ── text styles ─────────────────────────────────────────────────────────────────────────────────

fn h1(cx: &Cx, text: &str) -> View {
    Text::new(text).sage_type(SageTextStyle::H1).foreground(cx.p.tx).fixed_size_axes(false, true)
}

fn sub(cx: &Cx, text: &str) -> View {
    Text::new(text).font(sage_font(14.0, FontWeight::Regular)).foreground(cx.p.tx2).line_spacing(3.0).fixed_size_axes(false, true)
}

fn name_text(cx: &Cx, text: &str) -> View {
    Text::new(text).font(sage_font(14.0, FontWeight::Semibold)).foreground(cx.p.tx).into_view()
}

fn desc_text(cx: &Cx, text: &str) -> View {
    Text::new(text).font(sage_font(12.0, FontWeight::Regular)).foreground(cx.p.tx2).fixed_size_axes(false, true)
}

fn column(rows: Vec<View>) -> View {
    VStack::new(rows).alignment(HAlign::Leading).spacing(0.0).frame(FrameSpec::new().max_width(f64::INFINITY).alignment(Alignment::LEADING))
}

fn gap(h: f64) -> View {
    Color::CLEAR.into_view().frame(FrameSpec::new().height(h))
}

// ── 1 · language ────────────────────────────────────────────────────────────────────────────────

fn language(cx: &Cx, en: &En) -> View {
    let p = cx.p;
    let lang = cx.lang;
    let row = |l: AppLanguage| {
        // 1.1.0 `langSubtitle`: the name in the other language, not localized.
        let subtitle = match l {
            AppLanguage::Ru => "Russian",
            AppLanguage::En => "Английский",
        };
        let c = cx.ctl.clone();
        option_row(
            &p,
            lang == l,
            false,
            false,
            HStack::new(views![
                Text::new(l.flag()).font(Font::system(24.0, FontWeight::Regular)).frame(FrameSpec::new().width(30.0)),
                VStack::new(views![
                    Text::new(l.native_name()).sage_type(SageTextStyle::UiMedium).foreground(p.tx),
                    desc_text(cx, subtitle),
                ])
                .alignment(HAlign::Leading)
                .spacing(1.0)
                .frame(FrameSpec::new().max_width(f64::INFINITY).alignment(Alignment::LEADING)),
                radio(&p, lang == l),
            ])
            .spacing(13.0)
            .into_view(),
            Some(Rc::new(move || c.set_language(l))),
        )
    };
    column(vec![
        en.row(0, app_mark(56.0)),
        gap(20.0),
        en.row(1, Text::new(cx.t(Key::ObLangTitle)).font(sage_font(27.0, FontWeight::Bold)).tracking(-0.5).foreground(p.tx).fixed_size_axes(false, true)),
        gap(8.0),
        en.row(2, sub(cx, cx.t(Key::ObLangSub))),
        gap(24.0),
        en.row(3, row(AppLanguage::Ru)),
        gap(10.0),
        en.row(4, row(AppLanguage::En)),
    ])
}

// ── 2 · folder ──────────────────────────────────────────────────────────────────────────────────

fn folder(cx: &Cx, en: &En) -> View {
    let p = cx.p;
    let f = cx.ctl.flow();
    let picked = f.folder.is_some();
    let lines: Vec<View> = match &f.folder {
        Some(info) => vec![
            Text::new(&info.name).sage_type(SageTextStyle::UiMedium).foreground(p.ac).multiline_text_alignment(TextAlignment::Center).into_view(),
            Text::new(format!("{} · {}", info.display_path, info.stats(cx.lang)))
                .font(sage_font(12.0, FontWeight::Regular))
                .foreground(p.tx2)
                .multiline_text_alignment(TextAlignment::Center)
                .fixed_size_axes(false, true),
            Text::new(cx.t(Key::ObFolderChange)).font(sage_font(12.0, FontWeight::Medium)).foreground(p.ac).padding_edges(Edges::TOP, 4.0),
        ],
        None => vec![
            Text::new(cx.t(Key::ObChooseFolder)).sage_type(SageTextStyle::UiMedium).foreground(p.tx).into_view(),
            Text::new(cx.t(Key::ObFolderHint)).font(sage_font(12.0, FontWeight::Regular)).foreground(p.tx2).into_view(),
        ],
    };
    let scanning = f.scanning;
    drop(f);
    let ztile = icon(if picked { Icon::FolderOpen } else { Icon::Folder }, 26.0, if picked { p.ac } else { p.tx2 })
        .frame(FrameSpec::fixed(52.0, 52.0))
        .background(RoundedRectangle::new(Radius::XL).fill(if picked { p.acs } else { p.bg3 }))
        .padding_edges(Edges::BOTTOM, 6.0);
    // Reserve room for the name and summary before a folder is picked.
    let mut summary = VStack::new(lines).spacing(6.0).frame(FrameSpec::new().min_height(65.0)).id(("summary", picked));
    if en.motion {
        summary = summary.transition(appear_choice());
    }
    let zone = VStack::new(views![ztile, summary])
        .spacing(6.0)
        .padding_edges(Edges::VERTICAL, 28.0)
        .padding_edges(Edges::HORIZONTAL, 30.0)
        .max_width_infinity()
        .background(RoundedRectangle::new(Radius::XL).fill(if picked { p.acs } else { p.bg1 }))
        .overlay(RoundedRectangle::new(Radius::XL).stroke(
            if picked { p.ac.opacity(0.55) } else { p.bd2 },
            if picked { StrokeStyle::width(1.5) } else { StrokeStyle::width(1.5).dash(vec![6.0, 4.0]) },
        ))
        .opacity(if scanning { 0.7 } else { 1.0 });
    let c = cx.ctl.clone();
    let zone = Button::new(move || c.pick_folder(), zone).button_style(ButtonStyle::Plain);
    column(vec![
        en.row(0, h1(cx, cx.t(Key::ObFolderTitle))),
        gap(8.0),
        en.row(1, sub(cx, cx.t(Key::ObFolderSub))),
        gap(22.0),
        en.row(2, zone),
        gap(16.0),
        en.row(3, note(&p, Some(Icon::Lock), cx.t(Key::ObFolderPrivacy), false, false)),
    ])
}

// ── 3 · AI ──────────────────────────────────────────────────────────────────────────────────────

/// The large 3-column engine switcher of onboarding («На Mac | DeepSeek | GLM» + subtitle).
fn engine_switcher(cx: &Cx, selected: AiEngine) -> View {
    let p = cx.p;
    let segs: Vec<View> = AiEngine::ALL
        .iter()
        .map(|&e| {
            let on = e == selected;
            let label = HStack::new(views![
                icon(if e == AiEngine::Local { Icon::Mac } else { Icon::Cloud }, 16.0, if on { p.ac } else { p.tx3 }),
                Text::new(e.display_name()).font(sage_font(13.5, FontWeight::Semibold)).foreground(if on { p.tx } else { p.tx2 }).line_limit(Some(1)),
            ])
            .spacing(7.0);
            let subtitle = Text::new(cx.t(if e == AiEngine::Local { Key::ObEngineLocalSub } else { Key::ObEngineCloudSub }))
                .font(sage_font(11.0, FontWeight::Regular))
                .foreground(p.tx3)
                .fixed_size_axes(false, true);
            let fill = if on { if p.is_dark { p.bg3 } else { p.bg } } else { Color::CLEAR };
            let body = VStack::new(views![label, subtitle])
                .alignment(HAlign::Leading)
                .spacing(2.0)
                .padding_edges(Edges::VERTICAL, 8.0)
                .padding_edges(Edges::HORIZONTAL, 11.0)
                .frame(FrameSpec::new().max_width(f64::INFINITY).max_height(f64::INFINITY).alignment(Alignment::TOP_LEADING))
                .background(RoundedRectangle::new(Radius::MD).fill(fill))
                .overlay(RoundedRectangle::new(Radius::MD).stroke_border(if on && !p.is_dark { p.bd } else { Color::CLEAR }, 1.0))
                .shadow(Color::BLACK.opacity(if on { if p.is_dark { 0.18 } else { 0.08 } } else { 0.0 }), 1.5, 0.0, 1.0)
                .animation(cx.ctl.motion().then(|| Animation::ease_out(0.16)), on);
            let c = cx.ctl.clone();
            Button::new(move || c.set_engine(e), body).button_style(ButtonStyle::Plain).id(("ob.engine-option", e.id()))
        })
        .collect();
    HStack::new(segs)
        .spacing(3.0)
        .fixed_size_axes(false, true)
        .padding(3.0)
        .background(RoundedRectangle::new(12.0).fill(if p.is_dark { p.bg2 } else { p.bg3 }))
        .overlay(RoundedRectangle::new(12.0).stroke_border(if p.is_dark { p.bd } else { Color::CLEAR }, 1.0))
}

fn appear_choice() -> Transition {
    Transition::opacity_from(0.54)
        .combined(Transition::offset(0.0, 5.0))
        .insertion_only()
        .animation(Animation::ease_out(0.20))
}

pub(super) fn measure_ai(cx: &Cx, env: &Env, width: f64) {
    let form = ai(cx, &En { motion: false, first: false, shown: true, direction: 1.0 });
    kit_ui::layout::measure_view(&form, env, kit_ui::geometry::Proposal::new(Some(width), None));
}

fn ai(cx: &Cx, en: &En) -> View {
    let engine = cx.ctl.flow().engine;
    let mut rows = vec![
        en.row(0, h1(cx, cx.t(Key::ObAiTitle))),
        gap(8.0),
        en.row(1, sub(cx, cx.t(Key::ObAiSub))),
        gap(18.0),
    ];
    // The form already reserves its full height. The heading and chat
    // arrive first. Mount the selector, choices and model metrics together
    // on appearance, or synchronously with Reduce Motion.
    if !en.shown {
        return column(rows);
    }
    let switcher = engine_switcher(cx, engine);
    rows.push(if en.motion { switcher.transition(appear_choice()) } else { switcher });
    rows.push(gap(14.0));
    // Give each provider its own field/list identity. The selector and
    // heading remain in place when the size of the form below them changes.
    let mut options = Vec::new();
    match engine.cloud() {
        None => local_models(cx, en, &mut options),
        Some(provider) => cloud_key(cx, en, provider, &mut options),
    }
    let options = column(options).id(("engine", engine));
    rows.push(if en.motion { options.transition(appear_choice()) } else { options });
    column(rows)
}

fn local_models(cx: &Cx, en: &En, rows: &mut Vec<View>) {
    let p = cx.p;
    let d = cx.ctl.deps();
    let selected = cx.ctl.flow().llm;
    // Fresh installs are offered the new generation only; Qwen3 stays in Settings.
    let models: Vec<&'static sage_ai::models::ModelSpec> =
        d.engines.models().config().catalog.iter().filter(|m| !m.is_previous_gen()).collect();
    let mut i = 3;
    for (n, m) in models.iter().enumerate() {
        let fits = m.fits_memory(d.physical_memory);
        let on = selected == m.id;
        let desc = sage_core::localization::Key::from_name(m.desc_key).map_or("", |k| cx.t(k));
        let ram = fill(cx.t(Key::ModelsNeedsRam), &[("n", &m.ram_gb.to_string())]);
        let c = cx.ctl.clone();
        let id = m.id;
        let row = option_row(
            &p,
            on,
            false,
            true,
            HStack::new(views![
                VStack::new(views![
                    HStack::new(views![
                        name_text(cx, m.name),
                        (m.group == ModelGroup::Recommended).then(|| art::badge(&p, cx.t(Key::ModelsRecommended), false)),
                    ])
                    .spacing(8.0),
                    desc_text(cx, desc),
                ])
                .alignment(HAlign::Leading)
                .spacing(2.0)
                .frame(FrameSpec::new().min_width(0.0).max_width(f64::INFINITY).alignment(Alignment::LEADING)),
                VStack::new(views![
                    Text::new(size_text(m.size_bytes, cx.lang)).font(sage_font(12.5, FontWeight::Semibold)).foreground(p.tx),
                    Text::new(ram).font(sage_font(11.0, FontWeight::Regular)).foreground(if fits { p.tx3 } else { p.error }),
                ])
                .alignment(HAlign::Trailing)
                .spacing(1.0)
                .fixed_size(),
                radio(&p, on),
            ])
            .spacing(13.0)
            .into_view(),
            Some(Rc::new(move || c.set_llm(id))),
        );
        if n > 0 {
            rows.push(gap(8.0));
        }
        // More memory than this Mac has: dimmed with «нужно N ГБ памяти» in red, still selectable.
        rows.push(en.row(i, if fits { row } else { row.opacity(if on { 0.94 } else { 0.72 }) }));
        i += 1;
    }
    rows.push(gap(12.0));
    rows.push(en.row(i, note(&p, Some(Icon::Lock), cx.t(Key::ObLocalNote), false, false)));
}

fn cloud_key(cx: &Cx, en: &En, provider: CloudProvider, rows: &mut Vec<View>) {
    let p = cx.p;
    let pick = cx.ctl.flow().cloud(provider).clone();
    let name = provider.display_name();
    let active = pick.check == KeyCheck::Active;
    let invalid = matches!(pick.check, KeyCheck::Invalid(_));
    let field = {
        let (c1, c2, c3) = (cx.ctl.clone(), cx.ctl.clone(), cx.ctl.clone());
        let binding = Binding::new(
            move || c1.flow().cloud(provider).input.clone(),
            move |v: String| c2.set_key_input(provider, v),
        );
        let placeholder = if active { "•••••••••••••••••••••".to_owned() } else { cx.t(Key::SettingsEngineKeyPlaceholder).to_owned() };
        HStack::new(views![
            icon(Icon::Key, 15.0, p.tx3),
            SecureField::new(&placeholder, binding)
                .font(sage_font(13.5, FontWeight::Regular))
                .foreground(p.tx)
                .on_submit(move || c3.verify_key(provider))
                .accessibility_label(&fill(cx.t(Key::ObKeyLabel), &[("name", name)])),
        ])
        .spacing(8.0)
        .padding_edges(Edges::HORIZONTAL, 12.0)
        .height(38.0)
        .max_width_infinity()
        .background(RoundedRectangle::new(Radius::MD).fill(p.inp))
        .overlay(RoundedRectangle::new(Radius::MD).stroke_border(if invalid { p.error } else { p.bd }, 1.0))
    };
    let c = cx.ctl.clone();
    let can_verify = !pick.input.trim().is_empty() && pick.check != KeyCheck::Checking;
    let verify = art::button(&p, cx.t(Key::ObVerifyKey), !active, false, BtnSize::Regular, None, can_verify, 1.0, Rc::new(move || c.verify_key(provider)));
    rows.push(en.row(3, HStack::new(views![field, verify]).spacing(8.0)));
    rows.push(gap(8.0));
    let status: View = match &pick.check {
        KeyCheck::Unverified => Text::new(fill(cx.t(Key::ObKeyLabel), &[("name", name)])).foreground(p.tx3).into_view(),
        KeyCheck::Checking => HStack::new(views![sage_spinner(12.0, None), Text::new(cx.t(Key::SettingsEngineChecking)).foreground(p.tx2)]).spacing(6.0).into_view(),
        KeyCheck::Active => HStack::new(views![icon(Icon::Check, 14.0, p.ac), Text::new(cx.t(Key::SettingsEngineKeyActive)).foreground(p.ac)]).spacing(6.0).into_view(),
        KeyCheck::Invalid(problem) => Text::new(match problem {
            KeyProblem::Rejected => cx.t(Key::ObKeyInvalid).to_owned(),
            KeyProblem::Offline => fill(cx.t(Key::EngineUnreachable), &[("name", name)]),
            KeyProblem::Service => fill(cx.t(Key::EngineServiceError), &[("name", name)]),
        })
        .foreground(p.error)
        .fixed_size_axes(false, true),
    };
    let (host, url) = match (provider, pick.region) {
        (CloudProvider::DeepSeek, _) => ("platform.deepseek.com", "https://platform.deepseek.com/api_keys"),
        (CloudProvider::Glm, CloudRegion::China) => ("bigmodel.cn", "https://open.bigmodel.cn/usercenter/apikeys"),
        (CloudProvider::Glm, _) => ("z.ai", "https://z.ai/manage-apikey/apikey-list"),
    };
    let get_key = Button::new(
        move || {
            kit_platform::workspace::open_url(url);
        },
        HStack::new(views![Text::new(format!("{} →", cx.t(Key::ObGetKey))).foreground(p.tx3), Text::new(host).foreground(p.ac)]).spacing(4.0).fixed_size(),
    )
    .button_style(ButtonStyle::Plain)
    .cursor(Cursor::PointingHand);
    rows.push(en.row(
        4,
        HStack::new(views![status, Spacer::min_length(12.0), get_key])
            .alignment(VAlign::Top)
            .font(sage_font(12.0, FontWeight::Regular))
            .padding_edges(Edges::HORIZONTAL, 2.0),
    ));
    rows.push(gap(14.0));
    let mut i = 5;
    if active && !pick.models.is_empty() {
        let region = (provider == CloudProvider::Glm).then(|| {
            Text::new(cx.t(if pick.region == CloudRegion::China { Key::ObRegionChina } else { Key::ObRegionGlobal }))
                .font(sage_font(11.0, FontWeight::Medium))
                .foreground(p.tx3)
        });
        rows.push(en.row(i, HStack::new(views![caption(cx.t(Key::ObModel), p.tx3), Spacer::new(), region])));
        rows.push(gap(8.0));
        i += 1;
        let state = cx.ctl.deps().engines.snapshot().cloud(provider).clone();
        let state = sage_ai::engine::CloudEngineState { models: pick.models.clone(), ..state };
        let effective = pick.effective_model();
        // The fast default first, then the others (GLM lists many: show the first four).
        for (n, id) in pick.models.iter().take(4).enumerate() {
            let on = effective.as_deref() == Some(id.as_str());
            let c = cx.ctl.clone();
            let mid = id.clone();
            let row = option_row(
                &p,
                on,
                false,
                true,
                HStack::new(views![
                    VStack::new(views![name_text(cx, id), desc_text(cx, &cloud_model_subtitle(&state, id))])
                        .alignment(HAlign::Leading)
                        .spacing(2.0)
                        .frame(FrameSpec::new().max_width(f64::INFINITY).alignment(Alignment::LEADING)),
                    radio(&p, on),
                ])
                .spacing(13.0)
                .into_view(),
                Some(Rc::new(move || c.set_cloud_model(provider, mid.clone()))),
            );
            if n > 0 {
                rows.push(gap(8.0));
            }
            rows.push(en.row(i, row));
            i += 1;
        }
        rows.push(gap(12.0));
    }
    rows.push(en.row(i, note(&p, Some(Icon::Cloud), &fill(cx.t(Key::ObCloudNote), &[("name", name)]), false, false)));
}

// ── 4 · voice ───────────────────────────────────────────────────────────────────────────────────

fn voice(cx: &Cx, en: &En) -> View {
    let p = cx.p;
    let choice = cx.ctl.flow().voice;
    let rows_data = cx.ctl.deps().speech.rows();
    let mut rows = vec![en.row(0, h1(cx, cx.t(Key::ObVoiceTitle))), gap(8.0), en.row(1, sub(cx, cx.t(Key::ObVoiceSub))), gap(20.0)];
    let mut i = 2;
    for r in &rows_data.models {
        let c = cx.ctl.clone();
        let id = r.spec.id;
        let row = speech_option(&p, cx.lang, r, choice == Voice::Model(id), Rc::new(move || c.set_voice(Voice::Model(id))));
        rows.push(en.row(i, row));
        rows.push(gap(10.0));
        i += 1;
    }
    let off = choice == Voice::Off;
    let c = cx.ctl.clone();
    rows.push(en.row(
        i,
        option_row(
            &p,
            off,
            false,
            false,
            HStack::new(views![
                tile(&p, Icon::MicOff, 38.0, Radius::MD, 18.0, off),
                VStack::new(views![name_text(cx, cx.t(Key::ModelsWhisperNone)), desc_text(cx, cx.t(Key::ModelsWhisperNoneDesc))])
                    .alignment(HAlign::Leading)
                    .spacing(2.0)
                    .frame(FrameSpec::new().max_width(f64::INFINITY).alignment(Alignment::LEADING)),
                Text::new("—").foreground(p.tx3),
            ])
            .spacing(13.0)
            .into_view(),
            Some(Rc::new(move || c.set_voice(Voice::Off))),
        ),
    ));
    column(rows)
}

/// One speech model of the voice step: tile, name + «Рекомендуем» / «Только для Apple Silicon», the
/// description and size. A model this Mac can't run (TinyASR on Intel) is dimmed and inert.
pub fn speech_option(p: &ThemePalette, lang: AppLanguage, r: &sage_speech::SpeechRow, selected: bool, on_select: Rc<dyn Fn()>) -> View {
    let dim = !r.available;
    let on = selected && !dim;
    let tiny = r.spec.engine == kit_asr::TranscriptionEngine::TinyASR;
    option_row(
        p,
        on,
        dim,
        false,
        HStack::new(views![
            tile(p, if tiny { Icon::Wave } else { Icon::Mic }, 38.0, Radius::MD, 18.0, on),
            VStack::new(views![
                HStack::new(views![
                    Text::new(r.spec.name).font(sage_font(14.0, FontWeight::Semibold)).foreground(p.tx),
                    (r.recommended && !dim).then(|| art::badge(p, tr(lang, Key::ModelsRecommended), false)),
                    dim.then(|| art::badge(p, tr(lang, Key::SpeechAppleSiliconOnly), true)),
                ])
                .spacing(8.0),
                Text::new(tr(lang, r.spec.description)).font(sage_font(12.0, FontWeight::Regular)).foreground(p.tx2).fixed_size_axes(false, true),
            ])
            .alignment(HAlign::Leading)
            .spacing(2.0)
            .frame(FrameSpec::new().max_width(f64::INFINITY).alignment(Alignment::LEADING)),
            VStack::new(views![
                Text::new(size_text(r.spec.size_bytes, lang)).font(sage_font(12.5, FontWeight::Semibold)).foreground(p.tx),
                kit_asr::TranscriptionCatalog::spec(r.spec.id).map(|spec| {
                    let ram = fill(tr(lang, Key::ObSpeechMemory), &[("n", &spec.ram_hint_gb.to_string())]);
                    Text::new(ram).font(sage_font(11.0, FontWeight::Regular)).foreground(p.tx2)
                }),
            ])
            .alignment(HAlign::Trailing)
            .spacing(2.0)
            .fixed_size(),
        ])
        .spacing(13.0)
        .into_view(),
        Some(on_select),
    )
}

// ── 5 · downloads → ready ───────────────────────────────────────────────────────────────────────

fn setup(cx: &Cx, en: &En) -> View {
    let summary = cx.ctl.flow().summary();
    if summary.complete {
        return ready(cx, en);
    }
    downloads(cx, en, &summary)
}

fn downloads(cx: &Cx, en: &En, s: &super::flow::DlSummary) -> View {
    let p = cx.p;
    let lang = cx.lang;
    let failed = s.failed.is_some();
    let line: View = if s.verifying {
        Text::new(cx.t(Key::ObVerifying)).foreground(p.ac).into_view()
    } else if failed {
        EmptyView::new().into_view()
    } else {
        let mut parts = vec![fill(cx.t(Key::ObDlOf), &[("a", &size_text(s.done, lang)), ("b", &size_text(s.total, lang))])];
        if let Some(v) = s.speed {
            parts.push(art::speed_text(v, lang));
        }
        if let Some(e) = s.eta {
            parts.push(fill(cx.t(Key::ObDlLeft), &[("t", &art::eta_text(e, lang))]));
        }
        Text::new(parts.join(" · ")).foreground(p.tx3).into_view()
    };
    let items: Vec<View> = s
        .rows
        .iter()
        .enumerate()
        .flat_map(|(n, r)| {
            let sep = (n > 0).then(|| Rectangle::new().fill(p.bd).frame(FrameSpec::new().height(1.0)).into_view());
            [sep, Some(download_row(cx, r))]
        })
        .flatten()
        .collect();
    let mut rows = vec![
        en.row(0, circular_progress(s.fraction, 118.0, 6.0, failed)),
        gap(16.0),
        en.row(1, Text::new(cx.t(Key::ObDlTitle)).sage_type(SageTextStyle::H2).foreground(p.tx)),
        gap(6.0),
        en.row(2, line.font(sage_font(12.0, FontWeight::Regular).monospaced_digit())),
    ];
    if failed {
        let c = cx.ctl.clone();
        rows.push(gap(16.0));
        rows.push(en.row(3, note(&p, None, cx.t(Key::ObDlErrorMsg), true, true)));
        rows.push(gap(14.0));
        rows.push(en.row(
            4,
            Button::new(
                move || c.retry(),
                Text::new(cx.t(Key::ObRetry))
                    .sage_type(SageTextStyle::UiMedium)
                    .foreground(p.on_accent)
                    .padding_edges(Edges::VERTICAL, 9.0)
                    .max_width_infinity()
                    .background(RoundedRectangle::new(Radius::MD).fill(p.ac)),
            )
            .button_style(ButtonStyle::Plain),
        ));
    }
    rows.push(gap(20.0));
    rows.push(en.row(
        5,
        VStack::new(items)
            .spacing(0.0)
            .padding_edges(Edges::VERTICAL, 2.0)
            .padding_edges(Edges::HORIZONTAL, 14.0)
            .background(RoundedRectangle::new(Radius::XL).fill(p.bg1))
            .overlay(RoundedRectangle::new(Radius::XL).stroke_border(p.bd, 1.0)),
    ));
    if !failed {
        rows.push(gap(12.0));
        rows.push(en.row(
            6,
            Text::new(cx.t(Key::ObDlSub))
                .font(sage_font(12.5, FontWeight::Regular))
                .foreground(p.tx2)
                .multiline_text_alignment(TextAlignment::Center)
                .fixed_size_axes(false, true),
        ));
    }
    VStack::new(rows).alignment(HAlign::Center).spacing(0.0).max_width_infinity()
}

/// One planned download (`.dlitem`): tile, name · role, status, honest bar. Kept behind one function so
/// it can switch to `sage_design` `model_row` when that lands.
fn download_row(cx: &Cx, r: &DlRow) -> View {
    let p = cx.p;
    let lang = cx.lang;
    let llm = matches!(r.item.kind, super::flow::DlKind::Llm(_));
    let lit = matches!(r.state, ItemState::Done | ItemState::Active { .. } | ItemState::Verifying);
    let right: View = match &r.state {
        ItemState::Done => HStack::new(views![icon(Icon::Check, 13.0, p.ac), Text::new(cx.t(Key::ObDlItemDone)).foreground(p.ac)]).spacing(4.0).into_view(),
        ItemState::Queued => Text::new(format!("{} · {}", cx.t(Key::ObDlQueued), size_text(r.total, lang))).foreground(p.tx3).into_view(),
        ItemState::Active { .. } => Text::new(art::of_text(r.done, r.total, lang)).foreground(p.tx2).into_view(),
        ItemState::Verifying => HStack::new(views![sage_spinner(11.0, None), Text::new(cx.t(Key::ObVerifying)).foreground(p.ac)]).spacing(4.0).into_view(),
        ItemState::Failed(m) => Text::new(art::of_text(r.done, r.total, lang)).foreground(p.error).help(m).into_view(),
    };
    let frac = if r.total == 0 { 0.0 } else { r.done as f64 / r.total as f64 };
    let failed = matches!(r.state, ItemState::Failed(_));
    let bar = GeometryReader::new(move |geo: &GeometryProxy| {
        ZStack::new(views![
            Capsule::new().fill(p.bg3),
            Capsule::new().fill(if failed { p.error } else { p.ac }).width((geo.size().width * frac).max(0.0)),
        ])
        .alignment(Alignment::LEADING)
        .into_view()
    })
    .height(5.0)
    .animation(SageMotion::fade(), frac.to_bits());
    HStack::new(views![
        tile(&p, if llm { Icon::SparkB } else { Icon::Wave }, 32.0, Radius::SM, 16.0, lit),
        VStack::new(views![
            HStack::new(views![
                (Text::new(r.item.name).font(sage_font(13.5, FontWeight::Semibold)).foreground(p.tx)
                    + Text::new(format!(" · {}", cx.t(if llm { Key::ObRoleLlm } else { Key::ObRoleAsr })))
                        .font(sage_font(12.0, FontWeight::Regular))
                        .foreground(p.tx3))
                .line_limit(Some(1)),
                Spacer::min_length(10.0),
                right.font(sage_font(12.0, FontWeight::Regular).monospaced_digit()).fixed_size(),
            ])
            .alignment(VAlign::FirstTextBaseline),
            bar,
        ])
        .spacing(7.0),
    ])
    .spacing(12.0)
    .padding_edges(Edges::VERTICAL, 12.0)
}

/// «Всё готово!»: check mark, summary chips (folder · engine · voice · language), two prompts.
fn ready(cx: &Cx, en: &En) -> View {
    let p = cx.p;
    let f = cx.ctl.flow();
    let enter = |i: usize, v: View| en.row(i, v);
    let mark = Circle::new()
        .fill(p.acs)
        .frame(FrameSpec::fixed(70.0, 70.0))
        .overlay(icon(Icon::Check, 30.0, p.ac));
    let mark = en.row(0, mark);
    let engine_label = match f.engine.cloud() {
        None => format!(
            "{} · {}",
            AiEngine::Local.display_name(),
            cx.ctl.deps().engines.models().spec(f.llm).map_or("", |m| m.name)
        ),
        Some(pr) => match f.cloud(pr).effective_model() {
            Some(m) => format!("{} · {m}", pr.display_name()),
            None => pr.display_name().to_owned(),
        },
    };
    let voice = match f.voice {
        Voice::Model(id) => sage_speech::catalog::spec(id).map_or("", |s| s.name).to_owned(),
        Voice::Off => cx.t(Key::ModelsWhisperNone).to_owned(),
    };
    let folder_name = f.folder.as_ref().map(|i| i.name.clone()).unwrap_or_default();
    let chips: Vec<View> = vec![
        chip(&p, Icon::Folder, &folder_name),
        chip(&p, if f.engine == AiEngine::Local { Icon::Mac } else { Icon::Cloud }, &engine_label),
        chip(&p, if f.voice == Voice::Off { Icon::MicOff } else { Icon::Mic }, &voice),
        chip(&p, Icon::Globe, f.lang.native_name()),
    ];
    let chips = ViewThatFits::new(
        Axes::HORIZONTAL,
        views![
            HStack::new(chips.clone()).spacing(8.0),
            VStack::new(views![HStack::new(chips[..3].to_vec()).spacing(8.0), chips[3].clone()]).spacing(8.0),
            VStack::new(views![HStack::new(chips[..2].to_vec()).spacing(8.0), HStack::new(chips[2..].to_vec()).spacing(8.0)]).spacing(8.0),
            VStack::new(chips.clone()).spacing(8.0),
        ],
    );
    let sub_text = match f.engine.cloud() {
        None => cx.t(Key::ObReadySub).to_owned(),
        Some(pr) => fill(cx.t(Key::ObReadySubCloud), &[("name", pr.display_name())]),
    };
    let prompts: Vec<String> = vec![
        f.folder.as_ref().map_or_else(|| cx.t(Key::ObExampleQVault).to_owned(), |i| i.question(cx.lang)),
        cx.t(Key::ObTry2).to_owned(),
    ];
    drop(f);
    let prompt_views: Vec<View> = prompts
        .into_iter()
        .map(|q| {
            let c = cx.ctl.clone();
            let label = HStack::new(views![
                icon(Icon::SparkB, 14.0, p.ac),
                Text::new(&q).font(sage_font(13.5, FontWeight::Regular)).foreground(p.tx).frame(FrameSpec::new().max_width(f64::INFINITY).alignment(Alignment::LEADING)),
                icon(Icon::Arrow, 14.0, p.tx3),
            ])
            .spacing(10.0)
            .padding_edges(Edges::VERTICAL, 11.0)
            .padding_edges(Edges::HORIZONTAL, 14.0)
            .background(RoundedRectangle::new(Radius::LG).fill(p.bg1))
            .overlay(RoundedRectangle::new(Radius::LG).stroke_border(p.bd, 1.0));
            Button::new(move || c.finish(Some(q.clone())), label).button_style(ButtonStyle::Plain).into_view()
        })
        .collect();
    let mut try_rows = vec![caption(cx.t(Key::ObTry), p.tx3).padding_edges(Edges::BOTTOM, 2.0)];
    try_rows.extend(prompt_views);
    VStack::new(views![
        mark,
        gap(16.0),
        enter(1, Text::new(cx.t(Key::ObReadyTitle)).sage_type(SageTextStyle::H1).foreground(p.tx).multiline_text_alignment(TextAlignment::Center).into_view()),
        gap(8.0),
        enter(
            2,
            Text::new(sub_text)
                .sage_type(SageTextStyle::Body)
                .foreground(p.tx2)
                .multiline_text_alignment(TextAlignment::Center)
                .fixed_size_axes(false, true)
        ),
        gap(20.0),
        enter(3, chips.into_view()),
        gap(22.0),
        enter(4, VStack::new(try_rows).alignment(HAlign::Leading).spacing(8.0).max_width_infinity()),
    ])
    .alignment(HAlign::Center)
    .spacing(0.0)
    .max_width_infinity()
}
