import assert from "node:assert/strict";
import { test } from "node:test";
import { downloadText } from "../src/lib/download.ts";

test("a download keeps its bytes available through the click and releases the URL afterwards", async (t) => {
  const events = [];
  let file;
  const link = {
    click() { events.push(["click", this.href, this.download]); },
    remove() { events.push("remove"); },
  };
  t.mock.method(URL, "createObjectURL", (blob) => {
    file = blob;
    return "blob:export";
  });
  t.mock.method(URL, "revokeObjectURL", (url) => events.push(["revoke", url]));
  globalThis.document = {
    createElement(tag) {
      assert.equal(tag, "a");
      return link;
    },
    body: { appendChild(child) { assert.equal(child, link); } },
  };
  t.after(() => { delete globalThis.document; });
  const text = "name\r\nZoë 😀\r\n";
  downloadText("names.csv", text, "text/csv");
  assert.deepEqual(events, [["click", "blob:export", "names.csv"], "remove"]);
  assert.equal(file.type, "text/csv");
  assert.equal(await file.text(), text);
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.deepEqual(events.at(-1), ["revoke", "blob:export"]);
});
