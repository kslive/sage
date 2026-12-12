// «Спросить в чате» (⌘L / «В чат» / слэш): диапазон цитаты — выделение с номерами строк (1-based),
// пустое выделение → абзац под кареткой. Плюс локализуемые подписи (setLabels/label).
import { test } from "node:test";
import assert from "node:assert/strict";
import { Text } from "@codemirror/state";
import { quoteRange, setLabels, label } from "../src/core.js";

const doc = Text.of(["# План", "", "первая строка", "вторая строка", "", "хвост"]);
const pos = (line, col = 0) => doc.line(line).from + col;

test("выделение внутри одной строки", () => {
  assert.deepEqual(quoteRange(doc, pos(3, 0), pos(3, 6)), { text: "первая", fromLine: 3, toLine: 3 });
});

test("выделение через строки; обратный порядок концов", () => {
  const q = quoteRange(doc, pos(4, 6), pos(3, 0));
  assert.equal(q.text, "первая строка\nвторая");
  assert.deepEqual([q.fromLine, q.toLine], [3, 4]);
});

test("выделение до начала следующей строки не захватывает её", () => {
  const q = quoteRange(doc, pos(3), pos(5));
  assert.deepEqual([q.fromLine, q.toLine], [3, 4]);
});

test("пустое выделение → абзац под кареткой", () => {
  assert.deepEqual(quoteRange(doc, pos(4, 2), pos(4, 2)), { text: "первая строка\nвторая строка", fromLine: 3, toLine: 4 });
  assert.deepEqual(quoteRange(doc, pos(6, 1), pos(6, 1)), { text: "хвост", fromLine: 6, toLine: 6 });
});

test("пустая строка → пустая цитата (чат без вложения)", () => {
  assert.deepEqual(quoteRange(doc, pos(2), pos(2)), { text: "", fromLine: 2, toLine: 2 });
});

test("label: фолбэк до sageSetStrings, затем строка из Rust", () => {
  setLabels({});
  assert.equal(label("toChat", "В чат"), "В чат");
  setLabels({ toChat: "Ask in chat" });
  assert.equal(label("toChat", "В чат"), "Ask in chat");
  setLabels(null);
  assert.equal(label("toChat", "В чат"), "В чат");
});
