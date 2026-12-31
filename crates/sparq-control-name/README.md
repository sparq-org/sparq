# sparq-control-name

Internal, dependency-free rule for which resource names are access-control documents
(`.acl`, `.acr`), shared by `sparq-solid` and the experimental LWS server so their create
guards cannot drift (`publish = false`). Supports native and wasm targets.

## 🚀 Quickstart

```rust
use sparq_control_name::is_control_document_name;

assert!(is_control_document_name("secret.acl"));
assert!(is_control_document_name("secret%2Eacl"));
assert!(!is_control_document_name("note.ttl"));
```

## ✨ Features

`is_control_document_name(&str)` looks at the last path segment and matches both suffixes in
any case, including percent-encoded names and names with trailing slashes or dots.
It calls `percent_decode_once(&str)` between checks. If all eight rounds
(`DECODE_ROUNDS`) change the name, it returns `true` even without a suffix match.

Pass a name or a path, not an absolute IRI without a path: a host is not a name.

## 📚 Learn more

`sparq-solid` re-exports the predicate; see the
[access-control guide](../../skills/access-control/SKILL.md) and the
[server usage guide](../../skills/solid-lws-server/SKILL.md).
The benchmark registry contains a correctness-only stub for this crate.

## License

MIT OR Apache-2.0.
