# SPARQL operator checks in Lean 4

This is a hand-written model of a fragment of the research-grade, externally
unaudited [query compiler](../../crates/sparq-zk-query/README.md) and its
[Noir gadgets](../../zk/noir-query/core/src). The default build checks the model.
See below for opt-in partial Noir extraction. There is no cryptographic verification.

Run `lake build` in this directory with Elan on PATH. The project pins Lean
4.24.0 and uses only its standard library. The default target checks the proofs,
[examples](Sparql/Examples.lean) and [axiom reports](Sparql.lean).

## What the theorems say

Following Pérez, Arenas and Gutierrez, a [solution](Sparql/Algebra.lean) is a
finite partial function from variables to terms. Two solutions must agree
where both bind a variable. Bags use lists modulo `List.Perm`, which preserves
multiplicity. `Represents` requires a valid physical table and bag equality.
[Table.lean](Sparql/Table.lean) proves that this fixes the live sequence uniquely
under the schema order. `representable` constructs a padded witness exactly
when every occurrence fits.

| Gadget | Lean coverage |
| --- | --- |
| `table.nr` | Fixed width, live length, unbound padding, adjacent order, occurrence ordinals and selection ranks. [Network](Sparql/Network.lean) models four-wire, bitonic and fallback sorts. |
| `ops_core::scan` | [Indexed scan](Sparql/Scan.lean) with target and source arrays, earliest source and distinct bindings. [Matching](Sparql/Matching.lean) proves minimal solutions for constants and repeated variables. |
| `ops_closed_dataset::{scan,graph_scan_bound}` | Append each new binding once, sort and compare. GRAPH binds or tests the fourth slot. Default scans respect the active mask. |
| `ops_core::join`, `ops_closed_join::join` | [Join](Sparql/Join.lean) consumes the first unused occurrence or checks compatible pair count, padded inverse indices and strict order within equal runs. `eligible_iff` relates row-major indices to both live inputs. |
| `ops_core::{filter,project,distinct,ask}` | [Operators](Sparql/Operators.lean) checks stable selection, error rejection, ordered key comparisons, leading or ordinal projection, adjacent duplicate removal and non-emptiness. |
| `ops_closed_negation`, `ops_closed_union` | OPTIONAL with a condition and left fallback, bag UNION, stable MINUS with shared domain, EXISTS flags and negated semi-join. |
| `ops_closed_group{,_plan}` | [Group](Sparql/Group.lean) checks group count, unique keys and recomputation from all members, including the empty global group. [Aggregate](Sparql/Aggregate.lean) models COUNT, COUNT(*), SUM, AVG, MIN, MAX, SAMPLE and DISTINCT. HAVING uses a subsequent filter. |

[Plan](Sparql/Plan.lean) proves operator equivalences and `composition` by
induction over the dependency tree. Each check uses its children's actual
witness tables. `ask_composition` also fixes the bit. `absence` relates a
surviving row to the absence of any compatible quad in a complete dataset.

[Lower](Sparql/Lower.lean) compiles nonempty default and GRAPH basic patterns to
left-deep chains, plus joins, local FILTER, MINUS and independent FILTER NOT
EXISTS. A graph selector is shared across the chain. `Body.independent` proves
that restricting each match by the outer mapping equals restricting the joined
result. `Query.lowering`, `Query.lower_ask` and `Query.checked_answer` connect
source evaluation, the lowered plan and the checked result.
`optional_filter` proves the per-occurrence composition of join, filter,
unconditional left join and bag union for an arbitrary predicate on merged rows.
`optional_exists` specializes this equality to a semi-join with either polarity
for local bodies. These are bag identities before physical sorting and padding.

## Assumptions and limits

* `Complete` means the active slots enumerate exactly the stipulated dataset.
  This is relative to opened credentials and the selected graph view, including
  any derived issuer rows. Signature checks, lexical openings and dataset
  selection are outside the proof.
* Terms have decidable identity. `Code` is injective. `rowCode` uses unbound
  first and a rank for (encoding, kind, scope) in schema order. The translation
  assumes valid cells with metadata determined by identity. It does not
  distinguish alternate payloads for a single identity. Absent columns are
  unbound. Schemas, capture-free contexts, masks, capacities, public request
  bounds and arithmetic ranges must be correctly supplied by the compiler.
* `Unary.Ready` and `Binary.Ready` record order and wiring premises for the
  converse. For GRAPH, UNION and OPTIONAL, `Network.Sorts` assumes the concrete
  schedule produces ordered rows with padding when the result fits. Permutation
  is proved for every schedule. Soundness and composition do not need this
  sorting assumption. The examples check every binary input and live length
  for the smaller networks and exercise the other schedules.
* `key_filter_iff` assumes a lexical value decoder and a key encoding that
  preserves and reflects order in one admitted comparison class. Other
  predicates supply their SPARQL truth or error result. `Codec` supplies term
  ordering, exact scaled numeric decoding, division and result encoding.
  `Group.invariant` requires permutation-invariant measures. The included
  aggregate construction proves this using canonical member order.
* Lowering starts from the modeled algebra. Inner filters must read only
  local bindings. The Rust eligibility analysis, parser, join reordering,
  correlated capture, property paths, SELECT release encoding, ORDER BY,
  slicing and full expression evaluation are outside this fragment.

## Axiom audit

No project axioms are declared. The build prints the following dependencies
with `#print axioms` (names prefixed by `Sparql.`).

| Theorems | Output |
| --- | --- |
| `Network.sound` | `[propext, Quot.sound]` |
| `match_iff`, `indexed_iff`, `pair_iff`, `graphScan_iff`, `Unary.check_iff`, `Binary.check_iff`, `key_filter_iff`, `absence`, `composition`, `ask_composition`, `optional_filter`, `optional_exists`, `Query.lowering`, `Query.checked_answer` | `[propext, Classical.choice, Quot.sound]` |

### Opt-in source correspondence

After `lake build`, run `python3 correspondence.py` here with Python 3.10+
and the pinned Lean toolchain. The script inserts selected expressions from
`zk/noir-query/core/src` into temporary Lean files and checks the proofs
with warnings treated as errors. This keeps the standard build independent
of Python and avoids maintaining a second copy of the comparison dispatch.

`Date.lean.in` checks the five comparison opcodes, operand directions and
inclusive bounds from `expr_compare.nr` against natural order for all pairs
of 64-bit keys. Assume the same temporal tag and class, valid bound inputs,
no error or capacity refusal and ordinary unsigned ordering of bounded fields.
This starts after key construction. It does not verify lexical conversion,
timezone normalization, class selection, error handling or the Noir compiler.
The narrow text translator assumes the current source syntax and control
flow. Review its matches when editing the circuit. Research grade, unaudited.

`Optional.lean.in` uses gates from `ops_closed_negation.nr`. The induction
in `scan_eq` carries the incoming matched bit through arbitrary right slots.
It identifies the emitted list with all passing extensions followed by one
fallback exactly when a live left occurrence has no match. `check_iff` lifts
this to the existing canonical bag check. `minus_spec` and `semi_spec` use
a fold invariant to distinguish a shared-domain match from compatibility
alone, including for an empty right side and either semi-join polarity.

Only the Boolean expressions are extracted here. Loop order, append wiring,
left projection, condition evaluation (an absent condition means true),
schema alignment, compatibility, shared domain and canonicalization are
modeled or assumed. Slot flags stand for length tests. The right input must
already be complete. These proofs do not establish completeness from the
dataset, cover correlated evaluation or verify generated constraints.
All four reported theorems use `propext`, `Classical.choice` and `Quot.sound`.

#### Generated date fixture

After the build, run `python3 -B date_fixture.py` here with Python 3.11+
and the repository Rust toolchain. This uses the existing `assure_generated`
example to lower ten supplied-cell queries and generate Noir and witness TOML.
All five comparisons use both the Unix epoch and 2024 leap day as pivots.
Lean checks the complete packed keys against Python Gregorian day offsets
and the prefix and scale from `temporal_payload_for_class`. It applies
the extracted comparison with the generated parameter and opcode to the
scan rows and checks the filtered list in order. The adapter also checks
the public projection by term identity, since it omits comparison keys.

These are finite positive checks for timezone-free `xsd:date`. They rely on
the adapter's term dictionary and current generated syntax. They do not
execute Noir, authenticate credentials or prove the calendar conversion
for other dates. Generated data stays local and outside the source tree.
