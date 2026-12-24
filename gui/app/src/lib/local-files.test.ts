// Unit tests for reading an imported file again: which quads a re-read replaces, and that nothing
// changes when it cannot be done. The engine is a set of lines; a "bad" line does not parse.
import { test } from "node:test";
import assert from "node:assert/strict";

import type { ImportRequest } from "@/lib/engine-context";
import type { LocalFileHandle } from "@/lib/file-ingest";

import { LocalFiles, type LocalFile, type LocalFileStore } from "./local-files.js";
import { quadSet, scopeGeneratedNodes } from "./source-quads.js";

/** A file on disk whose content, permission and presence the test controls. */
class FakeDisk {
  permission: PermissionState = "granted";
  answer: PermissionState = "granted";
  failure: Error | null = null;
  constructor(
    readonly name: string,
    public content: string,
  ) {}
  /** A handle as the browser gives it out: a new object for every pick. */
  handle(): LocalFileHandle {
    return {
      name: this.name,
      isSameEntry: async (other: { disk?: FakeDisk }) => other.disk === this,
      queryPermission: async () => this.permission,
      requestPermission: async () => (this.permission = this.answer),
      getFile: async () => {
        if (this.failure) throw this.failure;
        return new File([this.content], this.name);
      },
      disk: this,
    } as unknown as LocalFileHandle;
  }
}

function setUp() {
  const state = { store: "", workspace: "w1", saved: new Map<string, LocalFile>(), broken: false };
  const store: LocalFileStore = {
    inWorkspace: async (id) => [...state.saved.values()].filter((f) => f.workspaceId === id),
    update: async ({ put = [], remove = [] }) => {
      if (state.broken) throw new Error("no storage");
      for (const file of put) state.saved.set(file.id, file);
      for (const id of remove) state.saved.delete(id);
    },
  };
  const files = new LocalFiles(store, {
    openWorkspaceId: () => state.workspace,
    trackIngest: (_label, work) => work(() => {}),
    importRdf: async (req, combine) => {
      if (/^bad$/m.test(req.text ?? "")) throw new Error("syntax error");
      state.store = combine(state.store, (req.text ?? "").trim());
      return { added: 0, storeSize: 0, loadedNatively: false, format: req.format, bytes: 0 };
    },
  });
  const load = async (text: string, handle: LocalFileHandle | null = null, mode = "add") =>
    (
      await files.importDocument(
        { kind: "paste", mode, preserveGraphs: true, label: "x", format: "ntriples", text } as ImportRequest,
        "w1",
        handle,
      )
    ).fileId;
  const pick = async (disk: FakeDisk, mode?: string) => {
    const id = await load(disk.content, disk.handle(), mode);
    assert.ok(id);
    return id;
  };
  const reread = async (id: string) => {
    const { added, removed } = await files.reread("w1", id, "x");
    return { added, removed };
  };
  const quads = () => [...quadSet(state.store)].sort();
  return { state, files, load, pick, reread, quads };
}

test("a re-read removes what is gone from the file, adds what is new, and leaves the rest", async () => {
  const { load, pick, reread, quads } = setUp();
  await load("other");
  const disk = new FakeDisk("a.nt", "a\nb");
  const id = await pick(disk);
  disk.content = "b\nc";
  assert.deepEqual(await reread(id), { added: 1, removed: 1 });
  assert.deepEqual(quads(), ["b", "c", "other"]);
  assert.deepEqual(await reread(id), { added: 0, removed: 0 });
});

test("a quad that another import supplies too is never removed", async () => {
  const { load, pick, reread, quads } = setUp();
  await load("before\nshared1");
  const disk = new FakeDisk("a.nt", "shared1\nshared2\nshared3\nown");
  const id = await pick(disk);
  await load("shared2"); // a paste afterwards
  const second = new FakeDisk("b.nt", "other");
  const secondId = await pick(second);
  second.content = "shared3"; // a second file, edited to contain it
  await reread(secondId);

  disk.content = "";
  assert.deepEqual(await reread(id), { added: 0, removed: 1 });
  assert.deepEqual(quads(), ["before", "shared1", "shared2", "shared3"]);
});

test("picking the same file again is the same source, and keeps track of its old quads", async () => {
  const { pick, reread, quads, state } = setUp();
  const disk = new FakeDisk("a.nt", "a");
  const id = await pick(disk);
  disk.content = "b";
  assert.equal(await pick(disk), id);
  assert.equal(state.saved.size, 1);
  assert.deepEqual(quads(), ["a", "b"], "an ordinary import only adds");
  await reread(id);
  assert.deepEqual(quads(), ["b"]);
});

test("after a replacing import, other files own nothing any more", async () => {
  const { load, pick, reread, quads, state } = setUp();
  const disk = new FakeDisk("a.nt", "a\nb");
  const id = await pick(disk);
  await load("b\nc", null, "replace");
  state.store += "\na"; // by an UPDATE
  disk.content = "d";
  assert.deepEqual(await reread(id), { added: 1, removed: 0 });
  assert.deepEqual(quads(), ["a", "b", "c", "d"]);
});

for (const [name, spoil, message] of [
  [
    "a file that was moved or deleted",
    (disk: FakeDisk) => (disk.failure = new DOMException("gone", "NotFoundError")),
    /no longer there/,
  ],
  [
    "a refused permission",
    (disk: FakeDisk) => (disk.permission = disk.answer = "denied"),
    /not given permission/,
  ],
  ["content that is no longer valid RDF", (disk: FakeDisk) => (disk.content = "bad"), /syntax/],
] as const) {
  test(`${name} leaves the store and the record as they were`, async () => {
    const { pick, reread, quads, state } = setUp();
    const disk = new FakeDisk("a.nt", "a\nb");
    const id = await pick(disk);
    const saved = state.saved.get(id);
    spoil(disk);
    await assert.rejects(reread(id), message);
    assert.deepEqual(quads(), ["a", "b"]);
    assert.equal(state.saved.get(id), saved);
  });
}

test("permission is asked for only when it is not there already", async () => {
  const { pick, reread } = setUp();
  const disk = new FakeDisk("a.nt", "a");
  const id = await pick(disk);
  disk.permission = "prompt";
  await reread(id);
  assert.equal(disk.permission, "granted");
  disk.answer = "denied"; // must not be asked again
  await reread(id);
});

test("a file is not read into a workspace that was opened meanwhile", async () => {
  const { pick, files, quads, state } = setUp();
  const disk = new FakeDisk("a.nt", "a");
  const id = await pick(disk);
  disk.content = "b";
  state.workspace = "w2";
  await assert.rejects(files.reread("w1", id, "x"), /Another workspace/);
  assert.deepEqual(quads(), ["a"]);
});

test("an import still works, without a re-read, when nothing can be stored", async () => {
  const { load, quads, state } = setUp();
  state.broken = true;
  assert.equal(await load("a", new FakeDisk("a.nt", "a").handle()), undefined);
  assert.deepEqual(quads(), ["a"]);
});

test("files are forgotten with their source or workspace, and only then", async () => {
  const { files, pick, state } = setUp();
  const a = await pick(new FakeDisk("a.nt", "a"));
  const b = await pick(new FakeDisk("b.nt", "b"));
  await files.keepOnly("w2", []);
  await files.keepOnly("w1", [b]);
  assert.deepEqual([...state.saved.keys()], [b]);
  await assert.rejects(files.reread("w1", a, "x"), /no longer has access/);
  await files.keepOnly("w1", []);
  assert.equal(state.saved.size, 0);
});

const anon = (n: number, rest: string) => `_:__ttl_anon_${n}_1 ${rest}`;

test("generated blank nodes: an unchanged file changes nothing, a changed one gets fresh nodes", async () => {
  const { load, pick, reread, quads } = setUp();
  const disk = new FakeDisk("a.nt", `${anon(0, "<p> 1 .")}\n${anon(1, "<p> 2 .")}`);
  const id = await pick(disk);
  const [first] = quads();
  await load(`${first.split(" ")[0]} <note> "by hand" .`);

  // The same document in a later session: the parser counts from somewhere else.
  disk.content = `${anon(7, "<p> 1 .")}\n${anon(8, "<p> 2 .")}`;
  assert.deepEqual(await reread(id), { added: 0, removed: 0 });

  // Now node 1 of the file is what used to be node 2: the note must not move over to it.
  disk.content = anon(0, "<p> 2 .");
  assert.deepEqual(await reread(id), { added: 1, removed: 2 });
  const [noted] = quads().filter((quad) => quad.includes("by hand"));
  assert.equal(quads().filter((quad) => quad.startsWith(noted.split(" ")[0])).length, 1);
});

test("only generated labels are renamed, and only where they are blank nodes", () => {
  const quads = [
    '_:__ttl_anon_3_1 <http://e/_:__ttl_anon_3_1> "_:__ttl_anon_3_1 \\" _:__ttl_anon_3_1" .',
    "_:mine <http://e/p> <<( _:__ttl_anon_3_1 <http://e/p> _:__ttl_anon_4_1 )>> .",
    `_:${"ab".repeat(16)} <http://e/p> _:mine .`,
  ].join("\n");
  assert.equal(
    scopeGeneratedNodes(quads, "s"),
    [
      '_:s_0 <http://e/_:__ttl_anon_3_1> "_:__ttl_anon_3_1 \\" _:__ttl_anon_3_1" .',
      "_:mine <http://e/p> <<( _:s_0 <http://e/p> _:s_1 )>> .",
      "_:s_2 <http://e/p> _:mine .",
    ].join("\n"),
  );
});
