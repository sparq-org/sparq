// Use the release-wasm artifact already measured by ci-bench, before the SIMD probe.
import { readFileSync } from "node:fs";
import { pathToFileURL } from "node:url";
import { genNTriples, genTurtle, QUERIES } from "./browser/workload.mjs";

// The size build precedes wasm-bindgen's JS glue. These synchronous calls only
// pass UTF-8 strings and store handles. Fail if the ABI changes or calls into JS.
function openModule(path) {
  const module = new WebAssembly.Module(readFileSync(path));
  const imports = {};
  for (const { module: ns, name } of WebAssembly.Module.imports(module)) {
    (imports[ns] ??= {})[name] = () => { throw new Error(`unexpected wasm import ${ns}.${name}`); };
  }
  const wasm = new WebAssembly.Instance(module, imports).exports;
  for (const [name, arity] of Object.entries({
    __wbindgen_malloc: 2, __wbindgen_free: 3, __wbg_store_free: 2,
    store_load: 5, store_size: 1, store_query: 4,
  })) {
    if (wasm[name]?.length !== arity) throw new Error(`unexpected wasm ABI for ${name}`);
  }

  // wasm-bindgen takes ownership of input strings. The caller owns returned
  // strings and the return area (value, optional length, error, error flag).
  const ret = wasm.__wbindgen_malloc(16, 4);
  function input(text) {
    const bytes = Buffer.from(text);
    const ptr = wasm.__wbindgen_malloc(bytes.length, 1);
    new Uint8Array(wasm.memory.buffer, ptr, bytes.length).set(bytes);
    return [ptr, bytes.length];
  }
  return {
    load(text, format) {
      wasm.store_load(ret, ...input(text), ...input(format));
      const [store, , failed] = new Uint32Array(wasm.memory.buffer, ret, 3);
      if (failed || !store) throw new Error(`Store.load failed for ${format}`);
      return store;
    },
    size: wasm.store_size,
    query(store, sparql) {
      wasm.store_query(ret, store, ...input(sparql));
      const [ptr, length, , failed] = new Uint32Array(wasm.memory.buffer, ret, 4);
      if (failed) throw new Error(`Store.query failed for ${sparql}`);
      try {
        return Buffer.from(wasm.memory.buffer, ptr, length).toString("utf8");
      } finally {
        wasm.__wbindgen_free(ptr, length, 1);
      }
    },
    free: (store) => wasm.__wbg_store_free(store, 0),
    close: () => wasm.__wbindgen_free(ret, 16, 4),
  };
}

function medianNs(run, check) {
  check(run());
  const samples = [];
  for (let i = 0; i < 5; i++) {
    const start = process.hrtime.bigint();
    const output = run();
    samples.push(Number(process.hrtime.bigint() - start));
    check(output);
  }
  return samples.sort((a, b) => a - b)[2];
}

export function series(api) {
  const metrics = [];
  for (const [format, generate, triples] of [
    ["ntriples", genNTriples, 35_000],
    ["turtle", genTurtle, 25_000],
  ]) {
    const { text } = generate(triples);
    let store;
    try {
      const load = medianNs(() => api.load(text, format), (next) => {
        if (store !== undefined) api.free(store);
        store = next;
        const size = api.size(store);
        if (size !== triples) throw new Error(`${format}: loaded ${size}, expected ${triples}`);
      });
      metrics.push([`wasm_load_${format}_ns_per_triple`, "ns/triple", load / triples]);
      if (format === "turtle") {
        for (const name of ["star-3", "filter-age"]) {
          const query = QUERIES.find((q) => q.name === name);
          const expected = query.expected(5_000);
          const time = medianNs(() => api.query(store, query.sparql), (doc) => {
            const { bindings } = JSON.parse(doc).results;
            if (!Array.isArray(bindings) || bindings.length !== expected) {
              throw new Error(`${name}: expected ${expected} solution rows`);
            }
          });
          metrics.push([`wasm_query_${name.replace("-", "_")}_us`, "us", time / 1000]);
        }
      }
    } finally {
      if (store !== undefined) api.free(store);
    }
  }
  return metrics;
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const api = openModule(process.argv[2]);
  try {
    for (const row of series(api)) console.log(row.join("\t"));
  } finally {
    api.close();
  }
}
