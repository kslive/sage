import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";
import { JSDOM } from "jsdom";
import { spellcheckAttrs } from "../src/core.js";

const here = dirname(fileURLToPath(import.meta.url));
const bundlePath = join(here, "../../build/assets/editor/editor.js");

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
  w.SageAndroid = { postMessage: m => sent.push(JSON.parse(m)) };
  // CM6 меряет геометрию — в jsdom её нет: нулевые прямоугольники достаточно.
  w.Range.prototype.getClientRects = () => ({ length: 0, item: () => null, [Symbol.iterator]: function* () {} });
  w.Range.prototype.getBoundingClientRect = () => ({ left: 0, right: 0, top: 0, bottom: 0, width: 0, height: 0 });
  w.eval(readFileSync(bundlePath, "utf8"));
  return { w, sent, content: () => w.document.querySelector(".cm-content") };
}


test("loads a note without editing it, including frontmatter", () => {
  const {w,sent,content}=loadBundle();
  try {
    assert.equal(sent[0].type,"ready");
    const md="---\ntitle: Йога\n---\n# План";
    w.sageSetDoc(md,7,"Дом");
    assert.equal(content().getAttribute("spellcheck"),"false");
    assert.equal(w.sageSnapshot().text,md);
    assert.equal(w.sageSnapshot().seq,0);
    assert.equal(w.sageSnapshot().epoch,7);
    assert.equal(sent.length,1);
  } finally {w.close();}
});

test("snapshot flushes typing immediately and never sends it into a new document", async()=>{
  const {w,sent}=loadBundle();
  try {
    w.sageSetDoc("abc",4,"Notes");
    w.sageCommand("bold");
    assert.equal(sent.at(-1).type,"dirty");
    const old=w.sageSnapshot();
    assert.equal(old.epoch,4);
    assert.equal(old.seq,1);
    assert.equal(old.text,"****abc");
    w.sageSetDoc("def",5,"");
    w.sageCommand("undo");
    assert.equal(w.sageSnapshot().text,"def");
    w.sageCommand("italic");
    await new Promise(resolve=>setTimeout(resolve,220));
    const docs=sent.filter(m=>m.type==="doc");
    assert.equal(docs.length,1);
    assert.equal(docs[0].epoch,5);
    assert.equal(docs[0].seq,1);
    assert.equal(docs[0].text,"**def");
  } finally {w.close();}
});

test("a wiki link with an alias opens the note and heading without leaving the editor",()=>{
  const {w,sent}=loadBundle();
  try {
    w.sageSetDoc("[[Планы#Встреча|здесь]]",9,"");
    const el=w.document.querySelector("[data-href]");
    assert.equal(el?.textContent,"здесь");
    el.dispatchEvent(new w.MouseEvent("mousedown",{bubbles:true}));
    assert.equal(sent.at(-1).type,"openLink");
    assert.equal(sent.at(-1).href,"Планы#Встреча");
  } finally {w.close();}
});
