# Shared evaluation primitives

The engine and reasoners share algorithms through `sparq-substrate`. Keep it independent
of both consumers. Its workspace dependency is `sparq-core`. Enable only the features
you need. The separate `overhead` feature measures the cost of sharing kernels.

- `rows` defines the shared `Row`, `Key` and `Posting` ID tuples.
- `numeric` provides `Num`, `Dec`, `as_numeric`, XSD lexical helpers and arithmetic
  for FILTER, BIND and ORDER BY. Inline accessors and specialize over `i64`, `i128`,
  `f32` and `f64`.
- `join` implements sorted merge, radix hash, index bind and leapfrog trie joins.
  `JoinKeys` describes the key projection and result layout. `Budget` handles cancellation.
  `join::delta` uses an extendable persistent hash table for semi-naive delta joins.
- `compare::compare_terms` defines a single SPARQL ordering for ORDER BY, sorting
  and MIN/MAX fallback. It orders errors and unbound terms before blanks, then IRIs,
  literals and triples. Preserve numeric, typed and temporal comparison, string fallback
  and recursive triple-term ordering. Each consumer implements `CompareTerm`.

Keep all four hot paths monomorphised. Use generic bounds such as `B: Budget`.
Never dispatch through trait objects (`Box<dyn …>` or `&dyn`) per row, key group,
comparison or distinct value. Dynamic dispatch prevents inlining and can regress
the deterministic WebAssembly and storage byte limits.

Add new hot modules to [the dispatch check](../../scripts/check-no-dyn-dispatch.py).
The `no-dyn-dispatch (substrate)` check includes delta joins and ignores comments.
Reserve `// perf-neutrality-allow: <reason>` for a genuinely cold line.
See [the design record](../../research/shared-eval-substrate.md).

## Engine boundary

Keep engine-specific types and optimizations in `sparq-engine`. The engine exposes
`value_str`, `as_num` and `value_compare_strict` through `CompareTerm` for
`compare_values`. The same typed comparison also serves relational operators.
Sharing the ordering algorithm does not move the full value space. Keep these private:

- `Value` enum + `LitKind` literal-family classifier + `value_compare_strict` typed/temporal
  comparison (drives relational ops, ORDER BY, and all value semantics; coupled to oxrdf::Term).
- `Bindings` struct (engine's result binding representation; the join kernels expose Row/Key instead).
- `LocalVocab` interning (engine-specific; reasoners have their own vocab).
- `QueryBudget` thread-local cancellation (engine-specific; reasoners may supply their
  own Budget impl).
- `ScanCmp` pushdown filter logic (engine optimizer detail).
- `service.rs` (SPARQL SERVICE federation).
- Serializers and EXISTS/aggregation (engine executor details).
