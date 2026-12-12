// Search palette (W04) references: the ORIGINAL `SearchView.panel` body of Sage 1.1.0
// (Projects/SearchFeature/Sources/SearchView.swift:44-170) at forced states. Replaced for ImageRenderer,
// identically on the Rust side (`sage_app::ui::search::panel_body`):
// - the AppKit-backed TextField → its text at the plain field's own height (NSTextField intrinsic);
// - the NSScrollView → its content (every case fits under the 420 pt cap, so nothing scrolls);
// - Buttons → their labels (`.plain` draws the label as is), hover off;
// - SageSpinner / shimmer → 0° / phase 0 replicas; vm/@State → constants; `locale.strings` → the en values.
import AppKit
import CoreKit
import DesignSystem
import SwiftUI

private struct Row {
    let title: String
    let snippet: String
    let path: String
}

private enum SearchEN {
    static let placeholder = "Search all notes…"
    static let noResults = "No results"
    static let askSub = "Ask the local AI across all notes"
    static let searching = "Searching…"
    static let recent = "Recent"
    static let results = "Results"
    static let askPrefix = "Ask Sage"
}

@MainActor private func fieldHeight(_ size: CGFloat) -> CGFloat {
    let f = NSTextField()
    f.isBezeled = false
    f.isBordered = false
    f.drawsBackground = false
    f.font = NSFont(name: "GeneralSans-Regular", size: size) ?? .systemFont(ofSize: size * 0.93)
    return f.intrinsicContentSize.height
}

private struct PanelForced: View {
    let query: String
    var loading = false
    var rows: [Row] = []
    var selectedIndex = 0
    @Environment(\.palette) private var palette

    private var isEmpty: Bool { !query.isEmpty && rows.isEmpty && !loading }
    private var askIndex: Int { rows.count }

    var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 11) {
                Image(systemName: "magnifyingglass").font(.system(size: 16)).foregroundStyle(palette.tx3)
                Text(query).font(.sage(16)).foregroundStyle(palette.tx)
                    .frame(maxWidth: .infinity, alignment: .leading).frame(height: fieldHeight(16))
                    .sagePlaceholder(SearchEN.placeholder, when: query.isEmpty)
                Text("ESC").font(.sage(11)).foregroundStyle(palette.tx3)
                    .padding(.vertical, 2).padding(.horizontal, 7)
                    .overlay(RoundedRectangle(cornerRadius: 5).strokeBorder(palette.bd, lineWidth: 1))
            }
            .padding(.horizontal, 18).padding(.vertical, 15)
            .overlay(alignment: .bottom) { Rectangle().fill(palette.bd).frame(height: 1) }

            VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: 7) {
                    Text(heading).sageType(.caption).foregroundStyle(palette.tx3)
                    if loading { SpinnerForced(size: 12, rotation: 0) }
                }
                .padding(.horizontal, 10).padding(.vertical, 6)

                if loading {
                    ForEach(0 ..< 4, id: \.self) { _ in skeletonRow }
                } else if isEmpty {
                    Text(SearchEN.noResults).font(.sage(13)).foregroundStyle(palette.tx3)
                        .frame(maxWidth: .infinity).padding(26)
                } else {
                    ForEach(Array(rows.enumerated()), id: \.offset) { idx, row in
                        resultRow(row, selected: idx == selectedIndex)
                    }
                }

                Rectangle().fill(palette.bd).frame(height: 1).padding(.vertical, 6).padding(.horizontal, 4)
                askRow
            }
            .padding(7)
        }
        .background(palette.bg2, in: RoundedRectangle(cornerRadius: Radius.xl, style: .continuous))
        .overlay(RoundedRectangle(cornerRadius: Radius.xl).strokeBorder(palette.bd2, lineWidth: 1))
        .sageElevation(palette)
    }

    private var heading: String {
        query.isEmpty ? SearchEN.recent.uppercased() : (loading ? SearchEN.searching.uppercased() : SearchEN.results.uppercased())
    }

    private func resultRow(_ result: Row, selected: Bool) -> some View {
        HStack(spacing: 13) {
            Image(systemName: "doc.text").font(.system(size: 15)).foregroundStyle(palette.tx2).frame(width: 22)
            VStack(alignment: .leading, spacing: 2) {
                Text(result.title).font(.sage(13.5, .medium)).foregroundStyle(palette.tx).lineLimit(1)
                if !result.snippet.isEmpty {
                    Text(result.snippet).font(.sage(12)).foregroundStyle(palette.tx3).lineLimit(1)
                }
            }
            Spacer()
            Text(result.path).font(.sage(11.5)).foregroundStyle(palette.tx3)
                .padding(.vertical, 2).padding(.horizontal, 8)
                .background(palette.bg3, in: RoundedRectangle(cornerRadius: Radius.xs))
        }
        .padding(.horizontal, 11).padding(.vertical, 11).contentShape(Rectangle())
        .background(selected ? palette.bgh : .clear, in: RoundedRectangle(cornerRadius: Radius.md))
    }

    private var skeletonRow: some View {
        HStack(spacing: 13) {
            SkeletonBar(width: 18, height: 18, animated: false)
            VStack(alignment: .leading, spacing: 6) {
                RoundedRectangle(cornerRadius: 5, style: .continuous).fill(palette.bg3).frame(width: 200, height: 9)
                    .modifier(ShimmerForced(phase: 0, palette: palette))
                SkeletonBar(width: 320, height: 8, animated: false)
            }
            Spacer()
        }
        .padding(11)
    }

    private var askRow: some View {
        HStack(spacing: 13) {
            SparkMark(size: 15, color: palette.ac).frame(width: 22)
            VStack(alignment: .leading, spacing: 2) {
                Text(askLabel).font(.sage(13.5, .medium)).foregroundStyle(palette.ac)
                if !query.isEmpty {
                    Text(SearchEN.askSub).font(.sage(12)).foregroundStyle(palette.tx3)
                }
            }
            Spacer()
            Text("↵").font(.sage(11)).foregroundStyle(palette.tx3)
                .padding(.vertical, 2).padding(.horizontal, 7)
                .overlay(RoundedRectangle(cornerRadius: 5).strokeBorder(palette.bd, lineWidth: 1))
        }
        .padding(11).contentShape(Rectangle())
        .background(selectedIndex == askIndex ? palette.acs : .clear, in: RoundedRectangle(cornerRadius: Radius.md))
    }

    private var askLabel: String {
        query.isEmpty ? SearchEN.askSub : "\(SearchEN.askPrefix): «\(query)»"
    }
}

/// Palette panel 600 wide at 30 pt from the case's top-left (room for the elevation shadow).
@MainActor func searchCases() -> [RefCase] {
    let recent = [Row(title: "b", snippet: "", path: "/"), Row(title: "a", snippet: "", path: "/")]
    let results = [Row(title: "a", snippet: "…A all about git and commits…", path: "/"),
                   Row(title: "Roadmap", snippet: "no keyword here", path: "Work")]
    var out: [RefCase] = []
    for dark in [true, false] {
        out.append(screenCase("search_recent", 660, 460, dark: dark, "palette: empty query, 2 recents, first selected") { _ in
            PanelForced(query: "", rows: recent).frame(width: 600).padding(30)
        })
        out.append(screenCase("search_results", 660, 460, dark: dark, "palette: «git», 2 results, second selected") { _ in
            PanelForced(query: "git", rows: results, selectedIndex: 1).frame(width: 600).padding(30)
        })
        out.append(screenCase("search_loading", 660, 520, dark: dark, "palette: «git» loading (skeleton, spinner 0°, shimmer phase 0)") { _ in
            PanelForced(query: "git", loading: true).frame(width: 600).padding(30)
        })
        out.append(screenCase("search_empty", 660, 360, dark: dark, "palette: «zzzz», no results, ask row selected") { _ in
            PanelForced(query: "zzzz").frame(width: 600).padding(30)
        })
    }
    return out
}
