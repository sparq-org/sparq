# Computing expressions on signed RDF terms

Use `lower::lower` with the request bounds and set the opening profile
before evaluating the plan. For example, this projection uses a private
literal and a public substring position.

```sparql
SELECT ?s (SUBSTR(?name, 1, 4) AS ?part) (UCASE(?name) AS ?upper)
WHERE { ?s <urn:name> ?name }
```

## Plan encoding

Versions 6 and 7 retain their original bytes. An extended plan writes
version 18 and one little-endian 32-bit capability word. Bits 0 through
7 mark scalars, folded RDF terms, lexical reads, Unicode case mapping,
floating-point output, lexical grouping, numeric predicates and evaluated
aggregate operands. Bits 8 through 12 mark private ordering, GROUP_CONCAT,
path origins, expanded private member tables and SUM or AVG.

The floating-point and Unicode table digests follow when selected. Then
come the folded RDF terms, member table indices and multiplicities, lexical
read dimensions, disclosure and the common plan body. Each read records
the consuming node and column, or the maximum unsigned 32-bit value for
a shared operator layout, followed by lexical, datatype and language widths.
The group record binds each operand's evaluation mode, followed by a zero
byte for an evaluated operand. A path with an origins table has its own
operator tag, separate from computed columns. Use the pinned Rust toolchain when deriving plan hashes.
Only matching version 6, 7 and 18 shapes pass `recognizes_shape`.

A derived term can use up to 8192 bytes per lexical form, datatype or
language tag. The compiler follows the public width of each producer
through projections and joins. A public replacement affects the output
of its own call. Sibling expressions retain their own widths and scanned
columns keep the selected profile. A wider chain fails during compilation.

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
A normalized path beginning with `//` requires an authority in the
resolved IRI. An ambiguous relative path produces an expression error.

The plan binds the standard library's Unicode mappings for private
`UCASE` and `LCASE`. Both preserve the input language tag.
For `REGEX` and `REPLACE`, supply a public pattern and optional flags.
The plan binds the pattern, the flags and the replacement as RDF terms. The
generator compiles the automaton from them and writes it into the program as
constants, so the program and its key follow from the plan. Replacement
strings are public literals without capture substitutions. Boolean search
runs one unanchored automaton across the input. Replacement uses anchored
searches for match boundaries. The public compilation limits are 4096
reachable states and 262144 class transitions, with separate memory
limits on DFA construction. Exceeding a limit returns the capacity error
`regular expression DFA` before any credential is read.

The evaluator follows the engine's extensions for public arguments.
`REGEX(?x, 3)` uses the lexical pattern `"3"`. With input `"33"`,
`REPLACE(?x, "3", 4)` returns `"44"`. A malformed pattern, unsupported
flags or a numeric input string operand produces an expression error.
`LANGMATCHES` accepts language-tagged strings in either position and
uses their lexical forms. A numeric range produces an error. These
errors leave a BIND target unbound and remove the row in FILTER.
`STRLANG` follows oxrdf's parsing of language tags, including repeated
variants and repeated extension singletons.

## Arithmetic and numeric predicates

The plan binds the conversion table for IEEE numeric results. Project
or bind a credential column with unary signs, `ABS`, `ROUND`, `CEIL`,
`FLOOR`, or casts to `xsd:integer`, `xsd:decimal`, `xsd:float`,
`xsd:double`, `xsd:boolean` and `xsd:string`. Arithmetic accepts two
columns or a column and a literal. A computed column can supply a group
key or aggregate argument, as in `SUM(?x + 1)`.

`ROUND` resolves half ties toward positive infinity. Floating-point
results preserve the sign of zero. For example, rounding a private
`"-0.5"^^xsd:float` returns `"-0"^^xsd:float`.

The evaluator keeps intermediate arithmetic values in the circuit for
numeric comparisons and expression lists such as `?x IN (1 / 0, 1)`.
The plan commits to each operator, its operands and the spelling of
literal arguments. A matching list entry takes precedence over a prior
expression error. For example, with `?x = "ok"`, the expression
`?x IN (1 / 0, "ok")` is true. Each direct term retains its RDF
comparison rules, including language tags and scoped blank identity.

For a direct comparison, the engine first tries checked decimal arithmetic
on both sides. If either side uses division, floating point or a value
outside that representation, it compares the promoted values. `IN`
compares promoted values directly. At the largest signed 64-bit integer
`?x`, this makes `?x + 1 = ?x + 2` false and `(?x + 1) IN (?x + 2)` true.
Both results also apply to private inputs. When both promoted values
remain exact, comparing them preserves their order even if aligning
their decimal scales would overflow a signed mantissa.

Ordinary numeric comparisons use the fixed comparison key and the
request's full object width for scalar reads. `credential::SCALAR_CAPACITY`
is the maximum across credential profiles. The compiler uses
`TermOp::LiteralComparison` for computed columns or numeric literals
outside the arithmetic tower.
The circuit reads all bytes of the input, including computed terms.
Exact numerics stay comparable outside the arithmetic accumulator range.
A correlated arithmetic filter reads the captured binding at the same
width as its producer. In `FILTER EXISTS` and `FILTER NOT EXISTS`,
expressions such as `ABS(?x) + 1 > 3` can read the outer `?x`.
Public values that reach a lexical read through a `SAMPLE` alias or a
correlated `GRAPH` retain their required opening width even when a private
scan has no matches. Oversized public spellings are bound into the plan.
When two exact numbers exceed the compact key, equality compares their
full digits. A valid noncompact decimal differs from every compact exact
value. For mixed comparisons the circuit checks the rounding interval
or converts the opened decimal to the selected IEEE width. A rounded
match can make `?x IN (1e0)` true even when `?x = 1` is false.
Decimal casts accept XML whitespace.
A nonbreaking space is outside that lexical space.

## Conditions and ordering

`IF` and `COALESCE` can select private values of different types. A failed
comparison in a skipped arm leaves the selected arm unchanged. Use
`IF(?x / 3 > 1, ?x, 0)` to compare the quotient before selecting a term.
Numeric zero, NaN and empty language strings have false effective Boolean
value. Computed strings compare on the complete lexical bytes, with
matching language tags required for ordering. If just one dateTime has
a timezone, a gap of at most 14 hours gives an indeterminate comparison.
A larger gap gives the UTC order, including the fractional seconds.
Use the Wide opening profile for a signed `xsd:dateTimeStamp`. Equality,
ordering and `IN` compare instants across offsets and with `xsd:dateTime`.
For example, midnight UTC equals 01:00 at +01:00 on the same day.
An `IF` or `COALESCE` on either side of `IN` can select the timestamp,
including in a correlated filter. A public list containing a stamp or
an instant finer than milliseconds pins the spellings in the plan,
including numeric members with unary signs.
A stamp requires a timezone. A failed value comparison remains an error
under negation. `sameTerm` still compares RDF identity.

Some values have no complete comparison key: stamps, instants outside the key's
range or precision, long decimals and types such as `xsd:time`. Lowering uses the
query, its public values and the plan shape to find every comparison that could
meet one. This covers nested terms, `EXISTS`, `OPTIONAL`, `MINUS`, `HAVING` and the
effective Boolean value of a language-tagged string. It gives each comparison
an authenticated spelling, usually in a hidden column, or decides it over public
constants. Otherwise `lower` returns `Error::Unsupported`. The interpreter and
the generator repeat this check before reading data or emitting source, so a
private value never causes the refusal.
When a public `VALUES` term widens a lexical read, even through an alias,
the planner binds the term in the version 18 encoding. Unrelated scan
constants can vary without changing the opening widths. Filtered
`OPTIONAL` uses the left table's public row bound through filters and
`BIND` aliases.

## Aggregates

The planner marks `SUM`, `AVG`, `MIN` and `MAX` in a group with private
operands as `lexical`, including groups with counts or distinct values.
The circuit opens each input column once. For extrema the witness supplies
a private permutation of the source rows. The circuit checks the index
bounds, uniqueness, padding and order with the `ORDER BY` comparator.
It gives equal values the same rank. For a column supplied by one side
of a join, each occurrence takes its rank from the checked source row.

Extrema preserve the selected term and use the engine's total order,
including NaN before other numbers and exact comparison when two values
round to the same double. Among ties, `MIN` keeps the first and `MAX`
the last in canonical input order. As in `ORDER BY`, a blank-node
comparison uses the raw label, so
the chosen term can reveal the relative order of private labels.

Totals use numeric promotion and check the returned RDF spellings. An
overflowing integer sum promotes to double. Even a constant operand
or an operand from `VALUES` may repeat privately after a join. The
accumulator accounts for the selected rows. Members add in canonical table order. An
unbound operand or a failed operand expression makes `SUM` and `AVG`
unbound. `SUM` over no rows is zero, and `AVG` is zero when no row has a value. Extrema skip failed expressions.
