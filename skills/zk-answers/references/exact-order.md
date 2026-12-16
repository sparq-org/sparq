# Exact ordering and projection rules

These rules apply to the experimental, externally unaudited `algebra-bn254-v7` request profile.
They affect unsliced orders and DISTINCT as well as pages. Regenerate setup and refresh pins
when migrating, including for in-circuit dateTime comparisons, graph paths, direct compact
birth-date sorts, repeated path endpoints and aggregates. Existing v6 credential bytes still work.

## Ordering and aggregates

For a SELECT projecting just the object of a direct amount, p or q scan
in the default graph, `NUMERIC4` uses signed object keys at a LIMIT or
OFFSET boundary. The plan reports `quantity slice`. An explicit ORDER BY
sets the primary ranks. The signed key chooses among equal ranks even
for DESC. Filters, DISTINCT and ordered release use the same tie rule. With no
ORDER BY all rows share a rank at the cut.
A direct SAMPLE of the same scanned quantity uses the first active key in each group,
including when a filter removes rows. An empty group has no sample.

To reproduce the window in the plain engine, use
`sparq-core/compact-index`. Sort the
dataset by N-Triples object spelling, then the full N-Quads line and load
serially with `Graph::load_dataset_with_base`. The predicate index visits
ordinary literals in dictionary order, then canonical integer literals
from zero through 1073741823 in numeric order. Other index sets or load
orders can choose different members when the ordering is incomplete.

Other ordered SELECTs compare projected columns in order, both for the full sequence
and for every page. Unbound sorts first, then blanks, IRIs and literals. Signed term
identities break ties within each family. For a blank use the first
column in the row containing that blank. The holder keeps its label private.
A final reversible projection ordered by its sole output uses that output
directly. CONSTRUCT cuts compare success and variable occurrences in template order.
Use ground projections for cuts. DISTINCT keeps the best rank for a repeated
projection, including when a key is hidden. REDUCED preserves duplicates.
Inner ranks can determine a cut. Only outer ORDER BY controls release order.

`COUNT(*)` preserves pattern occurrences. `COUNT(DISTINCT *)` compares the visible
bindings and ignores internal pattern witnesses. SUM and AVG skip unbound inputs.
An expression error from an active group member makes the aggregate unbound,
even with DISTINCT. IF evaluates only the selected branch for this purpose.
The engine treats a COALESCE with no successful operand as unbound.
Other SAMPLE operands use the least term identity. GROUP_CONCAT sorts by identity
before joining. MIN and MAX break equal-value ties by identity. Use ground
operands for SAMPLE, MIN and MAX. These choices can differ from engine input order.

## Final projections

For a wide SELECT over a single required default-graph triple pattern,
project one expression of its bound variable. Filters may precede the projection.
The plain `https://schema.org/name` object accepts up to 128 UTF-8 bytes.

- STR, xsd:string and STRDT to xsd:string preserve that plain literal.
  LANG returns the empty string while the circuit proves the matching multiplicity.
- STRLANG accepts a fixed valid language tag of up to 128 bytes.
  CONCAT accepts the variable once and fixed simple strings, at most eight
  arguments and 128 fixed bytes in total. ENCODE_FOR_URI can return up to
  384 bytes and uses canonical percent escapes.
- STR also works on guaranteed IRIs of up to 256 bytes, including a
  `NUMERIC4` quantity subject or account IRI object.

For the reversible operations the verifier recovers the source solely from
the answer, checks the complete forward image and binds its source identity
to the proof. The presentation contains no additional lexical input.
These limits apply only to the final output. Nested expressions, private filters,
grouping and hidden ordering keys still use the ordinary expression bounds.
