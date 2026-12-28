// Reading an imported file again from disk (File System Access API, Chromium only).
//
// The workspace snapshot stays the durable copy of the data. This adds, per imported file, the
// browser's handle to it and the quads that belong to it (see source-quads.ts), so that an edited
// file can be read again without picking it and without touching what other imports supplied.
//
// Loaded on first use: a browser without the API never needs it.

import type {
  CombineQuads,
  ImportRequest,
  ImportResult,
  TrackIngest,
} from "@/lib/engine-context";
import type { LocalFileHandle } from "@/lib/file-ingest";

import { maybeDecompressFile } from "./file-decompress.js";
import { guessFormat } from "./rdf-format.js";
import { quadSet, quadText, updateFromFile, withoutShared, type FileUpdate } from "./source-quads.js";

/** What is remembered about one imported file. */
export interface LocalFile {
  /** The `fileId` of its workspace source. */
  id: string;
  workspaceId: string;
  handle: LocalFileHandle;
  preserveGraphs: boolean;
  /** The quads that belong to this file, as N-Quads. */
  owned: string;
  /** The scope of its generated blank nodes. */
  scope: string;
}

/** Where {@link LocalFile}s live. Handles survive only in IndexedDB; tests keep them in memory. */
export interface LocalFileStore {
  inWorkspace(workspaceId: string): Promise<LocalFile[]>;
  /** Write and delete in one transaction. */
  update(change: { put?: LocalFile[]; remove?: string[] }): Promise<void>;
}

export interface LocalFilesHost {
  importRdf: (req: ImportRequest, combine: CombineQuads) => Promise<ImportResult>;
  trackIngest: TrackIngest;
  /** The workspace that is open right now. */
  openWorkspaceId: () => string | null;
}

/** An import, plus the `fileId` to record when the file can be read again. */
export type TrackedImport = ImportResult & { fileId?: string };

/** What reading a file again changed in the store. */
export interface Reread {
  result: ImportResult;
  added: number;
  removed: number;
  /** Call when the store as it is now has been saved. */
  onSaved: () => Promise<void>;
}

export class LocalFiles {
  constructor(
    private readonly store: LocalFileStore,
    private readonly host: LocalFilesHost,
  ) {}

  /**
   * Import a document into a workspace in which files are remembered. With a `handle`, the
   * document is that file, and it is remembered too.
   */
  async importDocument(
    req: ImportRequest,
    workspaceId: string,
    handle: LocalFileHandle | null,
  ): Promise<TrackedImport> {
    const files = await this.store.inWorkspace(workspaceId).catch((err: unknown) => {
      console.error("could not look up the imported files", err);
      return null;
    });
    const known = handle && files && (await findFile(files, handle));
    const { result, update } = await this.bringIn(req, workspaceId, known, false);
    const file = handle && {
      id: known?.id ?? crypto.randomUUID(),
      workspaceId,
      handle,
      preserveGraphs: req.preserveGraphs,
      owned: quadText(update.owned),
      scope: update.scope,
    };
    // The import has happened. If this cannot be remembered, it is an ordinary one.
    const saved =
      files !== null &&
      (await this.remember(files, known, file, update, req.mode === "replace"));
    return { ...result, fileId: saved ? file?.id : undefined };
  }

  /**
   * Make sure that a file may be read, asking the user if need be. Call it first thing in a click:
   * browsers only ask for a few seconds after one. Rejects with a message for the user.
   */
  async requestAccess(workspaceId: string, id: string): Promise<void> {
    const { handle } = this.find(await this.store.inWorkspace(workspaceId), id);
    const mode = { mode: "read" } as const;
    if (
      (await handle.queryPermission?.(mode)) !== "granted" &&
      // It rejects, with a technical message, if the click is too long ago.
      (await handle.requestPermission?.(mode).catch(() => "denied")) !== "granted"
    ) {
      throw new Error("The browser was not given permission to read the file.");
    }
  }

  /**
   * Read a file again and replace what belongs to it, once {@link requestAccess} went through.
   * Rejects with a message for the user, and then nothing has changed.
   */
  async reread(workspaceId: string, id: string, label: string): Promise<Reread> {
    const files = await this.store.inWorkspace(workspaceId);
    const known = this.find(files, id);
    const { result, update } = await this.host.trackIngest(label, async (report) => {
      const { text, effectiveName } = await maybeDecompressFile(await open(known.handle), report);
      const req: ImportRequest = {
        kind: "paste",
        mode: "add",
        preserveGraphs: known.preserveGraphs,
        label,
        format: guessFormat(effectiveName),
        text,
      };
      return this.bringIn(req, workspaceId, known, true);
    });
    const file = { ...known, owned: quadText(update.owned), scope: update.scope };
    // Until the store is saved, the next visit may start from the one before the re-read. What the
    // file owned in it has to stay removable.
    const owned = quadText(new Set([...quadSet(known.owned), ...update.owned]));
    await this.remember(files, known, { ...file, owned }, update, false);
    return {
      result,
      added: update.added,
      removed: update.removed,
      onSaved: () =>
        this.store.update({ put: [file] }).catch((err: unknown) => {
          console.error("could not update the imported file", err);
        }),
    };
  }

  /** Forget files that no longer have a source, or a whole workspace with `sourceIds` empty. */
  async keepOnly(workspaceId: string, sourceIds: readonly string[]): Promise<void> {
    const files = await this.store.inWorkspace(workspaceId);
    const remove = files.filter(({ id }) => !sourceIds.includes(id)).map(({ id }) => id);
    if (remove.length > 0) await this.store.update({ remove });
  }

  private find(files: LocalFile[], id: string): LocalFile {
    const file = files.find((file) => file.id === id);
    if (!file) throw new Error("This browser no longer has access to the file. Import it again.");
    return file;
  }

  private async bringIn(
    req: ImportRequest,
    workspaceId: string,
    known: LocalFile | null | undefined,
    reread: boolean,
  ): Promise<{ result: ImportResult; update: FileUpdate }> {
    let update: FileUpdate | undefined;
    const result = await this.host.importRdf(req, (current, incoming) => {
      if (this.host.openWorkspaceId() !== workspaceId) {
        throw new Error("Another workspace was opened in the meantime.");
      }
      update =
        req.mode === "replace"
          ? updateFromFile("", incoming, null, false, req)
          : updateFromFile(current, incoming, known ?? null, reread, req);
      return update.store;
    });
    if (!update) throw new Error("The engine did not take the document in.");
    return { result, update };
  }

  /** Save `file`, and take the quads it supplied from every other file. */
  private async remember(
    files: LocalFile[],
    known: LocalFile | null | undefined,
    file: LocalFile | null,
    update: FileUpdate,
    replaced: boolean,
  ): Promise<boolean> {
    const put = files
      .filter((other) => other !== known)
      .map((other) => ({
        ...other,
        owned: replaced ? "" : quadText(withoutShared(quadSet(other.owned), update.supplied)),
      }));
    if (file) put.push(file);
    try {
      await this.store.update({ put });
      return true;
    } catch (err) {
      console.error("could not remember the imported file", err);
      return false;
    }
  }
}

/** The remembered file behind `handle`: the same file picked twice is one source. */
async function findFile(
  files: LocalFile[],
  handle: LocalFileHandle,
): Promise<LocalFile | undefined> {
  for (const file of files) {
    if (await file.handle.isSameEntry(handle)) return file;
  }
  return undefined;
}

async function open(handle: LocalFileHandle): Promise<File> {
  try {
    return await handle.getFile();
  } catch (err) {
    if (err instanceof DOMException && err.name === "NotFoundError") {
      throw new Error("The file is no longer there. If it was moved or renamed, import it again.");
    }
    throw err;
  }
}

const DATABASE = "sparq-local-files";
const FILES = "files";
const BY_WORKSPACE = "workspaceId";

/** Resolve with the result of an IndexedDB request. */
function settled<T>(request: IDBRequest<T>): Promise<T> {
  return new Promise((resolve, reject) => {
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(request.error);
  });
}

/** The IndexedDB store of this browser. */
export function browserFileStore(): LocalFileStore {
  let opened: Promise<IDBDatabase> | null = null;
  const database = () =>
    (opened ??= (async () => {
      const request = indexedDB.open(DATABASE, 1);
      request.onupgradeneeded = () =>
        request.result
          .createObjectStore(FILES, { keyPath: "id" })
          .createIndex(BY_WORKSPACE, BY_WORKSPACE);
      const database = await settled(request);
      // The browser closes it when it clears the site's data, for example.
      database.onclose = () => (opened = null);
      return database;
    })().catch((err: unknown) => {
      opened = null; // try again next time
      throw err;
    }));
  return {
    async inWorkspace(workspaceId) {
      const files = (await database()).transaction(FILES).objectStore(FILES);
      return settled<LocalFile[]>(files.index(BY_WORKSPACE).getAll(workspaceId));
    },
    async update({ put = [], remove = [] }) {
      const transaction = (await database()).transaction(FILES, "readwrite");
      const files = transaction.objectStore(FILES);
      for (const file of put) files.put(file);
      for (const id of remove) files.delete(id);
      await new Promise<void>((resolve, reject) => {
        transaction.oncomplete = () => resolve();
        transaction.onabort = () => reject(transaction.error);
      });
    },
  };
}
