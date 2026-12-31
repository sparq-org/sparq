// The Ask bar's loader for the sparq-nlq bundle (crates/sparq-nlq-wasm). It is fetched on the
// first question, and absent from a build that did not sync it.

import { initWasm } from "@sparq/client";
import { basePath } from "@/lib/base-path";

/** One graph that can be asked questions. It holds wasm memory until `free()`. */
export interface Questions {
  /** The text that `ask` would send first. */
  prompt(question: string): string;
  /** Resolves to an {@link Answer} as JSON; rejects with what `complete` rejects with. */
  ask(question: string, complete: (prompt: string) => Promise<string>): Promise<string>;
  free(): void;
}

export interface Answer {
  /** The query that passed the checks, or the last one when `error` is set. It has not run. */
  sparql: string | null;
  error: string | null;
  rounds: { prompt: string; reply: string; problem: string | null }[];
}

interface NlqModule {
  default: (opts?: { module_or_path: string | URL }) => Promise<unknown>;
  /** `graph` is the name of the data in the store, for the `FROM` clause of the queries. */
  Questions: new (data: string, format: string, graph?: string) => Questions;
}

let modulePromise: Promise<NlqModule> | null = null;

export function loadNlq(): Promise<NlqModule> {
  if (!modulePromise) {
    const at = `${basePath()}/wasm/nlq/sparq_nlq_wasm`;
    const wasm = new URL(`${at}_bg.wasm`, window.location.href);
    modulePromise = initWasm<NlqModule>(`${at}.js`, wasm);
    modulePromise.catch(() => {
      modulePromise = null;
    });
  }
  return modulePromise;
}
