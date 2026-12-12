// sage-design component cases. Paired 1:1 with rust/tools/sage-visual-diff/src/design.rs: same base names,
// sizes, bodies; each base renders for dark/light × the 5 accents (`<base>__<d|l>_<accent>`).
import CoreKit
import DesignSystem
import SwiftUI

private func noop() {}

/// Inline markdown exactly as MarkdownService builds it (`.inlineOnlyPreservingWhitespace`).
private func md(_ s: String) -> AttributedString {
    (try? AttributedString(markdown: s, options: .init(interpretedSyntax: .inlineOnlyPreservingWhitespace))) ?? AttributedString(s)
}

private func swatch(_ c: Color) -> some View {
    Rectangle().fill(c).frame(width: 32, height: 32)
}

private let glyphs: [SageGlyph] = [.chevron, .folderClosed, .folderOpen, .fileDoc, .copy, .clock, .clockLarge,
                                    .trash, .sort, .viewList, .plus, .check, .panel]

/// Fixed toast ids (UUIDs are identities only, never drawn).
private func toast(_ icon: String, _ text: String, _ kind: ToastKind, subtitle: String? = nil, action: String? = nil) -> Toast {
    Toast(icon: icon, text: text, subtitle: subtitle, kind: kind,
          action: action.map { ToastAction(label: $0, route: .openUpdates) })
}

@MainActor let designComponents: [Component] = [
    Component("ds_palette", 336, 120, "ThemePalette tokens as 32x32 swatches (row 1 surfaces/borders, row 2 text/accent/status)") { p in
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 6) { swatch(p.bg); swatch(p.bg1); swatch(p.bg2); swatch(p.bg3); swatch(p.bgh); swatch(p.inp); swatch(p.bd); swatch(p.bd2) }
            HStack(spacing: 6) { swatch(p.tx); swatch(p.tx2); swatch(p.tx3); swatch(p.ac); swatch(p.acs); swatch(p.error); swatch(p.obTop); swatch(p.onAccent) }
        }
        .padding(12)
    },
    Component("ds_type", 460, 330, "SageTextStyle scale displayXL…mono in tx") { p in
        VStack(alignment: .leading, spacing: 6) {
            Text("Sage 2.0").sageType(.displayXL)
            Text("Заметки и чат").sageType(.h1)
            Text("Настройки").sageType(.h2)
            Text("Модели на Mac").sageType(.h3)
            Text("Спросите Sage о своих заметках").sageType(.body)
            Text("Whole vault · 1494 notes").sageType(.ui)
            Text("Открыть папку").sageType(.uiMedium)
            Text("RECENT · НЕДАВНИЕ").sageType(.caption)
            Text("12:34 · 4.4 GB").sageType(.mono)
        }
        .foregroundStyle(p.tx)
        .padding(16)
    },
    Component("ds_font_sage", 360, 140, "Font.sage(13, weight) regular/medium/semibold/bold/heavy") { p in
        VStack(alignment: .leading, spacing: 4) {
            Text("Regular · Обычный").font(.sage(13))
            Text("Medium · Средний").font(.sage(13, .medium))
            Text("Semibold · Полужирный").font(.sage(13, .semibold))
            Text("Bold · Жирный").font(.sage(13, .bold))
            Text("Heavy → Bold").font(.sage(13, .heavy))
        }
        .foregroundStyle(p.tx)
        .padding(12)
    },
    Component("ds_icons_brand", 420, 100, "SparkLogo 24/40, SparkMark 16/24, GearIcon 15/24, githubMark 20, AppMark 74") { p in
        HStack(spacing: 14) {
            SparkLogo(size: 24, color: p.ac)
            SparkLogo(size: 40)
            SparkMark(size: 16, color: p.ac)
            SparkMark(size: 24, color: p.tx)
            GearIcon(size: 15, color: p.tx2)
            GearIcon(size: 24, color: p.tx)
            SVGShape(SageIcons.githubMark, viewBox: CGSize(width: 16, height: 16)).fill(p.tx).frame(width: 20, height: 20)
            AppMark(size: 74)
        }
        .padding(13)
    },
    Component("ds_glyphs", 400, 104, "13 SageGlyph line icons at 12 (tx2), 16 (tx), 20 (ac)") { p in
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 8) { ForEach(glyphs.indices, id: \.self) { SageGlyphIcon(glyphs[$0], size: 12, color: p.tx2) } }
            HStack(spacing: 8) { ForEach(glyphs.indices, id: \.self) { SageGlyphIcon(glyphs[$0], size: 16, color: p.tx) } }
            HStack(spacing: 8) { ForEach(glyphs.indices, id: \.self) { SageGlyphIcon(glyphs[$0], size: 20, color: p.ac) } }
        }
        .padding(12)
    },
    Component("ds_button", 440, 200, "SageButton primary/secondary/ghost, hover replicas, icon, fullWidth") { _ in
        VStack(alignment: .leading, spacing: 12) {
            HStack(spacing: 10) {
                SageButton("Продолжить", action: noop)
                SageButton("Назад", kind: .secondary, action: noop)
                SageButton("Пропустить", kind: .ghost, action: noop)
            }
            HStack(spacing: 10) {
                ButtonForced(title: "Продолжить")
                ButtonForced(title: "Назад", kind: .secondary)
                ButtonForced(title: "Пропустить", kind: .ghost)
            }
            SageButton("Скачать", icon: "arrow.down.circle", action: noop)
            SageButton("Во всю ширину", kind: .secondary, fullWidth: true, action: noop).frame(width: 300)
        }
        .padding(14)
    },
    Component("ds_ask_pill", 380, 110, "AskSagePill at sweep angle 0 / 135, hover, no shortcut") { _ in
        VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 12) {
                AskPillForced(title: "Спросить Sage", angle: 0)
                AskPillForced(title: "Спросить Sage", angle: 135)
            }
            HStack(spacing: 12) {
                AskPillForced(title: "Ask Sage", angle: 270, hovering: true)
                AskPillForced(title: "Спросить", shortcut: nil, angle: 45)
            }
        }
        .padding(12)
    },
    Component("ds_toggle", 120, 40, "SageToggle off / on") { _ in
        HStack(spacing: 12) {
            SageToggle(isOn: .constant(false))
            SageToggle(isOn: .constant(true))
        }
        .padding(9)
    },
    Component("ds_segmented", 300, 120, "SageSegmented: 2 items, mono A|B, 3 items accentSelected") { _ in
        VStack(alignment: .leading, spacing: 12) {
            SageSegmented([SegmentItem(tag: 0, label: "Превью"), SegmentItem(tag: 1, label: "Markdown")], selection: .constant(0))
            SageSegmented([SegmentItem(tag: 0, label: "A", monospaced: true), SegmentItem(tag: 1, label: "B", monospaced: true)],
                          selection: .constant(1))
            SageSegmented([SegmentItem(tag: 0, label: "На Mac"), SegmentItem(tag: 1, label: "DeepSeek"), SegmentItem(tag: 2, label: "GLM")],
                          selection: .constant(1), accentSelected: true)
        }
        .padding(12)
    },
    Component("ds_badge_dot", 240, 40, "SageBadge, StatusDot default and 9/error") { p in
        HStack(spacing: 12) {
            SageBadge("Рекомендуем")
            StatusDot()
            StatusDot(size: 9, color: p.error)
        }
        .padding(10)
    },
    Component("ds_circular", 520, 150, "CircularProgress 0 / 0.42 / 1 / error, 64/4 at 0.66") { _ in
        HStack(spacing: 16) {
            CircularProgress(fraction: 0)
            CircularProgress(fraction: 0.42)
            CircularProgress(fraction: 1)
            CircularProgress(fraction: 0.3, showError: true)
            CircularProgress(fraction: 0.66, diameter: 64, lineWidth: 4)
        }
        .padding(12)
    },
    Component("ds_linear", 300, 64, "LinearProgress 0 / 0.42 / 1 (h 4), width 260") { _ in
        VStack(spacing: 10) {
            LinearProgress(fraction: 0)
            LinearProgress(fraction: 0.42)
            LinearProgress(fraction: 1, height: 4)
        }
        .frame(width: 260)
        .padding(12)
    },
    Component("ds_skeleton", 320, 84, "SkeletonBar static 220 / 140x9, shimmer replica at phase 0") { p in
        VStack(alignment: .leading, spacing: 8) {
            SkeletonBar(width: 220, animated: false)
            SkeletonBar(width: 140, height: 9, animated: false)
            RoundedRectangle(cornerRadius: 5, style: .continuous).fill(p.bg3).frame(width: 260, height: 11)
                .modifier(ShimmerForced(phase: 0, palette: p))
        }
        .padding(12)
    },
    Component("ds_spinner", 140, 44, "SageSpinner replicas at 0° (16), 90° (20, tx2), 200° (24)") { p in
        HStack(spacing: 12) {
            SpinnerForced(rotation: 0)
            SpinnerForced(size: 20, color: p.tx2, rotation: 90)
            SpinnerForced(size: 24, rotation: 200)
        }
        .padding(10)
    },
    Component("ds_glow_ring", 200, 64, "GlowRing replicas: 15/9 start, 15/9 end, 26/14/7 start") { _ in
        HStack(spacing: 18) {
            GlowRingForced(on: false)
            GlowRingForced(on: true)
            GlowRingForced(size: 26, sparkSize: 14, corner: 7, on: false)
        }
        .padding(16)
    },
    Component("ds_typing_dots", 260, 32, "TypingDots replicas phase 0/1/2 (tx3) + ac phase 1") { p in
        HStack(spacing: 20) {
            TypingDotsForced(phase: 0)
            TypingDotsForced(phase: 1)
            TypingDotsForced(phase: 2)
            TypingDotsForced(color: p.ac, phase: 1)
        }
        .padding(12)
    },
    Component("ds_ai_glow", 600, 120, "aiGlowBorder inactive (original) + active replicas at 0° / 120°") { p in
        HStack(spacing: 30) {
            RoundedRectangle(cornerRadius: 11, style: .continuous).fill(p.bg2).frame(width: 160, height: 70)
                .aiGlowBorder(active: false, cornerRadius: 11)
            RoundedRectangle(cornerRadius: 11, style: .continuous).fill(p.bg2).frame(width: 160, height: 70)
                .modifier(AIGlowForced(active: true, cornerRadius: 11, rotation: 0))
            RoundedRectangle(cornerRadius: 11, style: .continuous).fill(p.bg2).frame(width: 160, height: 70)
                .modifier(AIGlowForced(active: true, cornerRadius: 11, rotation: 120))
        }
        .padding(25)
    },
    Component("ds_onboarding_bg", 520, 340, "OnboardingBackground replica, loop start") { _ in
        OnboardingBackgroundForced(animate: false)
    },
    Component("ds_onboarding_bg_end", 520, 340, "OnboardingBackground replica, loop far end") { _ in
        OnboardingBackgroundForced(animate: true)
    },
    Component("ds_toast", 460, 300, "ToastView success/error/info + actionable card (subtitle, Открыть)") { _ in
        VStack(alignment: .trailing, spacing: 14) {
            ToastView(toast("✓", "Заметка создана", .success))
            ToastView(toast("⚠️", "Не удалось сохранить", .error))
            ToastView(toast("ℹ︎", "Синхронизация выключена", .info))
            ToastView(toast("✦", "Sage ответил", .success, subtitle: "в Daily/2026-06-21.md", action: "Открыть"), onAction: noop)
        }
        .padding(24)
    },
    Component("ds_markdown", 480, 760, "MarkdownBlocksView: every block kind") { _ in
        MarkdownBlocksView([
            .heading(level: 1, text: md("Планёрка")),
            .paragraph(md("Обсудили **релиз 2.0**, `cargo test` и [заметку](Work/W/Meetings/2026-06-21.md).")),
            .heading(level: 2, text: md("Задачи")),
            .checkItem(checked: false, text: md("Проверить OTA"), sourceLine: 5),
            .checkItem(checked: true, text: md("Собрать *dev*-сборку"), sourceLine: 6),
            .bullet(text: md("Поиск по хранилищу"), depth: 0),
            .bullet(text: md("Индекс в фоне"), depth: 1),
            .numbered(index: 1, text: md("Онбординг")),
            .numbered(index: 12, text: md("What's New")),
            .quote(md("Скорость — прежде всего.")),
            .callout(kind: "note", text: md("Sage видит только эту папку.")),
            .code(language: "swift", code: "let x = 42\nprint(x)"),
            .table(headers: [md("Модель"), md("Размер")], rows: [[md("Qwen3.5 4B"), md("2.9 GB")], [md("GigaChat"), md("5.1 GB")]]),
            .divider,
            .heading(level: 3, text: md("Итоги")),
        ], onToggleCheck: { _ in })
        .frame(width: 440)
        .padding(20)
    },
    Component("ds_placeholder_hover", 280, 70, "sagePlaceholder over an empty field + HoverHighlight replica") { p in
        VStack(alignment: .leading, spacing: 10) {
            Color.clear.frame(width: 220, height: 18).sagePlaceholder("Спросите о заметках…", when: true)
            Text("Наведение").font(.sage(13)).foregroundStyle(p.tx).padding(6).modifier(HoverHighlightForced(color: p.bgh))
        }
        .padding(10)
    },
    Component("ds_elevation", 340, 150, "sageElevation(palette) and sageElevationLow cards") { p in
        HStack(spacing: 40) {
            RoundedRectangle(cornerRadius: 11, style: .continuous).fill(p.bg2).frame(width: 110, height: 70).sageElevation(p)
            RoundedRectangle(cornerRadius: 11, style: .continuous).fill(p.bg2).frame(width: 110, height: 70).sageElevationLow()
        }
        .padding(30)
    },
]

/// Every reference case: the design matrix, then screen slices' cases (one line per screen file).
@MainActor func allCases() -> [RefCase] {
    designComponents.flatMap { $0.cases() }
        + searchCases()
        + editorCases()
        + shellCases()
}
