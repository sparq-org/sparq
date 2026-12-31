# sparq-substrate

**Shared zero-overhead evaluation substrate** for the sparq SPARQL engine and the
reasoners — an **opt-in**, **leaf** crate (epic sq-qonbz) that depends **only** on
`sparq-core`, never on `sparq-engine`. It shares the id-tuple **row/key** vocabulary,
XSD **numeric tower**, **join kernels** and SPARQL **term order** without dependency
cycles or default-feature growth in core/WASM consumers.

Monomorphized consumer traits share these bodies; the engine retains `Value` and relational operators.
See the [substrate design](../../research/shared-eval-substrate.md) for the boundary
and extraction evidence.

## 🚀 Quickstart

Everything is behind **default-off** features — opt into exactly the slice you need:

```toml
[dependencies]
sparq-substrate = { git = "https://github.com/sparq-org/sparq", tag = "v0.1.6", features = ["rows", "numeric", "join", "compare"] }
```

```rust,ignore
// `rows`: the shared id-tuple vocabulary (the engine + reasoners agree on it).
use sparq_substrate::rows::{Id, Row, Key, Posting, inline_id_of_int, is_inline};
let mut row: Row = Row::new();          // SmallVec<[Id; 4]> — inline up to 4 columns
row.extend_from_slice(&[1, 2, 3]);
let int_id: Option<Id> = inline_id_of_int(42); // inline-integer id, no term construction

// `numeric`: the XSD numeric value tower for value-space reasoning / arithmetic.
use sparq_substrate::numeric::{Num, as_numeric};
let lit = oxrdf::Literal::new_typed_literal("0.1", oxrdf::vocab::xsd::DECIMAL);
let n: Option<Num> = as_numeric(&lit);  // exact xsd:decimal (no f64 rounding)
```

## Numeric validity and capacity

`numeric::Num::of_literal` and `as_numeric` use the shared
`sparq_core::numeric_literal_valid` grammar/facets: `"5.0"^^xsd:integer` and
`"1200"^^xsd:byte` are invalid; raw boundary whitespace is invalid too.

The finite tower uses `i64` and `i128` integers, `i128` decimal mantissas and binary floats.
Larger valid literals can return `None` here while validation returns `true`.
`Dec::checked_add` keeps sums exact when they fit at the greater operand scale, including after cancellation.
Validation scans lexicals on decode. Cached values avoid per-row parsing. [Numeric guide](../../skills/substrate/SKILL.md).

## ✨ Features

- **`rows`** — the `SmallVec`-based `Row` (`[Id; 4]`), `Key` (`[Id; 2]`) and `Posting`
  (`[usize; 2]`) aliases over the `sparq-core` dictionary `Id`, plus the re-exported
  inline-integer id helpers (`inline_id_of_int`, `is_inline`, `NO_ID`). These mirror the
  engine's private `exec` aliases byte for byte so the eventual join-kernel move is a pure
  code-move. The aliases are concrete monomorphic types, **not** generic over a `dyn` trait.
- **`numeric`** — the XSD numeric value tower: `Num` (`Int`/`Big`/`Dec`/`Float`/`Double`, XPath
  promotion ranks), `as_numeric` (classifies an `oxrdf::Literal` while keeping the **exact**
  integer / fixed-point `Dec` — a high-precision decimal is not silently flattened to `f64`),
  the arithmetic ops (`binop`/`neg`/`abs`/`ceil`/`floor`/`round`), the two serialisation
  surfaces (`canonical_lexical` — XSD scientific form; `lexical` — the plain form the W3C
  expected-result files use), and the shared lexical helpers (`split_decimal`,
  `parse_xsd_f32`/`parse_xsd_f64`, `fmt_xsd_double`; acceptance is one shared body with the
  core numeric cache, sq-9781x). `Num::f32`/`Dec::f32` are the `xs:float` promotion — ONE
  correctly-rounded conversion, never f64-then-narrow (#3796). `Num::cmp_relational` is the
  XPath relational compare (`<`/`>`; NaN → `None`), vs `cmp_total` (`ORDER BY`). sq-v5evr
- **`join`** — the four id-tuple join kernels over `&[Row]` slices: `merge_join` (sorted, checks completed groups by default, retains only complete groups if `Budget::poll_within_group` enables extra cancellation checks, and asks `Budget::refuses` before it expands a large group of known size),
  `build_table` / `build_partitioned` / `probe_emit` / `probe_gather_indices` / `hash_probe_serial`
  (hash, `JoinTable` type alias backed by `hashbrown::HashMap<Key, Posting, FxBuildHasher>`,
  single-hash probe + batch-reserve), `bind_combine` (indexed groups) / `bind_combine_rows`
  (contiguous row slices; appends rows, preserves duplicates and existing output),
  `lftj_recurse` over `Trie` / `TrieIter` (WCOJ), plus `compatible` / `merge_rows` / `any_unbound`.
  `build_table_from_indices` preserves row indices, order and duplicates. `merge_join_blocks` can drain or stop within a group.
  `probe_matches` borrows postings (empty on a miss). `probe_gather_indices` appends them. `emit_matches` expands a slice in build order.
  `join::delta::DeltaTable` preserves insertion order across OWL-RL Δ⋈full rounds (sq-qonbz.1). Each
  kernel is generic over `JoinKeys` + `Budget`; `JoinKeys` fast-paths the single-column key to a
  direct push (result-identical, sq-4r8uy). Pulls `rustc-hash` + `hashbrown`; implies `rows`.
- **`compare`** — the SPARQL **term total order** `compare_terms` (the engine's `compare_values`):
  the spec-fixed class precedence error/unbound < blank < IRI < literal < triple, then a
  **kind-first** literal order (sq-wjl8i): a fixed `LiteralKind` rank BETWEEN literal kinds
  (numeric < boolean < dateTime < date < string < lang < other — a documented extension where
  the spec leaves cross-kind order undefined), value order only WITHIN a kind — numerics by
  exact rational value (`NaN` totalised FIRST, before `-INF`; an f64 tie rechecked exactly via
  `exact_cmp`, incl. the MIXED int/decimal-vs-float/double tie — `Num::cmp_total` under
  `numeric`), dateTimes by timeline, else lexically — plus the recursive component-wise
  triple-term order. Generic over a tiny `CompareTerm` trait (`term_class`/`literal_kind`/
  `value_str`/`as_f64`/`exact_cmp`/`strict_cmp`/`triple_parts`) the consumer implements for its
  term type — a **monomorphisation seam**, never a `dyn` object. Pure-`std`. The order laws
  (reflexivity, within-class totality, antisymmetry-consistency, transitivity — per kind AND
  across mixed kinds, all NaN INCLUDED incl. the 2^53 collapse) are machine-checked by Kani
  over a model impl — `cargo kani -p sparq-substrate --features compare` (sq-sqtk2.4 + sq-wjl8i).
  Boundaries: they cover the shared ALGORITHM over the bounded model, not the engine's `Value`
  impl, and assume `strict_cmp`'s sq-2k5py TOTALITY contract within the dateTime/date kinds.
- **`xpath-regex`** — `xpath_regex` rewrites XPath's patterns and replacements for the `regex` crate.
- **`overhead`** — the **zero-overhead DELTA harness** (the substrate half of the
  sparq-engine-systems paper §8): `overhead::OverheadReport::run` measures each shared kernel
  against a hand-SPECIALISED pre-extraction equivalent (SAME algorithm + data structure,
  generalisation removed) and emits the house JSON envelope with `substrate.overhead_<kernel>`
  records. It MEASURES the "zero measured marginal overhead" claim; a non-zero delta carries an
  honest `root_cause`. Implies `join`+`numeric`+`compare`. Run: `cargo run -p sparq-substrate
  --example substrate_overhead --features overhead --release -- --json` (`--canonical` on a quiet host).

All features are **off by default**. The crate is `forbid(unsafe_code)`.

### Zero-overhead intent

Every item is monomorphic over `Id = u32` and the concrete numeric tiers — **never**
`Box<dyn>` / `&dyn` / a vtable on a hot path (the `JoinKeys` / `Budget` parameters are
monomorphised, not trait objects). Each item carries `#[inline]`, so cross-crate inlining keeps
the engine's FILTER / BIND / ORDER BY and join hot loops identical to pre-move codegen. The
`overhead` feature **measures** this (`substrate.overhead_<kernel>`); see §8 of the systems paper.

## 📚 Learn more

- `research/shared-eval-substrate.md` — the design record: what is shareable vs
  engine-private, the options considered, and the layered perf-neutrality proof.
- `research/mechanized-proof-program.md` — the proof program of the `compare` (B-1) and merge-join (B-3) Kani harnesses.
- `crates/sparq-core` — the storage substrate this crate's `Id` / dictionary types come from.
- `crates/sparq-engine` — the consumer that keeps its planner private and calls the shared
  numeric + join kernels through a thin `Bindings`-side adapter.

## License

MIT — see the workspace [LICENSE](../../LICENSE).
