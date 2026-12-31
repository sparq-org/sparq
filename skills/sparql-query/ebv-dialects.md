# Version-pinned rules for EBV, EXISTS and equality

`QueryBudget.ebv_semantics` selects effective boolean value rules only.
`None` uses a recognized `VERSION` announcement of the query or update, otherwise
`EbvSemantics::Rec2013`. `Some(Rec2013)` explicitly pins the published
[21 March 2013 Recommendation §17.2.2](https://www.w3.org/TR/2013/REC-sparql11-query-20130321/#ebv).
`Some(Draft20260912)` selects the EBV change in the
[12 September 2026 Working Draft §17.2.3](https://www.w3.org/TR/2026/WD-sparql12-query-20260912/#ebv).
Neither option certifies full SPARQL 1.2 syntax or semantics.

`QueryBudget.exists_semantics` does the same for EXISTS: `Rec2013`, or `Draft20261222` for
[the rule of SPARQL 1.2](exists-minus.md#sparql-12). `QueryBudget.equality_semantics` does it
for [equality](#equality). What follows holds for all three options: the announcement selects
all three rules, and each option has to agree with it.

Invalid raw numeric or boolean literals have false EBV in REC 2013, and an
ordinary expression error in the pinned draft. Thus `!!"z"^^xsd:boolean`
projects false in the former and an unbound cell in the latter. FILTER drops
both false and error; IF, NOT, AND, OR and COALESCE retain their normal error
rules. Numeric lexical validity, exact zero/NaN classification, term identity
and whole-query numeric/temporal capacity are separate unchanged contracts.

`PreparedQuery::parse` retains all announcements in source order. Labels `1.1`, `1.2`
and `1.2-basic` select the corresponding rules for EBV, EXISTS and equality; unsupported labels and
announcements requiring incompatible rules are rejected. Repeated `1.2`
and `1.2-basic` labels are compatible. An explicit API option that
contradicts the announcement is rejected before evaluation. The draft
[version-label definitions](https://www.w3.org/TR/2026/WD-sparql12-query-20260912/#syntaxVersionAnnouncement)
cover more than these rules; this engine setting does not enforce every restriction
attached to a label. `PreparedQuery::from_query_with_versions` preserves metadata
when an integration first wraps parsed algebra. `PreparedQuery::with_query`
retains that metadata across a structural rewrite. Bare `From<Query>`/`into_query` carry
algebra alone; callers must retain announcement metadata separately.

## Equality

`=`, `!=` and `IN` compare two different literals by value. If their datatypes have no
operator in common, the result depends on `EqualitySemantics`:

| | `Rec2013` | `Draft20261222` |
|---|---|---|
| both well-formed, in different value spaces: `1 = "a"` | error | false |
| one ill-formed: `1 = "x"^^xsd:integer` | error | error |
| an unknown datatype: `1 = "x"^^:my` | error | error |

An error drops the row in a FILTER, and so does false. The rules show after a negation:
`FILTER(?x != 1)` and `FILTER(?x NOT IN (1, 2))` keep strings, dates and booleans only
with `VERSION "1.2"`.

These are value spaces of their own: all numbers, `xsd:string`, `xsd:boolean`,
`xsd:dateTime`, `xsd:date`, `xsd:time`, all durations, each of the five types such as
`xsd:gYear`, `xsd:hexBinary`, `xsd:base64Binary`, `xsd:anyURI`, and text with a language.
Every other datatype counts as unknown.

Some pairs have a result under both rules:

- A date is never equal to an `xsd:dateTime`.
- Text with a language differs from every well-formed literal of another kind, and from one of
  an unknown datatype. Two texts with a language are equal if the text, the tag (in any case)
  and the base direction are the same.
- Two literals of the same datatype of XSD that is not listed above, such as `xsd:token`, are
  compared by their text.
- Triple terms are equal if their components are the same values. `NaN` counts as the same
  value as itself there, though `NaN = NaN` is false. If two objects have no result, neither
  have the triple terms, also when their subjects or predicates differ.

`sameTerm` and `DISTINCT` compare terms, under both rules.

## Updates

Every function that takes the text of an update follows its announcement in the same way:
in the `WHERE` of each operation, and in the expressions there. A `VERSION` can stand in the
prologue of any operation and holds for the whole request, so labels that ask for different
rules are refused before anything changes. `PreparedUpdate` keeps the labels across `bind`.

The algebra of an update has no labels. A caller that checks or rewrites it first calls
`parse_update`, which returns the algebra with a budget that selects the announced rules:

```rust
let (update, budget) = sparq_engine::parse_update(text, &budget)?;
check(&update)?;
sparq_engine::update_in_place_algebra_with_budget(&mut graph, &update, None, None, &budget)?;
```

`QueryBudget::with_versions(&labels)` does the second half alone. `versioned_text(&labels,
&algebra)` writes rewritten algebra as text with its labels. `parse_update_rec2013` is for a
caller that knows the rules of 2013 only: it rejects every label but `1.1`.

## Your own parser

Integrations that configure their own parser call
`sparq_engine::parse_versioned_query(parser, text)` (or
`parse_versioned_update`) and pass the labels to `from_query_with_versions`.
The configured parser (base IRI, prefixes, custom aggregates) parses the unchanged text and
returns the labels with the algebra. Comments, IRIs, prefixed
names and literals never contribute labels. Syntax errors keep the parser's
text.

## Scope

Every query entry point installs its own selection. The executor copies it
once into its local vocabulary, inherited by GRAPH/EXISTS and shared read-only
with Rayon workers. Nested public engine invocations use their own option or
default and restore the outer query on return/unwind. Per-row EBV does not
read a global or thread-local selector. The PATHS extension remains
REC 2013 only and rejects other VERSION labels. So do updates of the Solid and LWS servers,
of SHACL rules, of `sparq-crdt`, `sparq-forms` and `sparq-prov`. The parser still
accepts every label syntactically; syntax acceptance does not establish an executable dialect.

Custom-aggregate parsing, inline OVER rewriting and text/structured EXPLAIN
ANALYZE preserve the same announcements. The opt-in engine result cache includes the resolved rules in
its key. Use `ResultCache::get_or_eval_prepared` to preserve an announcement;
the legacy algebra-only method has no announcement metadata and uses the
explicit budget option or REC 2013. Contradictions reject before cache lookup.

The proof evaluator explicitly pins REC 2013 and rejects contradictory query
announcements. Its existing serialized dialect/request identity stays unchanged.
The W3C runner selects the pinned drafts for `sparql12` and `sparql12/` suites and REC
2013 for earlier suites; expected results and conformance floors are untouched.
New native/model and actual-guest definitions require fresh execution under the
combined source; historical receipts do not attest this change.

Public Python ASK/SELECT-count, LWS/Solid dataset rewrites, geo/text/vector rewrites,
and SHACL pre-binding retain query announcements. SHACL retains its existing
lenient ill-formed-shape policy when labels cannot be resolved. HTTP clients
must announce `VERSION "1.2"` (or `1.2-basic`) to select the draft rules; unannounced
queries and updates use REC 2013. Service-description version IRIs describe available query
syntax, not a full draft-conformance guarantee.
