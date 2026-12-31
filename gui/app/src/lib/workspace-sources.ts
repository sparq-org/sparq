// [OPUS-5] sq-ixc3.13 — the Imports list's source-identity rule.
//
// `WorkspaceSourceMeta` (packages/sparq-client) documents a `url` source as RE-FETCHABLE: the
// workspace persists the URL precisely so the rail can pull it again. Re-fetching the same URL is
// therefore an UPDATE of that source (a fresher `importedAt` / `bytes` / `format`), not a second
// source — appending would grow a duplicate rail row on every refresh.
//
// A `local` source has that identity only with a `fileId`, that is where the browser gave a handle
// through which the file can be read again (lib/local-files.ts). Without one, two picks of the same
// filename may be different files, so the import appends.

import type { Workspace, WorkspaceRulesDoc, WorkspaceSourceMeta } from "@sparq/client";

/** A download or queued import belongs to the workspace that started it. Before the app has opened
 *  one, `startedIn` is undefined, and the import goes to the workspace that opens. */
export function importTarget(open: Workspace | null, startedIn: string | undefined) {
  if (startedIn !== undefined && open?.id !== startedIn) throw new Error("Another workspace was opened in the meantime.");
  return open;
}

/** Give each rule document a key for toggling and removal. */
export function appendRulesDocs(
  previous: readonly WorkspaceRulesDoc[],
  docs: Array<{ name: string; text: string }>,
): WorkspaceRulesDoc[] {
  const first = previous.reduce((next, doc) => Math.max(next, doc.addedAt + 1), Date.now());
  return [...previous, ...docs.map((d, i) => ({ name: d.name, text: d.text, addedAt: first + i }))];
}

/**
 * Add `next` to the workspace's source list, REPLACING an existing entry that denotes the same
 * source rather than appending a duplicate.
 *
 * Two entries denote the same source iff they carry the same `fileId`, or both are `kind: "url"`
 * and carry the same (non-empty) `url`; the replacement keeps the original list POSITION so the
 * rail does not reorder under a re-fetch. Everything else appends.
 *
 * Pure: returns a NEW array and never mutates `prev` (safe as a React state updater).
 */
export function upsertSource(
  prev: readonly WorkspaceSourceMeta[],
  next: WorkspaceSourceMeta,
): WorkspaceSourceMeta[] {
  const key = sourceKey(next);
  if (key === null) return [...prev, next];
  const at = prev.findIndex((s) => sourceKey(s) === key);
  if (at < 0) return [...prev, next];
  const merged = [...prev];
  merged[at] = next;
  return merged;
}

/** What makes two entries the same source, or `null` for a file that cannot be read again. */
function sourceKey(source: WorkspaceSourceMeta): string | null {
  if (source.fileId) return `file ${source.fileId}`;
  const url = source.kind === "url" ? (source.url?.trim() ?? "") : "";
  return url === "" ? null : `url ${url}`;
}
