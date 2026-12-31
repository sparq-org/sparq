// Reads a Solid pod: what an address is, what a folder holds and every document below a folder.
// The pod speaks HTTP and RDF, so nothing here is specific to one server
// (https://solidproject.org/TR/protocol). Requests go through a `PodFetch`, which knows whether
// the user is signed in (sign-in.ts).

import { isTauriRuntime, type SparqlBinding, type SparqlTerm, type WasmStoreCtor } from "@sparq/client";

import { withDocumentBase } from "../document-base.js";
import { formatFromContentType } from "../rdf-format.js";

const LDP = "http://www.w3.org/ns/ldp#";
const SOLID = "http://www.w3.org/ns/solid/terms#";
const SPACE = "http://www.w3.org/ns/pim/space#";
const MEDIA_TYPE = /^https?:\/\/www\.w3\.org\/ns\/iana\/media-types\/(.+)#Resource$/;
/** What servers turn into Turtle on request. */
const RDF_TYPES =
  /^(?:text\/turtle|text\/n3|application\/(?:trig|n-triples|n-quads|ld\+json|rdf\+xml))$/;

export const ACCEPT = "text/turtle, application/ld+json;q=0.9, application/n-triples;q=0.8, */*;q=0.1";
/** More than this in one import is more than the store of a browser tab is good for. */
export const MAX_DOCUMENTS = 2_000;
const PARALLEL_REQUESTS = 6;

/** `fetch`, with the user's token for the servers that it is meant for. */
export type PodFetch = (url: string, init?: RequestInit) => Promise<Response>;

/** What reading a pod needs. */
export interface PodReader {
  Store: WasmStoreCtor;
  fetch: PodFetch;
  /** The user wants to read the pod at this address, so its server may learn who they are. */
  trust?(url: string): void;
  signal?: AbortSignal;
}

export interface PodEntry {
  url: string;
  folder: boolean;
  /** False if the folder says that it is something else, such as a picture. */
  rdf: boolean;
}

export interface PodFolder {
  url: string;
  entries: PodEntry[];
}

/** What a WebID says about its owner's identity providers and pods. */
export interface Profile {
  webId: string;
  providers: string[];
  pods: string[];
}

/** An RDF document of the pod. */
export interface PodDocument {
  /** Where it was found, after any redirects. */
  url: string;
  text: string;
  format: string;
}

/** An answer that is not the document: `status` 401 and 403 mean that access is missing. */
export class PodError extends Error {
  constructor(
    readonly url: string,
    readonly status: number,
    message: string,
  ) {
    super(message);
  }

  get denied(): boolean {
    return this.status === 401 || this.status === 403;
  }
}

/** The address that the user typed, which may lack `https://`. */
export function parseAddress(typed: string): string {
  const address = typed.trim();
  const complete = /^https?:\/\//i.test(address);
  const local = /^(?:localhost|127\.0\.0\.1|\[::1\])(?::|\/|$)/.test(address);
  let url: URL | null = null;
  try {
    url = new URL(complete ? address : `${local ? "http" : "https"}://${address}`);
  } catch {
    // Not an address, see below.
  }
  // A single word is more likely a name than the name of a computer.
  if (!url || !(complete || local || url.hostname.includes("."))) {
    throw new Error("Enter an address, such as a WebID or a pod.");
  }
  return url.href;
}

/** The folder that `url` is in, or null at the top. */
export function parentOf(url: string): string | null {
  const { origin, pathname } = new URL(url);
  const path = pathname.replace(/[^/]*\/?$/, "");
  return path === "" ? null : origin + path;
}

/** The last part of the path of `url`, for people. */
export function nameOf(url: string): string {
  const { host, pathname } = new URL(url);
  const last = pathname.split("/").filter(Boolean).at(-1);
  if (last === undefined) return host;
  try {
    return decodeURIComponent(last);
  } catch {
    return last;
  }
}

/** What to say when a request to the server of `url` failed with `error`, without an answer. */
export function withoutAnswer(url: string, error: unknown): unknown {
  // The desktop app says why (network.rs). A browser doesn't tell the page.
  if (!(error instanceof TypeError) || isTauriRuntime()) return error;
  const { host } = new URL(url);
  return new Error(
    `No answer from ${host}. Check the address, and that the server allows requests from web pages (CORS).`,
    { cause: error },
  );
}

async function get(reader: PodReader, url: string): Promise<Response> {
  const request = { headers: { accept: ACCEPT }, signal: reader.signal };
  const response = await reader.fetch(url, request).catch((error: unknown) => {
    throw withoutAnswer(url, error);
  });
  if (response.ok) return response;
  await response.body?.cancel();
  const messages: Record<number, string> = {
    401: "Sign in to read this.",
    403: "You may not read this.",
    404: "There is nothing at this address.",
  };
  throw new PodError(
    url,
    response.status,
    messages[response.status] ?? `The server answered ${response.status} ${response.statusText}`.trim(),
  );
}

/** The document at `url`, or null if it is not RDF. */
export async function readDocument(reader: PodReader, url: string): Promise<PodDocument | null> {
  const response = await get(reader, url);
  const format = formatFromContentType(response.headers.get("content-type"));
  if (format === undefined) {
    await response.body?.cancel();
    return null;
  }
  return { url: (response.url || url).replace(/#.*$/s, ""), text: await response.text(), format };
}

function select(Store: WasmStoreCtor, document: PodDocument, query: string): SparqlBinding[] {
  const store = Store.load(
    withDocumentBase(document.text, document.format, document.url),
    document.format,
  );
  try {
    return JSON.parse(store.query(query)).results.bindings;
  } finally {
    store.free();
  }
}

/** What the folder `document` holds, folders first. */
function folderOf(Store: WasmStoreCtor, document: PodDocument): PodFolder {
  const { url } = document;
  const rows = select(
    Store,
    document,
    `SELECT ?entry ?type { <${url}> <${LDP}contains> ?entry OPTIONAL { ?entry a ?type } }`,
  );
  const types = new Map<string, string[]>();
  for (const { entry, type } of rows) {
    if (entry.type !== "uri") continue;
    const { href } = new URL(entry.value);
    // A folder holds only what is directly below it. An entry elsewhere is a mistake or a trap.
    if (parentOf(href) !== url) continue;
    const known = types.get(href) ?? [];
    if (type?.type === "uri") known.push(type.value);
    types.set(href, known);
  }
  const entries = Array.from(types, ([entry, types]): PodEntry => {
    const media = types.flatMap((type) => MEDIA_TYPE.exec(type)?.[1] ?? []);
    const folder = entry.endsWith("/");
    return { url: entry, folder, rdf: folder || media.length === 0 || media.some((type) => RDF_TYPES.test(type)) };
  });
  entries.sort(
    (a, b) => Number(b.folder) - Number(a.folder) || nameOf(a.url).localeCompare(nameOf(b.url)),
  );
  return { url, entries };
}

export async function readFolder(reader: PodReader, url: string): Promise<PodFolder> {
  const document = await readDocument(reader, url);
  if (!document) throw new PodError(url, 200, "This is not a folder of a pod.");
  return folderOf(reader.Store, document);
}

/** What the document at `address` says about the person with that WebID, or null if nothing. */
export async function readProfile(reader: PodReader, address: string): Promise<Profile | null> {
  const document = await readDocument(reader, address);
  return document && profileOf(reader.Store, document, address);
}

function profileOf(Store: WasmStoreCtor, document: PodDocument, address: string): Profile | null {
  const rows = select(
    Store,
    document,
    `SELECT ?person ?provider ?pod {
      { ?person <${SOLID}oidcIssuer> ?provider } UNION { ?person <${SPACE}storage> ?pod }
    } ORDER BY ?person`,
  );
  const iri = (term?: SparqlTerm) => (term?.type === "uri" ? [term.value] : []);
  const people = rows.flatMap(({ person }) => iri(person));
  // The address may lack the `#me`.
  const webId = people.includes(address)
    ? address
    : people.find((person) => person.replace(/#.*$/s, "") === document.url);
  if (webId === undefined) return null;
  const values = (name: string) => [
    ...new Set(
      rows
        .filter(({ person }) => person.value === webId)
        .flatMap((row) => iri(row[name]))
        .filter((url) => /^https?:/.test(url)),
    ),
  ];
  return { webId, providers: values("provider"), pods: values("pod") };
}

/** What the user can do with an address. */
export type Opened =
  | { kind: "folder"; folder: PodFolder; profile: Profile | null }
  /** This is not public, or a person whose pod is unknown. The user came from the folder `from`. */
  | { kind: "locked"; providers: string[]; profile: Profile | null; from?: string }
  /** This is where people sign in. */
  | { kind: "provider"; providers: string[]; profile: null };

/** Look up what `address` is: a WebID, a folder, a document or an identity provider. */
export async function openAddress(reader: PodReader, address: string): Promise<Opened> {
  const { origin } = new URL(address);
  reader.trust?.(address);
  let document: PodDocument | null;
  try {
    document = await readDocument(reader, address);
  } catch (error) {
    if (!(error instanceof PodError && error.denied)) throw error;
    return { kind: "locked", providers: await providersAt(reader, origin), profile: null };
  }
  const profile = document && profileOf(reader.Store, document, address);
  if (profile) return openProfile(reader, profile);
  if (document?.url.endsWith("/")) {
    const folder = folderOf(reader.Store, document);
    // The start page of an identity provider can be RDF too, and says nothing.
    if (folder.entries.length > 0) return { kind: "folder", folder, profile: null };
  }
  const providers = await providersAt(reader, origin);
  if (new URL(address).pathname === "/" && providers.length > 0) {
    return { kind: "provider", providers, profile: null };
  }
  if (!document) throw new Error("There is no RDF at this address.");
  const entry: PodEntry = { url: document.url, folder: false, rdf: true };
  const folder = document.url.endsWith("/")
    ? { url: document.url, entries: [] }
    : { url: parentOf(document.url)!, entries: [entry] };
  return { kind: "folder", folder, profile: null };
}

/** Open the first pod of a person. */
export async function openProfile(reader: PodReader, profile: Profile): Promise<Opened> {
  const pod = profile.pods[0] ?? (await podAbove(reader, profile.webId));
  if (!pod) return { kind: "locked", providers: profile.providers, profile };
  const known = { ...profile, pods: profile.pods.length > 0 ? profile.pods : [pod] };
  reader.trust?.(pod);
  try {
    return { kind: "folder", folder: await readFolder(reader, pod), profile: known };
  } catch (error) {
    if (!(error instanceof PodError && error.denied)) throw error;
    return { kind: "locked", providers: known.providers, profile: known };
  }
}

/**
 * The pod that holds `url`: the first folder above it that calls itself one. Profiles need not name
 * their pod.
 */
export async function podAbove(reader: PodReader, url: string): Promise<string | null> {
  for (let folder = parentOf(url); folder; folder = parentOf(folder)) {
    const response = await reader
      .fetch(folder, { headers: { accept: ACCEPT }, signal: reader.signal })
      .catch((error: unknown) => {
        reader.signal?.throwIfAborted();
        console.warn("could not look at a folder", folder, error);
        return null;
      });
    await response?.body?.cancel();
    if (isPod(response?.headers.get("link") ?? "")) return folder;
  }
  return null;
}

function isPod(link: string): boolean {
  return /<http:\/\/www\.w3\.org\/ns\/pim\/space#Storage>\s*;[^,]*\brel="?type\b/.test(link);
}

/** The server itself, if people can sign in there. */
async function providersAt(reader: PodReader, origin: string): Promise<string[]> {
  try {
    const response = await reader.fetch(`${origin}/.well-known/openid-configuration`, {
      signal: reader.signal,
    });
    const { issuer } = (await response.json()) as { issuer?: unknown };
    return response.ok && typeof issuer === "string" ? [issuer] : [];
  } catch {
    reader.signal?.throwIfAborted();
    return []; // No such document: the user knows the provider.
  }
}

/** What reading a selection of documents and folders gave. */
export interface PodContents {
  documents: number;
  /** Files that are not RDF. */
  others: number;
  failed: { url: string; reason: string }[];
}

/**
 * Read the documents in `selection` and in every folder of it, and hand each to `take`, with the
 * address that it was asked for by. One that `take` refuses counts as failed.
 */
export async function readAll(
  reader: PodReader,
  selection: readonly string[],
  take: (document: PodDocument, address: string) => Promise<void>,
  /** `total` is null while some folders are still unread. */
  progress: (done: number, total: number | null) => void = () => {},
): Promise<PodContents> {
  const contents: PodContents = { documents: 0, others: 0, failed: [] };
  const waiting: string[] = [];
  const seen = new Set<string>();
  let found = 0;
  let done = 0;
  let folders = 0;
  const add = (url: string) => {
    if (seen.has(url)) return;
    seen.add(url);
    waiting.push(url);
    if (url.endsWith("/")) return void folders++;
    if (++found > MAX_DOCUMENTS) {
      throw new Error(
        `This selection has more than ${MAX_DOCUMENTS.toLocaleString("en")} documents. Choose fewer or smaller folders.`,
      );
    }
  };
  selection.forEach(add);

  const readOne = async (url: string) => {
    if (url.endsWith("/")) {
      const { entries } = await readFolder(reader, url);
      contents.others += entries.filter(({ rdf }) => !rdf).length;
      entries.filter(({ rdf }) => rdf).forEach((entry) => add(entry.url));
      return;
    }
    const document = await readDocument(reader, url);
    if (document) await take(document, url);
    contents[document ? "documents" : "others"]++;
  };
  const visit = async (url: string) => {
    try {
      await readOne(url);
    } catch (error) {
      reader.signal?.throwIfAborted();
      if (found > MAX_DOCUMENTS) throw error;
      contents.failed.push({ url, reason: error instanceof Error ? error.message : String(error) });
    }
    if (url.endsWith("/")) folders--;
    else done++;
    progress(done, folders === 0 ? found : null);
  };

  const running = new Set<Promise<void>>();
  while (waiting.length > 0 || running.size > 0) {
    while (waiting.length > 0 && running.size < PARALLEL_REQUESTS) {
      const visited: Promise<void> = visit(waiting.pop()!).finally(() => running.delete(visited));
      running.add(visited);
    }
    await Promise.race(running);
  }
  return contents;
}
