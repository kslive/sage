import {test} from "node:test";
import assert from "node:assert/strict";
import {JSDOM} from "jsdom";
import {renderInline, imgSrcToScheme, setBaseFolder, docSendDelay} from "../src/core.js";

test("Links do not create executable markup or href attributes", () => {
  const page = new JSDOM(renderInline('[open](<x" onclick="bad>) <iframe src=a> **<a>**'));
  const d=page.window.document;
  assert.equal(d.querySelectorAll("a").length, 1);
  assert.equal(d.querySelectorAll("iframe,[onclick],[href]").length,0);
  assert.equal(d.querySelector("strong").textContent,"<a>");
});
test("The editor serves local attachments only", () => {
  setBaseFolder("Work/Todo");
  assert.equal(imgSrcToScheme("../file.png"), "/media?base=Work%2FTodo&path=..%2Ffile.png");
  for (const bad of ["file:///tmp/x","data:image/png;base64,abc","https://example.com/image.jpg","//example.org/file","javascript:alert(1)"])
    assert.equal(imgSrcToScheme(bad),"/offline");
});
test("A continuous stream of input flushes by 450 ms", () => {
  assert.equal(docSendDelay(1000,0),110);
  assert.equal(docSendDelay(1440,1000),10);
  assert.equal(docSendDelay(1600,1000),0);
});
