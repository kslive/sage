// Encodes a synthetic 1.1.0 `chats.json` with the real `CoreKit/Sources/Domain/ChatModels.swift` types
// and `JSONEncoder()` defaults (exactly what `ChatStore` writes): every `ChatContext` case, both roles,
// a session without `vaultPath`. Built by `gen/swift_fixtures.sh` → `tests/fixtures/chats_v1.json`.
import Foundation

func uuid(_ s: String) -> UUID { UUID(uuidString: s)! }
func date(_ s: Double) -> Date { Date(timeIntervalSinceReferenceDate: s) }

let sessions = [
    ChatSession(
        id: uuid("0F6B2C1E-3D4A-4B5C-8D9E-0A1B2C3D4E5F"), title: "Что в папке Встречи?",
        context: .folder(name: "Встречи", fileCount: 12, path: "/Users/me/Notes/Работа/Встречи"),
        messages: [
            ChatMessage(id: uuid("11111111-2222-4333-8444-555555555555"), role: .user, text: "Что в папке?", createdAt: date(813179263.6)),
            ChatMessage(id: uuid("66666666-7777-4888-9999-AAAAAAAAAAAA"), role: .assistant,
                        text: "В папке 12 заметок:\n- [План](План.md)\n- **итоги**", createdAt: date(813179270.125)),
        ],
        updatedAt: date(813179270.125), vaultPath: "/Users/me/Notes"),
    ChatSession(
        id: uuid("ABCDEF01-2345-4678-89AB-CDEF01234567"), title: "Summary",
        context: .file(name: "2026-06-24", path: "/Users/me/Notes/Daily/2026-06-24.md"),
        messages: [ChatMessage(id: uuid("BBBBBBBB-CCCC-4DDD-8EEE-FFFFFFFFFFFF"), role: .user, text: "Summarize", createdAt: date(800000000))],
        updatedAt: date(800000000), vaultPath: "/Users/me/Notes"),
    ChatSession(id: uuid("C0FFEE00-0000-4000-8000-000000000001"), title: "Vault", context: .vault,
                messages: [], updatedAt: date(799999999.999), vaultPath: "/Users/me/Notes"),
    ChatSession(id: uuid("C0FFEE00-0000-4000-8000-000000000002"), title: "Старая сессия 1.0", context: .selection(fileName: "note.md"),
                messages: [ChatMessage(id: uuid("C0FFEE00-0000-4000-8000-000000000003"), role: .assistant, text: "", createdAt: date(1))],
                updatedAt: date(1), vaultPath: nil),
]
let data = try JSONEncoder().encode(sessions)
FileHandle.standardOutput.write(data)
