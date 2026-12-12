// SwiftUI ground truth for sage-design, rendered OFFSCREEN with ImageRenderer (no NSApplication run
// loop, no windows). Build: ../build.sh (Command Line Tools only).
import Foundation

@main
struct SwiftUIRefSage {
    @MainActor static func main() {
        let args = CommandLine.arguments
        let usage = "usage: swiftui-ref-sage render <outdir> [name-filter[,filter…]] | swiftui-ref-sage list | swiftui-ref-sage probe"
        guard args.count >= 2 else {
            FileHandle.standardError.write(Data((usage + "\n").utf8))
            exit(2)
        }
        RefFonts.register()
        do {
            switch args[1] {
            case "render" where args.count >= 3: try runRender(outdir: args[2], filter: args.count > 3 ? args[3] : nil)
            case "list": for c in allCases() { print("\(c.name)\t\(Int(c.width))x\(Int(c.height))") }
            case "probe": runProbe()
            default:
                FileHandle.standardError.write(Data((usage + "\n").utf8))
                exit(2)
            }
        } catch {
            FileHandle.standardError.write(Data("error: \(error)\n".utf8))
            exit(1)
        }
    }
}
