// [SONNET-4.6] sq-1y04h — unit tests for the browser web-upload decompression shim.
//
// Load-bearing property under test: importing a COMPRESSED fixture via `maybeDecompressFile`
// yields the SAME decoded text as the UNCOMPRESSED original. The mutation check (passing
// compressed bytes through without decompression) produces DIFFERENT text — confirming that
// the decompress step is non-vacuous.
//
// Run via:   npm run test:unit   (gui/app)
import { test } from "node:test";
import assert from "node:assert/strict";
import { gzipSync } from "node:zlib";

import { fetchRdfDocument, maybeDecompressFile } from "./file-decompress.js";
import { formatFromContentType, guessFormat } from "./rdf-format.js";

// ── Sample RDF content ────────────────────────────────────────────────────────────────────────

const SAMPLE_NT =
  "<http://example.org/s> <http://example.org/p> <http://example.org/o> .\n" +
  '<http://example.org/s> <http://example.org/q> "literal value" .\n';

// ── Minimal browser `File` shim (Node has no DOM File) ───────────────────────────────────────
//
// `maybeDecompressFile` only calls `file.arrayBuffer()` and reads `file.name` — the shim
// only needs those two surfaces to be correct. The real browser `File` class's `File.text()`
// is NOT called by the function under test (the whole point of this PR is to bypass it).

class FakeFile {
  readonly name: string;
  readonly size: number;
  private readonly _bytes: Uint8Array;
  constructor(name: string, bytes: Uint8Array) {
    this.name = name;
    this.size = bytes.byteLength;
    this._bytes = bytes;
  }
  arrayBuffer(): Promise<ArrayBuffer> {
    return Promise.resolve(this._bytes.buffer.slice(this._bytes.byteOffset, this._bytes.byteOffset + this._bytes.byteLength) as ArrayBuffer);
  }
  // text() is intentionally NOT on this shim — it should never be called for compressed files.
  text(): Promise<string> {
    throw new Error("FakeFile.text() called — this proves the decompression path was bypassed (mutation check).");
  }
}

// ── Tests ─────────────────────────────────────────────────────────────────────────────────────

test("[SONNET-4.6] sq-1y04h: gzip-compressed .nt.gz file is decompressed to original text", async () => {
  const compressed = gzipSync(Buffer.from(SAMPLE_NT, "utf8"));
  const file = new FakeFile("dataset.nt.gz", new Uint8Array(compressed));

  // [SONNET-4.6] sq-1y04h — DecompressionStream is available in Node 18+.
  const result = await maybeDecompressFile(file as unknown as File);

  assert.strictEqual(result.wasDecompressed, true, "wasDecompressed must be true for a .gz file");
  assert.strictEqual(result.codec, "gzip", "codec must be 'gzip'");
  assert.strictEqual(result.text, SAMPLE_NT, "decompressed text must exactly match the uncompressed original");
  // effectiveName strips the .gz suffix so guessFormat() sees the inner RDF extension.
  assert.strictEqual(result.effectiveName, "dataset.nt", "effectiveName must be the suffix-stripped inner name");
});

test("[SONNET-4.6] sq-1y04h: non-vacuity — bypassing decompression yields DIFFERENT text (mutation check)", () => {
  // If we naively decode the gzip bytes as UTF-8 (what File.text() does), we get garbled output.
  const compressed = gzipSync(Buffer.from(SAMPLE_NT, "utf8"));
  const decoder = new TextDecoder("utf-8", { fatal: false });
  const garbled = decoder.decode(compressed);

  // The garbled text must NOT equal the original N-Triples. If this assertion fails the
  // test would be vacuous: passing compressed bytes as text would still "work", meaning
  // the decompression step would provide no actual value.
  assert.notStrictEqual(
    garbled,
    SAMPLE_NT,
    "Compressed bytes decoded as UTF-8 (without decompression) must NOT equal the original — " +
    "this proves the decompression step is load-bearing, not a no-op",
  );
});

test("[SONNET-4.6] sq-1y04h: uncompressed .nt file passes through unchanged (regression guard)", async () => {
  const bytes = new TextEncoder().encode(SAMPLE_NT);
  const file = new FakeFile("dataset.nt", bytes);

  const result = await maybeDecompressFile(file as unknown as File);

  assert.strictEqual(result.wasDecompressed, false, "wasDecompressed must be false for a plain text file");
  assert.strictEqual(result.codec, undefined, "codec must be undefined for an uncompressed file");
  assert.strictEqual(result.text, SAMPLE_NT, "uncompressed text must be returned unchanged");
  assert.strictEqual(result.effectiveName, "dataset.nt", "effectiveName must equal the original filename");
});

test("[SONNET-4.6] sq-1y04h: gzip by magic bytes (file named .nt but gzip-compressed)", async () => {
  // decompressDatasetBytes probes magic bytes first; even a misnamed file is decompressed.
  const compressed = gzipSync(Buffer.from(SAMPLE_NT, "utf8"));
  const file = new FakeFile("dataset.nt", new Uint8Array(compressed));

  const result = await maybeDecompressFile(file as unknown as File);

  assert.strictEqual(result.wasDecompressed, true, "magic-bytes probe must detect gzip regardless of extension");
  assert.strictEqual(result.text, SAMPLE_NT, "decompressed text must match original");
});

test("[GPT-5.6] sq-n18o5: compressed URL is fetched as binary and decompressed before format detection", async () => {
  const compressed = gzipSync(Buffer.from(SAMPLE_NT, "utf8"));
  let arrayBufferCalls = 0;

  // [GPT-5.6] The response deliberately has no text() method: a regression to text-first fetch
  // fails instead of silently feeding corrupted compressed bytes to the RDF parser.
  const document = await fetchRdfDocument(
    "https://example.org/dataset.nt.gz?download=1",
    async (url) => {
      assert.strictEqual(url, "https://example.org/dataset.nt.gz?download=1");
      return {
        ok: true,
        status: 200,
        statusText: "OK",
        headers: new Headers({ "content-type": "application/gzip" }),
        arrayBuffer: async () => {
          arrayBufferCalls += 1;
          return compressed.buffer.slice(
            compressed.byteOffset,
            compressed.byteOffset + compressed.byteLength,
          ) as ArrayBuffer;
        },
      };
    },
  );

  assert.strictEqual(arrayBufferCalls, 1, "the URL response must be consumed exactly once as binary");
  assert.strictEqual(document.wasDecompressed, true);
  assert.strictEqual(document.codec, "gzip");
  assert.strictEqual(document.text, SAMPLE_NT, "URL decompression must recover the exact RDF text");
  assert.notStrictEqual(
    new TextDecoder("utf-8", { fatal: false }).decode(compressed),
    document.text,
    "mutation check: decoding the fetched archive without decompression must produce different text",
  );
  assert.strictEqual(
    formatFromContentType(document.contentType) ?? guessFormat(document.effectiveName),
    "ntriples",
    "the decompressed inner .nt name must select N-Triples before RDF parse",
  );
});

// ── #4920: the non-gzip codecs through the File-reading shim ─────────────────────────────────
//
// Reference fixtures generated once with the `zstd` / `bzip2` CLIs from CLI_SOURCE (Node has
// no zstd or bzip2 encoder). The codecs themselves are covered in
// packages/sparq-client/test/decompress.test.mjs; these prove a .zst / .bz2 / .zip File
// actually reaches them and that the inner name used for format detection is derived right.

const CLI_SOURCE =
  '<http://example.org/s> <http://example.org/p> "object value" .\n' +
  "<http://example.org/s> <http://example.org/q> <http://example.org/o2> .\n";
const fromBase64 = (value: string) => new Uint8Array(Buffer.from(value, "base64"));
const ZSTD_FIXTURE = fromBase64(
  "KLUv/SSHDQIAJAM8aHR0cDovL2V4YW1wbGUub3JnL3M+IHA+ICJvYmplY3QgdmFsdWUiIC4KcW8yPiAuCgQAOooIuAaWolmlZxOc62uy",
);
const BZIP2_FIXTURE = fromBase64(
  "QlpoOTFBWSZTWY3OZasAABVZgAAQUAGQFTrW/0AgAEhJSNNPU0xAGTQSUjQND1ANqPUxGHuVZwTkaIZFEddogtTCXlT66GleyLURCPEOyHFdV0VRbCJMiR9NEIZ+Efi7kinChIRucy1Y",
);

/** A single STORED-member ZIP — enough to exercise the File → zip routing. */
function storedZip(name: string, text: string): Uint8Array {
  const nameBytes = new TextEncoder().encode(name);
  const raw = new TextEncoder().encode(text);
  const local = new DataView(new ArrayBuffer(30));
  local.setUint32(0, 0x04034b50, true);
  local.setUint32(18, raw.length, true);
  local.setUint32(22, raw.length, true);
  local.setUint16(26, nameBytes.length, true);
  const central = new DataView(new ArrayBuffer(46));
  central.setUint32(0, 0x02014b50, true);
  central.setUint32(20, raw.length, true);
  central.setUint32(24, raw.length, true);
  central.setUint16(28, nameBytes.length, true);
  const eocd = new DataView(new ArrayBuffer(22));
  eocd.setUint32(0, 0x06054b50, true);
  eocd.setUint16(8, 1, true);
  eocd.setUint16(10, 1, true);
  eocd.setUint32(12, 46 + nameBytes.length, true);
  eocd.setUint32(16, 30 + nameBytes.length + raw.length, true);
  return new Uint8Array(
    Buffer.concat([
      new Uint8Array(local.buffer), nameBytes, raw,
      new Uint8Array(central.buffer), nameBytes, new Uint8Array(eocd.buffer),
    ]),
  );
}

const NON_GZIP_CASES = [
  { file: new FakeFile("dataset.nt.zst", ZSTD_FIXTURE), codec: "zstd", inner: "dataset.nt", format: "ntriples", text: CLI_SOURCE },
  { file: new FakeFile("dataset.nt.bz2", BZIP2_FIXTURE), codec: "bzip2", inner: "dataset.nt", format: "ntriples", text: CLI_SOURCE },
  { file: new FakeFile("bundle.zip", storedZip("graph.ttl", SAMPLE_NT)), codec: "zip", inner: "graph.ttl", format: "turtle", text: SAMPLE_NT },
] as const;

for (const { file, codec, inner, format, text } of NON_GZIP_CASES) {
  test(`#4920: a ${codec} File (${file.name}) is decompressed with the right inner name`, async () => {
    const result = await maybeDecompressFile(file as unknown as File);
    assert.strictEqual(result.wasDecompressed, true);
    assert.strictEqual(result.codec, codec);
    assert.strictEqual(result.text, text);
    assert.strictEqual(result.effectiveName, inner);
    assert.strictEqual(guessFormat(result.effectiveName), format);
  });
}

// ── Progress: a total is reported only where one is known ────────────────────────────────────

type Report = [phase: string, done: number | undefined, total: number | null | undefined];

function recorder() {
  const reports: Report[] = [];
  return {
    reports,
    report: (...entry: Report) => void reports.push(entry),
  };
}

test("reading and inflating a picked file report bytes over the file size", async () => {
  // Incompressible text, so that the compressed file spans several chunks.
  const text = Array.from({ length: 20_000 }, (_, i) => `<urn:${(i * 2654435761) % 2 ** 32}>`).join();
  const bytes = gzipSync(text);
  const { reports, report } = recorder();
  const result = await maybeDecompressFile(new File([new Uint8Array(bytes)], "d.nt.gz"), report);
  assert.equal(result.text, text);
  for (const phase of ["read", "decompress"]) {
    const steps = reports.filter((entry) => entry[0] === phase);
    assert.ok(steps.every((entry) => entry[2] === bytes.length), phase);
    assert.equal(steps.at(-1)?.[1], bytes.length, phase);
  }
});

const PART = new TextEncoder().encode(SAMPLE_NT);

for (const [name, headers, type, total] of [
  ["a same-origin response", {}, "basic", 2 * PART.length],
  // The length counts bytes on the wire; the body arrives already decoded.
  ["a response with Content-Encoding", { "content-encoding": "gzip" }, "basic", null],
  // Whether it was encoded is not exposed to the page.
  ["a cross-origin response", {}, "cors", null],
] as const) {
  test(`a download reports ${total === null ? "no total" : "its total"} for ${name}`, async () => {
    const body = new ReadableStream<Uint8Array>({
      start(controller) {
        controller.enqueue(PART);
        controller.enqueue(PART);
        controller.close();
      },
    });
    const response = new Response(body, {
      headers: { "content-length": String(2 * PART.length), ...headers },
    });
    Object.defineProperty(response, "type", { value: type });
    const { reports, report } = recorder();
    const document = await fetchRdfDocument("https://example.org/d.nt", async () => response, report);
    assert.equal(document.text, SAMPLE_NT + SAMPLE_NT);
    assert.deepEqual(reports, [
      ["download", 0, total],
      ["download", PART.length, total],
      ["download", 2 * PART.length, total],
    ]);
  });
}

test("a gzip response already decoded by fetch is read once", async () => {
  for (const encoded of [false, true]) {
    const response = new Response(encoded ? new Uint8Array(gzipSync(SAMPLE_NT)) : SAMPLE_NT, {
      headers: { "content-encoding": "gzip" },
    });
    const doc = await fetchRdfDocument("https://example.org/data.nt.gz?raw", async () => response);
    assert.equal(doc.text, SAMPLE_NT);
    assert.equal(doc.wasDecompressed, encoded);
    assert.equal(guessFormat(doc.effectiveName), "ntriples");
  }
});

test("a corrupt archive and an unsuccessful response both fail the import", async () => {
  await assert.rejects(fetchRdfDocument("https://example.org/data.nt.gz", async () => new Response("bad")));
  await assert.rejects(fetchRdfDocument("https://example.org/data.nt", async () =>
    new Response("bad", { status: 404, statusText: "Not Found" })), /HTTP 404 Not Found/);
});

test("invalid UTF-8 cannot silently change a literal", async () => {
  const file = new File(['<urn:s> <urn:p> "', new Uint8Array([0xff]), '" .'], "data.nt");
  await assert.rejects(maybeDecompressFile(file), /utf-?8/i);
});

test("a compressed file with a hash keeps its inner filename", async () => {
  const file = new File([new Uint8Array(gzipSync(SAMPLE_NT))], "part#1.nt.gz");
  const doc = await maybeDecompressFile(file);
  assert.equal(doc.effectiveName, "part#1.nt");
  assert.equal(guessFormat(doc.effectiveName), "ntriples");
});

test("a redirect to a named dataset supplies the missing extension", async () => {
  const response = new Response(SAMPLE_NT);
  Object.defineProperty(response, "url", { value: "https://cdn.example.org/graph.nt" });
  const doc = await fetchRdfDocument("https://example.org/download", async () => response);
  assert.equal(guessFormat(doc.effectiveName), "ntriples");
});

test("a redirect to a download endpoint keeps the original format hint", async () => {
  const response = new Response(SAMPLE_NT);
  Object.defineProperty(response, "url", { value: "https://cdn.example.org/123" });
  const doc = await fetchRdfDocument("https://example.org/data.nt", async () => response);
  assert.equal(guessFormat(doc.effectiveName), "ntriples");
});

test("an archive suffix in the host does not compress the body", async () => {
  const doc = await fetchRdfDocument("https://example.zip", async () => new Response(SAMPLE_NT));
  assert.equal(doc.text, SAMPLE_NT);
});
