import type { BranchKeys, RecordStore, Transport } from "../wasm/sparq_e2ee_wasm.js";

export { BranchKeys, RecordStore, Transport } from "../wasm/sparq_e2ee_wasm.js";

/**
 * Load the WebAssembly module. Wait for this before you use anything else from here.
 * @param module if it is not next to the JavaScript files
 */
export function init(module?: RequestInfo | URL | BufferSource | WebAssembly.Module): Promise<void>;

/** The `code` of the errors that a {@link Replica} throws. */
export type ErrorCode =
  /** This member may not write in the current epoch. */
  | "read-only"
  /** There is no snapshot to start from yet. Sync first. */
  | "not-ready"
  /** The epoch is over. Import the invitation to the next one, and sync. */
  | "epoch-closed"
  /** Sync first: own edits would be lost. */
  | "unpublished"
  /** The store failed, is damaged or belongs to another branch. Open the replica again. */
  | "store"
  /** The connection is gone. */
  | "transport"
  | "refused"
  | "query"
  | "update"
  | "invalid";

export interface Gaps {
  /** Commits that members name and that are not here. */
  missing: string[];
  /** Commits that nobody can read, or that were refused. */
  skipped: string[];
  /** The epoch is over, and the next one is not here. */
  epochClosed: boolean;
}

export interface Answer {
  /** SPARQL 1.1 Query Results JSON. */
  results: {
    head: { vars?: string[] };
    boolean?: boolean;
    results?: { bindings: Record<string, unknown>[] };
  };
  /** What the answer was computed at. It is no claim that this is the latest state. */
  epoch: number;
  frontier: string[];
  /** What is known to be missing. A broker can also hide a commit without a trace. */
  gaps: Gaps;
}

export interface SyncReport {
  /** Commits that count now and did not before. Run your queries again if there are any. */
  accepted: string[];
  /** Commits that do not count, or no longer. Own ones are in {@link Replica.lostWrites}. */
  superseded: string[];
  /** Invalid commits. */
  rejected: { commit: string; reason: string }[];
  published: string[];
  /** Epochs that the broker refuses to serve or to take uploads for, such as `not-admitted`. */
  refused: { epoch: number; reason: string }[];
  /** Whether everything was exchanged. If not, sync again. */
  complete: boolean;
  gaps: Gaps;
  /**
   * Snapshots that do not say what the history here says. Members that started from them see
   * something else and cannot know it, so tell the user. Each sync lists them again.
   */
  wrongSnapshots: SnapshotCheck[];
}

/** The snapshot that an epoch began with, compared with the history here. */
export type SnapshotCheck =
  | {
      /** The first commit of the epoch. */
      commit: string;
      /**
       * `pending` until a broker has all of it. `unusable` if nobody can start from it, or if it
       * is too large for this client.
       */
      result: "same" | "pending" | "unusable";
    }
  | {
      commit: string;
      result: "different";
      /** Statements that are here and not in the snapshot. */
      missing: number;
      /** Statements that are in the snapshot and not here. If both are 0, other data differs. */
      added: number;
    };

export interface LostWrite {
  commit: string;
  epoch: number;
  /** N-Quads lines. */
  inserted: string[];
  removed: string[];
}

/**
 * The WebSocket address of a broker, or what connects to one. That is called again for each
 * new connection, and has to end the connection when `signal` aborts.
 */
export type Broker = string | URL | ((signal: AbortSignal) => Promise<BrokerLink>);

export interface BrokerLink extends Transport {
  /** Let a pending `next` return at once. Without this, `follow` sends an edit later. */
  wake?(): void;
  close?(): void;
}

export interface ReplicaOptions {
  /**
   * The name of an IndexedDB database, or another store. Only one tab or worker can have a
   * database open.
   */
  store: string | (RecordStore & { close?(): void });
  /**
   * All invitations that this member got for this branch, each time: the store has no keys.
   * The first one decides whose branch it is, so mind where it comes from.
   */
  invitations: Uint8Array[];
  /**
   * Whether to drop the history before an epoch once the snapshot that the epoch begins with
   * turns out to be right (default `false`). Own edits are kept.
   */
  prune?: boolean;
}

/**
 * This member's replica of one encrypted branch. Queries and edits are local and do not wait
 * for a broker.
 */
export class Replica {
  private constructor();
  static open(options: ReplicaOptions): Promise<Replica>;

  /**
   * Answer a `SELECT` or `ASK` query, on this thread.
   * @param options with `maxRows`, a query that needs more rows on the way fails
   */
  query(sparql: string, options?: { maxRows?: number }): Answer;

  /**
   * Evaluate a SPARQL Update here, and record the quads that it deletes and inserts as one
   * edit. Queries see it at once.
   * @returns the commit, once it is on disk, or `undefined` if nothing changed
   */
  update(sparql: string, options?: { maxRows?: number }): Promise<string | undefined>;

  /** Take in access to another epoch. */
  import(invitation: Uint8Array): Promise<void>;

  /** Own edits that no broker is known to have. */
  readonly unpublished: string[];

  /**
   * Own edits that do not count, because their epoch ended without them. Show them to the
   * user, who chooses between {@link reissueLost} and {@link discardLost}.
   */
  lostWrites(): LostWrite[];

  /**
   * `startedFrom` is the commit whose snapshot this replica started from, if it has not the whole
   * history. Whether that one is right, only others can tell: ask a member whom you trust whether
   * `compared` has this commit there, as `same`.
   *
   * `prunedTo` is the commit whose snapshot took the place of the history before it here, if
   * the option `prune` is or was on.
   */
  snapshots(): { startedFrom: string | null; prunedTo: string | null; compared: SnapshotCheck[] };

  /** Make the lost writes again in the current epoch. */
  reissueLost(): Promise<string[]>;
  discardLost(): Promise<void>;

  /**
   * As the admin, begin the latest epoch of `keys`. Sync and keep `keys.encode()` before: the
   * replica does not open without them. Sync again after it, and invite the members that stay.
   * @param options without a `snapshot` (default `true`), members that have access to this
   *   epoch only cannot start
   */
  beginEpoch(keys: BranchKeys, options?: { snapshot?: boolean }): Promise<string>;

  /** Exchange everything with a broker once. */
  sync(broker: Broker, options?: { signal?: AbortSignal }): Promise<SyncReport>;

  /**
   * Stay connected to a broker, and exchange edits as they come. Ends when `signal` aborts or
   * the replica is closed, and throws if the store fails.
   */
  follow(broker: Broker, options?: FollowOptions): Promise<void>;

  /** Stop, wait until every edit is on disk, and let others open the store. */
  close(): Promise<void>;
}

export interface FollowOptions {
  signal?: AbortSignal;
  /** Milliseconds until the next sync if nothing happens, and at most between two attempts. */
  interval?: number;
  /** After each sync. */
  onSync?(report: SyncReport): void;
  /** When the connection failed. There is another attempt after a while. */
  onError?(error: Error): void;
}

/** The IndexedDB database of a replica. */
export class IndexedDbStore implements RecordStore {
  private constructor();
  static open(name: string): Promise<IndexedDbStore>;
  /** Delete a store that nobody has open. Edits that were not published are lost. */
  static delete(name: string): Promise<void>;
  names(): string[];
  read(name: string): Uint8Array;
  write(name: string, bytes: Uint8Array, durable: boolean): void;
  remove(name: string): void;
  persisted(): Promise<void>;
  close(): void;
}

/** Frames of the broker protocol as binary WebSocket messages. */
export class WebSocketTransport implements BrokerLink {
  private constructor();
  static connect(url: string | URL, options?: WebSocketOptions): Promise<WebSocketTransport>;
  send(frame: Uint8Array): Promise<void>;
  next(): Promise<Uint8Array | undefined>;
  wake(): void;
  close(): void;
}

export interface WebSocketOptions {
  /** Milliseconds to wait for an answer before a request is sent again. */
  patience?: number;
  signal?: AbortSignal;
}
