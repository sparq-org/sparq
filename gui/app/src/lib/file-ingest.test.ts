// Unit tests for the browser file picker and drop reader: a file comes with a lasting handle where
// the browser has one to give, and works without one everywhere else.
import { afterEach, test } from "node:test";
import assert from "node:assert/strict";

import { collectDroppedFiles, filesFromInput, pickFiles, pickTextFiles, readDroppedFiles } from "./file-ingest.js";

const scope = globalThis as unknown as { window?: unknown; document?: unknown };
afterEach(() => {
  delete scope.window;
  delete scope.document;
});

function browserWith(showOpenFilePicker: unknown) {
  scope.window = { showOpenFilePicker };
  scope.document = {};
}

const file = new File(["x"], "a.nt");
const handle = { kind: "file", name: "a.nt", getFile: async () => file };

test("the picker hands over each file with its handle, and reports an unreadable one", async () => {
  const gone = {
    ...handle,
    name: "gone.nt",
    getFile: async () => {
      throw new DOMException("gone", "NotFoundError");
    },
  };
  browserWith(async () => [handle, gone]);
  assert.deepEqual(await pickFiles(), {
    files: [{ file, handle }],
    rejected: [{ name: "gone.nt", reason: "could not be read: gone" }],
  });
});

test("cancelling the picker selects nothing", async () => {
  browserWith(async () => {
    throw new DOMException("cancelled", "AbortError");
  });
  assert.deepEqual(await pickFiles(), { files: [], rejected: [] });
});

const dropped = (item: object) =>
  ({
    items: [{ kind: "file", getAsFile: () => file, webkitGetAsEntry: () => null, ...item }],
  }) as unknown as DataTransfer;

test("a dropped file has a handle only where the browser gives one", async () => {
  const cases: [name: string, item: object, handle: object | null][] = [
    ["supported", { getAsFileSystemHandle: async () => handle }, handle],
    ["not supported", {}, null],
    ["nothing to give", { getAsFileSystemHandle: async () => null }, null],
    ["refused", { getAsFileSystemHandle: () => Promise.reject(new Error("no")) }, null],
  ];
  for (const [name, item, expected] of cases) {
    const { files } = await collectDroppedFiles(dropped(item));
    assert.deepEqual(files, [{ file, handle: expected }], name);
  }
});

test("everything is taken from a drop before the event handler returns", async () => {
  let live = true;
  const once = <T>(value: T) => () => {
    assert.ok(live, "the drop event is over");
    return value;
  };
  const pending = collectDroppedFiles({
    items: [1, 2].map(() => ({
      kind: "file",
      getAsFile: once(file),
      webkitGetAsEntry: once(null),
      getAsFileSystemHandle: once(Promise.resolve(handle)),
    })),
  } as unknown as DataTransfer);
  live = false;
  assert.equal((await pending).files.filter((entry) => entry.handle).length, 2);
});

test("a dropped directory is rejected with a reason", async () => {
  const entry = { isDirectory: true, name: "data" };
  const { files, rejected } = await collectDroppedFiles(dropped({ webkitGetAsEntry: () => entry }));
  assert.equal(files.length, 0);
  assert.match(rejected[0].reason, /directories cannot be ingested/);
});

test("one unreadable drop item does not lose the other files", async () => {
  const transfer = { items: [
    { kind: "file", getAsFile: () => { throw new Error("file unavailable"); } },
    { kind: "file", getAsFile: () => file },
  ] } as unknown as DataTransfer;
  const { accepted, rejected } = await readDroppedFiles(transfer);
  assert.deepEqual(accepted, [{ name: "a.nt", text: "x", bytes: 1 }]);
  assert.equal(rejected.length, 1);
  assert.match(rejected[0].reason, /file unavailable/);
});

test("a single-file drop takes the first readable match and explains every rejection", async () => {
  const broken = Object.assign(new File([], "gone.ttl"), {
    text: async () => { throw new Error("gone"); },
  });
  const transfer = { files: [file, broken, new File(["é"], "b.TTL"), new File([], "c.ttl")] };
  const result = await readDroppedFiles(transfer as unknown as DataTransfer, {
    accept: [".ttl"], multiple: false,
  });
  assert.deepEqual(result.accepted, [{ name: "b.TTL", text: "é", bytes: 2 }]);
  assert.deepEqual(result.rejected.map((r) => r.name), ["a.nt", "gone.ttl", "c.ttl"]);
  assert.match(result.rejected[0].reason, /unsupported.*\.ttl/);
  assert.match(result.rejected[1].reason, /gone/);
  assert.match(result.rejected[2].reason, /only one/);
});

test("input selections can be repeated and picking outside a browser is empty", async () => {
  const input = { files: [file], value: "a.nt" } as unknown as HTMLInputElement;
  assert.deepEqual(filesFromInput(input), { files: [{ file, handle: null }], rejected: [] });
  assert.equal(input.value, "");
  assert.deepEqual(await pickTextFiles(), { accepted: [], rejected: [] });
});
