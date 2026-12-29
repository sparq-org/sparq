# sparq-n3-patch

The [Solid N3 Patch](https://solidproject.org/TR/protocol#n3-patch) (`text/n3`) in one small
crate: parse and validate a patch document, then resolve it against a graph the caller supplies.
`sparq-server` (feature `n3-patch`) and `sparq-lws-core` (native and wasm) both use it, so one
document means the same thing on both servers. Internal: not on crates.io (`publish = false`).

## 🚀 Quickstart

```rust
use oxrdf::{Literal, NamedNode, Triple};
use sparq_n3_patch::{Limits, Triples};

let old = Triple::new(
    NamedNode::new("https://pod.example/card#me")?,
    NamedNode::new("http://xmlns.com/foaf/0.1/name")?,
    Literal::new_simple_literal("Old"),
);
let patch = sparq_n3_patch::parse(
    br#"@prefix solid: <http://www.w3.org/ns/solid/terms#>.
        @prefix foaf: <http://xmlns.com/foaf/0.1/>.
        _:rename a solid:InsertDeletePatch;
          solid:where   { ?who foaf:name "Old". };
          solid:deletes { ?who foaf:name "Old". };
          solid:inserts { ?who foaf:name "New". }."#,
    Some("https://pod.example/card"),
)?;
let graph = [old];
let limits = Limits { steps: 1_000, copied_text: 1_000 };
let changes = patch.resolve(&Triples::new(&graph), limits).unwrap();
assert_eq!(changes.deletes, graph);
assert_eq!(changes.inserts.len(), 1);
# Ok::<(), Box<dyn std::error::Error>>(())
```

## ✨ Features

- **`parse`** refuses, with a `PatchError`, every document the protocol answers with `422`: not N3,
  not exactly one patch resource typed `solid:InsertDeletePatch`, a repeated `solid:inserts` /
  `deletes` / `where`, a nested formula, or a blank node or an unbound variable in the inserts or
  deletes. A patch with nothing to insert or delete is refused too, as is a document whose terms
  expand or nest too far for its size.
- **`resolve`** finds the variable mapping and returns the ground triples to delete and insert. No
  mapping, several mappings, or a delete that is not in the graph is a `Conflict`, the protocol's
  `409`. The caller sets `Limits` on the steps of the search and on the text variables copy, and
  more is `ResolveError::Limit`. It reads the graph and changes nothing: applying the result
  atomically is the caller's job.
- **`GraphView`** is how a store plugs in: it names terms by its own ids, lists the triples that
  fit a pattern and says how many there are, so the search starts from the rarest condition and
  copies no text. `Triples` is the view of a slice of triples.

A blank node in `solid:where` stands for any term; the same label in one formula is the same term.

The N3 parser reports an empty formula `{}` and a bare `[]` alike. So `solid:where []` means what
`solid:where {}` does, no condition, and a `{}` inside `solid:where` stands for any term, as `[]`
does there. Every other object that is not a formula is refused.

## 📚 Learn more

- [`skills/http-server`](../../skills/http-server/SKILL.md) and
  [`skills/solid-lws-server`](../../skills/solid-lws-server/SKILL.md): the two servers that answer it.
- [`AGENTS.md`](../../AGENTS.md): contributing.

## License

[MIT](../../LICENSE).
