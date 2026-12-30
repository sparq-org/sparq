// One worker with the proof engine, and the calls that wait for it.

/** An error with a stable `code`. */
export class ZkExactError extends Error {
  constructor(code, message = code, options) {
    super(message, options);
    this.name = 'ZkExactError';
    this.code = code;
  }
}

/**
 * `spawn(receive, fail)` starts a worker and returns `{ post, stop, idle }`. The worker's messages
 * go to `receive`, its crash goes to `fail`. `idle(true)` lets the process end while it waits.
 */
export class Engine {
  #spawn;
  #worker;
  #closed = false;
  #calls = new Map();
  #next = 0;

  constructor(spawn) {
    this.#spawn = spawn;
  }

  /**
   * Run `op` in the worker. `reply` answers the one question that some operations ask meanwhile.
   * A crash rejects every open call. The next call starts a new worker.
   */
  call(op, input, reply) {
    if (this.#closed) return Promise.reject(new ZkExactError('Closed'));
    return new Promise((resolve, reject) => {
      const id = this.#next++;
      const worker = (this.#worker ??= this.#start());
      worker.post({ id, op, input }); // throws for a value that cannot be sent
      this.#calls.set(id, { resolve, reject, reply });
      worker.idle(false);
    });
  }

  close() {
    this.#closed = true;
    this.#stop(new ZkExactError('Closed'));
  }

  #start() {
    const worker = this.#spawn(
      (message) => this.#worker === worker && this.#receive(worker, message),
      (cause) => this.#worker === worker && this.#crash(cause),
    );
    return worker;
  }

  async #receive(worker, { id, question, value, error, fatal }) {
    if (fatal) return this.#crash(error);
    const call = this.#calls.get(id);
    if (question) {
      // The worker accepts exact answers only, so a store that fails refuses.
      const answer = await (async () => call.reply(question))().catch(() => 'failed');
      if (this.#worker === worker) worker.post({ id, answer });
      return;
    }
    this.#calls.delete(id);
    if (this.#calls.size === 0) worker.idle(true);
    if (error === undefined) call.resolve(value);
    else call.reject(new ZkExactError(/^\w+/.exec(error)?.[0] ?? 'Engine', error));
  }

  #crash(cause) {
    this.#stop(new ZkExactError('Engine', `The proof engine stopped: ${cause}`));
  }

  #stop(error) {
    this.#worker?.stop();
    this.#worker = undefined;
    const calls = [...this.#calls.values()];
    this.#calls.clear();
    for (const { reject } of calls) reject(error);
  }
}
