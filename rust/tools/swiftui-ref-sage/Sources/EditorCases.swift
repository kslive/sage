// Editor (W15) references: the ORIGINAL `EditorView` chrome of Sage 1.1.0
// (Projects/EditorFeature/Sources/EditorView.swift: editorSurface, editorLoadingPlaceholder, floatingAIBar,
// aiOverlay, appliedToast, linkPopover, outlineRail, emptyState, noSelectionState) at forced states, paired 1:1
// with `sage_app::ui::editor::preview::cases()` (rust/tools/sage-visual-diff/src/editor.rs). Replaced for
// ImageRenderer, identically on the Rust side:
// - WebEditorView (WKWebView, nothing drawn before the document loads) → Color.clear;
// - the AppKit-backed TextFields → their text / `sagePlaceholder` at the plain field's own height;
// - the answer ScrollView → its content (it fits under the 300 pt cap, `aiAnswerHeight` = content height);
//   the link list ScrollView → its content in the same `maxHeight: 220` greedy frame;
// - Buttons → their labels (`.plain`), hover off; AskSagePill sweep 0°, AIGlowBorder 0°, TypingDots phase 0,
//   skeleton shimmer at `shimmerPhase`; vm/@State → constants; `locale.strings` → the en values.
import AppKit
import CoreKit
import DesignSystem
import SwiftUI

private enum EditorEN {
    static let askInline = "Ask Sage about this text"
    static let aiAsk = "Ask Sage…"
    static let aiThinking = "Sage is thinking…"
    static let aiFailed = "No response from the model"
    static let aiApplied = "Applied"
    static let linkURL = "Link (URL)"
    static let linkNote = "Note (.md)"
    static let linkText = "Text"
    static let linkAdd = "Add"
    static let cancel = "Cancel"
    static let search = "Search"
    static let outline = "Outline"
    static let info = "Info"
    static let words = "Words"
    static let edited = "Edited"
    static let newNote = "New note"
    static let openFolder = "Open folder"
    static let emptyVaultTitle = "No notes yet"
    static let emptyVaultBody = "There are no .md files in this folder. Create your first note or open another folder with notes."
    static let noSelectionTitle = "No note selected"
    static let noSelectionBody = "Pick a note from the list on the left, or create a new one."
}

/// Skeleton shimmer phase of the references (Motion.swift ShimmerModifier: −1 → 1).
private let shimmerPhase: CGFloat = 0

@MainActor private func plainFieldHeight(_ font: NSFont) -> CGFloat {
    let f = NSTextField()
    f.isBezeled = false
    f.isBordered = false
    f.drawsBackground = false
    f.font = font
    return f.intrinsicContentSize.height
}

/// `TextField("", text:).textFieldStyle(.plain)` with no `.font` → `.body` (system 13).
@MainActor private var bodyFieldHeight: CGFloat { plainFieldHeight(.systemFont(ofSize: 13)) }
@MainActor private var sageFieldHeight: CGFloat {
    plainFieldHeight(NSFont(name: "GeneralSans-Regular", size: 13.5) ?? .systemFont(ofSize: 13.5 * 0.93))
}

private struct LinkForced {
    enum Mode: Hashable { case url, note }
    struct Hit { let title: String; let relPath: String }
    var mode: Mode
    var text = ""
    var url = ""
    var query = ""
    var hits: [Hit] = []
    var createSuggestion: String?
    var canAddURL: Bool { !url.trimmingCharacters(in: .whitespaces).isEmpty }
}

private struct SurfaceForced: View {
    var ready = true
    var barOpen = false
    var prompt = ""
    var streaming = false
    var error = false
    var result = ""
    var showApplied = false
    var link: LinkForced?
    @Environment(\.palette) private var palette

    var body: some View {
        ZStack(alignment: .bottom) {
            palette.bg
            Color.clear // WebEditorView
            if !ready {
                editorLoadingPlaceholder
            }
            if barOpen {
                aiOverlay
            } else {
                floatingAIBar
            }
            if let link { linkPopover(link) }
        }
        .overlay(alignment: .top) { appliedToast }
    }

    private var editorLoadingPlaceholder: some View {
        let fracs: [CGFloat] = [0.97, 0.87, 0.76, 0.94, 0.81, 0.53, 0.90, 0.68, 0.79, 0.87]
        return GeometryReader { geo in
            let colW = max(180, min(620, geo.size.width - 120))
            ZStack(alignment: .top) {
                palette.bg
                VStack(alignment: .leading, spacing: 13) {
                    skeletonBar(width: colW * 0.42, height: 24)
                    Color.clear.frame(height: 10)
                    ForEach(Array(fracs.enumerated()), id: \.offset) { _, f in
                        skeletonBar(width: max(40, colW * f), height: 12)
                    }
                }
                .frame(width: colW, alignment: .leading)
                .frame(maxWidth: .infinity)
                .padding(.top, 52)
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
    }

    /// SkeletonBar(width:height:) (animated) with the shimmer pinned at `shimmerPhase`.
    private func skeletonBar(width: CGFloat, height: CGFloat) -> some View {
        RoundedRectangle(cornerRadius: 5, style: .continuous)
            .fill(palette.bg3)
            .frame(width: width, height: height)
            .modifier(ShimmerForced(phase: shimmerPhase, palette: palette))
    }

    @ViewBuilder private var appliedToast: some View {
        if showApplied {
            HStack(spacing: 6) {
                SparkMark(size: 12, color: palette.ac)
                Text(EditorEN.aiApplied).font(.sage(12, .medium)).foregroundStyle(palette.tx)
            }
            .padding(.vertical, 7).padding(.horizontal, 12)
            .background(palette.bg2, in: Capsule())
            .overlay(Capsule().strokeBorder(palette.ac, lineWidth: 1))
            .sageElevation(palette)
            .padding(.top, 12)
        }
    }

    private var floatingAIBar: some View {
        AskPillForced(title: EditorEN.askInline, angle: 0)
            .padding(.bottom, 20)
    }

    private var aiOverlay: some View {
        VStack(spacing: 10) {
            if error || (streaming && result.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty) {
                HStack(spacing: 8) {
                    if error {
                        Image(systemName: "exclamationmark.triangle").font(.system(size: 12)).foregroundStyle(palette.tx2)
                        Text(EditorEN.aiFailed).font(.sage(12.5)).foregroundStyle(palette.tx2)
                    } else {
                        TypingDotsForced(color: palette.ac, phase: 0)
                        Text(EditorEN.aiThinking).font(.sage(12.5)).foregroundStyle(palette.ac)
                    }
                    Spacer(minLength: 0)
                }
                .padding(.vertical, 12).padding(.horizontal, 18)
                .frame(maxWidth: 660)
                .background(palette.bg2, in: RoundedRectangle(cornerRadius: Radius.lg))
                .modifier(AIGlowForced(active: streaming, cornerRadius: Radius.lg, rotation: 0))
                .sageElevation(palette)
            }
            if !result.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                Group {
                    if streaming {
                        Text(result).font(.sage(14)).foregroundStyle(palette.tx)
                    } else {
                        MarkdownBlocksView(MarkdownService().render(result))
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .fixedSize(horizontal: false, vertical: true)
                .padding(.vertical, 12).padding(.horizontal, 18)
                .frame(maxWidth: 660)
                .background(palette.bg2, in: RoundedRectangle(cornerRadius: Radius.lg))
                .modifier(AIGlowForced(active: streaming, cornerRadius: Radius.lg, rotation: 0))
                .sageElevation(palette)
            }
            HStack(spacing: 9) {
                SparkMark(size: 15, color: palette.ac)
                Text(prompt)
                    .foregroundStyle(palette.tx)
                    .frame(maxWidth: .infinity, alignment: .leading).frame(height: bodyFieldHeight)
                    .sagePlaceholder(EditorEN.aiAsk, when: prompt.isEmpty)
                Image(systemName: "xmark").font(.system(size: 12)).foregroundStyle(palette.tx3)
            }
            .padding(.vertical, 11).padding(.horizontal, 18)
            .frame(maxWidth: 660)
            .background(palette.bg2, in: RoundedRectangle(cornerRadius: Radius.xl))
            .overlay(RoundedRectangle(cornerRadius: Radius.xl).strokeBorder(palette.bd2, lineWidth: 1))
            .sageElevation(palette)
        }
        .padding(.horizontal, 24)
        .padding(.bottom, 20)
    }

    private func linkPopover(_ lm: LinkForced) -> some View {
        ZStack {
            Color.black.opacity(palette.isDark ? 0.18 : 0.07)
            VStack(alignment: .leading, spacing: 12) {
                SageSegmented(
                    [SegmentItem(tag: LinkForced.Mode.url, label: EditorEN.linkURL),
                     SegmentItem(tag: LinkForced.Mode.note, label: EditorEN.linkNote)],
                    selection: .constant(lm.mode), accentSelected: true)
                linkField(EditorEN.linkText, text: lm.text)
                if lm.mode == .url {
                    linkField("URL", text: lm.url)
                    HStack(spacing: 8) {
                        Spacer()
                        SageButton(EditorEN.cancel, kind: .secondary) {}
                        SageButton(EditorEN.linkAdd) {}
                    }
                    .opacity(lm.canAddURL ? 1 : 0.6)
                } else {
                    linkField(EditorEN.search, text: lm.query)
                    VStack(spacing: 1) {
                        ForEach(Array(lm.hits.enumerated()), id: \.offset) { _, hit in
                            HStack(spacing: 8) {
                                SageGlyphIcon(.fileDoc, size: 14, color: palette.tx3)
                                Text(hit.title).font(.sage(13, .medium)).foregroundStyle(palette.tx).lineLimit(1)
                                Spacer(minLength: 8)
                                Text(hit.relPath).font(.system(size: 11.5, design: .monospaced))
                                    .foregroundStyle(palette.tx3).lineLimit(1)
                            }
                            .padding(.vertical, 7).padding(.horizontal, 10)
                        }
                        if let create = lm.createSuggestion {
                            HStack(spacing: 8) {
                                Image(systemName: "plus.circle").font(.system(size: 13)).foregroundStyle(palette.ac)
                                Text("Create note «\(create)»").font(.sage(12.5)).foregroundStyle(palette.ac)
                                Spacer(minLength: 0)
                            }
                            .padding(.vertical, 8).padding(.horizontal, 10)
                        }
                    }
                    .frame(maxHeight: 220, alignment: .top) // ScrollView { … }.frame(maxHeight: 220)
                }
            }
            .padding(16)
            .frame(width: 440)
            .background(palette.bg2, in: RoundedRectangle(cornerRadius: Radius.lg))
            .overlay(RoundedRectangle(cornerRadius: Radius.lg).strokeBorder(palette.bd2, lineWidth: 1))
            .sageElevation(palette)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    private func linkField(_ placeholder: String, text: String) -> some View {
        Text(text).font(.sage(13.5))
            .foregroundStyle(palette.tx)
            .frame(maxWidth: .infinity, alignment: .leading).frame(height: sageFieldHeight)
            .sagePlaceholder(placeholder, when: text.isEmpty)
            .padding(.vertical, 9).padding(.horizontal, 12)
            .background(palette.inp, in: RoundedRectangle(cornerRadius: Radius.sm))
            .overlay(RoundedRectangle(cornerRadius: Radius.sm).strokeBorder(palette.bd, lineWidth: 1))
    }
}

private struct OutlineItemForced { let level: Int; let text: String }

/// `outlineRail` (variant B), `outlineWidthRaw` = 210, `modifiedAt` = nil → «—».
private struct OutlineRailForced: View {
    let items: [OutlineItemForced]
    let words: Int
    @Environment(\.palette) private var palette

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            Text(EditorEN.outline.uppercased()).sageType(.caption).foregroundStyle(palette.tx3).padding(.bottom, 12)
            ForEach(Array(items.enumerated()), id: \.offset) { _, item in
                Text(item.text)
                    .font(.sage(12.5))
                    .foregroundStyle(item.level == 1 ? palette.tx : palette.tx2)
                    .lineLimit(1)
                    .padding(.leading, CGFloat(item.level - 1) * 12)
                    .padding(.vertical, 5).padding(.horizontal, 8)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            Divider().overlay(palette.bd).padding(.vertical, 14)
            Text(EditorEN.info.uppercased()).sageType(.caption).foregroundStyle(palette.tx3).padding(.bottom, 10)
            infoRow(EditorEN.words, "\(words)")
            infoRow(EditorEN.edited, "—")
            Spacer()
        }
        .padding(.horizontal, 16).padding(.vertical, 20)
        .frame(width: 210)
        .overlay(alignment: .leading) { Rectangle().fill(palette.bd).frame(width: 1) }
        .overlay(alignment: .leading) { ResizeHandle(width: .constant(210), min: 180, max: 340, invert: true) }
    }

    private func infoRow(_ label: String, _ value: String) -> some View {
        HStack {
            Text(label).font(.sage(12)).foregroundStyle(palette.tx2)
            Spacer()
            Text(value).font(.system(size: 12)).foregroundStyle(palette.tx).monospacedDigit()
        }
        .padding(.vertical, 3)
    }
}

private struct EmptyStateForced: View {
    let hasNotes: Bool
    @Environment(\.palette) private var palette

    var body: some View {
        if hasNotes { noSelectionState } else { emptyState }
    }

    private var emptyState: some View {
        VStack(spacing: 0) {
            RoundedRectangle(cornerRadius: Radius.xl, style: .continuous)
                .fill(palette.bg2)
                .frame(width: 64, height: 64)
                .overlay(Text("📄").font(.sage(28)))
                .overlay(RoundedRectangle(cornerRadius: Radius.xl).strokeBorder(palette.bd, lineWidth: 1))
                .padding(.bottom, 18)
            Text(EditorEN.emptyVaultTitle).sageType(.h2).foregroundStyle(palette.tx).padding(.bottom, 7)
            Text(EditorEN.emptyVaultBody).sageType(.body).foregroundStyle(palette.tx2)
                .multilineTextAlignment(.center).frame(maxWidth: 360).padding(.bottom, 22)
            HStack(spacing: 10) {
                SageButton(EditorEN.newNote, icon: "plus") {}
                SageButton(EditorEN.openFolder, kind: .secondary, icon: "folder") {}
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    private var noSelectionState: some View {
        VStack(spacing: 0) {
            SparkLogo(size: 30, color: palette.ac).opacity(0.7).padding(.bottom, 18)
            Text(EditorEN.noSelectionTitle).sageType(.h2).foregroundStyle(palette.tx).padding(.bottom, 7)
            Text(EditorEN.noSelectionBody).sageType(.body).foregroundStyle(palette.tx2)
                .multilineTextAlignment(.center).frame(maxWidth: 360).padding(.bottom, 22)
            SageButton(EditorEN.newNote, icon: "plus") {}
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }
}

/// Editor content area 934×716 (1180×760 window − 246 sidebar − 44 titlebar); outline rail 210×716.
@MainActor func editorCases() -> [RefCase] {
    let w: CGFloat = 934, h: CGFloat = 716
    let answer = "**Итог встречи**\n\n- Запустить бету в пятницу\n- Обновить онбординг\n\nСледующий шаг — ревью дизайна."
    let notes = [LinkForced.Hit(title: "python-shpargalka", relPath: "Reference/python-shpargalka.md"),
                 LinkForced.Hit(title: "todo", relPath: "Notes/todo.md"),
                 LinkForced.Hit(title: "2026-12-01", relPath: "Work/W/Meetings/2026-12-01.md")]
    let outline = [OutlineItemForced(level: 1, text: "Планёрка"), OutlineItemForced(level: 2, text: "Задачи"),
                   OutlineItemForced(level: 3, text: "Детали"), OutlineItemForced(level: 2, text: "Решения")]
    var out: [RefCase] = []
    for dark in [true, false] {
        out.append(screenCase("editor_skeleton", w, h, dark: dark, "web view not ready: skeleton (shimmer pinned) + ⌘J pill") { _ in
            SurfaceForced(ready: false)
        })
        out.append(screenCase("editor_pill", w, h, dark: dark, "ready, ⌘J pill (sweep 0°)") { _ in SurfaceForced() })
        out.append(screenCase("ai_bar_open", w, h, dark: dark, "inline AI bar open, empty prompt") { _ in
            SurfaceForced(barOpen: true)
        })
        out.append(screenCase("ai_status_thinking", w, h, dark: dark, "streaming, no text yet: status card (dots phase 0, glow 0°)") { _ in
            SurfaceForced(barOpen: true, prompt: "перефразируй", streaming: true)
        })
        out.append(screenCase("ai_status_error", w, h, dark: dark, "aiError: status card") { _ in
            SurfaceForced(barOpen: true, error: true)
        })
        out.append(screenCase("ai_answer", w, h, dark: dark, "finished answer card (MarkdownBlocksView)") { _ in
            SurfaceForced(barOpen: true, result: answer)
        })
        out.append(screenCase("ai_applied_toast", w, h, dark: dark, "«Applied» capsule over the pill") { _ in
            SurfaceForced(showApplied: true)
        })
        out.append(screenCase("link_panel_url", w, h, dark: dark, "link popover, URL mode, text «Текст», URL empty") { _ in
            SurfaceForced(link: LinkForced(mode: .url, text: "Текст"))
        })
        out.append(screenCase("link_panel_note", w, h, dark: dark, "link popover, note mode, 3 notes, empty query") { _ in
            SurfaceForced(link: LinkForced(mode: .note, hits: notes))
        })
        out.append(screenCase("outline_rail", 210, h, dark: dark, "outline rail: 4 headings, 342 words, edited —") { _ in
            OutlineRailForced(items: outline, words: 342)
        })
        out.append(screenCase("empty_vault", w, h, dark: dark, "emptyState (vault without notes)") { _ in
            EmptyStateForced(hasNotes: false)
        })
        out.append(screenCase("no_selection", w, h, dark: dark, "noSelectionState") { _ in
            EmptyStateForced(hasNotes: true)
        })
    }
    return out
}
