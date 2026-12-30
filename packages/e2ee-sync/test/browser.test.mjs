// Members in Chromium, each with its own storage, and the broker daemon.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { readFile } from "node:fs/promises";
import { createServer } from "node:http";
import { extname } from "node:path";
import { after, before, test } from "node:test";
import { setTimeout as sleep } from "node:timers/promises";
import { fileURLToPath } from "node:url";
import { chromium } from "@playwright/test";

const PACKAGE = new URL("../", import.meta.url);
const BROKER =
  process.env.SPARQ_BROKER ??
  fileURLToPath(new URL("../../target/debug/sparq-e2ee-ng-brokerd", PACKAGE));
const TYPES = { ".js": "text/javascript", ".wasm": "application/wasm" };

let browser, server, origin;

before(async () => {
  server = createServer(async ({ url }, response) => {
    if (url === "/") return response.setHeader("content-type", "text/html").end("<!doctype html>");
    try {
      const body = await readFile(new URL(`.${url}`, PACKAGE));
      response.setHeader("content-type", TYPES[extname(url)] ?? "text/plain").end(body);
    } catch {
      response.writeHead(404).end();
    }
  });
  await once(server.listen(0, "127.0.0.1"), "listening");
  origin = `http://127.0.0.1:${server.address().port}`;
  browser = await chromium.launch({ executablePath: process.env.SPARQ_CHROMIUM });
});

after(async () => {
  await browser?.close();
  server?.close();
});

/** Start a broker, on the port of an earlier one if there was one. */
async function broker(t, port = 0) {
  const listen = ["--listen", "127.0.0.1:0", "--listen-ws", `127.0.0.1:${port}`];
  const child = spawn(BROKER, [...listen, "--allow-origin", origin], {
    stdio: ["ignore", "pipe", "inherit"],
  });
  const stop = async () => {
    if (child.kill()) await once(child, "exit");
  };
  t.after(stop);
  let printed = "";
  for await (const text of child.stdout.iterator({ destroyOnReturn: false })) {
    printed += text;
    const [url] = printed.match(/ws:\/\/\S+(?=\n)/) ?? [];
    if (url) return { url, port: new URL(url).port, stop };
  }
  throw new Error("the broker did not start");
}

/** A page with the package loaded as `e2ee`, and with storage of its own. */
async function visitor(t) {
  const context = await browser.newContext();
  t.after(() => context.close());
  return load(await context.newPage());
}

async function load(page) {
  await page.goto(origin);
  await page.evaluate(async () => {
    globalThis.e2ee = await import("/src/index.js");
    await e2ee.init();
    // Less than the transport waits for a frame, so that an edit has to end that wait.
    globalThis.until = async (what) => {
      for (let i = 0; i < 200; i++) {
        if (await what()) return;
        await new Promise((resolve) => setTimeout(resolve, 25));
      }
      throw new Error(`waited in vain for ${what}`);
    };
    globalThis.names = () => {
      const { results } = replica.query("SELECT ?n { ?s <urn:name> ?n } ORDER BY ?n").results;
      return results.bindings.map(({ n }) => n.value).join();
    };
    globalThis.add = (s, n) => replica.update(`INSERT DATA { <urn:${s}> <urn:name> "${n}" }`);
    // The `code` of the error that `what` ends with.
    globalThis.failure = async (what) => {
      try {
        await what();
      } catch (error) {
        return error.code ?? error.message;
      }
    };
  });
  return page;
}

/** Open the replica of a page, its `store` named after the test's member. */
function open(page, ...invitations) {
  return openWith(page, {}, ...invitations);
}

function openWith(page, options, ...invitations) {
  return page.evaluate(
    async ([options, invitations]) => {
      invitations = invitations.map((bytes) => new Uint8Array(bytes));
      globalThis.replica = await e2ee.Replica.open({ store: "branch", invitations, ...options });
    },
    [options, invitations],
  );
}

/** The admin with a replica and `keys`, and a writer for each name with an invitation. */
async function group(t, ...writers) {
  const pages = await Promise.all([visitor(t), ...writers.map(() => visitor(t))]);
  const invitations = await pages[0].evaluate((writers) => {
    globalThis.keys = new e2ee.BranchKeys(writers, new Date(Date.now() + 3_600_000));
    return [keys.admin(), ...writers.map((name) => keys.writer(name))].map((i) => [...i]);
  }, writers);
  await Promise.all(pages.map((page, i) => open(page, invitations[i])));
  return { pages, invitations };
}

const sync = (page, url) => page.evaluate((url) => replica.sync(url), url);
const names = (page) => page.evaluate(() => names());

test("two members see each other's edits as they come", async (t) => {
  const { url } = await broker(t);
  const { pages } = await group(t, "bob");
  const [alice, bob] = pages;
  const frames = [];
  for (const page of pages) {
    page.on("websocket", (socket) => {
      for (const event of ["framesent", "framereceived"]) {
        socket.on(event, ({ payload }) => frames.push(payload));
      }
    });
    await page.evaluate((url) => {
      globalThis.reports = [];
      replica.follow(url, { onSync: (report) => reports.push(report) });
    }, url);
  }
  await alice.evaluate(() => add("a", "Alice"));
  await bob.evaluate(() => until(() => names() === "Alice"));
  await bob.evaluate(() => add("b", "Bob"));
  await alice.evaluate(() => until(() => names() === "Alice,Bob"));

  // At the same time: one renames what the other adds to.
  await Promise.all([
    alice.evaluate(() =>
      replica.update('DELETE { ?s <urn:name> "Bob" } INSERT { ?s <urn:name> "Robert" } WHERE { ?s <urn:name> "Bob" }'),
    ),
    bob.evaluate(() => add("c", "Carol")),
  ]);
  for (const page of pages) {
    await page.evaluate(() => until(() => names() === "Alice,Carol,Robert"));
  }
  const at = await Promise.all(
    pages.map((page) => page.evaluate(() => replica.query("ASK { <urn:b> <urn:name> 'Robert' }"))),
  );
  assert.deepEqual(at[0], at[1]);
  assert.deepEqual(at[0].results, { head: {}, boolean: true });
  assert.deepEqual(at[0].gaps, { missing: [], skipped: [], epochClosed: false });
  assert.equal(at[0].epoch, 0);

  const last = await bob.evaluate(() => reports.at(-1));
  assert.equal(last.complete, true);
  assert.deepEqual([last.rejected, last.refused], [[], []]);
  // This shows what it looks for, and no more: nothing went out as it is.
  assert.ok(frames.length > 0 && frames.every(Buffer.isBuffer));
  for (const text of ["urn:name", "Carol", "Robert"]) {
    assert.ok(!Buffer.concat(frames).includes(text), text);
  }
});

test("an edit without a broker survives a reload, and is sent later", async (t) => {
  const { pages, invitations } = await group(t, "bob");
  const [alice, bob] = pages;
  await bob.evaluate(() => add("b", "Bob"));
  await load(bob);
  await open(bob, invitations[1]);
  assert.equal(await names(bob), "Bob");
  assert.equal(await bob.evaluate(() => replica.unpublished.length), 1);

  const { url } = await broker(t);
  const report = await sync(bob, url);
  assert.equal(report.published.length, 1);
  assert.deepEqual(await bob.evaluate(() => replica.unpublished), []);
  await sync(alice, url);
  assert.equal(await names(alice), "Bob");
});

test("two syncs at once take turns, over whatever carries frames", async (t) => {
  const { url } = await broker(t);
  const { pages } = await group(t, "bob");
  const order = await pages[0].evaluate(async (url) => {
    const order = [];
    const broker = (name) => async (signal) => {
      const link = await e2ee.WebSocketTransport.connect(url, { signal });
      const send = (frame) => {
        order.push(name);
        return link.send(frame);
      };
      return { send, next: () => link.next(), close: () => link.close() };
    };
    await add("a", "Alice");
    await Promise.all(["1", "2"].map((name) => replica.sync(broker(name))));
    return order.join("");
  }, url);
  // The Hello of a connection may come at any time.
  assert.match(order.replace("1", "").replace("2", ""), /^(1+2+|2+1+)$/, order);
});

test("one tab at a time has a store open", async (t) => {
  const { pages, invitations } = await group(t, "bob");
  const [, bob] = pages;
  await bob.evaluate(() => add("b", "Bob"));
  const tab = await load(await bob.context().newPage());
  await assert.rejects(open(tab, invitations[1]), /branch is open in another tab/);
  await assert.rejects(
    tab.evaluate(() => e2ee.IndexedDbStore.delete("branch")),
    /branch is open in another tab/,
  );
  await bob.evaluate(() => replica.close());
  await open(tab, invitations[1]);
  assert.equal(await names(tab), "Bob");
  await tab.evaluate(() => replica.close());
  await tab.evaluate(() => e2ee.IndexedDbStore.delete("branch"));
  await open(tab, invitations[1]);
  assert.equal(await names(tab), "");
});

test("an edit that was not written is neither called saved nor sent", async (t) => {
  const { url } = await broker(t);
  const { pages, invitations } = await group(t, "bob");
  const [alice, bob] = pages;
  await bob.evaluate(() => add("b", "Bob"));
  const failed = await bob.evaluate(async (url) => {
    const { put } = IDBObjectStore.prototype;
    IDBObjectStore.prototype.put = function (...record) {
      put.apply(this, record);
      this.transaction.abort();
    };
    const first = await failure(() => add("c", "Carol"));
    globalThis.other = await e2ee.IndexedDbStore.open("other");
    other.write("a", new Uint8Array(1), false);
    const invitations = [new e2ee.BranchKeys([], new Date()).admin()];
    const start = await failure(() => e2ee.Replica.open({ store: "new", invitations }));
    IDBObjectStore.prototype.put = put;
    return [
      first,
      start,
      await failure(() => add("d", "Dan")),
      await failure(() => replica.sync(url)),
      await failure(() => replica.follow(url)),
      await failure(() => replica.close()),
    ];
  }, url);
  assert.deepEqual(failed, Array(6).fill("store"));
  // The store itself never takes a write again, or a gap would go unnoticed.
  const later = await bob.evaluate(async () => [
    await failure(() => other.persisted()),
    await failure(() => other.write("b", new Uint8Array(1), false)),
  ]);
  assert.match(later.join(), /abort.*,.*abort/i);
  await open(bob, invitations[1]);
  assert.equal(await names(bob), "Bob");
  await sync(bob, url);
  await sync(alice, url);
  assert.equal(await names(alice), "Bob");
});

test("the admin removes a member, and one who stays makes a lost edit again", async (t) => {
  const { url } = await broker(t);
  const { pages, invitations } = await group(t, "bob", "carol");
  const [admin, bob, carol] = pages;
  await admin.evaluate(() => add("a", "Alice"));
  for (const page of pages) await sync(page, url);
  await carol.evaluate(() => add("c", "Carol"));

  const next = await admin.evaluate(async (url) => {
    const later = new Date(Date.now() + 3_600_000);
    const next = keys.nextEpoch(["carol", "dan"], later);
    globalThis.keys = e2ee.BranchKeys.decode(next.encode());
    await replica.beginEpoch(keys);
    await replica.sync(url);
    await add("d", "Dan");
    await replica.sync(url);
    return { epoch: keys.epoch, writers: keys.writers, carol: [...keys.writer("carol")], dan: [...keys.writer("dan")] };
  }, url);
  assert.deepEqual([next.epoch, next.writers], [1, ["carol", "dan"]]);

  // Bob cannot follow, and is told so.
  const { gaps, superseded } = await sync(bob, url);
  assert.equal(gaps.epochClosed, true);
  assert.deepEqual(superseded, []);
  assert.equal(await names(bob), "Alice");
  assert.equal(await bob.evaluate(() => failure(() => add("b", "Bob"))), "epoch-closed");

  const lost = await carol.evaluate(
    async ([url, invitation]) => {
      await replica.import(new Uint8Array(invitation));
      await replica.sync(url);
      const before = names();
      const lost = replica.lostWrites();
      const commits = await replica.reissueLost();
      await replica.sync(url);
      return { before, lost, commits, left: replica.lostWrites() };
    },
    [url, next.carol],
  );
  assert.equal(lost.before, "Alice,Dan");
  assert.equal(lost.lost.length, 1);
  assert.deepEqual(lost.lost[0].inserted, ['<urn:c> <urn:name> "Carol" .']);
  assert.deepEqual([lost.commits.length, lost.left], [1, []]);

  // A new member starts from the snapshot of the epoch.
  const dan = await visitor(t);
  await open(dan, next.dan);
  assert.equal(await dan.evaluate(() => failure(() => replica.query("ASK {}"))), "not-ready");
  await sync(dan, url);
  await sync(admin, url);
  assert.equal(await names(dan), "Alice,Carol,Dan");
  assert.equal(await names(admin), "Alice,Carol,Dan");
  // Carol can tell him that it is right.
  const known = (page) => page.evaluate(() => replica.snapshots());
  const { startedFrom, compared } = await known(dan);
  assert.deepEqual(compared, []);
  const [checked] = (await known(carol)).compared;
  assert.deepEqual(checked, { commit: startedFrom, result: "same" });

  // Carol's replica opens with all of its invitations only.
  await carol.evaluate(() => replica.close());
  await assert.rejects(open(carol, invitations[2]), /epoch without access/);
  await open(carol, invitations[2], next.carol);
  assert.equal(await names(carol), "Alice,Carol,Dan");
});

test("history that a checked snapshot replaces leaves the disk", async (t) => {
  const { url } = await broker(t);
  const { pages, invitations } = await group(t, "bob");
  const [admin, bob] = pages;
  for (let i = 0; i < 9; i++) await admin.evaluate((i) => add("a", `A${i}`), i);
  for (const page of pages) await sync(page, url);
  const begin = () =>
    admin.evaluate(async (url) => {
      globalThis.keys = keys.nextEpoch(["bob"], new Date(Date.now() + 3_600_000));
      const commit = await replica.beginEpoch(keys);
      await replica.sync(url);
      return [commit, [...keys.writer("bob")]];
    }, url);
  // What is on the disk, not what the store remembers.
  const reopen = async (options) => {
    const records = await bob.evaluate(async () => {
      await replica.close();
      const store = await e2ee.IndexedDbStore.open("branch");
      const names = store.names();
      store.close();
      return names.length;
    });
    await openWith(bob, options, ...invitations.slice(1));
    return records;
  };

  const [first, access] = await begin();
  invitations.push(access);
  const before = await reopen({});
  await sync(bob, url);
  const kept = await reopen({ prune: true });
  assert.ok(kept > before, `${kept} records after ${before}`);
  assert.equal((await bob.evaluate(() => replica.snapshots())).prunedTo, null);
  await sync(bob, url);
  const right = { startedFrom: null, prunedTo: first, compared: [{ commit: first, result: "same" }] };
  for (const options of [{ prune: true }, {}]) {
    assert.deepEqual(await bob.evaluate(() => replica.snapshots()), right);
    assert.equal(await names(bob), await names(admin));
    assert.ok((await reopen(options)) < before - 5);
  }

  await bob.evaluate(() => add("b", "Bob"));
  await sync(bob, url);
  await sync(admin, url);
  assert.equal(await names(admin), "A0,A1,A2,A3,A4,A5,A6,A7,A8,Bob");
});

test("a record can be removed and written again before either is on disk", async (t) => {
  const page = await visitor(t);
  const left = await page.evaluate(async () => {
    const one = new Uint8Array(1);
    let store = await e2ee.IndexedDbStore.open("records");
    const reopen = async () => {
      await store.persisted();
      const now = store.names().sort().join();
      store.close();
      // The lock is free after this turn.
      await null;
      store = await e2ee.IndexedDbStore.open("records");
      return [now, store.names().sort().join()];
    };
    for (const name of ["a", "b", "c"]) store.write(name, one, true);
    store.remove("b");
    const first = await reopen();
    store.remove("a");
    store.remove("missing");
    store.write("b", one, false);
    store.write("a", one, false);
    store.remove("c");
    const unknown = await failure(() => store.read("c"));
    return [first, await reopen(), unknown];
  });
  assert.deepEqual(left, [["a,c", "a,c"], ["a,b", "a,b"], "there is no record c"]);
});

test("following goes on when the broker is back", async (t) => {
  const first = await broker(t);
  const { pages } = await group(t, "bob");
  const [alice, bob] = pages;
  for (const page of pages) {
    await page.evaluate((url) => {
      globalThis.errors = [];
      globalThis.stop = new AbortController();
      const onError = (error) => errors.push(error.message);
      globalThis.following = replica.follow(url, { onError, signal: stop.signal });
    }, first.url);
  }
  await alice.evaluate(() => add("a", "Alice"));
  await bob.evaluate(() => until(() => names() === "Alice"));
  await first.stop();
  await alice.evaluate(() => until(() => errors.length > 0));
  await alice.evaluate(() => add("b", "Bob"));
  // It lost everything, and gets the whole branch back from the members.
  await broker(t, first.port);
  await bob.evaluate(() => until(() => names() === "Alice,Bob"));

  await alice.evaluate(async () => {
    stop.abort();
    await following;
    await add("c", "Carol");
    await replica.close();
  });
  await sleep(200);
  assert.equal(await names(bob), "Alice,Bob");
  await bob.evaluate(async () => {
    await replica.close();
    await following;
  });
});

test("a worker can have the replica", async (t) => {
  const { url } = await broker(t);
  const page = await visitor(t);
  const result = await page.evaluate(async (url) => {
    const code = `
      import { BranchKeys, init, Replica } from "${origin}/src/index.js";
      await init();
      const keys = new BranchKeys([], new Date(Date.now() + 1e6));
      const replica = await Replica.open({ store: "worker", invitations: [keys.admin()] });
      await replica.update("INSERT DATA { <urn:a> <urn:b> <urn:c> }");
      const { complete } = await replica.sync("${url}");
      postMessage({ complete, ...replica.query("ASK { <urn:a> <urn:b> <urn:c> }").results });
    `;
    const script = URL.createObjectURL(new Blob([code], { type: "text/javascript" }));
    const worker = new Worker(script, { type: "module" });
    return new Promise((resolve, reject) => {
      worker.onmessage = ({ data }) => resolve(data);
      worker.onerror = reject;
    });
  }, url);
  assert.deepEqual(result, { complete: true, head: {}, boolean: true });
});

test("access that ended is reported, and asked for seldom", async (t) => {
  const { url } = await broker(t);
  const page = await visitor(t);
  const { report, count } = await page.evaluate(async (url) => {
    const keys = new e2ee.BranchKeys([], new Date(Date.now() - 1_000));
    globalThis.replica = await e2ee.Replica.open({ store: "branch", invitations: [keys.admin()] });
    let count = 0;
    replica.follow(url, { onSync: () => (count += 1) });
    await new Promise((resolve) => setTimeout(resolve, 1_200));
    return { report: await replica.sync(url), count };
  }, url);
  assert.deepEqual(report.refused, [{ epoch: 0, reason: "not-admitted" }]);
  assert.equal(report.complete, false);
  assert.ok(count >= 1 && count <= 3, `${count} syncs`);
});

test("wrong input is an error with a code", async (t) => {
  const { pages } = await group(t);
  const codes = await pages[0].evaluate(async () => {
    const { BranchKeys, Replica } = e2ee;
    const other = new BranchKeys([], new Date(Date.now() + 1_000));
    return {
      date: await failure(() => new BranchKeys([], new Date(NaN))),
      nobody: await failure(() => keys.writer("eve")),
      damaged: await failure(() => Replica.open({ store: "x", invitations: [new Uint8Array(9)] })),
      none: await failure(() => Replica.open({ store: "x", invitations: [] })),
      foreign: await failure(() => replica.import(other.reader())),
      query: await failure(() => replica.query("SELECT")),
      service: await failure(() => replica.query("ASK { SERVICE SILENT <http://127.0.0.1/> { ?s ?p ?o } }")),
      rows: await failure(() => replica.query("SELECT * { VALUES ?a { 1 2 3 } }", { maxRows: 2 })),
      update: await failure(() => replica.update("LOAD <http://127.0.0.1/>")),
    };
  });
  const { query, service, rows, update, ...rest } = codes;
  assert.deepEqual([query, service, rows, update], ["query", "query", "query", "update"]);
  assert.deepEqual(new Set(Object.values(rest)), new Set(["invalid"]));
});
