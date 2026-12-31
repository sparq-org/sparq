<!-- internal-stub -->
# sparq-fedclient-wasm

Offline [federated planning](../../skills/federated-planning/SKILL.md) for the workbench.
Build with `npm run build:fedclient-wasm` in `js/`. Test here with `wasm-pack test --node`.

```js
import init, { plan } from "./sparq_fedclient_wasm.js";
await init();
const result = JSON.parse(plan(JSON.stringify({
  query: "SELECT ?s WHERE { ?s <urn:p> ?x FILTER(BOUND(?x)) }",
  sources: [{ url: "https://example.org/sparql", interface: "sparql" }],
})));
```

`plan` accepts the queries that `sparq_fedclient::Federation` answers. Each source takes an
HTTP(S) URL, `interface` (`sparql`, `brtpf` or `tpf`), optional `serviceDescription` and
`void` as Turtle or N-Triples, and optional brTPF `maxBindings` (default 1). Discovery uses
an in-memory map. No connection opens and nothing executes. Missing descriptions assume an
unversioned service. Missing partitions keep a source. The documentation of `plan` in
[lib.rs](src/lib.rs) describes the result, a list of steps with their requests.

Limits are 512 KiB of JSON, 16 KiB of query (128 KiB expanded), 32 patterns, 64 nested
operators, 32 sources and 4096 bytes per URL. Each RDF document may use 128 KiB,
4096 triples and 1 MiB expanded. Errors throw. [License](../../LICENSE).
