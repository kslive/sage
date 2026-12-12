// Generates 1.x `chats.json` fixtures with Sage 1.1.0's own Codable models (Projects/CoreKit/Sources/
// Domain/ChatModels.swift, identical in 1.0.0–1.1.0) and Foundation's default JSONEncoder — exactly what
// ChatStore.swift persisted. Synthetic text only. Run: crates/sage-ai/gen/chats_v1/gen.sh
import Foundation

let out = CommandLine.arguments[1]
let base = Date(timeIntervalSinceReferenceDate: 813_179_253.731_912)  // 2026-10-08, fractional seconds

func msg(_ role: ChatRole, _ text: String, _ dt: Double) -> ChatMessage {
    ChatMessage(id: UUID(), role: role, text: text, createdAt: base.addingTimeInterval(dt))
}

// 1.1.0: vaultPath set, every context case, Cyrillic, an action chip and a 📌 compaction message.
let v110: [ChatSession] = [
    ChatSession(
        title: "какие встречи у меня были вчера по папкам meetings",
        context: .vault,
        messages: [
            msg(.user, "здарова", 0),
            msg(.assistant, "Привет! Чем помочь?", 3.2),
            msg(.user, "какие встречи у меня были вчера по папкам meetings", 15),
            msg(.assistant, "Вчера были встречи: [Sync](Work/W/Meetings/2026-10-07 Sync.md).", 72.5),
        ],
        updatedAt: base.addingTimeInterval(72.5), vaultPath: "/Users/test/Документы/Хранилище"),
    ChatSession(
        title: "Кратко о заметке",
        context: .file(name: "План", path: "/Users/test/Документы/Хранилище/Проекты/План.md"),
        messages: [
            msg(.assistant, "📌 • Обсуждали план\n• Решили перенести дедлайн", 0),
            msg(.user, "Кратко о заметке", 100),
            msg(.assistant, "📄 Создал заметку «Итоги»", 101),
            msg(.assistant, "Готово: [Итоги](Проекты/Итоги.md)", 102.25),
        ],
        updatedAt: base.addingTimeInterval(102.25), vaultPath: "/Users/test/Документы/Хранилище"),
    ChatSession(
        title: "What is in this folder?",
        context: .folder(name: "Meetings", fileCount: 12, path: "/Users/test/Vault/Work/W/Meetings"),
        messages: [msg(.user, "What is in this folder?", 200), msg(.assistant, "12 notes.", 201)],
        updatedAt: base.addingTimeInterval(201), vaultPath: "/Users/test/Vault"),
    ChatSession(
        title: "sel",
        context: .selection(fileName: "Заметка.md"),
        messages: [],
        updatedAt: base.addingTimeInterval(300), vaultPath: "/Users/test/Vault"),
]

// 1.0.x-era sessions saved before `vaultPath` existed (field absent).
let v10x: [ChatSession] = [
    ChatSession(
        title: "привет",
        context: .vault,
        messages: [msg(.user, "привет", 0), msg(.assistant, "Привет!", 1)],
        updatedAt: base.addingTimeInterval(1), vaultPath: nil),
    ChatSession(
        title: "Папка",
        context: .folder(name: "Входящие", fileCount: 3, path: "/Users/test/Vault/Входящие"),
        messages: [msg(.user, "что тут?", 5), msg(.assistant, "Три заметки.", 6)],
        updatedAt: base.addingTimeInterval(6), vaultPath: nil),
]

func write(_ s: [ChatSession], _ name: String) throws {
    let data = try JSONEncoder().encode(s)
    try data.write(to: URL(fileURLWithPath: out).appendingPathComponent(name), options: .atomic)
}
try write(v110, "chats-1.1.0.json")
try write(v10x, "chats-1.0.x.json")
