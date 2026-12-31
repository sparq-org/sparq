// One registered continuous query over the live workspace, independent of any React component.
//
// The Streaming panel is unmounted when its tab is closed, so the query handle, the feed's
// baseline and its logical clock cannot live there: the stream would end with the tab. They live
// here instead, one session per workspace (see stream-store.ts). The session is loaded with the
// lazy Streaming panel chunk, so the first-load bundle carries none of it.
//
// Time is LOGICAL. Every store update that adds triples is one tick, however many chunks it takes
// to push, so chunking never changes which window a triple falls into. Updates are pushed strictly
// in arrival order, one after the other.

import { SnapshotDiff, type FeedTriple } from "./rsp-feed.js";
import type { WasmRsp, WasmRspQuery } from "./rsp-wasm.js";

/** The window/query configuration a continuous query is registered with. */
export interface RspConfig {
  sparql: string;
  range: number;
  step: number;
  maxDelay: number;
  r2s: string;
}

/** A tumbling 60-tick average. */
export const DEFAULT_CONFIG: RspConfig = {
  sparql: "SELECT (AVG(?v) AS ?avg) WHERE { ?s <http://ex/reading> ?v }",
  range: 60,
  step: 60,
  maxDelay: 0,
  r2s: "rstream",
};

/** A binding value in a SPARQL JSON Results row. */
interface BindingValue {
  type: string;
  value: string;
  datatype?: string;
  "xml:lang"?: string;
}

/** A single closed window returned by push() / flush(). */
export interface ClosedWindow {
  start: number;
  end: number;
  results: {
    head: { vars: string[] };
    results: { bindings: Record<string, BindingValue>[] };
  };
}

/** Accounting for the workspace feed of one registered query. Every figure is a real count. */
export interface FeedInfo {
  /** The logical clock: the tick the next update batch is stamped with. */
  tick: number;
  /** Triples streamed into the query. */
  pushed: number;
  /** Triples of the current batch not pushed yet. */
  pending: number;
  /** Store updates waiting behind the current batch (their size is not known yet). */
  queued: number;
  /** Triples the window engine rejected. */
  rejected: number;
  /** Snapshot lines that could not be read as a statement. */
  unreadable: number;
  /** Triples left unpushed when the feed was stopped. */
  unsent: number;
  /** Store updates never compared because the feed was stopped. */
  unsentUpdates: number;
}

const FEED_ZERO: FeedInfo = {
  tick: 0,
  pushed: 0,
  pending: 0,
  queued: 0,
  rejected: 0,
  unreadable: 0,
  unsent: 0,
  unsentUpdates: 0,
};

/** The immutable state a renderer reads; replaced, never mutated, on every change. */
export interface StreamView {
  status: "loading" | "ready" | "unavailable" | "error";
  /** Why the engine could not start (status `error`). */
  errorMessage: string;
  /** The last rejected push / flush / registration. The session stays usable. */
  actionError: string;
  applied: RspConfig;
  windows: readonly ClosedWindow[];
  lateDropped: number;
  feedOn: boolean;
  feed: FeedInfo;
}

export const INITIAL_VIEW: StreamView = {
  status: "loading",
  errorMessage: "",
  actionError: "",
  applied: DEFAULT_CONFIG,
  windows: [],
  lateDropped: 0,
  feedOn: false,
  feed: FEED_ZERO,
};

export interface StreamSessionDeps {
  loadEngine: () => Promise<WasmRsp>;
  /** The live store's whole-dataset N-Quads, or `null` while there is no store. */
  readSnapshot: () => string | null;
  yieldToBrowser: () => Promise<void>;
  now?: () => number;
}

/** One period during which the feed is on. Stopping the feed abandons the object. */
interface FeedRun {
  /** Snapshots not compared yet, oldest first; the first one of a run is the baseline. */
  snapshots: string[];
  /** Key set of the last compared snapshot; `null` until the baseline has been read. */
  keys: Set<string> | null;
  pumping: boolean;
}

/** Longest stretch of synchronous feed work before the browser gets a turn. */
const SLICE_MS = 8;
/** How often a long push republishes its running counts. */
const PUBLISH_MS = 100;
const LINES_PER_STEP = 500;
const PUSHES_PER_STEP = 32;

export const FEED_BUSY_MESSAGE =
  "The workspace feed is still pushing an update — wait for it to finish.";

function message(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

/** Whether a load failure means the optional bundle is simply not part of this build. */
function isMissingBundle(msg: string): boolean {
  return [
    "404",
    "Failed to fetch",
    "Cannot find module",
    "not find",
    "NetworkError",
    "Load failed",
  ].some((part) => msg.includes(part));
}

export class StreamSession {
  private engine: WasmRsp | null = null;
  private query: WasmRspQuery | null = null;
  private view = INITIAL_VIEW;
  private readonly listeners = new Set<() => void>();
  private readonly disposeListeners = new Set<() => void>();
  private run: FeedRun | null = null;
  private epoch = -1;
  private attached = 0;
  private disposed = false;
  private readonly now: () => number;

  constructor(
    /** The workspace this session belongs to. */
    readonly key: string,
    private readonly deps: StreamSessionDeps,
  ) {
    this.now = deps.now ?? (() => performance.now());
    void this.start();
  }

  readonly subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  };

  readonly getView = (): StreamView => this.view;

  /** Called once, when the session ends. */
  onDispose(listener: () => void): void {
    this.disposeListeners.add(listener);
  }

  /**
   * Keep the session alive while a panel shows it. When the last panel detaches, a running feed
   * carries the session on; without one there is nothing left to stream, so it ends.
   */
  attach(): () => void {
    this.attached++;
    let held = true;
    return () => {
      if (!held) return;
      held = false;
      this.attached--;
      this.endIfIdle();
    };
  }

  /**
   * Register a continuous query, replacing the current one and clearing its output. Returns
   * `false` (with `actionError` set) when the engine rejects it; the previous query then keeps
   * running untouched.
   */
  register(config: RspConfig): boolean {
    if (this.disposed || !this.engine) return false;
    let next: WasmRspQuery;
    try {
      next = this.engine.select(
        config.sparql,
        config.range,
        config.step,
        config.maxDelay,
        config.r2s,
      );
    } catch (err: unknown) {
      this.publish({ actionError: message(err) });
      return false;
    }
    this.freeQuery();
    this.query = next;
    this.publish({ applied: config, windows: [], lateDropped: 0, actionError: "", feed: FEED_ZERO });
    // A fresh query has a fresh clock and no history, so its feed starts from the store as it is.
    if (this.view.feedOn) this.beginRun();
    return true;
  }

  /** Push one hand-typed event with an explicit timestamp. */
  push(s: string, p: string, o: string, ts: number): void {
    this.act((query) => {
      const closed = query.push(s, p, o, ts);
      // Later ticks must not land behind this event, or the feed would only produce late arrivals.
      const { feed } = this.view;
      if (ts >= feed.tick) this.view = { ...this.view, feed: { ...feed, tick: ts + 1 } };
      return closed;
    });
  }

  /** End of stream: close every open window. */
  flush(): void {
    this.act((query) => query.flush());
  }

  private act(run: (query: WasmRspQuery) => string): void {
    if (!this.query) return;
    // Acting inside a half-pushed batch would close its window early.
    if (this.view.feed.pending > 0 || this.view.feed.queued > 0) {
      this.publish({ actionError: FEED_BUSY_MESSAGE });
      return;
    }
    try {
      const closed = JSON.parse(run(this.query)) as ClosedWindow[];
      this.publish({ actionError: "", ...this.absorb(this.query, closed) });
    } catch (err: unknown) {
      this.publish({ actionError: message(err) });
    }
  }

  /** Start streaming what is added to the store from now on. `epoch` is the current store epoch. */
  startFeed(epoch: number): void {
    if (this.view.feedOn || !this.query) return;
    this.epoch = epoch;
    this.publish({ feedOn: true, feed: { ...this.view.feed, unsent: 0, unsentUpdates: 0 } });
    this.beginRun();
  }

  stopFeed(): void {
    if (!this.view.feedOn) return;
    this.run = null;
    const { feed } = this.view;
    this.publish({
      feedOn: false,
      feed: {
        ...feed,
        // An update that was pushed in part has used its tick: the next one gets its own.
        tick: feed.pending > 0 ? feed.tick + 1 : feed.tick,
        pending: 0,
        queued: 0,
        unsent: feed.unsent + feed.pending,
        unsentUpdates: feed.unsentUpdates + feed.queued,
      },
    });
    this.endIfIdle();
  }

  /** The store content changed. The snapshot is taken now, so no later update can blur into it. */
  storeChanged(epoch: number): void {
    if (!this.run || epoch === this.epoch) return;
    this.epoch = epoch;
    this.enqueueSnapshot(this.run);
  }

  /** Release the wasm query and end the session. Safe to call more than once. */
  dispose(): void {
    if (this.disposed) return;
    this.disposed = true;
    this.run = null;
    this.freeQuery();
    for (const listener of this.disposeListeners) listener();
    this.listeners.clear();
  }

  private async start(): Promise<void> {
    try {
      const engine = await this.deps.loadEngine();
      if (this.disposed) return;
      this.engine = engine;
      if (this.register(DEFAULT_CONFIG)) this.publish({ status: "ready" });
      else this.publish({ status: "error", errorMessage: this.view.actionError });
    } catch (err: unknown) {
      const errorMessage = message(err);
      this.publish(
        isMissingBundle(errorMessage)
          ? { status: "unavailable" }
          : { status: "error", errorMessage },
      );
    }
  }

  private publish(change: Partial<StreamView>, notify = true): void {
    if (this.disposed) return;
    this.view = { ...this.view, ...change };
    if (notify) for (const listener of this.listeners) listener();
  }

  private endIfIdle(): void {
    if (this.attached === 0 && !this.view.feedOn) this.dispose();
  }

  private freeQuery(): void {
    const query = this.query;
    this.query = null;
    query?.free();
  }

  private absorb(query: WasmRspQuery, closed: ClosedWindow[]): Partial<StreamView> {
    return {
      lateDropped: query.lateDropped(),
      ...(closed.length > 0 ? { windows: [...this.view.windows, ...closed] } : {}),
    };
  }

  // ── The feed ────────────────────────────────────────────────────────────────────────────────

  private beginRun(): void {
    this.run = { snapshots: [], keys: null, pumping: false };
    this.enqueueSnapshot(this.run);
  }

  private enqueueSnapshot(run: FeedRun): void {
    let snapshot: string | null;
    try {
      snapshot = this.deps.readSnapshot();
    } catch (err) {
      if (run.keys !== null || run.snapshots.length > 0) {
        this.publishQueue(run, { queued: this.view.feed.queued + 1 });
      }
      this.stopFeed();
      this.publish({ actionError: `The workspace feed stopped: ${message(err)}` });
      return;
    }
    if (snapshot === null) return;
    run.snapshots.push(snapshot);
    this.publishQueue(run);
    if (!run.pumping) void this.pump(run);
  }

  /** Waiting updates = snapshots not compared yet, without the baseline (it streams nothing). */
  private publishQueue(run: FeedRun, change: Partial<FeedInfo> = {}): void {
    const queued = run.snapshots.length - (run.keys === null && run.snapshots.length > 0 ? 1 : 0);
    this.publish({ feed: { ...this.view.feed, queued, ...change } });
  }

  /** Work through the queued snapshots in order until none is left or the run is abandoned. */
  private async pump(run: FeedRun): Promise<void> {
    run.pumping = true;
    try {
      await this.drain(run);
    } catch (err: unknown) {
      if (this.run !== run) return;
      this.stopFeed();
      this.publish({ actionError: `The workspace feed stopped: ${message(err)}` });
    }
  }

  private async drain(run: FeedRun): Promise<void> {
    while (this.run === run && run.snapshots.length > 0) {
      const diff = new SnapshotDiff(run.keys ?? new Set(), run.snapshots[0]);
      let sliceEnd = this.now() + SLICE_MS;
      while (!diff.step(LINES_PER_STEP)) {
        if (this.now() < sliceEnd) continue;
        await this.deps.yieldToBrowser();
        if (this.run !== run) return;
        sliceEnd = this.now() + SLICE_MS;
      }
      const isBaseline = run.keys === null;
      run.snapshots.shift();
      run.keys = diff.keys;
      const batch = isBaseline ? [] : diff.added;
      this.publishQueue(run, {
        pending: batch.length,
        unreadable: this.view.feed.unreadable + (isBaseline ? 0 : diff.malformed),
      });
      if (this.run === run && batch.length > 0) await this.pushBatch(run, batch);
    }
    // In the same turn as the last length check, so no snapshot can arrive unnoticed in between.
    run.pumping = false;
  }

  /** Push one update as ONE logical tick, yielding between slices. */
  private async pushBatch(run: FeedRun, batch: readonly FeedTriple[]): Promise<void> {
    const ts = this.view.feed.tick;
    const query = this.query;
    if (!query) return;
    let next = 0;
    let recorded = 0;
    let rejected = 0;
    let closed: ClosedWindow[] = [];
    // The counts are brought up to date before every yield (a stop in between must see them);
    // renderers are only told now and then.
    const record = (notify: boolean) => {
      const { feed } = this.view;
      this.publish(
        {
          ...this.absorb(query, closed),
          feed: {
            ...feed,
            tick: next === batch.length ? ts + 1 : ts,
            pending: batch.length - next,
            pushed: feed.pushed + (next - recorded) - rejected,
            rejected: feed.rejected + rejected,
          },
        },
        notify,
      );
      recorded = next;
      rejected = 0;
      closed = [];
    };

    let lastPublish = this.now();
    let sliceEnd = lastPublish + SLICE_MS;
    while (next < batch.length) {
      const stepEnd = Math.min(next + PUSHES_PER_STEP, batch.length);
      for (; next < stepEnd; next++) {
        const [s, p, o] = batch[next];
        try {
          const json = query.push(s, p, o, ts);
          if (json !== "[]") closed.push(...(JSON.parse(json) as ClosedWindow[]));
        } catch {
          rejected++;
        }
      }
      const now = this.now();
      if (next === batch.length || now < sliceEnd) continue;
      const notify = now - lastPublish >= PUBLISH_MS;
      record(notify);
      if (notify) lastPublish = now;
      await this.deps.yieldToBrowser();
      if (this.run !== run) return;
      sliceEnd = this.now() + SLICE_MS;
    }
    record(true);
  }
}
