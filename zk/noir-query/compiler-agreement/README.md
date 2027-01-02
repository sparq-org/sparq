# Query compiler agreement

This private test harness compares the pinned native and WebAssembly compilers
on every operator program for a plan marked passing by the query coverage manifest. It
compares the ABI and decoded bytecode, then independently derives a WebAssembly
verification key and compares its bytes with the native key. This is research
grade and not externally audited.

Install with `npm ci --ignore-scripts` in this directory. The per-passing-plan agreement live test in
`sparq-zk-query` uses the existing toolchain gating helper and requires Node on
PATH. The workflow selects the supported Node runtime. Comparator controls run
with `node check.mjs --self-test`.

The checker takes a package directory, native artifact path, native key path and
private cache directory. An optional final argument selects the CRS cache.
The checker measures the WebAssembly program and loads additional reference
string points when the backend default is too small. The native key is
read only when comparing the two independently derived keys. Using
`--compile-only` in place of the native key compares ABI and bytecode and leaves
the key comparison pending; it does not satisfy the full agreement ratchet.

Every passing operator plan, including those that load the pinned XPath
dependency, must reach full ABI, bytecode and key agreement; there is no
known-failure exception.

Each record names the generated program and hashes the exact native artifact.
Bytecode-only success is recorded separately from full ABI, bytecode and key
identity. Stale output records are removed before every invocation.
The hosted profile runs this test independently of the dispatch-only differential
corpus sweep.
