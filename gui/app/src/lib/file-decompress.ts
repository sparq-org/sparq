// [SONNET-4.6] sq-1y04h — browser web-upload decompression shim for the GUI import drawer.
//
// Reads a browser `File` as binary, detects whether it is a compressed dataset archive
// (.gz / .gzip / .tgz, .zip, .zst / .zstd, .bz2 / .bzip2) by magic bytes first and file
// extension second, then routes through `@sparq/client`'s `decompressDatasetBytes` before
// UTF-8 decoding. Uncompressed files fall through unchanged.
//
// Why binary-first: `File.text()` round-trips bytes through a TextDecoder, which corrupts
// binary payloads (compressed streams are NOT valid UTF-8). Reading as `arrayBuffer` first
// and decoding only AFTER decompression is the only correct path for compressed inputs.
//
// Used by the import-drawer.tsx `WebFilePane` and URL tab so the web persona can import
// `.gz`, `.zip`, `.zst`, and `.bz2` datasets without the desktop app (native loader).
// The native Tauri path (gui/src-tauri open_reader) is unchanged — leave it.

import {
  collectByteStream,
  datasetCodecFromName,
  decompressDatasetBytes,
  sniffDatasetCodec,
  type DatasetCompressionCodec,
} from "@sparq/client";

import type { ReportProgress } from "@/lib/ingest-progress";
import { downloadPath, FORMAT_OPTIONS } from "./rdf-format.js";

/** The decoded result of a (possibly compressed) browser-uploaded file. */
export interface MaybeDecompressedFile {
  /** UTF-8 text content, decompressed if the input was a compressed archive. */
  text: string;
  /**
   * The effective inner filename for format detection.
   * For compressed archives: the suffix-stripped name (e.g. `"data.ttl"` from `"data.ttl.gz"`).
   * For uncompressed files: the original filename unchanged.
   */
  effectiveName: string;
  /** True when decompression was applied. */
  wasDecompressed: boolean;
  /** The codec selected, when decompression was applied. */
  codec?: DatasetCompressionCodec;
}

const decoder = new TextDecoder("utf-8", { fatal: true });

// [GPT-5.6] sq-n18o5 — the response subset required by binary URL import. Keeping this
// structural makes the fetch/decompress path unit-testable without a browser Response global.
type BinaryFetchResponse = Pick<
  Response,
  "ok" | "status" | "statusText" | "headers" | "arrayBuffer"
> &
  Partial<Pick<Response, "body" | "type" | "url">>;

type BinaryFetcher = (url: string) => Promise<BinaryFetchResponse>;

/**
 * Many addresses, such as those of linked data and of WebIDs, serve a web page unless asked for RDF.
 * Short enough (128 bytes) that no server has to permit the header first.
 */
const ACCEPT_RDF =
  "text/turtle, application/trig, application/n-quads, application/n-triples, application/ld+json;q=0.9, */*;q=0.1";

/** A fetched RDF document, decoded only after optional archive decompression. */
export interface FetchedRdfDocument extends MaybeDecompressedFile {
  /** The server's response media type, retained for RDF format detection. */
  contentType: string | null;
  /** Where the document was found, after any redirects. */
  url: string;
}

/**
 * The number of bytes the body will yield, or `null` when it cannot be known. `Content-Length`
 * counts the bytes on the wire, but the body arrives with any `Content-Encoding` already undone,
 * and a cross-origin response does not reveal whether it had one.
 */
function bodyLength(response: BinaryFetchResponse): number | null {
  const sameOrigin = response.type === "basic" || response.type === "default";
  const length = Number(response.headers.get("content-length"));
  return sameOrigin && length > 0 && !response.headers.has("content-encoding") ? length : null;
}

/**
 * [GPT-5.6] sq-n18o5 — fetch a URL as binary and decompress a supported dataset archive before
 * UTF-8 decoding. The effective inner name lets the caller detect RDF syntax from `data.nt`
 * rather than the outer `data.nt.gz` / `data.zip` container name.
 *
 * Binary-first is load-bearing: calling `Response.text()` would irreversibly corrupt compressed
 * bytes before the codec sees them.
 */
export async function fetchRdfDocument(
  url: string,
  fetcher: BinaryFetcher = (target) => fetch(target, { headers: { accept: ACCEPT_RDF } }),
  report?: ReportProgress,
): Promise<FetchedRdfDocument> {
  const response = await fetcher(url);
  if (!response.ok) {
    throw new Error(
      `Fetch failed: HTTP ${response.status} ${response.statusText}`,
    );
  }

  const bytes =
    report && response.body
      ? await collectByteStream(response.body, (done) => report("download", done, bodyLength(response)))
      : new Uint8Array(await response.arrayBuffer());
  // Keep the requested name when a redirect gives no format hint.
  const path = downloadPath(response.url || url);
  const ext = path.split(".").pop()?.toLowerCase() ?? "";
  const named = datasetCodecFromName(path) || FORMAT_OPTIONS.some((f) => f.exts.includes(ext));
  const name = named || !response.url ? path : downloadPath(url);
  // Fetch has already removed HTTP content codings. A second archive still has magic bytes.
  const codec = datasetCodecFromName(name);
  const encodings = response.headers.get("content-encoding")?.toLowerCase().split(/\s*,\s*/);
  const decoded = codec && encodings?.includes(codec) && !sniffDatasetCodec(bytes);
  const source = decoded ? name.slice(0, name.lastIndexOf(".")) : name;
  return {
    ...(await maybeDecompressBytes(bytes, source, report)),
    contentType: response.headers.get("content-type"),
    url: response.url || url,
  };
}

/**
 * [GPT-5.6] sq-n18o5 — decode source bytes after decompressing any supported archive. Shared by
 * browser Files and URL responses so both import tabs use identical codec detection and errors.
 */
export async function maybeDecompressBytes(
  bytes: Uint8Array,
  sourceName: string,
  report?: ReportProgress,
): Promise<MaybeDecompressedFile> {
  // Try decompress — decompressDatasetBytes throws when it sees no recognised magic/extension.
  // Catch the "Unrecognised compressed payload" error to fall through to the uncompressed path.
  let result: Awaited<ReturnType<typeof decompressDatasetBytes>> | null = null;
  try {
    result = await decompressDatasetBytes(
      bytes,
      sourceName,
      undefined,
      report && ((done, total) => report("decompress", done, total)),
    );
  } catch (err) {
    // "Unrecognised compressed payload" means the source is not compressed — fall through.
    // Any other error (e.g. corrupt archive) is re-thrown so the import drawer surfaces it.
    if (
      !(err instanceof Error) ||
      !err.message.startsWith("Unrecognised compressed payload")
    ) {
      throw err;
    }
  }

  if (result !== null) {
    return {
      text: decoder.decode(result.bytes),
      effectiveName: result.innerName ?? sourceName,
      wasDecompressed: true,
      codec: result.codec,
    };
  }

  return {
    text: decoder.decode(bytes),
    effectiveName: sourceName,
    wasDecompressed: false,
  };
}

/**
 * [SONNET-4.6] sq-1y04h — read a browser `File` and decompress it if it is a recognised
 * compressed dataset archive (.gz, .zip, .zst, .bz2). Uncompressed files are returned as-is
 * (their bytes decoded to UTF-8 text). Codec selection is by magic bytes first (the
 * `decompressDatasetBytes` payload probe), filename extension second — the same strategy
 * the `@sparq/client` util uses. The `effectiveName` is the suffix-stripped inner name so
 * `guessFormat` in `rdf-format.ts` sees `"data.ttl"` rather than `"data.ttl.gz"`.
 *
 * NEVER falls through to `File.text()` for compressed inputs: binary payloads decoded as
 * UTF-8 without decompression produce garbled text that the RDF parser rejects.
 */
export async function maybeDecompressFile(
  file: File,
  report?: ReportProgress,
): Promise<MaybeDecompressedFile> {
  // Read binary first in all cases: we need the magic bytes to probe the codec even for
  // files that turn out to be uncompressed. The extra arraybuffer copy is negligible for
  // typical RDF documents and is the only correct approach for compressed inputs.
  const bytes = report
    ? await collectByteStream(file.stream(), (done) => report("read", done, file.size))
    : new Uint8Array(await file.arrayBuffer());
  // The codec treats '?' and '#' as URL delimiters. Pass only the part after them.
  const start = Math.max(file.name.lastIndexOf("?"), file.name.lastIndexOf("#")) + 1;
  const doc = await maybeDecompressBytes(bytes, file.name.slice(start), report);
  if (start && doc.codec !== "zip") doc.effectiveName = file.name.slice(0, start) + doc.effectiveName;
  return doc;
}
