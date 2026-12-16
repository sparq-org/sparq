# Computing expressions on signed RDF terms

Use `lower::lower` with the request bounds and set the opening profile
before evaluating the plan. For example, this projection uses a private
literal and a public substring position.

```sparql
SELECT ?s (SUBSTR(?name, 1, 4) AS ?part) (UCASE(?name) AS ?upper)
WHERE { ?s <urn:name> ?name }
```

## Plan encoding

The original version 6 and 7 encodings stay unchanged. Version 15
writes a little-endian capability word. Bits 0 through 7 mark scalars,
folded constants, lexical reads, Unicode case mapping, floating-point
output, lexical grouping, numeric predicates and aggregate expressions.
The corresponding table digests follow in floating-point then Unicode
order. Use the pinned Rust toolchain when deriving plan hashes.

A derived term can use up to 8192 bytes per lexical form, datatype or
language tag. The compiler follows the public width of each producer
through projections and joins. A wider chain fails during compilation.

## String, calendar and term operations

For projected or bound `STR`, `LANG`, `DATATYPE`, `STRLEN` and
`ENCODE_FOR_URI`, the compiler opens the signed input column once for all
its consumers. The same adapter handles `xsd:dateTime` and shares the local
calendar and timezone between `YEAR`, `MONTH`, `DAY`, `HOURS`, `MINUTES`,
`SECONDS`, `TZ` and `TIMEZONE`. Two-argument `CONCAT`, `STRSTARTS`,
`STRENDS`, `CONTAINS`, `STRBEFORE`, `STRAFTER`, `LANGMATCHES` and
`STRLANG` accept a second variable or a literal. Use a fixed datatype
IRI for `STRDT` and public integer positions for `SUBSTR`. The plan binds
the exact RDF spelling of these public arguments. `SHA256`, `SHA384` and
`SHA512` accept private simple literals and return lowercase hexadecimal.
`IRI` and its alias `URI` accept a private column. Relative strings use
the public query `BASE`, whose exact value is committed in the plan.

The plan binds the standard library's Unicode mappings for private
`UCASE` and `LCASE`. Both preserve the input language tag.
For `REGEX` and `REPLACE`, supply a public pattern and optional flags.
The plan commits to the compiled deterministic automaton. Replacement
strings are public literals without capture substitutions.

## Arithmetic and numeric predicates

The plan binds the conversion table for IEEE numeric results. Project
or bind a credential column with unary signs, `ABS`, `ROUND`, `CEIL`,
`FLOOR`, or casts to `xsd:integer`, `xsd:decimal`, `xsd:float`,
`xsd:double`, `xsd:boolean` and `xsd:string`. Arithmetic accepts two
columns or a column and a literal. A computed column can supply a group
key or aggregate argument, as in `SUM(?x + 1)`.

The evaluator keeps intermediate arithmetic values in the circuit for
numeric comparisons and expression lists such as `?x IN (1 / 0, 1)`.
The plan commits to each operator, its operands and the spelling of
literal arguments. A matching list entry takes precedence over a prior
expression error.

For a direct comparison, the engine first tries checked decimal arithmetic
on both sides. If either side uses division, floating point or a value
outside that representation, it compares the promoted values. `IN`
compares promoted values directly. At the largest signed 64-bit integer
`?x`, this makes `?x + 1 = ?x + 2` false and `(?x + 1) IN (?x + 2)` true.
Both results also apply to private inputs.

Ordinary numeric comparisons use the fixed comparison key and the
request's full object width for scalar reads. `credential::SCALAR_CAPACITY`
is the maximum across credential profiles. The compiler uses
`TermOp::LiteralComparison` for computed columns or numeric literals
outside the arithmetic tower.
The circuit reads all bytes of the input, including computed terms.
Exact numerics stay comparable outside the arithmetic accumulator range.
A correlated arithmetic filter reads the captured binding at the same
width as its producer.

## Aggregates

The planner marks `SUM`, `AVG`, `MIN` and `MAX` in a group with private
operands as `lexical`, including groups with counts or distinct values.
The circuit opens each input column once. Extrema preserve the selected
term and use the engine's total order, including NaN before other numbers
and exact comparison when two values round to the same double. Among
ties, `MIN` keeps the first and `MAX` the last in canonical input order.

Totals use numeric promotion and check the returned RDF spellings. An
overflowing integer sum promotes to double. A missing variable contributes
no member to `SUM` or `AVG`. A failed operand expression makes the total
unbound. The optional `GroupAggregate::missing` column identifies a
missing binding selected by an `IF` argument. Extrema skip failed
expressions.
