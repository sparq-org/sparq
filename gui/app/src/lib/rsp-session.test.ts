// The stream session behind the Streaming tool: chunked pushing, ordering, accounting and the
// lifetime of the wasm query handle. A fake window engine records every call; the real engine is
// exercised by e2e-playwright/specs/streaming-workspace-feed.web.spec.ts.
import { test } from "node:test";
import assert from "node:assert/strict";

import { FEED_BUSY_MESSAGE, StreamSession } from "./rsp-session.js";
import { acquireStream, currentStream, endOtherStreams } from "./stream-store.js";

const reading = (id: string | number) => `<http://ex/${id}> <http://ex/reading> "${id}" .`;
const readings = (from: number, to: number) =>
  Array.from({ length: to - from }, (_, i) => reading(from + i)).join("\n");

/** A fake engine, a mutable store and a manual scheduler. */
function harness() {
  const log: { subject: string; ts: number }[] = [];
  const handles: { frees: number }[] = [];
  let store: string | null = "";
  let snapshotError = false;
  let clock = 0;
  let waiting: (() => void)[] = [];
  const session = new StreamSession("ws", {
    loadEngine: async () => ({
      select: (sparql: string) => {
        if (sparql === "bad") throw new Error("not a SELECT");
        const handle = { frees: 0 };
        handles.push(handle);
        const alive = () => assert.equal(handle.frees, 0, "a freed query was used");
        return {
          push: (s: string, _p: string, _o: string, ts: number) => {
            alive();
            if (s === "<http://ex/bad>") throw new Error("bad term");
            clock += 1; // one push costs one millisecond
            log.push({ subject: s, ts });
            return "[]";
          },
          flush: () => {
            alive();
            return "[]";
          },
          lateDropped: () => {
            alive();
            return 0;
          },
          sparql: () => sparql,
          free: () => {
            handle.frees++;
          },
        };
      },
    }),
    readSnapshot: () => {
      if (snapshotError) throw new Error("snapshot failed");
      return store;
    },
    yieldToBrowser: () => new Promise((resolve) => waiting.push(resolve)),
    now: () => clock,
  });
  const settle = async () => {
    // Everything the session awaits, except our own scheduler, resolves in microtasks.
    for (let i = 0; i < 20; i++) await Promise.resolve();
  };
  return {
    session,
    log,
    handles,
    settle,
    failSnapshot: () => { snapshotError = true; },
    setStore: (nquads: string | null) => {
      store = nquads;
    },
    /** Let the browser take one turn; `false` when the session is not waiting for one. */
    turn: async () => {
      const resolvers = waiting;
      waiting = [];
      for (const resolve of resolvers) resolve();
      await settle();
      return resolvers.length > 0;
    },
    get yielded() {
      return waiting.length > 0;
    },
  };
}

async function drain(h: ReturnType<typeof harness>): Promise<number> {
  let turns = 0;
  await h.settle();
  while (await h.turn()) turns++;
  return turns;
}

test("a batch far over the former cap streams completely, in order, as ONE tick", async () => {
  const h = harness();
  await h.settle();
  h.session.attach();
  h.session.startFeed(1);
  h.setStore(readings(0, 12_000));
  h.session.storeChanged(2);
  const turns = await drain(h);
  assert.ok(turns > 10, "the push yielded to the browser");
  assert.equal(h.log.length, 12_000);
  assert.deepEqual(
    h.log.map((e) => e.subject),
    Array.from({ length: 12_000 }, (_, i) => `<http://ex/${i}>`),
  );
  assert.ok(h.log.every((e) => e.ts === 0));
  const { feed } = h.session.getView();
  assert.deepEqual(
    { tick: feed.tick, pushed: feed.pushed, pending: feed.pending, queued: feed.queued },
    { tick: 1, pushed: 12_000, pending: 0, queued: 0 },
  );
});

test("only additions after the feed is switched on stream", async () => {
  const h = harness();
  await h.settle();
  h.session.attach();
  h.setStore(reading("old"));
  h.session.startFeed(1);
  h.setStore(`${reading("old")}\n${reading("new")}`);
  h.session.storeChanged(2);
  h.session.storeChanged(2); // the same epoch again is not an update
  await drain(h);
  assert.deepEqual(h.log, [{ subject: "<http://ex/new>", ts: 0 }]);
});

test("updates arriving during a push wait their turn, each as its own tick", async () => {
  const h = harness();
  await h.settle();
  h.session.attach();
  h.session.startFeed(1);
  h.setStore(readings(0, 1_000));
  h.session.storeChanged(2);
  await h.settle();
  assert.ok(h.yielded, "the first batch is still being pushed");
  h.setStore(`${readings(0, 1_000)}\n${reading("second")}`);
  h.session.storeChanged(3);
  // The third update DELETES what the second one added, so a late snapshot would miss it.
  h.setStore(`${readings(0, 1_000)}\n${reading("third")}`);
  h.session.storeChanged(4);
  assert.equal(h.session.getView().feed.queued, 2);
  // Acting by hand now would close or skip past the window that is still filling.
  h.session.push("<http://ex/manual>", "<http://ex/p>", "1", 50);
  assert.equal(h.session.getView().actionError, FEED_BUSY_MESSAGE);
  await drain(h);
  assert.deepEqual(h.log.slice(1_000), [
    { subject: "<http://ex/second>", ts: 1 },
    { subject: "<http://ex/third>", ts: 2 },
  ]);
  assert.equal(h.session.getView().feed.tick, 3);
});

test("rejected and unreadable statements are counted, not dropped silently", async () => {
  const h = harness();
  await h.settle();
  h.session.attach();
  h.session.startFeed(1);
  h.setStore([reading("a"), reading("bad"), "not a statement", reading("b")].join("\n"));
  h.session.storeChanged(2);
  await drain(h);
  const { feed } = h.session.getView();
  assert.equal(feed.pushed, 2);
  assert.equal(feed.rejected, 1);
  assert.equal(feed.unreadable, 1);
});

test("stopping mid-push reports exactly what was not streamed", async () => {
  const h = harness();
  await h.settle();
  h.session.attach();
  h.session.startFeed(1);
  h.setStore(readings(0, 1_000));
  h.session.storeChanged(2);
  await h.settle();
  h.session.storeChanged(3);
  h.session.stopFeed();
  await drain(h);
  const { feed, feedOn } = h.session.getView();
  assert.equal(feedOn, false);
  assert.ok(h.log.length > 0 && h.log.length < 1_000);
  assert.equal(feed.pushed, h.log.length);
  assert.equal(feed.unsent, 1_000 - h.log.length);
  assert.equal(feed.unsentUpdates, 1);
  assert.equal(h.handles[0].frees, 0, "the open panel can still push by hand");
});

test("an update after a stop halfway gets a tick of its own", async () => {
  const h = harness();
  await h.settle();
  h.session.attach();
  h.session.startFeed(1);
  h.setStore(readings(0, 1_000));
  h.session.storeChanged(2);
  await h.settle();
  assert.ok(h.yielded, "the first update is pushed in part");
  h.session.stopFeed();
  h.session.startFeed(2);
  h.setStore(`${readings(0, 1_000)}\n${reading("later")}`);
  h.session.storeChanged(3);
  await drain(h);
  assert.deepEqual(h.log.at(-1), { subject: "<http://ex/later>", ts: 1 });

  // Stopping between updates uses no tick up.
  h.session.stopFeed();
  assert.equal(h.session.getView().feed.tick, 2);
});

test("the feed clock continues after hand-typed events and across a stop", async () => {
  const h = harness();
  await h.settle();
  h.session.attach();
  h.session.push("<http://ex/manual>", "<http://ex/p>", "1", 30);
  h.session.startFeed(1);
  h.setStore(reading("a"));
  h.session.storeChanged(2);
  await drain(h);
  h.session.stopFeed();
  h.session.startFeed(2);
  h.setStore(`${reading("a")}\n${reading("b")}`);
  h.session.storeChanged(3);
  await drain(h);
  // A clock restarting at 0 would hand the window engine nothing but late arrivals.
  assert.deepEqual(
    h.log.map((e) => e.ts),
    [30, 31, 32],
  );
});

test("the session outlives its panel only while the feed runs, and frees its query once", async () => {
  const h = harness();
  await h.settle();
  const detach = h.session.attach();
  h.session.startFeed(1);
  detach();
  detach(); // a repeated cleanup releases nothing twice
  h.setStore(reading("after-close"));
  h.session.storeChanged(2);
  await drain(h);
  assert.equal(h.log.length, 1, "the closed tab's stream kept consuming");
  assert.equal(h.handles[0].frees, 0);
  h.session.stopFeed();
  assert.equal(h.handles[0].frees, 1);
  h.session.dispose();
  assert.equal(h.handles[0].frees, 1);
});

test("closing the panel without a feed ends the session", async () => {
  const h = harness();
  await h.settle();
  h.session.attach()();
  assert.equal(h.handles[0].frees, 1);
});

test("registering another query frees the replaced one; a rejected one changes nothing", async () => {
  const h = harness();
  await h.settle();
  h.session.attach();
  const config = h.session.getView().applied;
  assert.equal(h.session.register({ ...config, sparql: "bad" }), false);
  assert.equal(h.session.getView().actionError, "not a SELECT");
  assert.equal(h.handles.length, 1);
  assert.equal(h.handles[0].frees, 0);
  assert.equal(h.session.register({ ...config, range: 5 }), true);
  assert.deepEqual(
    h.handles.map((x) => x.frees),
    [1, 0],
  );
});

test("disposing mid-push stops using the query", async () => {
  const h = harness();
  await h.settle();
  h.session.startFeed(1);
  h.setStore(readings(0, 1_000));
  h.session.storeChanged(2);
  await h.settle();
  const before = h.log.length;
  h.session.dispose();
  await drain(h);
  assert.equal(h.log.length, before);
  assert.equal(h.handles[0].frees, 1);
});

test("the store holds one session per workspace and ends the previous one", async () => {
  const a = harness();
  const b = harness();
  await a.settle();
  Object.assign(b.session, { key: "other" });
  assert.equal(
    acquireStream("ws", () => a.session),
    a.session,
  );
  a.session.startFeed(1);
  assert.equal(
    acquireStream("ws", () => assert.fail("created a second session")),
    a.session,
  );
  endOtherStreams("ws");
  assert.equal(a.handles[0].frees, 0);
  acquireStream("other", () => b.session);
  assert.equal(a.handles[0].frees, 1);
  assert.equal(currentStream(), b.session);
  endOtherStreams(null);
  assert.equal(currentStream(), null);
  assert.equal(b.handles[0].frees, 1);
});

test("a disposed session cannot acquire another handle", async () => {
  const h = harness();
  await h.settle();
  h.session.dispose();
  assert.equal(h.session.register(h.session.getView().applied), false);
  assert.equal(h.handles.length, 1);
});

test("a snapshot error stops the feed and explains the missing update", async () => {
  const h = harness();
  await h.settle();
  h.session.attach();
  h.session.startFeed(1);
  h.failSnapshot();
  h.session.storeChanged(2);
  assert.equal(h.session.getView().feedOn, false);
  assert.match(h.session.getView().actionError, /snapshot failed/);
  assert.equal(h.session.getView().feed.unsentUpdates, 1);
});

test("stopping as a batch becomes pending leaves all its triples unsent", async () => {
  const h = harness();
  await h.settle();
  h.session.attach();
  h.session.startFeed(1);
  h.session.subscribe(() => {
    if (h.session.getView().feed.pending) h.session.stopFeed();
  });
  h.setStore(reading("x"));
  h.session.storeChanged(2);
  await drain(h);
  assert.deepEqual(h.log, []);
  assert.equal(h.session.getView().feed.unsent, 1);
});

test("replacing the query mid-push starts a new baseline and clock", async () => {
  const h = harness();
  await h.settle();
  h.session.attach();
  h.session.startFeed(1);
  const before = readings(0, 100);
  h.setStore(before);
  h.session.storeChanged(2);
  assert.ok(h.yielded);
  const sent = h.log.length;
  assert.ok(h.session.register({ ...h.session.getView().applied, step: 10 }));
  h.setStore(before + "\n" + reading("next"));
  h.session.storeChanged(3);
  await drain(h);
  assert.deepEqual(h.log.slice(sent), [{ subject: "<http://ex/next>", ts: 0 }]);
  assert.equal(h.session.getView().feed.pushed, 1);
});
