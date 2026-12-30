# sparq-e2ee-queryd

<!-- internal-stub -->

A server that members of an E2EE-NG branch invite as a reader, and that answers SPARQL queries over
HTTP for programs that hold neither keys nor data. Internal to the sparq workspace and opt-in
(`publish = false`, not a default member).

> **Whoever runs it can read the whole branch, every query and every answer.** End-to-end encryption
> ends here. It still protects the branch from the broker and the network.

- **Does:** keep a replica with [`sparq-e2ee-sync`](../sparq-e2ee-sync/README.md); serve the SPARQL
  Protocol on `/sparql` to callers with a token; say in the header `Sparq-Branch-State` which state an
  answer comes from; stop answering once an epoch begins without it.
- **Does not:** query ciphertext (nothing here does); accept writes, or an invitation that could write;
  provide TLS (use a proxy); prove to callers that an answer is right.

```sh
cargo run -p sparq-e2ee-queryd -- --invitations ./invitations --store ./replica --token-file ./token
```

Research-grade and externally unaudited (`sq-qhy4`). Usage:
[`query-server.md`](../../skills/e2ee-ng/references/query-server.md).
