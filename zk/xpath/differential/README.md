<!-- [SONNET-4.6] sq-3x7dl.14.2: internal-stub README for a publish=false standalone harness. -->

# sparq-xpath-differential

PROOF **M1** (`sq-3x7dl.14.2`): differential harness for the `noir_XPath` circuit
primitives, using **sparq's own trusted Rust SPARQL/XSD scalar evaluator** as the oracle.

The `noir_XPath` source is **not in this repo** — it was externalized to the
[`sparq-org/noir_XPath`](https://github.com/sparq-org/noir_XPath) face repo
(`sq-5reoy` / #1599). This harness is the **oracle half**: it lives where the trusted Rust
evaluator lives, generates a Noir test file pinning that evaluator's answers, and
`scripts/run_differential_harness.sh` compiles that file against the pinned released face
repo.

## What it checks

For every sampled input, the Noir function output **must equal** the Rust XSD-evaluator
output — over a unicode-aware corpus that deliberately re-covers the edges the W3C qt3
corpus lacks:

| Primitive | Edge coverage |
| --- | --- |
| `fn:string-length` (STRLEN) | multibyte (2/3/4-byte), combining marks, astral, NUL-padded buffers |
| `fn:starts-with` / `ends-with` / `contains` | multibyte needles, empty needle, NUL-padded needle *and* haystack |
| `fn:substring` (SUBSTR) | `start < 1` window, zero length, length past the end, start past the end |
| `fn:substring` over multibyte | 2/3/4-byte codepoints, combining mark, astral, NUL-padded multibyte buffer — via the `sq-hjvte` codepoint→byte boundary conversion |
| `op:numeric-divide` | **non-exact** quotients (`1 div 3`, `100 div 7`) and sign combinations, plus the `idiv` de-aliasing control |
| mixed `xs:integer` ↔ `xs:double` compare | integers **outside `[-128, 127]`**, `2^53 + 1`, both ends of `i64`, NaN (several bit patterns), both zeros, both infinities, the smallest double above zero |
| mixed `xs:integer` ↔ `xs:float` compare | the same, with the rounding of integers beyond `2^24`, ties to even, and an integer that ends at another float if it is rounded to a double first |
| mixed `xs:float` ↔ `xs:double` compare | exact promotion, subnormal floats, the largest float, NaN, zeros, infinities |
| `xs:double` and `xs:float` arithmetic and order, `fn:abs`, `fn:ceiling`, `fn:floor`, `fn:round`, `xs:double` → `xs:float` | overflow, subnormal numbers, NaN, both zeros and infinities, ties toward `+∞` and the numbers next to them |
| `xs:integer` arithmetic and order | both signs, both ends of `i64` |
| `xs:integer(xs:double)`, `xs:integer(xs:float)` | truncation toward zero, negatives, `2^53`, the largest float below `2^63` |
| `xs:boolean` order and logic, casts to and from strings | leading zeros, signs, ill-formed strings, both ends of `i64` |
| order of strings and `xs:anyURI` | multibyte, an order that differs from UTF-16, NUL-padded buffers |
| `fn:upper-case`, `fn:lower-case` | the characters next to the letters of ASCII |
| `fn:concat`, `fn:substring-before`, `fn:substring-after`, `fn:normalize-space`, `fn:encode-for-uri` | multibyte, empty operands, needles that are longer than the string or overlap |
| literal patterns of `fn:matches` and `fn:replace` | with and without the flag `i`, at the start, as a whole, overlapping matches |
| `LANGMATCHES` | case, subtags, `*`, no tag |
| `SHA256`, `SHA384`, `SHA512` | nothing, multibyte, two blocks |
| `xs:dateTime` | **pre-1970** (negative epoch) component extraction + epoch-straddling ordering |
| `xs:dateTime`, `xs:date`, `xs:time` | order, equality, difference and every part, over different time zones; leap days, the end of a year, one microsecond, a day that differs between two zones |
| dates and times ± durations | leap days, the last day of a month, the end of a year, past midnight; months are counted on the clock of the time zone |
| `fn:adjust-*-to-timezone` | zones from `-14:00` to `+14:00`, over the end of a day, a month and a year |
| `xs:dayTimeDuration`, `xs:yearMonthDuration` | order, sum, difference, negation, times and divided by an integer, both signs and zero |
| `fn:sum`, `fn:avg` (whole numbers), `fn:distinct-values` (how many) over integers | the empty sequence, sums that pass both ends of `i64`, arrays with values behind the given length |
| `fn:min` / `fn:max` over integers | the **empty** sequence, groups on one side of zero, both ends of `i64`, arrays with values behind the given length |
| duration ÷ duration | ratios that are **not integers**, negative and zero durations, both subtypes |

Those are the cases the correctness beads `sq-3x7dl.4` to `sq-3x7dl.9` fixed, so the harness
doubles as their **regression oracle**.

## Two cross-checks, and what happens when they fire

No expected value is hand-written; each is read back from a real `BIND(<expr> AS ?out)`, or
from an aggregate query. The floating point and substring answers are then cross-checked, and a
mismatch **aborts generation**. The other answers (integers, strings, dates, times, durations,
aggregates) rest on sparq-engine alone.

- **IEEE** — every `xs:double` and `xs:float` value is recomputed with native Rust and compared
  bit-for-bit, so a lossy serialization can never pin a wrong bit pattern. Every mixed
  comparison and every cast is recomputed too.
- **F&O** — every `fn:substring` answer is recomputed against an explicit XPath F&O 3.1
  §5.4.3 `fn:substring` window reference.

That F&O window reference is itself only as good as the person who wrote it, and it lives
in this repository next to the oracle it checks — two in-repo references agreeing is weaker
evidence than it looks. So a **third, out-of-repo** reference gates it in the harness's own
unit tests: **CPython string slicing**. Python's `str` is a sequence of CODEPOINTS, so
`s[start-1 : start+length-1]` (both ends floored at 0) is an independent statement of the
same window, and every substring case the generator emits — ASCII and multibyte — is
checked against it (`fo_substring_agrees_with_cpython_slicing`). A disagreement **fails**.
If `python3` is not installed the check reports loudly that it verified nothing and skips,
rather than passing quietly.

Where sparq's evaluator disagrees with a cross-check, generation **aborts**: the engine's
answer is never pinned into the circuit's tests. The harness found two such engine bugs,
`SUBSTR` with `start < 1` (the engine shifted the window instead of keeping it) and `ROUND`
losing the sign of a negative zero; both were fixed in sparq-engine (#4275, #4276), so every
row is oracle-derived and also matches the F&O reference.

Two unit tests keep those edges covered: one asserts no assertion is ever emitted commented
out and that `substring("12345", 0, 3)` and `round_double(-0.5)` in particular reach the
circuit live with their F&O values; the other asserts the oracle itself still agrees with
F&O on both.

**Three groups of rows have another reference**, and the generated file says so:

- `numeric_divide_int` (`idiv`), for which SPARQL has no operator: Rust integer division.
- The ratio of two durations. SPARQL returns a decimal and `noir_XPath` a double, so the oracle
  divides the two lengths as doubles. The decimal is compared with that double.
- `substring_still_counts_bytes` and `known_differences`, which are guards and not comparisons;
  see the limits below.

Arithmetic on dates, times and durations is
[SEP-0002](https://github.com/w3c/sparql-dev/blob/main/SEP/SEP-0002/sep-0002.md), so the harness
builds sparq-engine with its feature `sep-0002`.

## Self-test: every test function runs a circuit and can fail

A green `nargo test` means something only if each test function runs `noir_XPath` as a circuit
and would notice a wrong answer. The driver script checks both, with one compile each for all
test functions together, and judges every test function by itself.

- **It can fail.** `--inject-fault` writes the same file with one wrong expected value in every
  test function. `--check-fault-run` reads the JSON events of `nargo test`: every test has to
  fail, and at its wrong value. The exit status alone would say only that *some* test failed.
- **It is a circuit.** With literals as inputs the compiler works out the whole call, and the
  circuit is left without a constraint. Such a test still fails on a wrong value, so the first
  check can't see it. The generated file therefore passes every value through `input`, which
  makes it a witness. `--circuit` writes the tests as one program, and `--check-circuit` reads
  `nargo info` on it: a test function with fewer opcodes than assertions is reported.

Unit tests of the generator cover both checks with made-up output of nargo, and pin that every
test function has a fault site and that no literal reaches a call directly.

## TCB — stated honestly

This is **VERIFICATION, not proof**. Three things are trusted and unproven:

1. **The sparq Rust XSD evaluator.** It is the repo's reference semantics, *not* an audited
   or proven-correct implementation. The harness has already found two divergences from
   XPath F&O (fixed, above); there may be more that the corpus does not reach.
2. **The SAMPLE.** Coverage is hand-picked edge cases, not exhaustive. A wrong answer on an
   unsampled input is not caught. (Exhaustive coverage is milestone **M2**, and only for
   unary binary32 ops.)
3. **The Noir → ACIR → Barretenberg lowering.** `nargo test` solves the ACIR of each test
   function with the inputs as witnesses, so it covers witness generation and the ACIR
   constraints for those witnesses. It does not show that a circuit rejects every wrong
   witness, and no proof is made: nothing below ACIR is covered.

**Known scope limit — `fn:substring` position units (`sq-hjvte`).** `noir_XPath`'s
`substring` indexes **byte** positions in the logical content (its own documented caveat)
while SPARQL `SUBSTR` / `fn:substring` index **codepoints** — and `string_length` counts
codepoints too since `sq-3x7dl.6`, so `substring(s, i, string_length(s))` is **wrong** for
multibyte `s`. The two units coincide on single-byte content and only there. Both regimes
are now sampled, in two separate generated test functions:

- `differential_oracle_substring` — **ASCII**, positions passed to the circuit
  **verbatim**. Only here does the primitive receive an un-normalized window, so this is
  what holds it to the F&O window arithmetic itself (the `start < 1` length-budget rule).
- `differential_oracle_substring_multibyte` — **multibyte**, with each **codepoint** window
  converted to the equivalent **byte** window by the generator before the call
  (`codepoint_window_to_byte_window`). The expected value is still the codepoint answer, so
  these rows hold the byte-positional primitive to `fn:substring` on content where the two
  units disagree. That catches a byte window landing mid-codepoint, a truncated
  continuation byte, and a logical-length (NUL) scan that misreads a `>= 0x80` byte.

The conversion is pinned to `fo_substring` by an exhaustive small-input sweep, and is
mutation-checked (corrupting it reds
`codepoint_window_to_byte_window_reproduces_the_fo_window`; corrupting the F&O reference
reds the CPython cross-check).

**What this does NOT claim.** The conversion runs on the **host**, which needs the string's
bytes. It does **not** make the in-circuit primitive codepoint-positional: for a **private
(witness)** string the conversion has to happen in-circuit, and that remains open as
`sq-hjvte` against the `sparq-org/noir_XPath` face repo. Until it lands, a caller composing
`substring` with `string_length` on a private multibyte string is still wrong. The sibling
position-unit question for `index_of` is `sq-3x7dl.12` and is not sampled here at all.
`substring_before` and `substring_after` return text and no position, so they have no such
question.

**The conversion has two guards (#5347).** It is dead weight once `noir_XPath` can count
codepoints itself. `substring_still_counts_bytes` fails when `substring` changes its unit, and
the driver script stops at any substring function in the exports of `noir_XPath` that the
harness does not know. Then call the new primitive from the multibyte rows and drop the
conversion.

**Known differences.** In a few places `noir_XPath` v0.3.1 gives
another answer than SPARQL and XPath. The test function `known_differences` pins its answers of
today and fails when one changes, so that a repair is noticed. The rows and reasons are in
`DIFFERENCES` in `src/temporal.rs` and `src/values.rs`:

- `datetime_add_duration` and `datetime_subtract_duration` return the right instant in UTC. The
  time zone of the dateTime is lost, and with it the hour that `HOURS` reads.
- The calendar is off by one on many days before `0000-03-01`.
- `gyear_equal` passes over the time zone.
- `ym_duration_divide` cuts off half a month, which XPath rounds up.
- `upper_case`, `lower_case` and the flag `i` of a pattern change only the letters of ASCII.
- `lang_matches` says no to `LANGMATCHES("", "")`: a string without a language tag, and the range
  that asks for it.
- `matches_literal` finds nothing if the buffer of the pattern is larger than that of the string.
- `string_to_integer` and `string_to_boolean` refuse spaces around the value, and
  `fn_number_from_string` accepts two signs.

**Not compared.** Circuits whose function SPARQL does not have: most sequence functions,
`fn:translate`, `fn:tokenize`, `fn:string-to-codepoints`, `fn:iri-to-uri`, character classes as
patterns, `xs:QName`, JSON and IETF dates. Also not yet: `hexBinary`, `base64Binary`, and
`xs:gYearMonth` and its siblings. `cast_float_to_integer` and `cast_double_to_integer` refuse
what `i64` can't hold, and `normalize_space` stops on a string without any other character than
spaces; no proof exists there, so nothing is compared.

**Known scope limit — time zones.** Every date and time in the corpus has a time zone.
`noir_XPath` takes UTC where there is none, and SPARQL has no such default.

**Known scope limit — aggregates.** `noir_XPath` cuts `fn:avg` to an integer, so only averages
that are whole numbers are sampled. One conformance question about `fn:avg` has been
**decided and recorded**, not implemented: `fn:avg(())` returns the empty sequence per XPath F&O §15.4.4,
while `noir_XPath` rejects fail-closed. The decision is to KEEP the refusal: `avg_int` returns a
bare integer, and refusing can only make a witness unsatisfiable whereas coercing to an in-band
`0` would make a false proposition witnessable. See the `fn:avg(())` bullet in
[`skills/zk-query-proofs/SKILL.md`](../../../skills/zk-query-proofs/SKILL.md) for the full
rationale, the reachability argument, and the condition under which it expires (`sq-jxh15`).

A green run makes **no soundness or privacy claim**. The ZK estate remains research-grade
and **NOT externally audited** (`sq-qhy4`).

## Running it

```sh
bash zk/xpath/scripts/run_differential_harness.sh                # cargo + nargo, full run
bash zk/xpath/scripts/run_differential_harness.sh --generate-only  # cargo only (drift guard)
bash zk/xpath/scripts/run_differential_harness.sh --update-committed  # cargo only (refresh the golden)
```

The committed golden is `zk/xpath/tests/differential_oracle/src/lib.nr`; CI diffs the
generator's output against it, so a corpus or oracle change lands as a reviewable diff.

Point the run at a different `noir_XPath` with `XPATH_GIT` / `XPATH_TAG` / `XPATH_DIRECTORY`,
or at a local checkout with `XPATH_PATH`. Both path forms name the library PACKAGE, not the
repo root: the face repo's root `Nargo.toml` is a `[workspace]`, so the git dep carries
`directory = "xpath"` (default) and `XPATH_PATH` wants `<checkout>/xpath`.

**License:** MIT

The Rust oracle requires the vendored spargebra 0.4.6 fork. Its exact
workspace requirement and this detached workspace's local patch must both remain;
a compatible registry release lacks the VERSION metadata APIs. Other detached
resolution remains intentionally unlocked, as documented in Cargo.toml.
