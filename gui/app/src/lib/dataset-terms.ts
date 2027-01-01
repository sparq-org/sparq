// Completion over the live store's IRIs and labels, for the SPARQL editor. The index lives in the
// text wasm bundle, which is fetched by the first request, and is rebuilt when the store has
// changed since. Every host of the workbench queries the same in-tab store, so this serves the
// browser and the desktop alike.

import type { DatasetTerm } from "@/lib/sparql-completion";
import type { WasmTermCompletion } from "@/lib/text-wasm";

/** What this module needs from the engine context. */
export interface TermSource {
  /** Changes whenever the store's content does. */
  storeEpoch: number;
  /** Quads in the store. */
  storeSize: number;
  serializeStore: () => string | null;
}

/**
 * Indexing serialises and parses the whole store on the page's own thread, so above this many
 * quads the editor says that dataset terms are off instead of freezing.
 */
export const MAX_INDEXED_QUADS = 100_000;

let requestedEpoch: number;
let current: { epoch: number; terms: WasmTermCompletion } | null = null;

/**
 * The best `limit` entities for `prefix`. `load` fetches the index class (`loadTermCompletion`
 * from ./text-wasm). Rejects with a message fit to show.
 */
export async function findDatasetTerms(
  source: TermSource,
  prefix: string,
  limit: number,
  load: () => Promise<new (data: string, format: string) => WasmTermCompletion>,
): Promise<DatasetTerm[]> {
  requestedEpoch = source.storeEpoch;
  if (source.storeSize > MAX_INDEXED_QUADS) {
    throw new Error(`Dataset terms are off above ${MAX_INDEXED_QUADS.toLocaleString("en")} quads.`);
  }
  const TermCompletion = await load().catch(() => {
    throw new Error("Dataset terms are unavailable in this build.");
  });
  // A newer request may have loaded the index while this one waited.
  if (requestedEpoch !== source.storeEpoch) throw new Error("The dataset changed during lookup.");
  if (current?.epoch !== source.storeEpoch) {
    current?.terms.free();
    current = null;
    const data = source.serializeStore();
    if (data === null) throw new Error("Dataset terms need the engine to be ready.");
    current = { epoch: source.storeEpoch, terms: new TermCompletion(data, "trig") };
  }
  return JSON.parse(
    current.terms.complete(prefix, limit, labelLanguages(navigator.languages), 1),
  ) as DatasetTerm[];
}

/** The reader's languages as label preferences: `en-US` settles for any `en`, and labels in
 *  other languages come last. */
export function labelLanguages(preferred: readonly string[]): string[] {
  return [...new Set([...preferred, ...preferred.map((tag) => tag.split("-")[0]), "*"])];
}
