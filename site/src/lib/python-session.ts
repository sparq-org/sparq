// A running Python for the notebook on /surface/python. The files come from public/python/, which
// scripts/sync-python.mjs fills, and only when a visitor runs a cell.
import { withBasePath } from "@/lib/base-path";
import type { Output } from "@/lib/notebook";

/** What scripts/sync-python.mjs put into public/python/. */
export interface Manifest {
  worker: string;
  pyodide: string;
  wheel: string;
  cells: string;
  hash: string;
  megabytes: number;
  lock: object;
}

type Ask =
  | { do: "start"; manifest: Manifest }
  | { do: "run"; source: string; count: number }
  | { do: "add file"; name: string; content: ArrayBuffer };

/** What src/python/worker.mjs is asked for. */
export type Request = Ask & { id: number };

export class PythonSession {
  readonly #worker: Worker;
  readonly #waiting = new Map<number, { resolve: (value: never) => void; reject: (error: Error) => void }>();
  readonly #started: Promise<void>;
  #asked = 0;
  #count = 0;

  constructor(manifest: Manifest) {
    this.#worker = new Worker(withBasePath(`/python/${manifest.worker}?${manifest.hash}`), { type: "module" });
    this.#worker.onmessage = ({ data: { id, result, error } }) => {
      const { resolve, reject } = this.#waiting.get(id)!;
      this.#waiting.delete(id);
      if (error === undefined) resolve(result as never);
      else reject(new Error(error));
    };
    this.#worker.onerror = (event) => this.#end(new Error(event.message || "Python stopped"));
    this.#started = this.#ask({ do: "start", manifest });
  }

  #ask<Result>(request: Ask): Promise<Result> {
    return new Promise((resolve, reject) => {
      const id = ++this.#asked;
      this.#waiting.set(id, { resolve, reject });
      this.#worker.postMessage({ id, ...request });
    });
  }

  #end(error: Error) {
    for (const { reject } of this.#waiting.values()) reject(error);
    this.#waiting.clear();
  }

  /** Settles when Python is there; rejects if it can't be loaded. */
  ready() {
    return this.#started;
  }

  /** Runs a cell and returns its number among the runs, with its outputs. */
  async run(source: string): Promise<{ count: number; outputs: Output[] }> {
    await this.#started;
    const count = ++this.#count;
    return { count, outputs: await this.#ask<Output[]>({ do: "run", source, count }) };
  }

  /** Puts a file where `Graph.load("name")` finds it. */
  async addFile(file: File) {
    await this.#started;
    await this.#ask<void>({ do: "add file", name: file.name, content: await file.arrayBuffer() });
  }

  /** Ends Python at once, also in the middle of a cell. Its variables are gone. */
  stop() {
    this.#worker.terminate();
    this.#end(new Error("stopped"));
  }
}
