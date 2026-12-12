import CoreText
import Foundation

/// Registers the 6 bundled Sage faces (General Sans, Cabinet Grotesk) process-wide so DesignSystem's
/// `SageFontFamily.isAvailable` finds them (the app does this in `SageFonts.registerIfNeeded()`).
enum RefFonts {
    static let faces = [
        "GeneralSans-Regular", "GeneralSans-Medium", "GeneralSans-Semibold", "GeneralSans-Bold",
        "CabinetGrotesk-Bold", "CabinetGrotesk-Extrabold",
    ]

    /// `$SAGE_FONTS` or `<rust>/resources/fonts`, resolved from this source file's location.
    static var directory: URL {
        if let env = ProcessInfo.processInfo.environment["SAGE_FONTS"] {
            return URL(fileURLWithPath: env)
        }
        return URL(fileURLWithPath: #filePath) // rust/tools/swiftui-ref-sage/Sources/Fonts.swift
            .deletingLastPathComponent().deletingLastPathComponent()
            .deletingLastPathComponent().deletingLastPathComponent()
            .appendingPathComponent("resources/fonts")
    }

    /// Registers every face and verifies each PostScript name resolves to that exact face (Core Text
    /// silently substitutes otherwise). Exits on failure.
    static func register() {
        for name in faces {
            let url = directory.appendingPathComponent("\(name).otf")
            var error: Unmanaged<CFError>?
            CTFontManagerRegisterFontsForURL(url as CFURL, .process, &error)
            let resolved = CTFontCopyPostScriptName(CTFontCreateWithName(name as CFString, 12, nil)) as String
            guard resolved == name else {
                FileHandle.standardError.write(Data("font \(name) not registered from \(url.path) (resolved \(resolved))\n".utf8))
                exit(1)
            }
        }
    }
}
