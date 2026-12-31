import { Client, Connection } from "../wasm/sparq_e2ee_wasm.js";
import { IndexedDbStore } from "./indexeddb.js";
import { WebSocketTransport } from "./websocket.js";

const FIRST_DELAY_MS = 1_000;
/** A longer one ends at once. */
const LONGEST_TIMEOUT_MS = 2 ** 31 - 1;

/** This member's replica of one encrypted branch. The types say what each method does. */
export class Replica {
  #store;
  #client;
  /** The latest sync. They run one after the other. */
  #turn = Promise.resolve();
  /** How many changes there were that others do not have. */
  #edits = 0;
  /** What ends the waiting of each `follow`. */
  #waiting = new Set();
  #closed = new AbortController();

  static async open({ store, invitations }) {
    const records = typeof store === "string" ? await IndexedDbStore.open(store) : store;
    try {
      const client = new Client(records, invitations);
      await client.persisted();
      return new Replica(records, client);
    } catch (error) {
      records.close?.();
      throw error;
    }
  }

  constructor(store, client) {
    this.#store = store;
    this.#client = client;
  }

  query(sparql, { maxRows } = {}) {
    return JSON.parse(this.#client.query(sparql, maxRows));
  }

  async update(sparql, { maxRows } = {}) {
    return this.#edit((client) => client.update(sparql, maxRows));
  }

  async import(invitation) {
    return this.#edit((client) => client.import(invitation));
  }

  get unpublished() {
    return this.#client.unpublished;
  }

  lostWrites() {
    return JSON.parse(this.#client.lostWrites());
  }

  async reissueLost() {
    return this.#edit((client) => client.reissueLost());
  }

  async discardLost() {
    return this.#edit((client) => client.discardLost());
  }

  async beginEpoch(keys, { snapshot = true } = {}) {
    return this.#edit((client) => client.beginEpoch(keys, snapshot));
  }

  async sync(broker, { signal } = {}) {
    return this.#connect(broker, this.#stop(signal), (connection) => this.#sync(connection));
  }

  async follow(broker, options = {}) {
    const { signal, interval = 60_000, onSync, onError = console.warn } = options;
    const stop = this.#stop(signal);
    let delay = 0;
    const later = () => {
      delay = Math.min(Math.max(2 * delay, FIRST_DELAY_MS), interval);
      // Not all clients at once, when a broker is back.
      return pause(delay * (1 - Math.random() / 2), stop);
    };
    const exchange = async (connection, link) => {
      // What does not work twice may work on another connection.
      for (let failures = 0; failures < 2 && !stop.aborted; ) {
        const edits = this.#edits;
        const report = await this.#sync(connection);
        onSync?.(report);
        if (report.complete) {
          failures = delay = 0;
          await this.#news(connection, link, edits, interval);
        } else {
          failures += 1;
          await later();
        }
      }
    };
    while (!stop.aborted) {
      try {
        await this.#connect(broker, stop, exchange);
      } catch (error) {
        if (stop.aborted) return;
        // Nothing works until the store is opened again.
        if (error.code === "store") throw error;
        onError(error);
        await later();
      }
    }
  }

  async close() {
    this.#closed.abort(new Error("the replica is closed"));
    await this.#turn.catch(() => {});
    try {
      await this.#client.persisted();
    } finally {
      this.#client.free();
      this.#store.close?.();
    }
  }

  async #edit(edit) {
    const result = edit(this.#client);
    this.#edits += 1;
    for (const wake of this.#waiting) wake();
    await this.#client.persisted();
    return result;
  }

  #stop(signal) {
    return signal ? AbortSignal.any([signal, this.#closed.signal]) : this.#closed.signal;
  }

  async #connect(broker, signal, use) {
    const link = await (typeof broker === "function"
      ? broker(signal)
      : WebSocketTransport.connect(broker, { signal }));
    let connection;
    try {
      connection = await Connection.open(link);
      return await use(connection, link);
    } finally {
      connection?.free();
      link.close?.();
    }
  }

  #sync(connection) {
    const sync = async () => {
      const report = JSON.parse(await this.#client.sync(connection));
      // A store that cannot write what came has failed, also if nobody edits here.
      await this.#client.persisted();
      return report;
    };
    this.#turn = this.#turn.then(sync, sync);
    return this.#turn;
  }

  /** Wait until the broker announces something, or for an edit after the first `edits`. */
  async #news(connection, link, edits, interval) {
    let over = false;
    const wake = () => link.wake?.();
    const end = () => {
      over = true;
      wake();
    };
    const timer = setTimeout(end, Math.min(interval, LONGEST_TIMEOUT_MS));
    this.#waiting.add(wake);
    try {
      while (this.#edits === edits && !over) {
        if (await connection.wait()) return;
      }
    } finally {
      clearTimeout(timer);
      this.#waiting.delete(wake);
    }
  }
}

function pause(ms, signal) {
  return new Promise((resolve) => {
    const end = () => {
      clearTimeout(timer);
      signal.removeEventListener("abort", end);
      resolve();
    };
    const timer = setTimeout(end, ms);
    signal.addEventListener("abort", end);
    if (signal.aborted) end();
  });
}
