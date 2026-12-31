---
name: shacl-forms
description: "Derive a DASH-compatible, renderer-agnostic form description from SHACL shapes with the opt-in sparq-forms crate: (data graph, shapes graph, focus node, view|edit mode) -> serde-JSON FormDescription — applicable-shape switcher, property-group/field layout (sh:name/sh:description/sh:order/sh:group, sh:inversePath incoming references, sh:deactivated, implicit read-only Other group), DASH widget auto-selection via the documented 0-100 scoring registry (TextField/TextArea/BooleanSelect/Date+DateTimePicker/EnumSelect/InstancesSelect/URIEditor/RichText/SubClass/DetailsEditor and the viewers) with dash:editor/dash:viewer overrides, required/multi cardinality typing, dash:hidden/dash:readOnly/sh:defaultValue presentation flags, per-field constraints and opt-in live SHACL validation hints with DASH suggestions (dash:suggestionGenerator and built-in repairs), nested sh:node sub-forms, RDF 1.2 annotations of a value (reifiers, sh:reifierShape), read-only sh:values computed fields, dash:propertyRole labels, text direction and the non-abstract classes a new value can have; then review an edited form or a ChangeSet on an overlay (validation, guard mode, dash:composite, working copies). Includes the MCP describe_form and apply_form_edit round trip. Use when an agent or GUI needs a shape-directed data-entry/edit/view form for a focus node (headless: no GUI deps, builds for wasm32)."
license: MIT
metadata:
  version: "0.1.0"
  homepage: https://github.com/sparq-org/sparq
---

# sparq-forms — SHACL/DASH form derivation

`sparq-forms` is an **opt-in** crate (depending on it is the opt-in; nothing in
the default workspace pulls it) that turns SHACL shapes into a **headless form
model**: a pure function from (data graph, shapes graph, focus node, options)
to a serde-JSON `FormDescription` a renderer (Tauri workbench, web via wasm, an
MCP agent tool) can draw without knowing any SHACL.

```rust
use sparq_core::Graph;
use sparq_forms::{derive_form, FormOptions, Mode};
use oxrdf::{NamedNode, Term};

let shapes = Graph::load_str(SHAPES_TTL, "turtle")?;   // sh:NodeShape + sh:property …
let data = Graph::load_str(DATA_TTL, "turtle")?;
let focus = Term::from(NamedNode::new("http://example.org/alice")?);

let form = derive_form(&data, &shapes, &focus, &FormOptions::default()); // edit mode
let json = serde_json::to_string_pretty(&form)?;        // ship to any renderer
```

## Editing: `review` before you write

`review` takes the edited description, applies it to a copy-on-write overlay of
the data graph, and returns everything needed to show and commit the edit. It
never changes either graph.

```rust
use sparq_forms::{review, BlankNodeLabels, FormEdit, ReviewOptions};

// Source labels: the description goes back to the host after editing.
let opts = FormOptions { blank_nodes: BlankNodeLabels::Source, ..Default::default() };
let before = derive_form(&data, &shapes, &focus, &opts);
let mut edited = before.clone();                        // … the renderer edits `values`
let edit = FormEdit { before: Some(before), edited: Some(edited), ..Default::default() };
let guard = ReviewOptions { guard: true, ..Default::default() };

let review = review(&data, &shapes, &focus, &opts, &edit, &guard)?;
if !review.refusals.is_empty() {
    // The edit cannot be written: each refusal has a reason, a message and usually a path.
} else if !review.guard.as_ref().unwrap().passes {
    // It can, but it adds the violations in `guard.new`.
} else if let Some(update) = &review.update {
    sparq_engine::update_in_place_atomic(&mut data, update)?;   // exactly `review.changes`
} // else: nothing changed
```

- **`review.description`** is the edited form with `validation` for the edited
  data. With `rederive` it is derived anew from the overlay, which is how the
  sub-form of a new part or the effect of a suggestion becomes visible.
- **`review.update`** is checked before it is returned: the text is evaluated
  against the data and its effect compared with `review.changes`. SPARQL cannot
  name an existing blank node, so one is selected by the triples around it; two
  that look the same are refused (`not-addressable`), never guessed.
- **No change and refusal differ**: `update` is absent for both, `refusals` is
  empty only for the first. Reasons: `invalid-term`, `invalid-path`,
  `unwritable-field`, `blank-node`, `not-addressable`, `focus-mismatch`, `stale`,
  `too-large`, `annotation`. A refused value also gets a hint at its field, with
  `source_component` = `sparq_forms::INVALID_VALUE`.
- **Stale edits**: with `before` set, an edit is refused when the data no longer
  derives those values. `rebase: true` instead carries what the person changed
  over to the data as it is now. Read-only fields still cause a refusal.
  Edits whose field disappeared, and annotations of a value that did, are left out of
  the update and listed once in `review.unavailable` as `{label, value}` with the typed
  text. A row is just `{label}` when nothing was typed: for a removal, or an empty new
  part. A new unnamed part is listed by its own fields. Fields are matched by path and
  `property_shape`. The list is omitted when empty. Keep the original draft visible and
  ask before accepting a partial result.
  A repair's removal that is already done is left out, with a note. The edit is stale if
  that removal belongs to a replacement.
- **Guard mode** validates the whole graph before and after against all shapes.
  Only a *new* result blocks: focus, path, value, shape, constraint and severity
  together identify one. Blocking severities are those of
  `sh:conformanceDisallows`, or `sh:Violation` alone when the shapes graph names
  none. `remaining`, `resolved` and `unchecked` (constraints the validator had
  to skip) are reported beside `new`.
- **`dash:composite true`**: removing such a value also deletes the triples of
  the part, and in turn of its composite parts. Which links lead to parts comes from
  the `sh:node` shape of the field above and from targets. The cascade always spares the
  form's focus and any sub-form still connected to it after the removals,
  including through inverse and longer paths. It keeps parts with other references, including mentions in
  triple terms or named graphs, and reports this in `review.notes`. Working copies
  and the removed link's own annotations do not count as other references.
- **Annotations** are edited in place in `values[].annotations`: add a form with a new
  blank node (`{focus, mode, shapes: [], groups: []}`; `rederive` gives it the fields of
  its shape), or drop one. A value whose `term` is replaced keeps its annotations, which
  then annotate the new triple. Removing a triple removes its annotations, and the own
  triples of a reifier that reifies nothing else and is not referred to.
- **A created node** can carry `instance_of`, one of the field's `instantiable` classes,
  which adds its `rdf:type`.

### Suggestions

An edit form omits `suggestions` from a `ValidationHint` when there are no repairs.
Each suggestion has `{kind, message, changes: {added, removed}, update?}`.
The update can be absent when SPARQL cannot select a blank node. Accept a repair
by sending its `changes` as `FormEdit::patch` with `rederive`, or pass the same
triples to `review_changes`.
Commit only the update returned by the review after checking refusals and guard results.

- Built in: `default-value`, `required-value` (`sh:hasValue`), `closest-value`
  (`sh:in`), `cast-datatype`, `convert-node-kind`, `remove-value`.
- Declared: `dash:suggestionGenerator` on a constraint, a constraint component or
  a shape, naming a `dash:SPARQLUpdateSuggestionGenerator` with `sh:update`.
  `$focusNode`, `$value`, `$predicate`/`$path` and the component's parameters
  (`$maxLength`, …) are pre-bound; `sh:message` may use `{$name}`.
- A shapes graph is untrusted. A generator may be one default-graph
  `DELETE`/`INSERT … WHERE` only, runs under a budget, and yields resolved
  triples; its text is never what is applied. Anything else offers nothing.

### Working copies

`ReviewOptions::working_copy` names a graph (the workbench uses
`urn:sparq:form-draft:<uuid>`) and adds `review.working_copy = {save, apply?,
discard}`. It omits `apply` when `review.update` is absent.
`load_working_copy` starts from what the graph holds. The graph stores the *changes*
as RDF 1.2 triple terms (`<g#added-0> a wc:Addition ;
rdf:reifies <<( s p o )>>`, `wc:` = `urn:sparq:working-copy#`), so a drafted value
is not asserted in any graph: no query finds it as a fact, not even one over the
union of all graphs. Such a query does see the bookkeeping triples themselves.
A graph name with a fragment gives `<g-added-0>` instead.

### Without the data graph

`try_sparql_update(&before, &after) -> Result<Option<String>, Refusal>` is the
pure form: `Ok(None)` for no change, `Err` for an edit it cannot write, including
any that touches an existing blank node or drops an annotation (what else the reifier
says is only in the data graph). `to_sparql_update` is the older variant
that returns an empty string for both. `FormDiff::between` gives the value-level
difference. All of them treat a deserialized `TermRef` or path as untrusted: IRIs
are validated, not escaped; triple terms accept the full RDF 1.2 grammar nested up
to 128 levels. Field paths use the SHACL nesting limit of 64 levels. Language
tags are lower-cased as the store does. One bad term or path refuses the whole edit.

### Hosts

`review` is a default feature. Disable default features for derivation alone,
including annotations, labels, computed values and class choices. Feature `host`
adds `host::derive`, `HostOptions::from_json` and `host::Workspace::new(data, format)`.
Use `HostOptions::from_fields` with an existing JSON reader. Each supplied RDF
document goes through `sparq_core::untrusted::check_untrusted` before loading.
Without `review`, requesting validation is an error.

With both features, `host::review` and `Workspace::review` accept a JSON
`ReviewRequest`. The desktop commands are `derive_form` and `review_form`.
The web workbench loads [sparq-forms-wasm](../../crates/sparq-forms-wasm/README.md)
on first derivation. Keep one `new FormWorkspace(data, format)` per snapshot.

- `deriveForm(focus, optionsJson, shapes?)` returns `FormDescription` JSON. Pass
  `{"validate":true,"blank_nodes":"source"}` as JSON text for editing. Omit
  `shapes` to use the held graph or supply a document in the same format.
- `reviewForm(requestJson)` returns `Review` JSON. Omit `data` to review against
  the snapshot. A request with its own data uses it for that call only.
  `shapes` defaults to the chosen data graph. Request format defaults to N-Quads.
- Call `free()` when replacing the workspace. Apply the reviewed update through
  the store after checking the epoch, refusals and guard results.

The [raw wasm Store](../javascript-wasm/SKILL.md) exposes stateless `store.deriveForm`
with feature `forms`. Validation and review require the separate workspace.

## The description

What the description carries (all serde `Serialize + Deserialize`):

- **`shapes`** — the applicable-shape switcher: `sh:targetNode`,
  `sh:targetClass`/implicit class targets (focus `rdf:type` with
  `rdfs:subClassOf` closure in the data graph), `dash:applicableToClass`,
  then the `sh:targetSubjectsOf`/`sh:targetObjectsOf` predicate targets,
  ranked strongest-first (the first entry is the shape the form derives
  against); `FormOptions::shape` forces an explicit choice.
- **`groups[].fields[]`** — one field per property shape: SPARQL-path text
  (`^<p>` for `sh:inversePath` incoming references), label/description
  (`sh:name`/`sh:description`, `rdfs:label`/`rdfs:comment` fallbacks),
  fractional `sh:order`, `sh:group` → `sh:PropertyGroup` sections,
  `sh:deactivated` suppressed, plus an implicit trailing **"Other properties"**
  group holding off-shape data triples **read-only**.
- **`widget`** — DASH widget auto-selection from the documented scoring table
  (`sparq_forms::widgets` rustdoc; deviations from stock DASH are marked
  *(sparq)* there): explicit `dash:editor`/`dash:viewer` win, ties break
  deterministically, runner-ups land in `*_alternatives`. `Mode::View`
  resolves viewers only.
- **`required` / `multi`** — `sh:minCount >= 1` / `sh:maxCount != 1` (the
  add/remove affordance signal).
- **`constraints`** — per-field counts/datatypes/classes/nodeKind/`sh:in`/
  pattern/length/range/`sh:or` for renderer-side guidance.
- **`hidden` / `editable` / `default_value`** — `dash:hidden true` flags a
  field the renderer should omit (it still derives, with values and
  constraints), `dash:readOnly true` forces `editable: false` even in edit
  mode, and `sh:defaultValue` is carried verbatim as the seed term a renderer
  pre-fills when a field has no values. JSON always includes `editable`. It omits
  `hidden` when false and `default_value` when absent.
- **`composite`** — `dash:composite true`, see above.
- **`validation`** — with `derive_form_validated(data, shapes, model, focus,
  opts, registry)` or `review`, SHACL results for the focus node and for nested
  nodes are attached to the matching declared, editable field by property path;
  the rest go to the (sub-)form's own `validation`. Each `ValidationHint`
  carries the source-component IRI, selected shape message (or generated
  fallback), optional offending value, severity and suggestions. Plain
  `derive_form` and `derive_form_with_model` leave these vectors empty, except as below.
  Forms enable `sparq-shacl/query-budget`. The row cap includes validation results.
  A form also has a limited number of parts (values, constraint terms and shapes).
  On exhaustion, the derive functions return what they have with a form-level
  `urn:sparq:forms:QueryBudget` violation. Fields can then be missing, so don't treat
  such a form as complete. Both review functions return a refusal with the same message.
- **`values[].nested`** — `sh:node` values recurse into nested sub-forms
  (`dash:DetailsEditor`), `max_depth`-limited and cycle-safe. Parts that link to each
  other can still multiply, so there is a total limit too; `sub_forms_cut` on the
  outermost form says that some values lack their sub-form because of it.

- **`values[].annotations`** — one form per reifier `r` of the triple behind the value,
  with `r` as focus. `annotation_shape` on the field is its `sh:reifierShape` (offer
  "annotate" only there) and `annotation_required` its `sh:reificationRequired`. Without
  one, a reifier gets the form any shape that applies to it gives. The annotation of a
  value that cannot be edited is in view mode. A triple that is reified but not asserted
  is no value, so its annotations are not shown. Annotations follow the value on edit
  and on a repair that replaces it. For a patch, one removal and one addition at the
  same field identify a replacement. An explicit removal of the link takes priority.
  Deletion preserves a reifier's own triples if another triple still uses it.
- **`computed`** — `{values, error?, cut?}` of `sh:values`, beside the asserted `values`
  and never part of an edit; `review` evaluates it on the edited data. Such a field is
  read-only unless the shape says `dash:readOnly false`. The queries of a form share one
  budget and reject `SERVICE`. Each field shows up to 100 values and sets `cut` for
  more. A failed expression or a field beyond 200 evaluations reports `error`.
- **`label`** (form and value) — from the property with `dash:propertyRole
  dash:LabelRole` in a shape that applies to the node, or else its `rdfs:label`; absent
  when there is neither. The field's own `role` is that IRI.
- **`instantiable`** — for editable fields with `sh:class`: `{classes: [{class, label?}], cut?}`,
  the named classes and their subclasses in the data graph (where validation looks for
  them), without those with `dash:abstract true` in either graph. An empty list means
  that nothing can be created there. `cut` reports a truncated search or more than
  200 choices. To create a typed resource, set `instance_of` to the chosen class
  term on a new value with a fresh IRI or blank node. Review verifies the choice.
- **`term.direction`** — `"ltr"` or `"rtl"` on a language-tagged literal.

Amortise shape parsing across focus nodes with `derive_form_with_model`
(`ShapesModel::parse` once + a `WidgetRegistry` — extend it with
`register_editor`/`register_viewer` for custom widgets), and get just the
switcher with `applicable_shapes`. Blank-node labels in the output are
renamed deterministically (`b0`, `b1`, …) unless `FormOptions::blank_nodes` is
`Source`; only source labels can be handed back to `review`.

## Standalone edits and MCP

`review_changes(data, shapes, focus, opts, based_on, changes)` reviews a `ChangeSet`
against the current form. Pass the original description as `Some(&before)` to detect
changed values. The function understands the display labels from `Renamed` as well as
`Source`, according to `opts`. It returns a `Review` with guard enabled and the list of
blocking results after the edit. Check both the returned `Result` and `review.refusals`.
In renamed mode each unknown label denotes a fresh node throughout the edit,
including inside triple terms. A missing removal makes the edit stale even without
`based_on`. A stale review carries the current description and no update.
`MAX_CHANGES` limits the edit to 10,000 triples including cascades.

`review_changes_with_optional_guard` takes the same arguments plus a caller's
`QueryBudget`. It still checks the whole graph before and after the edit under
the tighter of the form and caller limits. If the guard exhausts its budget,
`review.guard` is absent, `review.notes` explains the incomplete check and the
violation list is empty. Errors during preparation still refuse the edit.

With `sparq-mcp` feature `shacl`, call `describe_form` with `validate: true`, then send a
suggestion's `changes` to `apply_form_edit` on a write-enabled server. The tool accepts
`based_on`, `dry_run` (default false) and `guard` (default true). It returns the form,
validation results and whether the update was applied. The pod server omits it because
form edits lack per-resource permission checks. See [agent tools](../agent-tools/SKILL.md).

_(status: Verified against sparq-forms 0.1.10. Caveats: (1) widget scores follow datashapes.org/forms
with documented (sparq) auto-selection extensions where DASH is manual-only —
InstancesSelect on sh:class, SubClass on dash:rootClass, Details on sh:node.
EnumSelect on sh:in scores 21, ahead of automatic multiline, instance, date and boolean editors.
(2) SHACL 1.2 sh:targetWhere and SPARQL-valued targets do not drive form
applicability (sh:targetSubjectsOf/ObjectsOf now do, ranked below
dash:applicableToClass — sq-vfcxv). (3) SHACL 1.2 counts
a declared sh:defaultValue for an empty path, so a missing value with a default is no violation.)_
