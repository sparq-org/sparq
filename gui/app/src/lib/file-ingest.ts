// [FABLE-5] sq-vnh1v (epic sq-2ucrz) — shared BROWSER multi-file ingest for the epic's three
// upload consumers: RDF import (sq-eydh9), SHACL shapes (sq-txrui), N3 rules (sq-glo5r).
//
// Pure library, no React: pick many text files at once (File System Access
// `showOpenFilePicker` where available, a hidden `<input type="file" multiple>` everywhere
// else) and read files dropped onto a target (`DataTransfer`). Both paths resolve the SAME
// `IngestResult` shape so every consumer handles one contract.
//
// INVARIANTS (browser-parity floor, research/gui-consolidation-fix-plan.md §1.4):
//  * works in the static /app export with NO server and NO Tauri global — the
//    `input[multiple]` fallback is always available; File System Access is opportunistic
//    (and any picker failure other than a user cancel falls back to the input path);
//  * NEVER silently drops a selected/dropped file — every file resolves to an `accepted`
//    entry or a `rejected` entry with a human-readable reason (callers surface both);
//  * SSR/prerender-safe — importing this module touches no DOM; calling the picker outside
//    a browser resolves to an empty result instead of throwing.
//
// Where the browser has the File System Access API, a picked or dropped file also comes with its
// `FileSystemFileHandle`, through which the same file can be read again later. Nothing here
// stores it; lib/local-files.ts does, for RDF imports.
//
// Format guessing intentionally stays in `rdf-format.ts` (`guessFormat`) — consumers call it
// per accepted file; this module only moves bytes.

/** One successfully read file: its name, full text, and on-disk size in bytes. */
export interface IngestedFile {
  name: string;
  text: string;
  bytes: number;
}

/** One file that could NOT be ingested, with a human-readable reason the UI must surface. */
export interface RejectedFile {
  name: string;
  reason: string;
}

/**
 * The single result contract for both the picker and the drop reader. Every file the user
 * selected or dropped appears in exactly one of the two lists — no silent drops.
 */
export interface IngestResult {
  accepted: IngestedFile[];
  rejected: RejectedFile[];
}

/** A file the user chose, not yet read. */
export interface PickedFile {
  file: File;
  /** Lets the page read this file again later, where the browser supports that. */
  handle: LocalFileHandle | null;
}

/** What a pick or a drop yielded, before any file is read. */
export interface PickResult {
  files: PickedFile[];
  /** Items that are not readable files, such as directories. */
  rejected: RejectedFile[];
}

/** Options shared by {@link pickTextFiles} and {@link readDroppedFiles}. */
export interface IngestOptions {
  /**
   * Dot-prefixed extensions to allow (e.g. `[".ttl", ".nt", ".shacl"]`), matched
   * case-insensitively against the filename tail. Absent/empty = accept any file.
   * Non-matching files are REJECTED with an explicit reason (never filtered silently).
   */
  accept?: string[];
  /**
   * Allow more than one file (default `true` — this library exists for bulk upload).
   * When `false`, the first acceptable file wins and the rest are rejected with a reason.
   */
  multiple?: boolean;
}

/** Options for {@link pickTextFiles}. */
export interface PickOptions extends IngestOptions {
  /** Dialog filter description shown by the File System Access picker (default "Supported files"). */
  description?: string;
}

/** True when `name` matches the `accept` extension list (or the list is absent/empty). */
export function matchesAccept(name: string, accept?: string[]): boolean {
  if (!accept?.length) return true;
  const lower = name.toLowerCase();
  return accept.some((ext) => lower.endsWith(ext.toLowerCase()));
}

/** True when a drag carries real files (vs dragged text/links), so drop targets can ignore the rest. */
export function hasDraggedFiles(dataTransfer: DataTransfer | null): boolean {
  return !!dataTransfer && Array.from(dataTransfer.types ?? []).includes("Files");
}


function errorMessage(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

function isAbortError(err: unknown): boolean {
  return err instanceof DOMException && err.name === "AbortError";
}

function rejectedReasonUnsupported(accept: string[]): string {
  return `unsupported file type — expected ${accept.join(" / ")}`;
}

/**
 * Read a list of `File` objects into an {@link IngestResult}: extension filter first, the
 * single-file cap second, then `File.text()` — a per-file read failure becomes a rejection,
 * never an exception and never a silent drop.
 */
export async function readFiles(picked: PickResult, opts: IngestOptions): Promise<IngestResult> {
  const accepted: IngestedFile[] = [];
  const rejected: RejectedFile[] = [...picked.rejected];
  for (const { file } of picked.files) {
    if (!matchesAccept(file.name, opts.accept)) {
      rejected.push({ name: file.name, reason: rejectedReasonUnsupported(opts.accept ?? []) });
      continue;
    }
    if (opts.multiple === false && accepted.length >= 1) {
      rejected.push({ name: file.name, reason: "only one file can be used here" });
      continue;
    }
    try {
      const text = await file.text();
      accepted.push({ name: file.name, text, bytes: file.size });
    } catch (err) {
      // e.g. a directory masquerading as a File, or a file deleted between pick and read.
      rejected.push({ name: file.name, reason: `could not be read: ${errorMessage(err)}` });
    }
  }
  return { accepted, rejected };
}

// ── File System Access (opportunistic; what TS lib.dom lacks is typed locally) ────────────────

/** `FileSystemFileHandle` with the permission calls that only Chromium has. */
export interface LocalFileHandle extends FileSystemFileHandle {
  queryPermission?(descriptor: { mode: "read" }): Promise<PermissionState>;
  /** Needs a user gesture. */
  requestPermission?(descriptor: { mode: "read" }): Promise<PermissionState>;
}

/** Whether this browser hands out {@link LocalFileHandle}s. */
export function canReadFilesAgain(): boolean {
  return typeof window !== "undefined" && "showOpenFilePicker" in window;
}

interface OpenFilePickerOptions {
  multiple?: boolean;
  excludeAcceptAllOption?: boolean;
  types?: { description?: string; accept: Record<string, string[]> }[];
}

type ShowOpenFilePicker = (options?: OpenFilePickerOptions) => Promise<LocalFileHandle[]>;

// ── The universal fallback: a hidden <input type="file" multiple> ─────────────────────────────

/** Files from an `<input type="file">`, which carry no handle. */
export function filesFromInput(input: HTMLInputElement): PickResult {
  const files = Array.from(input.files ?? [], (file) => ({ file, handle: null }));
  // So that picking the same file again fires another change event.
  input.value = "";
  return { files, rejected: [] };
}

function pickViaInput(opts: PickOptions): Promise<PickResult> {
  return new Promise((resolve) => {
    const input = document.createElement("input");
    input.type = "file";
    input.multiple = opts.multiple !== false;
    if (opts.accept?.length) input.accept = opts.accept.join(",");
    input.style.display = "none";
    // The input must be in the document for some engines (notably iOS Safari) to open it.
    document.body.appendChild(input);
    const finish = () => {
      input.remove();
      resolve(filesFromInput(input));
    };
    input.addEventListener("change", finish, { once: true });
    // Modern browsers fire `cancel` when the dialog is dismissed; nothing was selected,
    // so an empty result upholds the no-silent-drop invariant.
    input.addEventListener("cancel", finish, { once: true });
    input.click();
  });
}

/**
 * Open a (multi-)file picker.
 *
 * Uses File System Access `showOpenFilePicker` when the browser provides it; otherwise —
 * and whenever the picker fails for any reason other than a user cancel (cross-origin
 * frame `SecurityError`, option `TypeError`, …) — falls back to a hidden
 * `<input type="file" multiple>`, which is the browser-parity floor. A user cancel
 * resolves to an empty result. Outside a browser (SSR/prerender) resolves empty, never throws.
 *
 * `opts.accept` only sets the filter of the dialog, which the user can switch off.
 */
export async function pickFiles(opts: PickOptions = {}): Promise<PickResult> {
  if (typeof window === "undefined" || typeof document === "undefined") {
    return { files: [], rejected: [] };
  }
  const picker = (window as { showOpenFilePicker?: ShowOpenFilePicker }).showOpenFilePicker;
  if (typeof picker !== "function") return pickViaInput(opts);
  let handles: LocalFileHandle[];
  try {
    handles = await picker({
      multiple: opts.multiple !== false,
      // Keep "All files" available: callers REJECT an unsupported file with a reason
      // rather than pretending it was never selected.
      excludeAcceptAllOption: false,
      types: opts.accept?.length
        ? [
            {
              description: opts.description ?? "Supported files",
              // The MIME key only labels the filter group; the extension list drives it.
              accept: { "text/plain": opts.accept },
            },
          ]
        : undefined,
    });
  } catch (err) {
    if (isAbortError(err)) return { files: [], rejected: [] }; // nothing was selected
    return pickViaInput(opts); // any other picker failure → the fallback floor
  }
  const result: PickResult = { files: [], rejected: [] };
  for (const handle of handles) {
    try {
      result.files.push({ file: await handle.getFile(), handle });
    } catch (err) {
      result.rejected.push({
        name: handle.name,
        reason: `could not be read: ${errorMessage(err)}`,
      });
    }
  }
  return result;
}

/** {@link pickFiles}, reading every selected file as text. */
export async function pickTextFiles(opts: PickOptions = {}): Promise<IngestResult> {
  return readFiles(await pickFiles(opts), opts);
}

/**
 * The files in a drop's `DataTransfer`.
 *
 * MUST be called synchronously from the `drop` handler: everything is extracted from
 * `dataTransfer.items` before this function's first `await`, because browsers neuter
 * the item list once the drop event handler returns. Dropped directories and non-file drag
 * items that claim to be files are rejected with explicit reasons; dragged text/links
 * (`kind !== "file"`) are not files and are ignored.
 */
export async function collectDroppedFiles(dataTransfer: DataTransfer | null): Promise<PickResult> {
  const files: Promise<PickedFile>[] = [];
  const rejected: RejectedFile[] = [];
  if (dataTransfer?.items?.length) {
    // Synchronous extraction — no await before this loop completes (see doc comment).
    for (const item of Array.from(dataTransfer.items)) {
      if (item.kind !== "file") continue;
      let entry: FileSystemEntry | null = null;
      let file: File | null;
      try {
        entry = item.webkitGetAsEntry?.() ?? null;
        file = item.getAsFile();
      } catch (err) {
        rejected.push({
          name: entry?.name ?? "(unreadable item)",
          reason: `could not be read: ${errorMessage(err)}`,
        });
        continue;
      }
      if (entry?.isDirectory) {
        rejected.push({
          name: entry.name || file?.name || "(directory)",
          reason: "directories cannot be ingested — drop the files inside it instead",
        });
        continue;
      }
      if (!file) {
        rejected.push({
          name: entry?.name ?? "(unreadable item)",
          reason: "the browser could not expose this dropped item as a file",
        });
        continue;
      }
      files.push(droppedHandle(item).then((handle) => ({ file, handle })));
    }
  } else {
    // Engines without DataTransferItemList expose the flat FileList instead.
    for (const file of Array.from(dataTransfer?.files ?? [])) {
      files.push(Promise.resolve({ file, handle: null }));
    }
  }
  return { files: await Promise.all(files), rejected };
}

/** The handle of a dropped file, or `null` where the browser has none to give. */
async function droppedHandle(item: DataTransferItem): Promise<LocalFileHandle | null> {
  const { getAsFileSystemHandle } = item as DataTransferItem & {
    getAsFileSystemHandle?: () => Promise<FileSystemHandle | null>;
  };
  try {
    const handle = await getAsFileSystemHandle?.call(item);
    return handle?.kind === "file" ? (handle as LocalFileHandle) : null;
  } catch {
    return null; // the file itself is still readable
  }
}

/** {@link collectDroppedFiles}, reading every file as text. Same synchronous-call rule. */
export async function readDroppedFiles(
  dataTransfer: DataTransfer | null,
  opts: IngestOptions = {},
): Promise<IngestResult> {
  return readFiles(await collectDroppedFiles(dataTransfer), opts);
}
