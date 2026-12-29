# sparq-forms

Derive a DASH-compatible `FormDescription` from SHACL shapes, data and a focus node.
The model serializes to JSON and works without GUI dependencies, including on wasm32.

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

The default `review` feature enables validation, suggestions, edit diffs, update
writing, cascades and working copies. Set `default-features = false` for derivation
alone, including annotations, labels, computed values and class choices.
The independent `host` feature adds JSON requests and `host::Workspace` for reusing
a parsed snapshot. It checks RDF nesting and expansion before loading documents.
Without `review`, requesting `"validate": true` is an error.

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
- **DASH widgets** — the scoring registry in `sparq_forms::widgets` selects editors,
  viewers and alternatives. `dash:editor` and `dash:viewer` override the selection.
- **Nested sub-forms** — `sh:node` values recurse into a nested
  `FormDescription` (`dash:DetailsEditor`), depth-limited and cycle-safe.
- **Annotations** — the reifiers of an asserted value are sub-forms. Use
  `sh:reifierShape` to offer a new annotation and `sh:reificationRequired` to require one.
  Annotations follow a replacement. Removing the value removes its annotations,
  preserving the triples of any reifier still in use.
- **Computed fields** — `sh:values` results follow the draft and stay out of the update.
  Set `dash:readOnly false` to allow asserted values alongside them. The form reports
  evaluation errors and truncation. Expressions share a query budget and reject `SERVICE`.
- **Labels** — the property with `dash:propertyRole dash:LabelRole`, or else
  `rdfs:label`, names the focus node, its parts and the resources it refers to.
- **Text direction** — `TermRef.direction` carries the base direction of
  `rdf:dirLangString`, and the language widgets cover both datatypes.
- **Instantiable classes** — use `instance_of` on a new value to select a class
  offered by `sh:class` and the data hierarchy. `dash:abstract` in either graph rules it out.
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
  only new violations. Composite deletion spares sub-forms still in use. A rebase
  omits edits whose field or value is missing and lists each once in `review.unavailable`.
- **Standalone changes** — `review_changes` checks a `ChangeSet` against the current form.
  Unknown display labels create new nodes. A missing removal makes the edit stale.
  `review_changes_with_optional_guard` takes a query budget and reports an incomplete
  guard in the notes on exhaustion. Both power `apply_form_edit` and enforce `MAX_CHANGES`.
- **Working copies** — keep edits in a named graph as unasserted triple terms until
  they are applied or discarded.
- **Pure edit diff** — `FormDiff::between` lists added and removed values.
  `try_sparql_update` returns `Ok(None)` for an unchanged form. It refuses invalid
  terms or paths, read-only, inverse and complex fields, existing blank nodes and
  dropped annotations. Use `review` when the data graph is needed to select a blank
  node or check which reifier triples can go. Triple terms may nest up to 128 levels.

## 📚 Learn more

- [DASH form generation](https://datashapes.org/forms.html) — the widget
  vocabulary and scoring contract this crate implements (documented
  deviations are marked *(sparq)* in the `widgets` module docs).
- `sparq-shacl` — the shapes model + validation engine this crate consumes.
- [Form API and hosts](../../skills/shacl-forms/SKILL.md) and
  [MCP tools](../../skills/agent-tools/SKILL.md).

## License

MIT — see the workspace root `LICENSE`.
