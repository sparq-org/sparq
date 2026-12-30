const RECORDS = "records";

/** The IndexedDB database `name`, which no other tab or worker of this origin has open. */
export class IndexedDbStore {
  #database;
  /** What was written, also if it is not on disk yet. */
  #records;
  #release;
  /** Not in a transaction yet. A record to delete has no bytes. */
  #waiting = new Map();
  #durable = false;
  /** Settles when all transactions so far have ended, and fails for good if one does. */
  #written = Promise.resolve();
  #failure;

  static async open(name) {
    const release = await lock(name);
    try {
      const database = await openDatabase(name);
      return new IndexedDbStore(database, await load(database), release);
    } catch (error) {
      release();
      throw error;
    }
  }

  /** Delete a store that nobody has open. Edits that were not published are lost. */
  static async delete(name) {
    const release = await lock(name);
    try {
      await done(indexedDB.deleteDatabase(name));
    } finally {
      release();
    }
  }

  constructor(database, records, release) {
    this.#database = database;
    this.#records = records;
    this.#release = release;
  }

  names() {
    return [...this.#records.keys()];
  }

  read(name) {
    const bytes = this.#records.get(name);
    if (!bytes) throw new Error(`there is no record ${name}`);
    return bytes;
  }

  write(name, bytes, durable) {
    this.#queue(name, bytes);
    this.#records.set(name, bytes);
    this.#durable ||= durable;
  }

  remove(name) {
    this.#queue(name);
    this.#records.delete(name);
  }

  #queue(name, bytes) {
    if (this.#failure) throw this.#failure;
    if (this.#waiting.size === 0) {
      // One transaction at a time, so that they reach the disk in order. What is written
      // during one goes into the next.
      this.#written = this.#written.then(() => this.#flush());
      this.#written.catch((error) => {
        this.#failure ??= error;
      });
    }
    this.#waiting.set(name, bytes);
  }

  persisted() {
    return this.#written;
  }

  /** Release the database. Wait for `persisted` before. */
  close() {
    this.#failure ??= new Error("the store is closed");
    this.#database.close();
    this.#release();
  }

  #flush() {
    const [records, durability] = [this.#waiting, this.#durable ? "strict" : "relaxed"];
    [this.#waiting, this.#durable] = [new Map(), false];
    return new Promise((resolve, reject) => {
      const transaction = this.#database.transaction(RECORDS, "readwrite", { durability });
      transaction.oncomplete = () => resolve();
      transaction.onabort = () => reject(transaction.error ?? new Error("the write was aborted"));
      const store = transaction.objectStore(RECORDS);
      for (const [name, bytes] of records) bytes ? store.put(bytes, name) : store.delete(name);
    });
  }
}

/** Returns what to call to give the lock back. The browser does if the page is gone. */
function lock(name) {
  const { locks } = navigator;
  // Two clients on one store would overwrite each other's records.
  if (!locks) throw new Error("this needs Web Locks, which browsers have on https and localhost only");
  return new Promise((resolve, reject) => {
    const hold = (lock) => {
      if (lock) return new Promise((release) => resolve(release));
      reject(new Error(`${name} is open in another tab or worker`));
    };
    locks.request(`sparq-e2ee-sync:${name}`, { ifAvailable: true }, hold).catch(reject);
  });
}

function done(request) {
  return new Promise((resolve, reject) => {
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(request.error);
  });
}

function openDatabase(name) {
  const request = indexedDB.open(name, 1);
  request.onupgradeneeded = () => request.result.createObjectStore(RECORDS);
  return done(request);
}

async function load(database) {
  const store = database.transaction(RECORDS).objectStore(RECORDS);
  const [names, bytes] = await Promise.all([done(store.getAllKeys()), done(store.getAll())]);
  return new Map(names.map((name, i) => [name, bytes[i]]));
}
