// Shell (W14) references: the ORIGINAL bodies of Sage 1.1.0 `SidebarView` (workspaceSwitcher, navSection,
// treeHeader, treeContent's `FileRow`, footer — Projects/AppShellFeature/Sources/SidebarView.swift) and
// `TitlebarView` (TitlebarView.swift) at forced states. Replaced for ImageRenderer, identically on the Rust
// side (`sage_app::ui::shell_preview`):
// - the header `Menu`s (NSPopUpButton, not drawn by ImageRenderer) → their SF Symbol label in the 24 pt slot;
// - the tree `ScrollView` → its rows; `FileRow`/`TitlebarView` @State (hovering, crumbHover, pathCopied) and
//   router/tasks/locale → constants; `locale.strings` → the en values;
// - the titlebar's A | B `SageSegmented` is not shown (view ≠ editor: 2.0 replaces it with the outline toggle).
import AppKit
import DesignSystem
import SwiftUI

private enum ShellEN {
    static let search = "Search"
    static let chat = "Chat with Sage"
    static let files = "Files"
    static let localRunning = "running locally"
    static let ready = "ready"
}

private enum PhaseForced { case readyUnread, error }

private struct RowSpec {
    let name: String
    let depth: Int
    let isDirectory: Bool
    var mdCount: Int = 0
    var expanded = false
    var selected = false
    var hovering = false
    var phase: PhaseForced?
}

/// `AITaskBadge` (private in SidebarView.swift) for the static phases.
private struct AITaskBadgeForced: View {
    let phase: PhaseForced
    var isFolder = false
    @Environment(\.palette) private var palette

    var body: some View {
        switch phase {
        case .readyUnread:
            HStack(spacing: 4) {
                SparkMark(size: 8, color: palette.ac)
                Text(ShellEN.ready).font(.sage(10, .semibold)).foregroundStyle(palette.ac).lineLimit(1)
            }
            .padding(.horizontal, 7).padding(.vertical, 1)
            .background(palette.acs, in: Capsule())
            .fixedSize()
        case .error:
            Image(systemName: "exclamationmark.triangle.fill").font(.system(size: 10)).foregroundStyle(palette.error)
        }
    }
}

/// `FileRow.body` (not renaming), `@State hovering` forced.
private struct FileRowForced: View {
    let node: RowSpec
    @Environment(\.palette) private var palette

    private var selected: Bool { node.selected }
    private var expanded: Bool { node.expanded }
    private var hovering: Bool { node.hovering }
    private var aiPhase: PhaseForced? { node.phase }
    private var indent: CGFloat { CGFloat(min(node.depth, 6)) * 16 + 8 }
    private var rowVPad: CGFloat { node.isDirectory ? 6 : 5 }
    private var contentH: CGFloat? { node.isDirectory ? 16 : 15 }
    private var fileReady: Bool { !node.isDirectory && aiPhase == .readyUnread }
    private var iconColor: Color { (selected || fileReady) ? palette.ac : (node.isDirectory ? palette.tx2 : palette.tx3) }
    /// `sidebarShowsHoverAsk(hovering:isRenaming:hasTask:)`.
    private var showHoverButtons: Bool { hovering && aiPhase == nil }
    private var rowBg: Color {
        if fileReady { return palette.ac.opacity(0.06) }
        return selected ? palette.bgh : .clear
    }
    /// `sidebarReservesStatusSlot(hasTask:isDirectory:mdCount:)`.
    private var hasTrailingContent: Bool { aiPhase != nil || (node.isDirectory && node.mdCount > 0) }
    private let statusSlot: CGFloat = 26
    private let statusSlotH: CGFloat = 18

    @ViewBuilder private var rowIcon: some View {
        if node.isDirectory {
            SageGlyphIcon(expanded ? .folderOpen : .folderClosed, size: 16, color: iconColor)
        } else {
            SageGlyphIcon(.fileDoc, size: 15, color: iconColor)
        }
    }

    var body: some View {
        HStack(spacing: 8) {
            if node.isDirectory {
                SageGlyphIcon(.chevron, size: 11, color: palette.tx3)
                    .rotationEffect(.degrees(expanded ? 90 : 0))
            } else {
                Color.clear.frame(width: 11, height: 11)
            }
            rowIcon.frame(width: 16)
            Text(node.name)
                .font(.sage(12.5, fileReady ? .semibold : (selected ? .medium : .regular)))
                .foregroundStyle((selected || fileReady) ? palette.tx : palette.tx2)
                .lineLimit(1)
            Spacer(minLength: 4)
            smallStatus
                .frame(width: hasTrailingContent ? statusSlot : 0, height: hasTrailingContent ? statusSlotH : nil, alignment: .trailing)
                .opacity(showHoverButtons ? 0 : 1)
        }
        .frame(height: contentH)
        .padding(.leading, indent)
        .padding(.trailing, 10)
        .padding(.vertical, rowVPad)
        .background(rowBg, in: RoundedRectangle(cornerRadius: Radius.xs))
        .overlay(alignment: .leading) { treeGuides }
        .overlay(alignment: .leading) { accentBar }
        .overlay(alignment: .trailing) {
            if showHoverButtons {
                SparkMark(size: 14, color: palette.ac).frame(width: 24, height: 24).contentShape(Rectangle())
                    .padding(.trailing, 8)
            } else if node.isDirectory, aiPhase == .readyUnread {
                AITaskBadgeForced(phase: .readyUnread, isFolder: true)
                    .padding(.horizontal, 4).padding(.vertical, 3)
                    .padding(.trailing, 6)
            }
        }
    }

    @ViewBuilder private var treeGuides: some View {
        if node.depth >= 1 {
            ZStack(alignment: .leading) {
                ForEach(1 ... min(node.depth, 6), id: \.self) { level in
                    Rectangle().fill(palette.bd).frame(width: 1)
                        .offset(x: CGFloat(level - 1) * 16 + 15)
                }
            }
        }
    }

    @ViewBuilder private var accentBar: some View {
        if selected || fileReady {
            RoundedRectangle(cornerRadius: 1).fill(palette.ac)
                .frame(width: 2).padding(.vertical, rowVPad)
        }
    }

    @ViewBuilder private var smallStatus: some View {
        if let phase = aiPhase {
            if node.isDirectory, phase == .readyUnread {
                Color.clear
            } else {
                AITaskBadgeForced(phase: phase).frame(width: 22, height: statusSlotH).contentShape(Rectangle())
            }
        } else if node.isDirectory, node.mdCount > 0 {
            Text("\(node.mdCount)").font(.sage(11)).foregroundStyle(palette.tx3)
        }
    }
}

/// `treeContent`'s `LazyVStack` (no scroll view).
private struct RowsForced: View {
    let rows: [RowSpec]

    var body: some View {
        VStack(spacing: 1) {
            ForEach(Array(rows.enumerated()), id: \.offset) { _, r in FileRowForced(node: r) }
        }
        .padding(.horizontal, 8)
        .padding(.bottom, 8)
    }
}

/// `SidebarView.body` with the tree's rows inline.
private struct SidebarForced: View {
    let rows: [RowSpec]
    var chatActive = false
    @Environment(\.palette) private var palette

    var body: some View {
        VStack(spacing: 0) {
            Color.clear.frame(height: 28)
            workspaceSwitcher
            navSection
            Divider().overlay(palette.bd).padding(.horizontal, Spacing.sm).padding(.vertical, 6)
            VStack(spacing: 0) {
                treeHeader
                if !rows.isEmpty { RowsForced(rows: rows) }
                Spacer()
            }
            .frame(maxHeight: .infinity)
            footer
        }
        .frame(maxWidth: .infinity)
        .background(palette.bg1)
        .overlay(alignment: .trailing) { Rectangle().fill(palette.bd).frame(width: 1) }
    }

    private var workspaceSwitcher: some View {
        HStack(spacing: 9) {
            RoundedRectangle(cornerRadius: Radius.xs, style: .continuous)
                .fill(LinearGradient(colors: [Color(hex: "#1C2A22"), Color(hex: "#11151A")],
                                     startPoint: .topLeading, endPoint: .bottomTrailing))
                .frame(width: 24, height: 24)
                .overlay(SparkLogo(size: 13, color: palette.ac))
            VStack(alignment: .leading, spacing: 1) {
                Text("Notes").sageType(.uiMedium).foregroundStyle(palette.tx).lineLimit(1)
                Text("~/Notes").font(.sage(11)).foregroundStyle(palette.tx3).lineLimit(1)
            }
            Spacer(minLength: 0)
            Image(systemName: "chevron.up.chevron.down").font(.system(size: 11)).foregroundStyle(palette.tx3)
        }
        .padding(.horizontal, 12).padding(.vertical, 11)
        .contentShape(Rectangle())
        .padding(.horizontal, 8)
        .padding(.top, 4)
    }

    private var navSection: some View {
        VStack(spacing: 2) {
            navRow(icon: "magnifyingglass", title: ShellEN.search, shortcut: "⌘F")
            navRow(icon: "bubble.left", title: ShellEN.chat, active: chatActive)
        }
        .padding(.horizontal, 8)
        .padding(.top, 4)
    }

    private func navRow(icon: String, title: String, shortcut: String? = nil, active: Bool = false) -> some View {
        HStack(spacing: 9) {
            Image(systemName: icon).font(.system(size: 13)).frame(width: 16)
            Text(title).sageType(.ui)
            Spacer(minLength: 0)
            if let shortcut {
                Text(shortcut).font(.sage(10.5)).foregroundStyle(palette.tx3)
                    .padding(.horizontal, 5).overlay(RoundedRectangle(cornerRadius: 4).strokeBorder(palette.bd, lineWidth: 1))
            } else if active {
                StatusDot(size: 6)
            }
        }
        .foregroundStyle(active ? palette.tx : palette.tx2)
        .padding(.horizontal, 9).padding(.vertical, 7)
        .background(active ? palette.bgh : .clear, in: RoundedRectangle(cornerRadius: Radius.xs))
        .contentShape(Rectangle())
    }

    private var treeHeader: some View {
        HStack(spacing: 4) {
            Text(ShellEN.files.uppercased()).sageType(.caption).foregroundStyle(palette.tx3)
            Spacer()
            Image(systemName: "arrow.up.arrow.down").font(.system(size: 12, weight: .medium))
                .foregroundStyle(palette.tx3).frame(width: 24, height: 24)
            Image(systemName: "plus").font(.system(size: 13, weight: .medium))
                .foregroundStyle(palette.tx3).frame(width: 24, height: 24)
        }
        .padding(.horizontal, 14).padding(.bottom, 6).padding(.top, 8)
    }

    private var footer: some View {
        HStack(spacing: 9) {
            StatusDot(size: 7)
            VStack(alignment: .leading, spacing: 1) {
                Text("Qwen3.5 4B").font(.sage(12, .medium)).foregroundStyle(palette.tx).lineLimit(1)
                Text(ShellEN.localRunning).font(.sage(10.5)).foregroundStyle(palette.tx3)
            }
            Spacer(minLength: 0)
            GearIcon(size: 14, color: palette.tx3).frame(width: 24, height: 24).contentShape(Rectangle())
        }
        .padding(.horizontal, 12).padding(.vertical, 9)
        .overlay(alignment: .top) { Rectangle().fill(palette.bd).frame(height: 1) }
    }
}

/// `TitlebarView.body`, `crumbHover` false, `pathCopied` forced, router.view ≠ editor.
private struct TitlebarForced: View {
    let crumbs: [String]
    var sidebarOpen = true
    var hasNote = true
    var pathCopied = false
    let themeIcon: String
    @Environment(\.palette) private var palette

    var body: some View {
        HStack(spacing: 10) {
            if !sidebarOpen {
                Color.clear.frame(width: 68, height: 1)
            }
            Image(systemName: "sidebar.left").font(.system(size: 15)).foregroundStyle(palette.tx2)
            breadcrumb
            Spacer(minLength: 0)
            Image(systemName: themeIcon)
                .font(.sage(14))
                .foregroundStyle(palette.tx2)
                .frame(width: 30, height: 30)
                .overlay(RoundedRectangle(cornerRadius: Radius.sm).strokeBorder(palette.bd, lineWidth: 1))
                .contentShape(Rectangle())
        }
        .padding(.horizontal, 12)
        .frame(height: 44)
        .overlay(alignment: .bottom) { Rectangle().fill(palette.bd).frame(height: 1) }
    }

    @ViewBuilder private var breadcrumb: some View {
        let items = collapsedCrumbs
        HStack(spacing: 6) {
            ForEach(Array(items.enumerated()), id: \.offset) { idx, item in
                if idx > 0 { Text("/").foregroundStyle(palette.tx3) }
                let isLast = idx == items.count - 1
                Text(item)
                    .foregroundStyle(isLast ? palette.tx : palette.tx3)
                    .fontWeight(isLast ? .medium : .regular)
                    .lineLimit(1)
            }
            if hasNote {
                if pathCopied {
                    HStack(spacing: 5) {
                        SageGlyphIcon(.check, size: 12, color: palette.ac)
                        Text("Copied").font(.sage(11.5, .medium)).foregroundStyle(palette.ac)
                    }
                    .padding(.horizontal, 8).frame(height: 24)
                    .background(palette.acs, in: RoundedRectangle(cornerRadius: Radius.xs))
                } else {
                    SageGlyphIcon(.copy, size: 13, color: palette.tx3)
                        .frame(width: 24, height: 24)
                        .background(Color.clear, in: RoundedRectangle(cornerRadius: Radius.xs))
                }
            }
        }
        .font(.sage(12.5))
    }

    private var collapsedCrumbs: [String] {
        guard crumbs.count > 4 else { return crumbs }
        return [crumbs[0], "…"] + crumbs.suffix(2)
    }
}

@MainActor func shellCases() -> [RefCase] {
    let tree = [
        RowSpec(name: "Projects", depth: 0, isDirectory: true, mdCount: 12, expanded: true),
        RowSpec(name: "Roadmap", depth: 1, isDirectory: false, selected: true),
        RowSpec(name: "Ideas", depth: 1, isDirectory: false, hovering: true),
        RowSpec(name: "Archive", depth: 1, isDirectory: true, mdCount: 3),
        RowSpec(name: "Meeting notes", depth: 2, isDirectory: false),
        RowSpec(name: "Inbox", depth: 0, isDirectory: true, mdCount: 4),
        RowSpec(name: "Daily", depth: 0, isDirectory: true, mdCount: 0),
        RowSpec(name: "Readme", depth: 0, isDirectory: false),
    ]
    let ai = [
        RowSpec(name: "Research", depth: 0, isDirectory: true, mdCount: 7, phase: .readyUnread),
        RowSpec(name: "Draft", depth: 1, isDirectory: false, phase: .error),
        RowSpec(name: "Plan", depth: 1, isDirectory: false, hovering: true, phase: .error),
        RowSpec(name: "Archive", depth: 0, isDirectory: true, mdCount: 3, hovering: true),
    ]
    var out: [RefCase] = []
    for dark in [true, false] {
        out.append(screenCase("shell_sidebar", 246, 600, dark: dark, "sidebar: switcher, nav, FILES, 8 rows (expanded / selected / hover ✦ / nested), footer") { _ in
            SidebarForced(rows: tree).frame(width: 246, height: 600)
        })
        out.append(screenCase("shell_sidebar_empty", 246, 600, dark: dark, "sidebar of an empty vault, vault chat active") { _ in
            SidebarForced(rows: [], chatActive: true).frame(width: 246, height: 600)
        })
        out.append(screenCase("shell_rows_ai", 246, 150, dark: dark, "rows: folder «ready» pill, file ⚠ error, error + hover, folder hover ✦") { p in
            RowsForced(rows: ai).frame(width: 246, height: 150, alignment: .top).background(p.bg1)
        })
        out.append(screenCase("shell_titlebar_note", 934, 44, dark: dark, "titlebar: Notes / Projects / Roadmap + copy, moon") { _ in
            TitlebarForced(crumbs: ["Notes", "Projects", "Roadmap"], themeIcon: "moon.fill").frame(width: 934, height: 44)
        })
        out.append(screenCase("shell_titlebar_deep", 934, 44, dark: dark, "titlebar: sidebar hidden, 6 segments collapsed, «Copied», sun") { _ in
            TitlebarForced(crumbs: ["Notes", "Work", "2026", "Q3", "Planning", "Roadmap"], sidebarOpen: false, pathCopied: true,
                           themeIcon: "sun.max.fill").frame(width: 934, height: 44)
        })
        out.append(screenCase("shell_titlebar_empty", 934, 44, dark: dark, "titlebar: no note (Notes / Editor), auto theme") { _ in
            TitlebarForced(crumbs: ["Notes", "Editor"], hasNote: false, themeIcon: "circle.lefthalf.filled").frame(width: 934, height: 44)
        })
    }
    return out
}
