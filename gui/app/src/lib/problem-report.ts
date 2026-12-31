// The "Report a problem" diagnostics and the prefilled GitHub issue link (#4137). Pure: the
// dialog shows the text built here, the user edits it, and only that edited text goes into the
// link or the clipboard. Nothing here, and nothing in the app, sends a request.

import { redactMessage, type AppError } from "./app-errors.js";

const REPOSITORY = "https://github.com/sparq-org/sparq";

/** Where security problems go instead. The desktop shell opens exactly this link and
 * {@link issueUrl} links (gui/src-tauri/src/links.rs); keep the two in step. */
export const SECURITY_POLICY_URL = `${REPOSITORY}/blob/main/SECURITY.md`;

/** What the report states about the app. No field may hold the user's data, names or addresses. */
export interface Diagnostics {
  version: string;
  desktop: boolean;
  platform: string;
  userAgent: string;
  /** A tool id from data/tools.ts. */
  activeTool: string;
  engine: { kind: string; message?: string };
  storeQuads: number;
  inferenceMode: string;
  /** Oldest first, as `recentAppErrors()` returns them. */
  errors: readonly AppError[];
}

const errorLine = ({ source, message }: AppError) => `[${source}] ${message}`;

/** The default text of a report. */
export function diagnosticText(d: Diagnostics): string {
  const last = d.errors.at(-1);
  const engine = d.engine.message
    ? `${d.engine.kind} (${redactMessage(d.engine.message)})`
    : d.engine.kind;
  return [
    `App version: ${d.version}`,
    `Running as: ${d.desktop ? "desktop app" : "web app"}`,
    `Platform: ${d.platform}`,
    `User agent: ${d.userAgent}`,
    `Active tool: ${d.activeTool}`,
    `Engine status: ${engine}`,
    `Store size: ${d.storeQuads} quads`,
    `Inference mode: ${d.inferenceMode}`,
    `Last error: ${last ? errorLine(last) : "none since the app started"}`,
    ...(d.errors.length > 1
      ? ["Recent errors, oldest first:", ...d.errors.map((e) => `- ${errorLine(e)}`)]
      : []),
  ].join("\n");
}

export type ReportKind = "bug" | "feature";

/** Appended to a report that had to be cut to fit into a link. */
export const TRUNCATION_NOTE = "\n[cut here to fit into a link; the rest is in the app]";

/** GitHub rejects much longer request lines. */
const MAX_URL_LENGTH = 6000;
/** Windows hands a longer URL to the browser unreliably. */
const MAX_WINDOWS_URL_LENGTH = 2000;

/** The longest link that reliably opens on this platform. */
export function maxUrlLength(desktop: boolean, userAgent: string): number {
  return desktop && /Windows/.test(userAgent) ? MAX_WINDOWS_URL_LENGTH : MAX_URL_LENGTH;
}

/**
 * The GitHub issue form for `kind`, prefilled with `text`. The parameter names are the field ids
 * in .github/ISSUE_TEMPLATE/{bug,feature}.yml. The form's version field is read back out of
 * `text`, so removing that line from the report removes it here too.
 */
export function issueUrl(
  kind: ReportKind,
  text: string,
  maxLength: number,
): { url: string; truncated: boolean } {
  let version = /^App version: (\S+)/m.exec(text)?.[1];
  const build = (body: string) => {
    const params = new URLSearchParams({ template: `${kind}.yml`, surface: "sparq GUI" });
    if (kind === "bug" && version) params.set("version", version);
    params.set(kind === "bug" ? "logs" : "context", body);
    return `${REPOSITORY}/issues/new?${params}`;
  };

  // An edited version can fill the link by itself. Keep it in the body only in that case.
  if (version && build(TRUNCATION_NOTE).length > maxLength) version = undefined;
  const whole = build(text);
  if (whole.length <= maxLength) return { url: whole, truncated: false };
  // Whole characters only: a split surrogate pair would encode as a replacement character.
  const chars = Array.from(text);
  let fits = 0;
  let tooLong = chars.length;
  while (tooLong - fits > 1) {
    const middle = Math.floor((fits + tooLong) / 2);
    const url = build(chars.slice(0, middle).join("") + TRUNCATION_NOTE);
    if (url.length <= maxLength) fits = middle;
    else tooLong = middle;
  }
  return { url: build(chars.slice(0, fits).join("") + TRUNCATION_NOTE), truncated: true };
}
