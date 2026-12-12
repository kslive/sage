//! A read-only chat for first launch. Choices determine one scripted
//! exchange and the draft of the next one. No model, key, mic or timer.

use kit_ui::prelude::*;
use sage_core::localization::{Key, fill};
use sage_design::prelude::*;

use super::Cx;
use super::art::{Icon, icon};
use super::flow::{Step, Voice};

pub(super) struct Exchange {
    question: String,
    answer: String,
    lookup: Option<(String, String)>,
    pub draft: String,
}

impl Exchange {
    pub fn for_selection(cx: &Cx, step: Step, model: &str) -> Exchange {
        let f = cx.ctl.flow();
        let text = |k| cx.t(k).to_owned();
        let prompt = || f.folder.as_ref().map_or_else(|| text(Key::ObExampleQVault), |i| i.question(cx.lang));
        let mut lookup = None;
        let (question, answer, draft) = match step {
            Step::Language => (text(Key::ObPvLanguageQ), text(Key::ObPvLanguageA), text(Key::ObPvFolderQ)),
            Step::Folder if f.scanning => (text(Key::ObPvInsideQ), text(Key::ObPvScanning), text(Key::ObPvInsideQ)),
            Step::Folder => match &f.folder {
                None => (text(Key::ObPvFolderQ), text(Key::ObPvFolderA), text(Key::ObPvInsideQ)),
                Some(info) => (text(Key::ObPvInsideQ), info.greeting(cx.lang), prompt()),
            },
            Step::Ai => {
                let draft = fill(cx.t(Key::ObPvNextQ), &[("name", model)]);
                let answer = match &f.folder {
                    Some(info) => {
                        lookup = Some(info.step(cx.lang));
                        info.answer(cx.lang)
                    }
                    None => text(Key::ObPvFolderA),
                };
                (prompt(), answer, draft)
            }
            Step::Voice => match f.voice {
                Voice::Off => (text(Key::ObPvTypingQ), text(Key::ObPvTypingA), text(Key::ObTry2)),
                Voice::Model(id) => {
                    let name = sage_speech::catalog::spec(id).map_or(id, |s| s.name);
                    (text(Key::ObPvDictateQ), fill(cx.t(Key::ObPvDictateA), &[("name", name)]), text(Key::ObPvLive))
                }
            },
            Step::Setup => {
                let s = f.summary();
                let answer = if s.complete {
                    Key::ObPvReady
                } else if s.failed.is_some() {
                    Key::ObPvSetupFailed
                } else if s.verifying {
                    Key::ObPvSetupCheck
                } else {
                    Key::ObPvSetupWait
                };
                let draft = cx.ctl.0.first_prompt.borrow().clone().unwrap_or_else(prompt);
                (text(Key::ObPvSetupQ), text(answer), draft)
            }
        };
        Exchange { question, answer, lookup, draft }
    }

    /// The greeting, both avatars and the input remain mounted. Only the
    /// words and the optional lookup change. The lookup is the same real
    /// folder count that the user sees on the left.
    pub fn thread(&self, cx: &Cx, narrow: bool, inset: f64) -> View {
        let p = cx.p;
        let motion = cx.ctl.motion();
        let size = if narrow { 13.0 } else { 14.0 };
        let font = sage_font(size, FontWeight::Regular);
        let assistant = |text: Text, duration: f64, delay: f64, lines: usize| {
            HStack::new(views![
                icon(Icon::SparkB, 12.0, p.ac)
                    .frame(FrameSpec::fixed(22.0, 22.0)).background(Circle::new().fill(p.acs)),
                text.font(font.clone()).foreground(p.tx).line_spacing(2.5).line_limit(Some(lines))
                    .fixed_size_axes(false, true)
                    .reveal_words(if motion { duration } else { 0.0 }, delay)
                    .frame(FrameSpec::new().max_width(f64::INFINITY).alignment(Alignment::LEADING)),
            ])
            .alignment(VAlign::Top)
            .spacing(if narrow { 7.0 } else { 10.0 })
        };
        let hello = assistant(Text::new(cx.t(Key::ObPvHello)), 0.27, 0.0, 2).id("ob.greeting");
        let question = HStack::new(views![
            Spacer::min_length(8.0),
            Text::new(&self.question)
                .font(font.clone()).foreground(p.tx).line_limit(Some(2))
                .fixed_size_axes(false, true)
                .padding_edges(Edges::VERTICAL, 8.0)
                .padding_edges(Edges::HORIZONTAL, 12.0)
                .background(RoundedRectangle::new(14.0).fill(p.acs))
                .overlay(RoundedRectangle::new(14.0).stroke_border(p.ac.opacity(0.18), 1.0)),
        ])
        .spacing(0.0)
        .id(("ob.question", self.question.clone()));
        let question = if motion {
            question.transition(Transition::opacity_from(0.58)
                .combined(Transition::offset(0.0, 5.0)).insertion_only().animation(Animation::ease_out(0.21)))
        } else {
            question
        };
        let lookup = self.lookup.as_ref().map(|(title, meta)| {
            let v = HStack::new(views![
                icon(Icon::FolderOpen, 14.0, p.ac),
                Text::new(title).foreground(p.tx).line_limit(Some(1)),
                Spacer::min_length(3.0),
                (!narrow).then(|| Text::new(meta).foreground(p.tx3).line_limit(Some(1))),
                icon(Icon::Check, 12.0, p.ac),
            ])
            .spacing(7.0)
            .font(sage_font(12.0, FontWeight::Regular))
            .padding_edges(Edges::VERTICAL, 7.0)
            .padding_edges(Edges::HORIZONTAL, 10.0)
            .background(RoundedRectangle::new(10.0).fill(p.bg1))
            .overlay(RoundedRectangle::new(10.0).stroke_border(p.bd, 1.0))
            .padding_edges(Edges::LEADING, if narrow { 0.0 } else { 32.0 })
            .id("ob.lookup");
            if motion {
                v.transition(Transition::opacity_from(0.42).combined(Transition::offset(0.0, 4.0))
                    .insertion_only().animation(Animation::ease_out(0.21).delay(0.06)))
            } else {
                v
            }
        });
        // Only FolderInfo::answer contains Markdown. Folder labels and user
        // language choices remain verbatim even if a name includes '*'.
        let answer = if lookup.is_some() { Text::markdown_inline(&self.answer) } else { Text::new(&self.answer) };
        let duration = (self.answer.split_whitespace().count() as f64 * 0.055).clamp(0.24, 0.70);
        let reply = assistant(answer, duration, if lookup.is_some() { 0.18 } else { 0.085 }, if narrow { 5 } else { 6 })
            .id("ob.answer");
        VStack::new(views![hello, question, lookup, reply])
            .alignment(HAlign::Leading)
            .spacing(if narrow { 12.0 } else { 16.0 })
            .padding_edges(Edges::TOP, if narrow { 14.0 } else { 19.0 })
            .padding_edges(Edges::HORIZONTAL, inset + 2.0)
            .padding_edges(Edges::BOTTOM, 8.0)
            .frame(FrameSpec::new().max_width(f64::INFINITY).max_height(f64::INFINITY).alignment(Alignment::TOP_LEADING))
            .clipped()
            .id("ob.thread")
    }
}
