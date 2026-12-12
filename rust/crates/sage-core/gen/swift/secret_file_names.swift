// Oracle for Sage secret file names: 1.1.0 `SecretStore.fileURL` uses
// `account.addingPercentEncoding(withAllowedCharacters: .alphanumerics) ?? account`.
// Prints a JSON array of {"account", "file"} for ASCII and Cyrillic vault paths (synthetic paths only).
// Built and run by `gen/swift_fixtures.sh` → `tests/fixtures/secret_file_names.json`.
import Foundation

let vaults = [
    "/Users/me/Documents/Notes",
    "/Users/me/Documents/my notes",
    "/Users/me/Library/Mobile Documents/iCloud~md~obsidian/Documents/Vault",
    "/Users/ivan/Документы/Заметки",
    "/Users/me/Мои заметки 2026",
    "/Volumes/Диск Ё/Ёлка-й (копия)",
    "/Users/me/vault.with.dots_and-dashes",
    "/Users/me/Ünïcödé/Café",
    "/Users/me/a+b=c&d?e#f%g",
    "/Users/me/emoji 📝",
    "/Users/me/tab\tand\nnewline",
]
var accounts = ["sage.deepseek.key", "sage.glm.key", "sage.git.token", ""]
accounts += vaults.map { "sage.git.token:" + $0 }

var rows: [[String: String]] = []
for account in accounts {
    let file = account.addingPercentEncoding(withAllowedCharacters: .alphanumerics) ?? account
    rows.append(["account": account, "file": file])
}
let encoder = JSONEncoder()
encoder.outputFormatting = [.prettyPrinted, .sortedKeys, .withoutEscapingSlashes]
let data = try encoder.encode(rows)
FileHandle.standardOutput.write(data)
FileHandle.standardOutput.write("\n".data(using: .utf8)!)
