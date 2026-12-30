# Computing expressions on signed RDF terms

Use `lower::lower` with the request bounds and set the opening profile
before evaluating the plan. For example, this projection uses a private
literal and a public substring position.

```sparql
SELECT ?s (SUBSTR(?name, 1, 4) AS ?part) (UCASE(?name) AS ?upper)
WHERE { ?s <urn:name> ?name }
```

## Plan encoding

Every plan writes version 18 and one little-endian 32-bit capability word,
including zero. Bits 0 through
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
Empty lists and the default release record are present even when no bits are set.
Only a matching version 18 shape and generation mode pass `recognizes_shape`.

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
the public query `BASE`, whose exact value is committed in the plan. They follow
[RFC 3986 section 5.2](https://www.rfc-editor.org/rfc/rfc3986#section-5.2). An
absolute IRI keeps its dot segments. A normalized path beginning with `//`
requires an authority in the resolved IRI. An ambiguous relative path produces an
expression error.

The plan binds the standard library's Unicode mappings for private
`UCASE` and `LCASE`. Both preserve the input language tag.

`REGEX` and `REPLACE` use [XPath and XQuery Functions and Operators 3.1
§5.6](https://www.w3.org/TR/xpath-functions-31/#string.match)
with the [XML Schema 1.1 grammar](https://www.w3.org/TR/xmlschema11-2/#regexs).
Supply the public pattern, optional flags and replacement as `xsd:string`
literals. The plan binds the original RDF terms. The holder and generated
program use the same automaton. `REGEX` searches for any match and
`REPLACE` replaces non-overlapping matches in leftmost-first order.

`\s` matches space, tab, LF and CR. `\d` matches decimal digits. `\w`
excludes Unicode categories P, Z and C, so it matches `+` and excludes
`_`. The XML 1.0 fifth edition name classes `\i` and `\c` both include
the colon. Class subtraction such as `[A-Z-[OI]]` removes the characters
in the inner class from the outer one.

The flags `s`, `m`, `i`, `x` and `q` may repeat. By default `.` excludes LF
and CR. With `s` it matches both. With `m` only LF separates lines. At a
final LF, `$` matches immediately before it and neither anchor matches
after it. With `i`, characters and ranges gain the characters that share
their lower or upper case, before negation and subtraction. Category escapes such as
`\p{Lu}` keep their meaning. The `x` flag removes space, tab, LF and CR
outside character classes. The `q` flag treats the pattern and replacement
literally and leaves only `i` in effect. Otherwise `\\` and `\$` in the
replacement produce one backslash and one dollar sign respectively.

Lowering refuses Unicode blocks such as `\p{IsBasicLatin}` with
`Unsupported("regular expression Unicode block")` and valid back-references
with `Unsupported("regular expression back-reference")`. A replacement
capture such as `$0` or `$1` gives `Unsupported("regular expression arguments")`.
Nonliteral public operands are refused.

Lowering allows 64 levels of nested groups and class subtraction. Repetition
counts must fit in an unsigned 32-bit integer. The
character classes of a pattern may hold 1,048,576 ranges in total, with their
case variants. The Thompson NFA has a 1 MiB
construction limit. Determinization counts active threads copied, NFA states
visited and entries in sparse transition and alternative lists against a
budget of 4,194,304. The DFA allows 4,096 reachable states and 262,144
transitions after merging equivalent byte classes. Exceeding a limit gives
`Capacity("regular expression DFA")` during lowering.

A malformed pattern, a reference to a missing or still open group, an
unknown flag or a public literal of another datatype gives an expression
error in each row. A non-string input also gives an expression error.
For `REPLACE`, so does a pattern that matches the empty string, an invalid
replacement escape or an unescaped dollar sign without a following digit.

`LANGMATCHES` and `STRLANG` accept strings without a language only. The
datatypes `rdf:langString` and `rdf:dirLangString` are errors of `STRDT`.
These errors leave a BIND target unbound and remove the row in FILTER.
`STRLANG` follows oxrdf's parsing of language tags, including repeated
variants and repeated extension singletons. String functions read the
characters of every `xsd:string`, including those that XSD does not allow.

The calendar functions accept a valid `xsd:dateTime`. An `xsd:dateTimeStamp`
is an error, also in a cast to `xsd:dateTime`. The hour `24:00:00` is midnight
of the next day. `SECONDS` returns a decimal such as `"0.0"`.

## Arithmetic and numeric predicates

The plan binds the conversion table for IEEE numeric results. Project
or bind a credential column with unary signs, `ABS`, `ROUND`, `CEIL`,
`FLOOR`, or casts to `xsd:integer`, `xsd:decimal`, `xsd:float`,
`xsd:double`, `xsd:boolean` and `xsd:string`. Arithmetic accepts two
columns or a column and a literal. A computed column can supply a group
key or aggregate argument, as in `SUM(?x + 1)`.

`ROUND` resolves half ties toward positive infinity. Floating-point
results preserve the sign of zero. For example, rounding a private
`"-0.5"^^xsd:float` returns `"-0.0E0"^^xsd:float`.

Every computed number has its canonical XSD 1.1 form, also after a cast that
keeps the datatype: `"2.0"^^xsd:decimal`, `"1.0E10"^^xsd:double`, `"INF"`.
Unary plus returns its operand. A result beyond the largest float or double
is an infinity.

A cast reads the exact value of its source. `xsd:decimal` of a float or a double
takes the closest value with 18 fractional digits, a tie the one closer to zero.
`xsd:float` of a double rounds once to the nearest float, a tie to the even one. `xsd:string` prints an integral decimal
as an integer and a float or a double from one millionth up to one million as a
decimal. The sources are those of SPARQL 17.5. An invalid literal is an error.
The cast to `xsd:string` also accepts a literal of any other datatype, such as an
`xsd:date` or a language-tagged string, and gives its lexical form. The other
casts reject it.

The evaluator keeps intermediate arithmetic values in the circuit for
numeric comparisons and expression lists such as `?x IN (1 / 0, 1)`.
The plan commits to each operator, its operands and the spelling of
literal arguments. A matching list entry takes precedence over a prior
expression error. For example, with `?x = "ok"`, the expression
`?x IN (1 / 0, "ok")` is true. Each direct term retains its RDF
comparison rules, including language tags and scoped blank identity.

Two exact operands compare exactly, also through `IN` and after a division.
At the largest signed 64-bit integer `?x`, both `?x + 1 = ?x + 2` and
`(?x + 1) IN (?x + 2)` are false. The comparison holds even if aligning the
decimal scales would overflow a signed mantissa. An operand of type float or
double promotes the other one.

### Differences from the engine

The engine rounds an integer result outside 64 bits to a double or returns
it as a decimal. It reads a date whose instant does not fit 64-bit seconds as
malformed. The query method answers exactly or refuses. The same rules apply
to private operands, to `VALUES` and to constants, which the compiler
evaluates itself.

- Integer `+`, `-`, `*`, unary minus, `ABS`, `CEIL`, `FLOOR`, `ROUND`, SUM and
  casts to `xsd:integer` are exact and keep the type `xsd:integer` in the
  signed 128-bit range. A decimal has a signed 128-bit mantissa.
- An exact operand or result outside that range refuses with `exact number
  outside the signed 128-bit range`. This covers `/`, AVG and casts to decimal, float, double and boolean.
  The decimal value of a float or a double always fits. The
  refusal applies where a consumer needs the value. A type error of the same
  operation takes precedence, as in `?x + "a"`.
- A valid literal outside the range keeps its term. Unary plus,
  `xsd:string`, a comparison with another exact
  number and `ORDER BY ?x` use its digits. A comparison with a float or a
  double rounds it to that type. `ORDER BY ABS(?x)` refuses, also
  for the least 128-bit integer. ABS of a term that is no number is unbound.
- The engine prints computed numbers in shorter forms, such as `"2"^^xsd:decimal`.
  It also reads the calendar fields of an `xsd:dateTimeStamp`.
- A valid date, dateTime or dateTimeStamp without a 64-bit instant refuses
  with `date or dateTime outside the 64-bit timeline` when a comparison in its own family, ORDER BY, MIN,
  MAX, a calendar accessor or a dateTime cast needs the instant. Term identity,
  `STR`, `DATATYPE` and comparisons with other families need none.

Comparisons and effective Boolean values follow SPARQL 1.2 where the engine
does not: the engine reports an error for `=` between two kinds of values, orders
two language-tagged strings and gives invalid literals a false value. A constant
expression has the value that the circuit gives the same private operands.

The interpreter returns `Error::Capacity` in these cases. `IF` and `COALESCE`
evaluate every branch over private operands, so an unused branch can refuse.
Over constants and `VALUES` only the selected branch counts.

A number of more than 512 digits refuses with `digits of a number`. The count
includes a sign and leading and trailing zeros, but no exponent. The limit
applies to every numeric literal that is read, to `STRDT` with a numeric
datatype and to every cast of a string, also to `xsd:string` and `xsd:boolean`.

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
A cast ignores XML whitespace around a string. A nonbreaking space is outside
that lexical space.

## Conditions and ordering

`IF` and `COALESCE` can select private values of different types. A failed
comparison in a skipped arm leaves the selected arm unchanged. Use
`IF(?x / 3 > 1, ?x, 0)` to compare the quotient before selecting a term.
Numeric zero, NaN and empty strings have false effective Boolean value.
An invalid literal, a language-tagged string or an `xsd:string` with U+0000,
U+FFFE or U+FFFF has none, which is an error. Computed strings compare on the
complete lexical bytes. Ordering two language-tagged strings is an error.
A date or dateTime without a timezone counts as UTC, including the
fractional seconds.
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

Extrema preserve the selected term and use the value order of `ORDER BY`
over every kind of term. NaN sorts after all numbers, strings and calendar
values. Among ties, `MIN` keeps the first and `MAX` the last in canonical
input order. All blank nodes tie.

Totals use numeric promotion and check the returned RDF spellings. A sum of
integers stays exact in the signed 128-bit range and refuses outside it. Even a
constant operand
or an operand from `VALUES` may repeat privately after a join. The
accumulator accounts for the selected rows. Members add in canonical table order. An
unbound operand or a failed operand expression makes `SUM` and `AVG`
unbound. `SUM` over no rows is zero, and `AVG` is zero when no row has a value.
`MAX` skips unbound operands and failed expressions. Either leaves `MIN` unbound.
