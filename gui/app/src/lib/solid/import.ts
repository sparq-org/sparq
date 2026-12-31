// Brings documents of a pod into the workspace: read them all, then change the store once. The
// Import drawer and "Re-fetch" in the rail share it.

import type { WorkspaceSourceMeta } from "@sparq/client";

import type { TrackIngest } from "@/lib/engine-context";
import type { ReportProgress } from "@/lib/ingest-progress";
import type { WorkspaceContextValue } from "@/lib/workspace-context";
import { podReader } from "./actions.js";
import { graphOf, isBelow, replaceGraphs } from "./graphs.js";
import { nameOf, readAll, type PodContents, type PodReader } from "./pod.js";
import { trust } from "./session.js";

export interface PodImportHost {
  trackIngest: TrackIngest;
  importQuads: WorkspaceContextValue["importQuads"];
  workspaceId: string | null;
}

/** What an import did, in words. */
export interface PodImportReport {
  /** False if some documents could not be read. */
  complete: boolean;
  message: string;
}

const REASONS_SHOWN = 3;

const count = (n: number, thing: string) => `${n.toLocaleString("en")} ${thing}${n === 1 ? "" : "s"}`;

/** Say what was read, and which documents were not and why. */
export function describeImport(contents: PodContents, quads: number): PodImportReport {
  const { documents, others, failed } = contents;
  const sentences = [`Imported ${count(documents, "document")}, ${count(quads, "quad")}.`];
  if (others > 0) sentences.push(`${count(others, "file")} without RDF ${others === 1 ? "was" : "were"} left out.`);
  if (failed.length > 0) {
    const reasons = failed.slice(0, REASONS_SHOWN).map(({ url, reason }) => `${nameOf(url)}: ${reason}`);
    const more = failed.length - reasons.length;
    if (more > 0) reasons.push(`And ${more.toLocaleString("en")} more.`);
    sentences.push(`${count(failed.length, "item")} could not be read. ${reasons.join(" ")}`);
  }
  return { complete: failed.length === 0, message: sentences.join(" ") };
}

/**
 * Import the documents in `selection` and in its folders, each as the graph named by its address.
 * What those graphs held before goes, also that of documents which no longer exist.
 */
export async function importFromPod(
  selection: readonly string[],
  host: PodImportHost,
  signal?: AbortSignal,
): Promise<PodImportReport> {
  const label = selection.length === 1 ? nameOf(selection[0]) : `${selection.length} items`;
  return host.trackIngest(label, async (report) => {
    const reader = await podReader(signal);
    selection.forEach(trust);
    const read = await readGraphs(reader, selection, report);
    const { contents, graphs, lines } = read;
    if (contents.documents === 0 && contents.failed.length > 0) {
      const { url, reason } = contents.failed[0];
      throw new Error(`Nothing was imported. ${nameOf(url)}: ${reason}`);
    }
    const failed = contents.failed.map(({ url }) => url);
    const size = (of: string) =>
      Array.from(graphs).reduce((sum, [url, { from, bytes }]) => sum + (from === of || isBelow(url, [of]) ? bytes : 0), 0);
    await host.importQuads({
      workspaceId: host.workspaceId,
      label,
      quads: lines.join("\n"),
      // A redirect may have led to a document outside of the selection.
      combine: (current, incoming) =>
        replaceGraphs(current, incoming, [...selection, ...graphs.keys()], failed).store,
      sources: selection.map(
        (url): WorkspaceSourceMeta => ({
          kind: "url",
          pod: true,
          label: nameOf(url),
          url,
          format: "solid",
          bytes: size(url),
          importedAt: Date.now(),
        }),
      ),
    });
    return describeImport(contents, lines.length);
  });
}

async function readGraphs(reader: PodReader, selection: readonly string[], report: ReportProgress) {
  const graphs = new Map<string, { from: string; bytes: number }>();
  const lines: string[] = [];
  const contents = await readAll(
    reader,
    selection,
    async (document, from) => {
      const graph = await graphOf(reader.Store, document);
      // Two addresses can lead to the same document.
      if (graphs.has(document.url)) return;
      graphs.set(document.url, { from, bytes: new Blob([document.text]).size });
      for (const line of graph) lines.push(line);
    },
    (done, total) => report("download", done, total),
  );
  return { contents, graphs, lines };
}
