// sage.gen.spell (2.0): sageSetSpellcheck реально переключает атрибут spellcheck у contentDOM
// (в 1.1.0 CM6 всегда ставил spellcheck="false", настройка ни на что не влияла).
// 1) чистая функция spellcheckAttrs; 2) собранный бандл editor.js в jsdom — мост window.sage*.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";
import { JSDOM } from "jsdom";
import { spellcheckAttrs } from "../src/core.js";

const here = dirname(fileURLToPath(import.meta.url));
const bundlePath = join(here, "../../resources/editor/editor.js");

test("spellcheckAttrs → атрибут contentDOM", () => {
  assert.deepEqual(spellcheckAttrs(true), { spellcheck: "true" });
  assert.deepEqual(spellcheckAttrs(false), { spellcheck: "false" });
});

// Бандл в jsdom: postMessage → массив, чтобы проверить сообщения моста.
function loadBundle() {
  const dom = new JSDOM('<!DOCTYPE html><body><div id="editor"></div></body>', {
    runScripts: "outside-only", pretendToBeVisual: true,
  });
  const w = dom.window;
  const sent = [];
  w.webkit = { messageHandlers: { sage: { postMessage: (m) => sent.push(JSON.parse(JSON.stringify(m))) } } };
  // CM6 меряет геометрию — в jsdom её нет: нулевые прямоугольники достаточно.
  w.Range.prototype.getClientRects = () => ({ length: 0, item: () => null, [Symbol.iterator]: function* () {} });
  w.Range.prototype.getBoundingClientRect = () => ({ left: 0, right: 0, top: 0, bottom: 0, width: 0, height: 0 });
  w.eval(readFileSync(bundlePath, "utf8"));
  return { w, sent, content: () => w.document.querySelector(".cm-content") };
}

test("бандл: ready, затем sageSetSpellcheck переключает spellcheck и переживает sageSetDoc", () => {
  const { w, sent, content } = loadBundle();
  assert.equal(sent[0].type, "ready");
  assert.equal(content().getAttribute("spellcheck"), "false");   // до настройки — как CM6 по умолчанию
  w.sageSetSpellcheck(true);
  assert.equal(content().getAttribute("spellcheck"), "true");
  w.sageSetDoc("# Заметка\n\nтекст", 1);                          // новый EditorState — настройка сохраняется
  assert.equal(content().getAttribute("spellcheck"), "true");
  w.sageSetSpellcheck(false);
  assert.equal(content().getAttribute("spellcheck"), "false");
});

test("бандл: sageGetDoc отдаёт текст и эпоху последнего sageSetDoc", () => {
  const { w } = loadBundle();
  w.sageSetDoc("abc", 7);
  const d = w.sageGetDoc();
  assert.equal(d.text, "abc");
  assert.equal(d.epoch, 7);
});

test("бандл: ввод сразу после sageSetDoc не теряется (нет 30-мс окна подавления)", () => {
  const { w } = loadBundle();
  w.sageSetDoc("abc", 4);
  w.sageInsertText("Z");                                         // без ожидания
  const st = plain(w.sageDocState());
  assert.equal(st.epoch, 4);
  assert.match(st.text || "", /Z/, "правка должна быть в ожидающей отправке");
});

test("бандл: sageDocState — текст только при неотправленном вводе, seq растёт, doc несёт seq", async () => {
  const { w, sent } = loadBundle();
  w.sageSetDoc("abc", 3);
  await new Promise((r) => setTimeout(r, 40));                    // suppress снимается через 30 мс
  assert.deepEqual(plain(w.sageDocState()), { epoch: 3, seq: 0 });     // ничего не набрано
  w.sageInsertText("X");                                         // ввод → дебаунс 250 мс
  const st = w.sageDocState();
  assert.equal(st.epoch, 3);
  assert.equal(st.seq, 1);
  assert.match(st.text, /X/);
  assert.deepEqual(plain(w.sageDocState()), { epoch: 3, seq: 1 });     // таймер снят — повторно пусто
  w.sageInsertText("Y");
  await new Promise((r) => setTimeout(r, 300));                   // дебаунс отправил doc
  const doc = sent.filter((m) => m.type === "doc").pop();
  assert.equal(doc.seq, 2);
  assert.equal(doc.epoch, 3);
  assert.deepEqual(plain(w.sageDocState()), { epoch: 3, seq: 2 });
  assert.equal(w.sageGetDoc().seq, 2);
});

// Объекты из jsdom-окна — другой realm (deepStrictEqual сравнивает прототипы).
function plain(v) { return JSON.parse(JSON.stringify(v)); }
