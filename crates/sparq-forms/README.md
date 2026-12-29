# sparq-forms

Headless **SHACL-to-form derivation** for sparq: a pure function from
(data graph, shapes graph, focus node, mode) to a serde-JSON **`FormDescription`**
— DASH-compatible auto-generated data-entry/edit forms, with **no GUI
dependencies** (wasm-able by construction).

> Design record: `research/competitive-feature-analysis-2026-07.md` §3.

## 🚀 Quickstart

```rust
use sparq_core::Graph;
use sparq_forms::{derive_form, FormOptions};
use oxrdf::{NamedNode, Term};

let shapes = Graph::load_str(r#"
  @prefix sh: <http://www.w3.org/ns/shacl#> .
  @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
  @prefix ex: <http://example.org/> .
  ex:PersonShape a sh:NodeShape ; sh:targetClass ex:Person ;
    sh:property [ sh:path ex:name ; sh:name "Name" ; sh:order 1 ;
                  sh:datatype xsd:string ; sh:minCount 1 ; sh:maxCount 1 ] .
"#, "turtle").unwrap();
let data = Graph::load_str(r#"
  @prefix ex: <http://example.org/> .
  ex:alice a ex:Person ; ex:name "Alice" .
"#, "turtle").unwrap();

let focus = Term::from(NamedNode::new("http://example.org/alice").unwrap());
let form = derive_form(&data, &shapes, &focus, &FormOptions::default());
let field = &form.groups[0].fields[0];
assert_eq!(field.label, "Name");
assert!(field.required && !field.multi);
assert_eq!(field.widget.editor.as_deref(),
           Some("http://datashapes.org/dash#TextFieldEditor"));
```

## ✨ Features

- **Shape selection** — `sh:targetNode`, `sh:targetClass` / implicit class
  targets (matched against the focus node's `rdf:type` with `rdfs:subClassOf`
  closure), `dash:applicableToClass`, the `sh:targetSubjectsOf` /
  `sh:targetObjectsOf` predicate targets (ranked last), plus an explicit
  override; every applicable shape lands in the description's shape-switcher
  list, strongest rationale first.
- **Field enumeration & layout** — one field per property shape: `sh:path`
  (including `sh:inversePath` incoming-reference fields), `sh:name` /
  `sh:description` with `rdfs:label`/`rdfs:comment` fallbacks, fractional
  `sh:order`, `sh:group` → `sh:PropertyGroup` sections, `sh:deactivated`
  suppression, and an implicit read-only **"Other properties"** group for
  off-shape triples.
- **DASH widget scoring registry** — the documented 0–100 suitability table
  (`sparq_forms::widgets` rustdoc) over the DASH editors/viewers (TextField /
  TextFieldWithLang / TextArea / BooleanSelect / Date+DateTimePicker /
  EnumSelect on `sh:in` / AutoComplete + InstancesSelect on `sh:class` /
  URIEditor / RichText on `rdf:HTML` / SubClassEditor / nested DetailsEditor /
  BlankNode fallback; Label/Image/Hyperlink/HTML/ValueTable viewers), with
  explicit `dash:editor` / `dash:viewer` overrides and runner-up alternatives.
- **Nested sub-forms** — `sh:node` values recurse into a nested
  `FormDescription` (`dash:DetailsEditor`), depth-limited and cycle-safe.
- **Annotations** — each RDF 1.2 reifier of a value (`r rdf:reifies <<( s p v )>>`) is
  a sub-form of that value, with the fields of `sh:reifierShape`. It can be edited,
  added and removed; removing a value removes what annotates it.
- **Computed fields** — `sh:values` node expressions are evaluated under a budget and
  listed apart from the asserted values, read-only.
- **Labels** — the property with `dash:propertyRole dash:LabelRole`, or else
  `rdfs:label`, names the focus node, its parts and the resources it refers to.
- **Text direction** — `TermRef.direction` carries the base direction of
  `rdf:dirLangString`, and the language widgets cover both datatypes.
- **Instantiable classes** — a field with `sh:class` lists the classes a new value can
  have, without those that are `dash:abstract`.
- **Constraints carried per field** — counts, datatypes, classes, node kinds,
  `sh:in` enumerations, pattern/length/range bounds, `sh:or` unions — the
  widget-scoring inputs.
- **Presentation flags** — `dash:hidden` (field derives but a renderer omits
  it), `dash:readOnly` (forces `editable: false` even in edit mode), and
  `sh:defaultValue` (verbatim seed term to pre-fill an empty field); all three
  are additive JSON keys, omitted when the property shape does not declare them.
- **Opt-in live validation** — `derive_form_validated(data, shapes, model,
  focus, opts, registry)` runs the base SHACL validator and adds each result
  about the focus node or a nested node to the matching editable field, or to
  the form, without changing the data graph or the plain derivation APIs.
- **Suggestions** — every validation hint of an edit form carries repairs as
  added/removed triples: built-in ones (default, required, closest allowed value,
  datatype cast, node kind, remove) and those a shapes graph declares with
  `dash:SPARQLUpdateSuggestionGenerator`. A generator may only be one bounded
  default-graph `DELETE`/`INSERT … WHERE`, and what is applied is its resolved
  triples, never its text.
- **Review and commit** — `review` validates an edited form on a copy-on-write
  overlay and returns the one SPARQL update that makes exactly the reviewed
  changes, with explicit refusals for what cannot be written. Guard mode blocks
  only violations the edit adds; `dash:composite` parts are deleted with their
  whole; an edit of data that changed since is reported as stale, or rebased.
- **Working copies** — edits can be kept in a named graph as reified triple terms,
  which assert nothing, then applied or discarded.
- **Host layer** (feature `host`) — the JSON request handling the desktop and
  wasm hosts share. Both check data and shapes for RDF expansion and nesting
  limits before loading a workspace snapshot.
- **Pure edit diff** — `FormDiff::between(&before, &after)` reports added and
  removed RDF terms, while `try_sparql_update` renders them as one SPARQL 1.1
  `DELETE`/`INSERT` request (`Ok(None)` when nothing changed). It refuses an
  edit to a read-only, inverse or non-bare-property-path field, and one to an existing
  blank node or that drops an annotation, which need `review`, and any term or field
  path it cannot render safely, such as an invalid IRI, blank-node label or language
  tag. IRIs are validated, never
  escaped; triple terms accept the full RDF 1.2 grammar (e.g. `_:a..b`),
  nested up to 128 levels like sparq-core's N-Triples parser.
  An editable path that is not exactly a path derive renders (one valid
  `<IRI>` or a recognised complex path) fails the whole update.
- **Headless & opt-in** — consumes `sparq-shacl`'s shapes model; no GUI deps;
  builds for `wasm32-unknown-unknown`; nothing in the default workspace
  depends on it, so the engine core stays lean.

## 📚 Learn more

- [DASH form generation](https://datashapes.org/forms.html) — the widget
  vocabulary and scoring contract this crate implements (documented
  deviations are marked *(sparq)* in the `widgets` module docs).
- `sparq-shacl` — the shapes model + validation engine this crate consumes.
- Roadmap: F2 GUI renderer (sq-lsp7k.1.2),
  F6 sparq-mcp agent tools (sq-lsp7k.1.6).

## License

MIT — see the workspace root `LICENSE`.
