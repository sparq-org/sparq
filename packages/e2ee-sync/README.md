# @sparq-org/e2ee-sync

An encrypted RDF branch in the browser: a page keeps a replica, answers SPARQL from it, edits it
with SPARQL Update, and syncs it with other members through a broker that only gets encrypted
blocks. JavaScript for [`sparq-e2ee-sync`](../../crates/sparq-e2ee-sync/README.md).

> **No security guarantee: research-grade and externally unaudited (`sq-qhy4`).** Not on npm
> (`"private": true`), and in no other sparq package or bundle.
> [Who learns what](https://sparq.jeswr.org/surface/encrypted-sync/#disclosure).

## 🚀 Quickstart

```sh
npm run build:wasm     # needs Rust, the target wasm32-unknown-unknown and wasm-pack
cargo run -p sparq-e2ee-ng-broker --features websocket -- --listen 127.0.0.1:9425 \
  --listen-ws 127.0.0.1:9426 --allow-origin http://localhost:3000
```

```js
import { BranchKeys, Replica, init } from "@sparq-org/e2ee-sync";
await init();

// The admin makes up a branch and invites Bob, over a channel that is secret and shows whom
// the invitation comes from.
const keys = new BranchKeys(["bob"], new Date("2030-01-01"));
const kept = keys.encode(); // a secret, and the only copy: where do you keep it?
const invitation = keys.writer("bob"); // a Uint8Array

// Bob, in another browser. `store` names an IndexedDB database. It has no keys, so pass the
// invitations again each time.
const replica = await Replica.open({ store: "notes", invitations: [invitation] });
replica.follow("ws://127.0.0.1:9426", { onSync: ({ accepted }) => accepted.length && show() });

await replica.update('INSERT DATA { <urn:a> <urn:name> "Alice" }'); // saved here, sent when possible
function show() {
  const { results, gaps } = replica.query("SELECT ?n { ?s <urn:name> ?n }"); // never waits
  console.log(results.results.bindings, gaps);
}
```

## ✨ Features

- **Offline first.** Queries and edits do not wait for a broker. `update` resolves once the edit is
  on disk. After a reload, edits that were not sent yet are still there and go out later.
- **`follow`** stays connected, exchanges edits as they come, and connects again after a failure.
  **`sync`** does it once and returns a report.
- **Members.** `keys.nextEpoch(writers, until)` with `replica.beginEpoch(keys)` removes and admits
  members. `lostWrites`, `reissueLost` and `discardLost` handle edits that came too late.
  `snapshots` tells whether new members start from the right data.
- **Old history can go.** With `prune: true`, `Replica.open` drops what a checked snapshot replaces.
- **Your own store or connection.** `store` can be an object with `names`, `read`, `write`, `remove`
  and `persisted`, and the broker a function that returns an object with `send` and `next`.
- **Types** for everything, with the errors' `code`s, in [`src/index.d.ts`](./src/index.d.ts).

### Limits

- `IndexedDbStore` needs Web Locks, so `https:` or `localhost`. One tab or worker can have a store
  open. It also holds the encrypted records in memory. Browsers may delete the database when space
  is short, unless `navigator.storage.persist()` was granted.
- A page on `https:` can only connect to `wss:`. The broker has no TLS, so put a proxy before it.
- Queries run on the thread that calls them. For large branches use a worker: everything here
  works in one.
- Keys pass through JavaScript, which cannot erase them. Any script of the same origin can read
  the replica while it is open.
- What `sparq-e2ee-sync` lists as limits holds here, too.

## 📚 Learn more

[`skills/e2ee-ng/SKILL.md`](../../skills/e2ee-ng/SKILL.md#in-a-browser). To test, run
`npm run build:broker`, then `npm test`; it needs Chromium from Playwright, or its path in
`SPARQ_CHROMIUM`.

## License

[MIT](../../LICENSE).
