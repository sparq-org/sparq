#!/usr/bin/env node
// sq-hmd7l.15 — jsonld.js adapter for the bench/jsonld suite
// (registered in bench/competitors.json, id: jsonld-js). GATHER-ONLY: jsonld.js
// is NOT a committed dependency — `npm install jsonld` into a scratch dir at
// gather time and point NODE_PATH at it (bench/jsonld/gather.py does this).
//
// Contract (shared with jsonld_adapter.py / the sparq bench_jsonld example):
//   --op expand|flatten|compact|tordf  --input <doc.jsonld> [--context <ctx.jsonld>]
//   [--contexts <map.json>] [--iters N] [--warmup W] [--out <file>]
// An .ndjson input is a corpus with one document on each line; --contexts names the files
// that answer remote context URLs. `bench_jsonld` describes both.
// Emits the operation OUTPUT to --out (for the harness's output-equality gate —
// run BEFORE any timing row is trusted) and one JSON envelope line on stdout:
//   {engine, engine_version, op, input, bytes, iters, us_per_op, docs_per_s, mb_per_s}
// Timing task boundary: in-memory JSON text -> operation result (JSON.parse
// inside the loop, serialization outside), matching bench_jsonld's `time`.
// All timings are advisory wall-clock — never canonical numbers.
import { readFileSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { dirname, join } from 'node:path';

const require = createRequire(import.meta.url);
const jsonld = require('jsonld');

const BASE = 'https://w3id.org/sparq/bench/jsonld/'; // same constant as bench_jsonld

const args = process.argv.slice(2);
const opt = (name, dflt) => {
  const i = args.indexOf(name);
  return i >= 0 ? args[i + 1] : dflt;
};
const op = opt('--op');
const input = opt('--input');
const ctxFile = opt('--context');
const iters = Math.max(0, parseInt(opt('--iters', '20'), 10)); // 0: only write --out
const warmup = Math.max(0, parseInt(opt('--warmup', '3'), 10));
const outFile = opt('--out');
const contextsFile = opt('--contexts');
if (!op || !input) {
  console.error('usage: jsonld_adapter.mjs --op expand|flatten|compact|tordf --input doc.jsonld [--context ctx.jsonld] [--contexts map.json] [--iters N] [--warmup W] [--out file]');
  process.exit(2);
}

const corpus = input.endsWith('.ndjson');
const text = readFileSync(input, 'utf8');
const docs = corpus ? text.trimEnd().split('\n') : [text];
const ctxText = ctxFile ? readFileSync(ctxFile, 'utf8') : null;

// Any context outside the map is a harness bug. Each one is text here, as for the other engines.
const contexts = new Map();
if (contextsFile) {
  for (const [url, file] of Object.entries(JSON.parse(readFileSync(contextsFile, 'utf8')))) {
    contexts.set(url, readFileSync(join(dirname(contextsFile), file), 'utf8'));
  }
}
const documentLoader = async (url) => {
  if (!contexts.has(url)) throw new Error('remote load refused: ' + url);
  // `static` lets jsonld.js keep the processed context for the next document.
  return { document: contexts.get(url), documentUrl: url, contextUrl: null, tag: 'static' };
};
const options = { base: BASE, documentLoader };

async function convert(docText) {
  const doc = JSON.parse(docText); // parse inside the loop (shared task boundary)
  switch (op) {
    case 'expand': return jsonld.expand(doc, options);
    case 'flatten': return jsonld.flatten(doc, null, options);
    case 'compact': return jsonld.compact(doc, JSON.parse(ctxText), options);
    case 'tordf': return jsonld.toRDF(doc, { ...options, format: 'application/n-quads' });
    default: throw new Error('unknown op ' + op);
  }
}

async function runOnce() {
  for (const doc of docs) await convert(doc);
}

// The output for the equality gate.
if (corpus) {
  const lines = [];
  for (const doc of docs) {
    lines.push(JSON.stringify(await convert(doc).catch((e) => {
      console.error('refused: ' + e.message);
      return null;
    })));
  }
  if (outFile) writeFileSync(outFile, lines.join('\n') + '\n');
} else {
  const result = await convert(text);
  if (outFile) {
    writeFileSync(outFile, typeof result === 'string' ? result : JSON.stringify(result, null, 2) + '\n');
  }
}
if (iters === 0) process.exit(0);
for (let i = 0; i < warmup; i++) await runOnce();
const t0 = process.hrtime.bigint();
for (let i = 0; i < iters; i++) await runOnce();
const usPerOp = Number(process.hrtime.bigint() - t0) / 1000 / iters;
const bytes = docs.reduce((sum, doc) => sum + Buffer.byteLength(doc), 0);
console.log(JSON.stringify({
  engine: 'jsonld-js',
  engine_version: require('jsonld/package.json').version,
  node_version: process.version,
  op, input,
  bytes,
  iters,
  us_per_op: Number(usPerOp.toFixed(1)),
  docs_per_s: Number((docs.length * 1e6 / usPerOp).toFixed(1)),
  mb_per_s: Number((bytes / usPerOp).toFixed(2)),
}));
