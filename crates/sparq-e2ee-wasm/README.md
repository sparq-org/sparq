# sparq-e2ee-wasm

<!-- internal-stub -->

[`sparq-e2ee-sync`](../sparq-e2ee-sync/README.md), the client of the E2EE-NG profile, as a
WebAssembly module. Internal to the sparq workspace and opt-in (`publish = false`, not a
default member, in no other bundle).

- **Does:** exports `BranchKeys`, `Client` and `Connection` to JavaScript, which passes in the
  record store and the connection to the broker as objects. Results cross as JSON.
- **Does not:** open a database or a socket itself. Use the package
  [`packages/e2ee-sync`](../../packages/e2ee-sync/README.md), which adds IndexedDB, WebSocket and
  a loop that keeps a replica in sync, and which has the tests in a browser.

```sh
cd packages/e2ee-sync && npm run build:wasm   # needs wasm-pack
```

Research-grade and externally unaudited (`sq-qhy4`). Usage:
[`skills/e2ee-ng/SKILL.md`](../../skills/e2ee-ng/SKILL.md#in-a-browser).
