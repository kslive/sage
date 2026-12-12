import CoreGraphics
import CoreKit
import DesignSystem
import Foundation
import ImageIO
import SwiftUI
import UniformTypeIdentifiers

/// One reference case: a body rendered with one palette (dark/light × accent).
struct RefCase {
    let name: String
    let category: String
    let palette: ThemePalette
    let width: CGFloat
    let height: CGFloat
    let description: String
    let body: @MainActor (ThemePalette) -> AnyView

    var scheme: ColorScheme { palette.isDark ? .dark : .light }

    /// The exact wrapper every case is rendered in (= `SageThemeContainer` + the Rust runner's frame):
    /// palette in the environment, accent tint, fixed frame, palette `bg` behind, colour scheme.
    @MainActor func framed() -> some View {
        body(palette)
            .environment(\.palette, palette)
            .tint(palette.ac)
            .frame(width: width, height: height, alignment: .topLeading)
            .background(palette.bg)
            .environment(\.colorScheme, scheme)
    }

    /// Renders offscreen at scale 2 and writes `<dir>/<name>.png`. Returns the manifest entry.
    @MainActor func render(into dir: URL) throws -> [String: Any] {
        let renderer = ImageRenderer(content: framed())
        renderer.scale = 2
        renderer.isOpaque = true
        renderer.colorMode = .nonLinear
        guard let image = renderer.cgImage else { throw RefError("ImageRenderer produced no image for \(name)") }
        try writeSRGBPNG(image, to: dir.appendingPathComponent("\(name).png"))
        return [
            "name": name, "category": category, "scheme": palette.isDark ? "dark" : "light",
            "width": Double(width), "height": Double(height), "description": description,
        ]
    }
}

/// One component rendered for both schemes × the 5 accents: `<base>__<d|l>_<accent>`.
struct Component {
    let base: String
    let width: CGFloat
    let height: CGFloat
    let description: String
    let body: @MainActor (ThemePalette) -> AnyView

    init(_ base: String, _ width: CGFloat, _ height: CGFloat, _ description: String,
         _ body: @escaping @MainActor (ThemePalette) -> some View) {
        self.base = base
        self.width = width
        self.height = height
        self.description = description
        self.body = { AnyView(body($0)) }
    }

    func cases() -> [RefCase] {
        var out: [RefCase] = []
        for dark in [true, false] {
            for accent in AccentPreset.all {
                let p = dark ? ThemePalette.dark(accent: accent) : ThemePalette.light(accent: accent)
                out.append(RefCase(name: "\(base)__\(dark ? "d" : "l")_\(accent.id)", category: "design", palette: p,
                                   width: width, height: height, description: description, body: body))
            }
        }
        return out
    }
}

/// A single screen case (screen slices: one palette, explicit name), e.g. `screenCase("search_recent", 600, 420, dark: true, ...)`
/// → `search_recent__d_green`. Screen owners add `Sources/<Screen>Cases.swift` with a `@MainActor func <screen>Cases() -> [RefCase]`
/// and one line in `allCases()` (CasesDesign.swift); the Rust twin is an area in rust/tools/sage-visual-diff.
@MainActor func screenCase(_ base: String, _ width: CGFloat, _ height: CGFloat, dark: Bool, accent: AccentPreset = .green,
                           _ description: String, _ body: @escaping @MainActor (ThemePalette) -> some View) -> RefCase {
    let p = dark ? ThemePalette.dark(accent: accent) : ThemePalette.light(accent: accent)
    return RefCase(name: "\(base)__\(dark ? "d" : "l")_\(accent.id)", category: "screens", palette: p, width: width, height: height,
                   description: description, body: { AnyView(body($0)) })
}

struct RefError: Error, CustomStringConvertible {
    let description: String
    init(_ d: String) { description = d }
}

/// Redraws `image` into an 8-bit sRGB RGBA bitmap and encodes it as PNG (no NSImage/TIFF round trip).
func writeSRGBPNG(_ image: CGImage, to url: URL) throws {
    let srgb = CGColorSpace(name: CGColorSpace.sRGB)!
    guard let ctx = CGContext(data: nil, width: image.width, height: image.height, bitsPerComponent: 8,
                              bytesPerRow: 0, space: srgb, bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue) else {
        throw RefError("CGContext failed")
    }
    ctx.draw(image, in: CGRect(x: 0, y: 0, width: image.width, height: image.height))
    guard let out = ctx.makeImage(),
          let dest = CGImageDestinationCreateWithURL(url as CFURL, UTType.png.identifier as CFString, 1, nil) else {
        throw RefError("PNG encode setup failed for \(url.path)")
    }
    CGImageDestinationAddImage(dest, out, nil)
    guard CGImageDestinationFinalize(dest) else { throw RefError("PNG write failed for \(url.path)") }
}

func writeJSON(_ value: Any, to url: URL) throws {
    let data = try JSONSerialization.data(withJSONObject: value, options: [.prettyPrinted, .sortedKeys, .withoutEscapingSlashes])
    try data.write(to: url)
}

@MainActor func runRender(outdir: String, filter: String?) throws {
    let dir = URL(fileURLWithPath: outdir)
    try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
    var manifest: [[String: Any]] = []
    let filters = filter.map { $0.split(separator: ",").map(String.init) }
    for c in allCases() where filters.map({ fs in fs.contains { c.name.contains($0) } }) ?? true {
        manifest.append(try c.render(into: dir))
    }
    try writeJSON(manifest, to: dir.appendingPathComponent("manifest.json"))
    print("wrote \(manifest.count) cases + manifest.json to \(dir.path)")
}

/// Facts about `ImageRenderer` that decide how the Rust cases must be built.
@MainActor func runProbe() {
    final class Flag { var fired = false }
    let flag = Flag()
    struct AppearProbe: View {
        let flag: Flag
        @State private var on = false
        var body: some View {
            Rectangle().fill(on ? Color.white : Color.black).frame(width: 4, height: 4)
                .onAppear { flag.fired = true; on = true }
        }
    }
    let r = ImageRenderer(content: AppearProbe(flag: flag))
    r.scale = 1
    let img = r.cgImage!
    let ctx = CGContext(data: nil, width: 4, height: 4, bitsPerComponent: 8, bytesPerRow: 16,
                        space: CGColorSpace(name: CGColorSpace.sRGB)!, bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
    ctx.draw(img, in: CGRect(x: 0, y: 0, width: 4, height: 4))
    let px = ctx.data!.load(as: UInt8.self)
    print("onAppear fired: \(flag.fired); state change visible in the render: \(px > 128)")
}
