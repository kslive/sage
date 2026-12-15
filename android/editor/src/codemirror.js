// Sage editor — CodeMirror 6 в source-режиме с Live Preview (ENTRY-точка).
// Правит СЫРОЙ markdown напрямую → форматирование чужих .md никогда не ломается
// (нет round-trip через AST, как было в Milkdown). Undo встроенный и per-документ.
// Вся тестируемая логика (виджеты, builder'ы декораций, чистые функции, регэкспы) — в core.js.
import { EditorState, Compartment } from "@codemirror/state";
import { EditorView, keymap, dropCursor } from "@codemirror/view";
import { history, historyKeymap, defaultKeymap, indentWithTab, undo, redo } from "@codemirror/commands";
import { markdown, markdownLanguage } from "@codemirror/lang-markdown";
import { forceParsing } from "@codemirror/language";
import {
  focusField, setFocus, blockField, livePreviewPlugin, baseTheme,
  isLivePreview, setLivePreview, setBaseFolder, bodyStartOffset, decideToggle, linkMarkdown, SLASH_RE,
  docSendDelay, label, setLabels, spellcheckAttrs,
} from "./core.js";

function send(event) {
  window.SageAndroid.postMessage(JSON.stringify({epoch:currentEpoch,...event}));
}

const rootEl = document.getElementById("editor");
let view = null;
let currentEpoch = 0;
let suppress = false;       // не слать doc во время программной установки документа
let docTimer = null, selTimer = null;
let docFirstPendingAt = 0;  // время первого несохранённого ввода (для maxWait)
let sendSeq = 0;
// Сколько символов за видимой областью парсить синхронно при открытии (~2 экрана текста).
const PARSE_AHEAD = 20000;

const previewCompartment = new Compartment();
// sage.gen.spell (sageSetSpellcheck). Состояние пересоздаётся на каждый sageSetDoc → берём текущее значение.
const spellCompartment = new Compartment();
let spellOn = false;
const spellExtension = () => EditorView.contentAttributes.of(spellcheckAttrs(spellOn));

// ── Сохранение (только реальные правки пользователя; текст = сырой, без нормализации) ──
function scheduleDoc() {
  if (suppress) return;
  const now = Date.now();
  if (!docFirstPendingAt) docFirstPendingAt = now;
  if (docTimer) clearTimeout(docTimer);
  else send({ type: "dirty" });
  const epoch = currentEpoch;
  docTimer = setTimeout(() => {
    docTimer = null; docFirstPendingAt = 0;
    if (!view) return;
    send({ type: "doc", text: view.state.doc.toString(), epoch, seq: ++sendSeq });
  }, docSendDelay(now, docFirstPendingAt));
}
const updateListener = EditorView.updateListener.of((u) => {
  if (u.docChanged) scheduleDoc();
  if (u.selectionSet) {
    if (selTimer) clearTimeout(selTimer);
    selTimer = setTimeout(() => { updateToolbar(); checkSlash(); }, 60);
  }
});

// ── Форматирование выделения (тоггл как в Notion) ─────────────────────────────
function wrapSelection(before, after) {
  if (!view) return;
  const sel = view.state.selection.main;
  const doc = view.state.doc;
  const text = doc.sliceString(sel.from, sel.to);
  const pre = doc.sliceString(Math.max(0, sel.from - before.length), sel.from);
  const post = doc.sliceString(sel.to, Math.min(doc.length, sel.to + after.length));
  const decision = decideToggle(text, pre, post, before, after);
  // 1) маркеры внутри самого выделения → снять
  if (decision === "inside") {
    const inner = text.slice(before.length, text.length - after.length);
    view.dispatch({ changes: { from: sel.from, to: sel.to, insert: inner },
      selection: { anchor: sel.from, head: sel.from + inner.length }, userEvent: "input" });
    view.focus(); return;
  }
  // 2) маркеры ВОКРУГ выделения → снять
  if (decision === "around") {
    view.dispatch({ changes: [
      { from: sel.from - before.length, to: sel.from, insert: "" },
      { from: sel.to, to: sel.to + after.length, insert: "" },
    ], selection: { anchor: sel.from - before.length, head: sel.to - before.length }, userEvent: "input" });
    view.focus(); return;
  }
  // 3) иначе обернуть
  view.dispatch({
    changes: { from: sel.from, to: sel.to, insert: before + text + after },
    selection: { anchor: sel.from + before.length, head: sel.from + before.length + text.length },
    userEvent: "input",
  });
  view.focus();
}
const fmt = {
  bold: () => wrapSelection("**", "**"),
  italic: () => wrapSelection("*", "*"),
  code: () => wrapSelection("`", "`"),
  strike: () => wrapSelection("~~", "~~"),
  link: () => {
    const sel = view.state.selection.main;
    send({type:"requestLink",label:view.state.doc.sliceString(sel.from,sel.to).slice(0,320)});
  },
};

function setLinePrefix(prefix) {
  if (!view) return;
  const line = view.state.doc.lineAt(view.state.selection.main.head);
  const stripped = line.text.replace(/^(\s*)(#{1,6}\s|>\s|[-*+]\s(\[.\]\s)?|\d+\.\s)?/, "$1");
  view.dispatch({
    changes: { from: line.from, to: line.to, insert: prefix + stripped },
    selection: { anchor: line.from + prefix.length + stripped.length },
    userEvent: "input",
  });
  view.focus();
}

// ── Selection toolbar ─────────────────────────────────────────────────────────
let barEl=null;
// Иконка ссылки — контурный SVG (по макету), вместо emoji 🔗.
const LINK_SVG = '<svg width="13" height="13" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"><path d="M6 3h7v7M13 3L6.5 9.5M11 9.5v3.5H3V5h3.5"/></svg>';

function ensureBar() {
  if (barEl) return barEl;
  barEl = document.createElement("div");
  barEl.className = "sage-seltoolbar";
  // SVG-метки рендерим через innerHTML, текстовые (B/i/</>/S) — через textContent.
  const mk = (text, cls, fn) => { const b = document.createElement("button"); if (text.indexOf("<svg") === 0) b.innerHTML = text; else b.textContent = text; if (cls) b.className = cls; b.onmousedown = (e) => { e.preventDefault(); fn(); }; return b; };
  barEl.append(
    mk("B", "b", fmt.bold), mk("i", "i", fmt.italic), mk("</>", "mono", fmt.code),
    mk("S", "s", fmt.strike), sep(), mk(LINK_SVG, "lnk", fmt.link)
  );
  document.body.appendChild(barEl);
  return barEl;
}
function sep() { const s = document.createElement("div"); s.className = "sep"; return s; }
function hideBar() { if (barEl) barEl.style.display = "none"; }
function updateToolbar() {
  if (!view) return hideBar();
  const sel = view.state.selection.main;
  if (sel.empty) return hideBar();
  const el = ensureBar();
  const a = view.coordsAtPos(sel.from), b = view.coordsAtPos(sel.to);
  if (!a || !b) return hideBar();
  el.style.display = "flex";
  const cx = (a.left + b.right) / 2;
  let top = a.top - 40;
  if (top < 8) top = b.bottom + 8;
  el.style.left = Math.max(8, Math.min(cx - el.offsetWidth / 2, window.innerWidth - el.offsetWidth - 8)) + "px";
  el.style.top = top + "px";
}

// ── Slash-меню ─────────────────────────────────────────────────────────────────

// `label` здесь — РУССКИЙ фолбэк, если мост ещё не отдал строки.
const slashLabel = (it) => label(it.key, it.label);
const SLASH = [
  { ic: "T", key: "blkText", label: "Текст", fn: () => setLinePrefix("") },
  { ic: "H1", key: "blkH1", label: "Заголовок 1", fn: () => setLinePrefix("# ") },
  { ic: "H2", key: "blkH2", label: "Заголовок 2", fn: () => setLinePrefix("## ") },
  { ic: "H3", key: "blkH3", label: "Заголовок 3", fn: () => setLinePrefix("### ") },
  { ic: "•", key: "blkBullet", label: "Список", fn: () => setLinePrefix("- ") },
  { ic: "1.", key: "blkNumbered", label: "Нумерованный", fn: () => setLinePrefix("1. ") },
  { ic: "☐", key: "blkCheck", label: "Чек-лист", fn: () => setLinePrefix("- [ ] ") },
  { ic: "❝", key: "blkQuote", label: "Цитата", fn: () => setLinePrefix("> ") },
  { ic: "▦", key: "blkTable", label: "Таблица", fn: () => { const c = label("tableColumn", "Колонка"); insertText("| " + c + " | " + c + " |\n| --- | --- |\n|  |  |\n"); } },
  { ic: "</>", key: "blkCode", label: "Код", fn: () => insertText("```\n\n```\n") },
  { ic: "—", key: "blkDivider", label: "Разделитель", fn: () => insertText("\n---\n") },
  { ic: LINK_SVG, key: "blkLink", label: "Ссылка", fn: fmt.link },
];
let slashEl = null, slashOpen = false, slashIndex = 0, slashFrom = -1;
function ensureSlash() {
  if (slashEl) return slashEl;
  slashEl = document.createElement("div");
  slashEl.className = "sage-slash";
  document.body.appendChild(slashEl);
  return slashEl;
}
function renderSlash() {
  const el = ensureSlash();
  el.innerHTML = "";
  SLASH.forEach((it, i) => {
    const row = document.createElement("div");
    row.className = "row" + (i === slashIndex ? " sel" : "");
    const ic = document.createElement("div"); ic.className = "ic";
    if (it.ic.indexOf("<svg") === 0) ic.innerHTML = it.ic; else ic.textContent = it.ic;
    const lb = document.createElement("div"); lb.textContent = slashLabel(it);
    row.append(ic, lb);
    row.onmousedown = (e) => { e.preventDefault(); chooseSlash(i); };
    el.appendChild(row);
  });
  const cur = el.querySelector(".row.sel");
  if (cur) cur.scrollIntoView({ block: "nearest" });
}
function checkSlash() {
  if (!view) return;
  const head = view.state.selection.main.head;
  const line = view.state.doc.lineAt(head);
  const before = line.text.slice(0, head - line.from);
  // Триггерим `/` после любого символа (в т.ч. сразу после буквы слова), КРОМЕ `://` и `//` (URL).
  const m = SLASH_RE.exec(before);
  const slashIdx = m ? before.length - m[0].length : -1;
  const prevCh = slashIdx > 0 ? before[slashIdx - 1] : "";
  if (m && prevCh !== ":" && prevCh !== "/" && view.state.selection.main.empty) {
    slashFrom = head - m[1].length - 1;
    if (!slashOpen) { slashOpen = true; slashIndex = 0; }
    renderSlash();
    const el = ensureSlash(); el.style.display = "block";
    const c = view.coordsAtPos(head);
    if (c) {
      const limit=Math.min(300,window.innerHeight-16);
      el.style.maxHeight=limit+"px";
      const top=Math.max(8,Math.min(window.innerHeight-limit-8,c.bottom+4));
      el.style.left = Math.max(8,Math.min(c.left,window.innerWidth-256))+"px"; el.style.top = top+"px";
    }
  } else closeSlash();
}
function closeSlash() { slashOpen = false; slashFrom = -1; if (slashEl) slashEl.style.display = "none"; }
function chooseSlash(i) {
  if (!view) { closeSlash(); return; }
  const head = view.state.selection.main.head;
  if (slashFrom >= 0 && slashFrom < head) {
    view.dispatch({ changes: { from: slashFrom, to: head, insert: "" }, userEvent: "delete" });
  }
  closeSlash();
  setTimeout(() => { view.focus(); SLASH[i].fn(); }, 0);
}

function insertText(text) {
  if (!view) return;
  const sel = view.state.selection.main;
  view.dispatch({ changes: { from: sel.from, to: sel.to, insert: text },
    selection: { anchor: sel.from + text.length }, userEvent: "input" });
  view.focus();
}


// ── Хоткеи / клики / Esc ────────────────────────────────────────────────────
const sageKeymap = keymap.of([
  { key: "Mod-b", run: () => { fmt.bold(); return true; } },
  { key: "Mod-i", run: () => { fmt.italic(); return true; } },
  { key: "Mod-e", run: () => { fmt.code(); return true; } },
  { key: "ArrowDown", run: () => { if (slashOpen) { slashIndex = Math.min(SLASH.length - 1, slashIndex + 1); renderSlash(); return true; } return false; } },
  { key: "ArrowUp", run: () => { if (slashOpen) { slashIndex = Math.max(0, slashIndex - 1); renderSlash(); return true; } return false; } },
  { key: "Enter", run: () => { if (slashOpen) { chooseSlash(slashIndex); return true; } return false; } },
  { key: "Escape", run: () => { if (slashOpen) { closeSlash(); return true; } send({ type: "escape" }); return false; } },
]);

function previewExtensions() { return isLivePreview() ? [blockField, livePreviewPlugin] : []; }
function makeState(doc) {
  const md = doc || "";
  return EditorState.create({
    doc: md,
    selection: { anchor: bodyStartOffset(md) },
    extensions: [
      history(),
      dropCursor(),
      EditorView.lineWrapping,
      markdown({ base: markdownLanguage }),
      previewCompartment.of(previewExtensions()),
      spellCompartment.of(spellExtension()),
      focusField,
      // CM6 сам диспатчит setFocus при смене фокуса (без ручного dispatch в updateListener).
      EditorView.focusChangeEffect.of((_state, focusing) => setFocus.of(focusing)),
      baseTheme,
      sageKeymap,
      keymap.of([...defaultKeymap, ...historyKeymap, indentWithTab]),
      updateListener,
    ],
  });
}

const englishLabels = {
  blkText:"Text", blkH1:"Heading 1", blkH2:"Heading 2", blkH3:"Heading 3",
  blkBullet:"Bulleted list", blkNumbered:"Numbered list", blkCheck:"Checklist",
  blkQuote:"Quote", blkTable:"Table", blkCode:"Code", blkDivider:"Divider",
  blkLink:"Link", tableColumn:"Column", fmProps:"Properties"
};

// Reconfigure the current view in place, keeping selection, composition and undo.
window.sageConfigure = (dark, accent, spell, english) => {
  const root = document.documentElement;
  root.dataset.theme = dark ? "dark" : "light";
  root.lang = english ? "en" : "ru";
  root.style.setProperty("--ac", accent);
  root.style.setProperty("--acs", accent + "24");
  root.style.setProperty("--selection", accent + "4d");
  setLabels(english ? englishLabels : {});
  if (spellOn !== spell) {
    spellOn = spell;
    if (view) view.dispatch({effects:spellCompartment.reconfigure(spellExtension())});
  }
};

window.sageSetDoc = (md, epoch, base, sequence=0) => {
  clearTimeout(selTimer);
  hideBar();
  closeSlash();
  setBaseFolder(base || "");
  sendSeq=sequence;
  if (typeof epoch === "number") currentEpoch = epoch;
  if (!view) return;
  if (docTimer) { clearTimeout(docTimer); docTimer = null; }
  docFirstPendingAt = 0;
  suppress = true;
  // НОВЫЙ state → undo-история пустая (нет отката к содержимому прошлого файла).
  view.setState(makeState(md || ""));
  // Снимаем фокус при открытии → ничего не раскрыто, всё отрендерено чисто (reading-режим).
  try { view.contentDOM.blur(); } catch (e) {}
  try { forceParsing(view, Math.min(view.state.doc.length, view.viewport.to + PARSE_AHEAD), 40); } catch (e) {}
  suppress = false;
};
window.sageSetMode = (mode) => {
  setLivePreview(mode !== "markdown");
  if (view) view.dispatch({ effects: previewCompartment.reconfigure(previewExtensions()) });
};
window.sageScrollToHeading = (text) => {
  if (!view || !text) return;
  const want = text.trim().toLowerCase();
  const total = view.state.doc.lines;
  for (let n = 1; n <= total; n++) {
    const line = view.state.doc.line(n);
    const m = /^#{1,6}\s+(.*)$/.exec(line.text);
    if (m && m[1].trim().toLowerCase() === want) {
      // Плавный доскролл (анимированный) вместо мгновенного scrollIntoView.
      const top = view.lineBlockAt(line.from).top;
      view.scrollDOM.scrollTo({ top: Math.max(0, top - 12), behavior: "smooth" });
      return;
    }
  }
};
window.sageFocus = () => { try { view && view.focus(); } catch (e) {} };
window.sageInsertLink = (title, path) => {
  // Если есть выделение — оно становится лейблом ссылки (а не подменяется именем файла).
  const sel = view ? view.state.selection.main : null;
  const selText = sel ? view.state.doc.sliceString(sel.from, sel.to) : "";
  insertText(linkMarkdown(selText, title, path));
};
window.sageCommand=(key) => {
  if (!view) return;
  view.focus();
  if (key==="undo") undo(view);
  else if (key==="redo") redo(view);
  else if (["bold","italic","strike","link","code"].includes(key)) fmt[key]();
  else if (key==="slash") insertText("/");
  else { const item=SLASH.find(x=>x.key===key); if(item)item.fn(); }
};
window.sageSnapshot=() => {
  if (!view) return null;
  if (docTimer) {
    clearTimeout(docTimer);
    docTimer=null;
    docFirstPendingAt=0;
    ++sendSeq;
  }
  return {epoch:currentEpoch,seq:sendSeq,text:view.state.doc.toString()};
};
document.addEventListener("visibilitychange",()=>{
  if (document.hidden && docTimer) send({type:"doc", ...window.sageSnapshot()});
});
document.addEventListener("pointerdown",(e)=>{
  if(slashOpen && !e.target.closest(".sage-slash")) closeSlash();
},true);

// Navigation stays in the Android shell and uses the selected note's folder.
rootEl.addEventListener("mousedown", (e) => {
  const a = e.target.closest && e.target.closest("[data-href]");
  if (a && a.getAttribute("data-href")) { e.preventDefault(); e.stopPropagation(); send({ type: "openLink", href: a.getAttribute("data-href") }); }
}, true);
window.addEventListener("scroll", () => updateToolbar(), true);

// ── Инициализация ────────────────────────────────────────────────────────────
view = new EditorView({ state: makeState(""), parent: rootEl });
send({ type: "ready" });

