# sparq-wrapper-shacl

Rust types for the node shapes of a SHACL shapes graph. Each struct loads a node of a
sparq graph, checks its constraints, and saves changes. The library and the command
`sparq-wrapper-gen` write the same module.

## 🚀 Quickstart

```turtle
ex:PersonShape a sh:NodeShape ;
  sh:targetClass ex:Person ;
  sh:property [ sh:path ex:name ; sh:datatype xsd:string ; sh:minCount 1 ; sh:maxCount 1 ] ,
              [ sh:path ex:age ; sh:datatype xsd:unsignedByte ; sh:maxCount 1 ] ,
              [ sh:path ex:friend ; sh:class ex:Person ] ,
              [ sh:path ex:address ; sh:node ex:AddressShape ; sh:maxCount 2 ] .
```

```sh
cargo run -p sparq-wrapper-shacl -- shapes.ttl --output src/people.rs
```

The module has these fields, among others in this crate's
[test shapes](tests/fixtures/people.ttl). It needs `sparq-wrapper` with the feature
`shape-models`.

```rust
# mod people { include!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/people.rs")); }
use people::Person;
use sparq_core::Graph;
use sparq_wrapper::model::Model;
use sparq_wrapper::Store;

let data = "@prefix ex: <http://example.org/> .
    ex:ann a ex:Person ; ex:name \"Ann\" ; ex:motto \"Hi\"@en ; ex:role ex:reader ;
      ex:address [ ex:street \"Main St\" ; ex:city \"Oxford\" ] .";
let mut store = Store::owned(Graph::load_str(data, "turtle")?);

let mut ann = Person::load_all(store.dataset())?.remove(0);
assert_eq!((ann.name.as_str(), ann.age), ("Ann", None));
assert_eq!(ann.address[0].city, "Oxford");

ann.age = Some(41);
ann.save(&mut store)?;

ann.motto.clear(); // sh:minCount 1
assert!(ann.save(&mut store).is_err()); // and the graph is as before
# Ok::<(), Box<dyn std::error::Error>>(())
```

A build script can call the library instead of the command:

```rust
use sparq_core::Graph;
use sparq_wrapper_shacl::{generate, Options};

let shapes = Graph::load_str(
    "@prefix sh: <http://www.w3.org/ns/shacl#> . @prefix ex: <http://example.org/> .
     ex:PlaceShape a sh:NodeShape ; sh:property [ sh:path ex:partOf ; sh:nodeKind sh:IRI ] .",
    "turtle",
)?;
let module = generate(&shapes, Options::default())?;
assert!(module.contains("pub part_of: Vec<m::NamedNode>,"));
# Ok::<(), Box<dyn std::error::Error>>(())
```

## ✨ Features

- `sh:minCount` and `sh:maxCount` choose between `T`, `Option<T>` and `Vec<T>`.
  `sh:datatype` gives integers, floats, `bool`, `String` or `Literal`; `sh:nodeKind` gives
  `NamedNode` and the other kinds of terms.
- `sh:node`, `sh:and` and nested `sh:property` give nested structs, `sh:class` a reference
  to the struct of that class. `sh:in`, `sh:hasValue`, `sh:closed` and `sh:defaultValue` are
  checked when a node is loaded and before it is saved.
- Constraints that a type can't check, such as `sh:pattern` and `sh:or`, are errors, and so
  are shapes that no node conforms to or that refer to themselves. With `--allow-unchecked`
  the first kind is left out and named in the documentation of the type.
- Names come from `sh:codeIdentifier`, a property that SHACL 1.2 proposes, or from the IRI.
- The output depends on the statements of the shapes graph, not on their order. The command
  leaves its output file as it was if there is an error.

## 📚 Learn more

- [`skills/rdf-wrapper/SKILL.md`](../../skills/rdf-wrapper/SKILL.md): how to use the types,
  and what each constraint becomes.
- [`sparq-wrapper`](../sparq-wrapper/README.md): the graph wrapper below the types.
- [`sparq-shacl`](../sparq-shacl/README.md): the validator, which reads the shapes here too.

## License

MIT, see the workspace root `LICENSE`.
