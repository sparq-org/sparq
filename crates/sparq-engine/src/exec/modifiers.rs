use super::*;

// ---- Modifiers ----------------------------------------------------------------

pub(super) fn project_bindings(mut b: Bindings, vars: &[Variable]) -> Bindings {
    // A selective filter can leave the entire join allocation live while
    // a sibling subquery runs. Keep ordinary growth slack, but compact
    // buffers less than a quarter full, even for an identity projection.
    if b.rows.capacity() > b.rows.len().saturating_mul(4) {
        b.rows.shrink_to_fit();
    }
    let cols: Vec<Option<usize>> = vars.iter().map(|v| b.col(v)).collect();
    // A join can already emit the requested columns in order. Reuse its
    // rows instead of copying the full fan-out into a second buffer.
    if cols.len() == b.vars.len() && cols.iter().enumerate().all(|(i, c)| *c == Some(i)) {
        return b;
    }
    let recycle = cols.len() == b.vars.len() && cols.len() > Row::new().inline_size();
    #[cfg(feature = "parallel")]
    let projected = try_parallel_project(&mut b.rows, &cols, recycle);
    #[cfg(not(feature = "parallel"))]
    let projected = false;
    if !projected {
        const BLOCK: usize = 256;
        for block in b.rows.chunks_mut(BLOCK) {
            if budget::stop_after(block.len() * cols.len() / 32) {
                // The query ends with an error, and rows of two widths must not get any further.
                b.retain_rows(|_| false);
                break;
            }
            project_block(block, &cols, recycle);
        }
    }
    b.sorted_by = b.sorted_by.filter(|sv| vars.contains(sv));
    b.vars = vars.to_vec();
    b
}

#[cfg(test)]
thread_local! {
    #[cfg(feature = "parallel")]
    pub(super) static PARALLEL_PROJECTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    #[cfg(feature = "dp-planner")]
    pub(super) static NARROW_JOINS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

// Extra synchronous submissions can wait behind unrelated work past a
// deadline or cancellation. Keep the original passes for budgeted queries.
#[cfg(feature = "parallel")]
pub(super) fn extra_rayon_pass_allowed() -> bool {
    !budget::active() && rayon::current_num_threads() > 1
}

#[cfg(feature = "parallel")]
fn try_parallel_project(rows: &mut [Row], cols: &[Option<usize>], recycle: bool) -> bool {
    use rayon::prelude::*;

    if rows.len() < PAR_THRESHOLD || !extra_rayon_pass_allowed() {
        return false;
    }
    #[cfg(test)]
    PARALLEL_PROJECTS.set(PARALLEL_PROJECTS.get() + 1);
    // Each block owns its scratch row. Rewriting disjoint slots in place
    // preserves solution order and the associated blank-node identities.
    rows.par_chunks_mut(2048)
        .for_each(|block| project_block(block, cols, recycle));
    true
}

#[inline]
fn project_block(rows: &mut [Row], cols: &[Option<usize>], recycle: bool) {
    // Read every source cell before overwriting the row (permutations and
    // repeated columns). For wide permutations recycle the previous row's
    // allocation. A narrowing projection should release its excess storage.
    let mut scratch = Row::new();
    for row in rows {
        let cells = cols.iter().map(|c| c.map_or(NO_ID, |i| row[i]));
        if recycle {
            scratch.clear();
            scratch.extend(cells);
            std::mem::swap(row, &mut scratch);
        } else {
            *row = cells.collect();
        }
    }
}

/// Trim private columns before the final join replicates them across
/// matches. Keep every shared key in its original order on both sides.
/// Projection preserves row counts, including duplicate keys.
#[cfg(feature = "dp-planner")]
#[cfg(test)]
pub(super) fn join_projected(left: Bindings, right: Bindings, vars: &[Variable]) -> Bindings {
    join_projected_to(left, right, vars, None)
}

#[cfg(feature = "dp-planner")]
pub(super) fn join_projected_to(
    left: Bindings, right: Bindings, vars: &[Variable], sink: Option<&mut JoinSink>,
) -> Bindings {
    let join_bindings = |l, r| join_bindings_to(l, r, sink);
    let shared = left.vars.iter().filter(|v| right.vars.contains(v)).count();
    // Shared columns appear only once in the combined row.
    let limit = Row::new().inline_size() + shared;
    if left.vars.len() + right.vars.len() <= limit {
        return join_bindings(left, right);
    }
    let keep = |side: &Bindings, other: &Bindings| {
        side.vars
            .iter()
            .filter(|v| vars.contains(v) || other.vars.contains(v))
            .cloned()
            .collect::<Vec<_>>()
    };
    let left_vars = keep(&left, &right);
    let right_vars = keep(&right, &left);
    if left_vars.len() + right_vars.len() > limit {
        return join_bindings(left, right);
    }
    #[cfg(test)]
    NARROW_JOINS.set(NARROW_JOINS.get() + 1);
    // If one projection suffices, avoid rewriting a large probe input
    // whose rows might mostly miss. Never swap the join's input order.
    let left_only = left_vars.len() + right.vars.len() <= limit;
    let right_only = left.vars.len() + right_vars.len() <= limit;
    if left_only && (!right_only || left.rows.len() <= right.rows.len()) {
        return join_bindings(project_bindings(left, &left_vars), right);
    }
    if right_only {
        return join_bindings(left, project_bindings(right, &right_vars));
    }
    join_bindings(
        project_bindings(left, &left_vars),
        project_bindings(right, &right_vars),
    )
}

pub(super) fn distinct_bindings(b: &mut Bindings) {
    // All rows share one width. For narrow solutions the pair is the
    // complete key, including NO_ID for unbound cells. Retain the first
    // occurrence in input order, including its BNODE(str) identity.
    #[cfg(not(target_arch = "wasm32"))]
    if b.vars.len() <= 2 {
        let mut seen = FxHashSet::default();
        b.retain_rows(|r| {
            seen.insert((
                r.first().copied().unwrap_or(NO_ID),
                r.get(1).copied().unwrap_or(NO_ID),
            ))
        });
        return;
    }
    let mut seen = WorkSet::new();
    let cost = budget::rows_for(b.vars.len());
    b.retain_rows(|r| !budget::stop_after(cost) && seen.insert(r.clone()));
}

pub(super) fn slice_bindings(b: &mut Bindings, start: usize, length: Option<usize>) {
    if start > 0 {
        b.rows.drain(0..start.min(b.rows.len()));
    }
    if let Some(l) = length {
        b.rows.truncate(l);
    }
    if let Some(scope) = b.bnode_scope.get_mut() {
        if start > 0 {
            scope.remap(start..start + b.rows.len());
        } else {
            scope.original_rows.truncate(b.rows.len());
        }
    }
}

/// One precomputed ORDER BY key cell. A temporal (dateTime/date) graph term keeps only
/// its CACHED comparison value + id — no term materialised, no per-comparison lexical
/// re-parse (the q09-class fix: ORDER BY dateTime was re-parsing both lexicals on every
/// comparison of the sort). Everything else keeps the identity-preserving `Value`.
pub(super) enum SortCell<'graph> {
    Temp { id: Id, key: ExactTemporal<'graph> },
    /// A numeric GRAPH term: the cached f64 for the fast compare PLUS its dictionary id, so
    /// an f64 TIE can be rechecked EXACTLY from the id's exact lexical — distinct integers
    /// beyond 2^53 / high-precision decimals that share one f64 (the numerics cache stores
    /// only f64, so the fast path alone collapses them). This makes `ORDER BY ?v` over a
    /// numeric column agree with the relational `<` (`cmp_expr`) and MIN/MAX, which already
    /// recheck. sq-rikm7
    Num { f: f64, id: Id },
    /// A named-node (IRI) GRAPH term: the IRI string precomputed once at key-build time,
    /// eliminating per-comparison `term_of` materialisation and `value_str` allocation for
    /// IRI-typed ORDER BY columns (the SP2Bench q11 case: all ?ee values are IRIs, so
    /// every comparison calls into `compare_terms` which allocates the string twice).
    /// `cmp_sort_cells` can then directly compare two `&str` slices — no allocation.
    /// sq-7d3dj.30.2
    Iri(Box<str>),
    /// sq-7d3dj.30.21 — a PLAIN `xsd:string` LITERAL GRAPH term carried as its
    /// DICTIONARY ID only, deferring the value materialisation the eager [`SortCell::Val`] arm
    /// does at construction time (a `reconstruct_ref` `Literal` alloc + a `value_str`
    /// collation-key alloc per input row). Under the `topk-lazy-strkey` feature the top-k
    /// ORDER BY key build emits this instead of `Val{..}` for a plain-string column, so an
    /// ORDER-BY on such a column over N input rows does ZERO key allocation up front (the
    /// SP2Bench q11 residual: only k of the 17663 keyed rows survive). `cmp_sort_cells`
    /// compares two `StrId` cells by their ZERO-COPY `Dict::term_parts` `value` bytes, which is
    /// BYTE-IDENTICAL to comparing the two eager `value_str` keys (a plain string orders by its
    /// `value()` lexical bytes — the sq-7d3dj.30.12 differential test proves it). Cross-kind /
    /// cross-class comparisons use the fixed `String`-kind / `Literal`-class ranks (a plain
    /// string literal is always Literal-class, String-kind), so those arms need no
    /// materialisation either.
    #[cfg(feature = "topk-lazy-strkey")]
    StrId(Id),
    /// Any other key value (a plain / typed / language-tagged literal, a blank node, a
    /// quoted triple term, a computed value, or an unbound / error). Extends the `Iri`
    /// fast-path idea to EVERY `SortCell` kind (bead sq-7d3dj.30.12): the SPARQL
    /// total-order dispatch is HOISTED to cell-CONSTRUCTION time so a heap comparison is
    /// an integer / byte-slice compare, never a per-comparison `lit_kind` +
    /// `is_numeric_dt` + `value_str`-allocation re-derivation.
    ///
    /// - `class` — the [`TermClass`] rank (cross-class compares reduce to `class.cmp`).
    /// - `kind` — the within-Literal [`LiteralKind`] rank (cross-kind compares reduce to
    ///   `kind.cmp`); a fixed filler for non-literal classes (never consulted there).
    /// - `key` — the PRECOMPUTED lexical collation key (`value_str`), present for exactly
    ///   the kinds whose within-kind order IS the lexical `value()` order — the `String`,
    ///   `Lang` and `Other` literal kinds and the `Blank` class (see `cmp_sort_cells`'s
    ///   `(Val, Val)` arm for why this reproduces `compare_terms` exactly there). `None`
    ///   for the VALUE-ordered kinds (numeric exact-tie / boolean / temporal timeline) and
    ///   for triple terms, which keep `v`'s full `compare_values` semantics.
    /// - `v` — retained so a value-ordered same-kind pair (and the triple-term recursion)
    ///   stays byte-identical to `compare_terms`.
    ///
    /// All ranks + the key are taken ONCE, from the very `CompareTerm` observations
    /// `compare_terms` would otherwise recompute on every comparison. sq-7d3dj.30.12
    Val { class: u8, kind: u8, key: Option<Box<str>>, v: Value },
}

/// Builds a `SortCell::Val`, precomputing its `(TermClass, LiteralKind)` collation ranks
/// AND — for the lexically-ordered kinds only — the `value_str` collation key, from the
/// SAME `CompareTerm` observations `compare_terms` reads. So a `Val`↔`Val` comparison is
/// an integer rank compare (cross-class / cross-kind) or a precomputed byte-slice compare
/// (same lexical kind), never a per-comparison `lit_kind` / `is_numeric_dt` /
/// `value_str`-allocation re-derivation. sq-7d3dj.30.12
#[inline]
pub(super) fn sort_cell_val(v: Value) -> SortCell<'static> {
    let class = v.term_class() as u8;
    // Only the literal class consults the kind rank; skip the (cheap but non-trivial)
    // `lit_kind` dispatch entirely for the non-literal classes.
    let kind = if class == TermClass::Literal as u8 { v.literal_kind() as u8 } else { 0 };
    // Precompute the lexical key for EXACTLY the kinds whose within-kind (and, for the
    // literal kinds, same-KIND) order is the `value_str` lexical order — so a same-kind
    // compare is a direct slice compare with NO per-comparison allocation, reproducing
    // `compare_terms`' within-kind result (proven byte-identical by the differential test):
    //   • String / Lang / Other literal kinds — `compare_terms`' `strict_cmp` arm (where it
    //     decides: same-tag / same-other-XSD) yields the SAME `value()` order as its
    //     `value_str` fallback (cross-tag / cross-other-XSD), so the whole kind orders by
    //     `value_str` (`value()`);
    //   • the Blank class — `compare_terms` orders blanks by their `value_str` label.
    // Numeric (exact-tie recheck), Boolean and the temporal kinds are VALUE-ordered, and
    // triple terms recurse — those keep `None` and defer to `compare_values`.
    let key = if class == TermClass::Blank as u8
        || (class == TermClass::Literal as u8
            && (kind == LiteralKind::String as u8
                || kind == LiteralKind::Lang as u8
                || kind == LiteralKind::Other as u8))
    {
        value_str(&v).map(String::into_boxed_str)
    } else {
        None
    };
    SortCell::Val { class, kind, key, v }
}

/// Compares two ORDER BY key cells under the lenient total order, reproducing
/// `compare_values` exactly: two temporals by `ExactTemporal::compare_total` (kind-first, then
/// the timeline order extended over the indeterminate mixed-timezone window — the same
/// definition `compare_values` reaches through `CompareTerm::strict_cmp`); a temporal
/// against any other key materialises the term lazily (rare: only mixed-type columns)
/// and defers to `compare_values` itself.
#[inline]
pub(super) fn cmp_sort_cells(graph: &Graph, local: &LocalVocab, a: &SortCell<'_>, c: &SortCell<'_>) -> Ordering {
    match (a, c) {
        (SortCell::Temp { key: a, .. }, SortCell::Temp { key: b, .. }) => {
            // Keys already borrow validated lexicals; no dictionary lookup,
            // calendar parsing, allocation, or validity assertion occurs here.
            ExactTemporal::compare_total(*a, *b)
        }
        // Two numeric graph terms: f64 fast compare, with the EXACT tie recheck below.
        (SortCell::Num { f: fa, id: ia }, SortCell::Num { f: fb, id: ib }) => {
            cmp_sort_num(graph, *fa, *ia, *fb, *ib)
        }
        (SortCell::Temp { id, .. }, SortCell::Val { v, .. }) => {
            compare_values(&sort_cell_term(graph, local, *id), v).unwrap_or(Ordering::Equal)
        }
        (SortCell::Val { v, .. }, SortCell::Temp { id, .. }) => {
            compare_values(v, &sort_cell_term(graph, local, *id)).unwrap_or(Ordering::Equal)
        }
        // A numeric cell against a temporal or a general Value (a MIXED-type column, cold):
        // reconstruct the pre-change `Val(Num::Double)` representation and defer to the shared
        // `compare_values`, so the mixed-column order stays byte-identical to pre-change — only
        // the same-numeric-column (`Num`, `Num`) arm above adds the exact f64-tie recheck.
        (SortCell::Num { f, .. }, SortCell::Temp { id, .. }) => {
            compare_values(&Value::Num(Num::Double(*f)), &sort_cell_term(graph, local, *id)).unwrap_or(Ordering::Equal)
        }
        (SortCell::Temp { id, .. }, SortCell::Num { f, .. }) => {
            compare_values(&sort_cell_term(graph, local, *id), &Value::Num(Num::Double(*f))).unwrap_or(Ordering::Equal)
        }
        // A stored numeric against a computed value compares the stored term EXACTLY: its
        // cached f64 would collapse a high-precision decimal or a big integer and misorder it
        // against an exact computed key in the same column.
        (SortCell::Num { id, .. }, SortCell::Val { v, .. }) => {
            compare_values(&sort_cell_term(graph, local, *id), v).unwrap_or(Ordering::Equal)
        }
        (SortCell::Val { v, .. }, SortCell::Num { id, .. }) => {
            compare_values(v, &sort_cell_term(graph, local, *id)).unwrap_or(Ordering::Equal)
        }
        // Two IRI sort cells: direct string comparison — no allocation, no term_class
        // dispatch. sq-7d3dj.30.2
        (SortCell::Iri(a), SortCell::Iri(b)) => a.as_ref().cmp(b.as_ref()),
        // IRI against a Num/Temp cell (a MIXED-type column): IRIs are term-class Iri
        // (rank 2 in the SPARQL total order), literals are Literal (rank 3) — so IRIs
        // always sort before any literal, regardless of numeric or temporal subtype.
        (SortCell::Iri(_), SortCell::Num { .. }) => Ordering::Less,
        (SortCell::Num { .. }, SortCell::Iri(_)) => Ordering::Greater,
        (SortCell::Iri(_), SortCell::Temp { .. }) => Ordering::Less,
        (SortCell::Temp { .. }, SortCell::Iri(_)) => Ordering::Greater,
        // IRI against a generic Val: dispatch on the Val variant to determine rank.
        // Val can hold Unbound (rank 0), BlankNode (rank 1), NamedNode/IRI (rank 2),
        // Literal/Num/Bool (rank 3), Triple (rank 4).
        (SortCell::Iri(a), SortCell::Val { v, .. }) => match v {
            Value::Unbound | Value::Error => Ordering::Greater, // IRI after unbound
            Value::Term(Term::BlankNode(_)) => Ordering::Greater, // IRI after blank node
            Value::Term(Term::NamedNode(n)) => a.as_ref().cmp(n.as_str()), // same class
            _ => Ordering::Less, // IRI before literals and triple terms
        },
        (SortCell::Val { v, .. }, SortCell::Iri(a)) => match v {
            Value::Unbound | Value::Error => Ordering::Less,
            Value::Term(Term::BlankNode(_)) => Ordering::Less,
            Value::Term(Term::NamedNode(n)) => n.as_str().cmp(a.as_ref()),
            _ => Ordering::Greater,
        },
        // sq-7d3dj.30.21 — LAZY plain-string-literal cells. `StrId(id)` denotes a
        // plain `xsd:string` literal: TermClass::Literal (rank 3), LiteralKind::String (rank
        // 4), value = the literal's `value` slice (via `Dict::term_parts`). Every arm below
        // reproduces the order the eager `Val{class:3, kind:4, key:Some(value)}` cell would
        // give BYTE-IDENTICALLY, with no per-row `value_str` allocation. The homogeneous
        // `(StrId, StrId)` arm is the hot q11 comparator; the cross-type arms cover a mixed key
        // column (an ORDER BY expression that yields plain strings on some rows and other terms
        // on others).
        #[cfg(feature = "topk-lazy-strkey")]
        (SortCell::StrId(a), SortCell::StrId(b)) => {
            // Same class (Literal) + same kind (String) → lexical value-byte order, exactly
            // the eager `(Some(la), Some(lb)) => la.cmp(lb)` `Val` arm.
            str_id_value(graph, *a).cmp(str_id_value(graph, *b))
        }
        // String literal (Literal-class rank 3) vs an IRI (rank 2): the literal sorts AFTER the
        // IRI — regardless of value.
        #[cfg(feature = "topk-lazy-strkey")]
        (SortCell::StrId(_), SortCell::Iri(_)) => Ordering::Greater,
        #[cfg(feature = "topk-lazy-strkey")]
        (SortCell::Iri(_), SortCell::StrId(_)) => Ordering::Less,
        // String literal (kind String rank 4) vs a numeric (kind Numeric rank 0) or temporal
        // (kind DateTime rank 2 / Date rank 3) — all Literal-class, and String's kind rank is
        // strictly greater than every one of those, so the string sorts AFTER, by kind rank.
        #[cfg(feature = "topk-lazy-strkey")]
        (SortCell::StrId(_), SortCell::Num { .. }) => Ordering::Greater,
        #[cfg(feature = "topk-lazy-strkey")]
        (SortCell::Num { .. }, SortCell::StrId(_)) => Ordering::Less,
        #[cfg(feature = "topk-lazy-strkey")]
        (SortCell::StrId(_), SortCell::Temp { .. }) => Ordering::Greater,
        #[cfg(feature = "topk-lazy-strkey")]
        (SortCell::Temp { .. }, SortCell::StrId(_)) => Ordering::Less,
        // String literal vs a generic Val — mirror the eager `Val` dispatch by the OTHER cell's
        // precomputed class/kind ranks against the fixed (Literal=3, String=4) ranks of a plain
        // string, then compare value bytes for the same-class-same-kind (String) case.
        #[cfg(feature = "topk-lazy-strkey")]
        (SortCell::StrId(a), SortCell::Val { class: cb, kind: kb, key: kb_key, v: cv }) => {
            cmp_strid_val(graph, *a, *cb, *kb, kb_key.as_deref(), cv)
        }
        #[cfg(feature = "topk-lazy-strkey")]
        (SortCell::Val { class: ca, kind: ka, key: ka_key, v: av }, SortCell::StrId(b)) => {
            cmp_strid_val(graph, *b, *ca, *ka, ka_key.as_deref(), av).reverse()
        }
        // Two generic key values: compare the PRECOMPUTED class rank, then (within the
        // literal class) the PRECOMPUTED kind rank — both integer compares, no per-comparison
        // `lit_kind` / `is_numeric_dt` re-derivation. Only when the ranks tie (same class,
        // and same literal kind if literal) do we fall through to `compare_values` for the
        // within-kind value order — which, given equal class+kind, reaches EXACTLY the same
        // within-kind arm `compare_terms` would (the numeric exact-tie recheck, the
        // timeline / strict compare, or the lexical fallback). So the total order is
        // byte-identical to `compare_values(av, cv)`, just with the cross-class / cross-kind
        // dispatch hoisted to construction time. sq-7d3dj.30.12
        (
            SortCell::Val { class: ca, kind: ka, key: ka_key, v: av },
            SortCell::Val { class: cb, kind: kb, key: kb_key, v: cv },
        ) => match ca.cmp(cb) {
            Ordering::Equal => {
                // Same class. Within the literal class, rank by kind first; other classes
                // (blank / IRI / triple / error-or-unbound) have no kind split.
                if *ca == TermClass::Literal as u8 && ka != kb {
                    return ka.cmp(kb);
                }
                // Same class (and same literal kind, if literal). When BOTH cells carry a
                // precomputed lexical key — the `String` / `Lang` / `Other` literal kinds
                // and the `Blank` class — the within-kind order IS the `value_str` (lexical
                // `value()`) order, so compare the precomputed slices directly: no
                // per-comparison `value_str` allocation, no re-dispatch. This is byte-
                // identical to `compare_values(av, cv)` for those kinds (the differential
                // test proves it). Anything else (numeric exact-tie, boolean, temporal,
                // triple, error/unbound) keeps `None` and defers to the shared comparator.
                match (ka_key, kb_key) {
                    (Some(la), Some(lb)) => la.cmp(lb),
                    _ => compare_values(av, cv).unwrap_or(Ordering::Equal),
                }
            }
            ord => ord,
        },
    }
}

/// Compares two numeric ORDER BY sort cells by f64, rechecking EXACTLY on an f64 tie.
/// sq-rikm7: f64 rounding is MONOTONIC, so it only ever collapses distinct
/// numeric values to Equal — so on (and only on) an f64 tie, disambiguate via the ids'
/// exact lexicals (`exact_numeric_lexical` + `cmp_decimal_str`, the SAME exact path the
/// relational `cmp_expr` uses). sq-wjl8i extends the recheck to the MIXED
/// exact/inexact tie: a float/double id has no exact lexical but its VALUE is exactly
/// the tied f64, so the exact side compares against the f64's exact decimal expansion —
/// mirroring `compare_values`' `Num::cmp_total` recheck, so the numeric fast path and
/// the general path order identically. Perf-neutral: the allocations happen only on a
/// tie, never on the fast path.
#[inline]
pub(super) fn cmp_sort_num(graph: &Graph, fa: f64, ia: Id, fb: f64, ib: Id) -> Ordering {
    match fa.partial_cmp(&fb) {
        Some(Ordering::Equal) => {
            // Same dictionary id ⇒ identical value: skip the two lexical allocations.
            // In a numeric ORDER BY column with repeated values this is the common f64
            // tie (a sort compares equal-id rows often). sq-rikm7
            if ia == ib {
                return Ordering::Equal;
            }
            match (graph.exact_numeric_lexical(ia), graph.exact_numeric_lexical(ib)) {
                (Some(la), Some(lb)) => cmp_decimal_str(&la, &lb).unwrap_or(Ordering::Equal),
                (Some(la), None) => cmp_exact_lex_f64(&la, fb),
                (None, Some(lb)) => cmp_exact_lex_f64(&lb, fa).reverse(),
                // Both float/double: the value IS the tied f64 — a true tie.
                (None, None) => Ordering::Equal,
            }
        }
        Some(o) => o,
        // NaN. Unreachable from ORDER BY sort cells today (the numerics cache uses NaN
        // as its "not numeric" sentinel, so a NaN literal never becomes a `SortCell::Num`
        // and routes through `compare_values` instead) — kept in lock-step with the
        // total order's NaN-first rule so the fast path can never diverge. sq-wjl8i
        None => match (fa.is_nan(), fb.is_nan()) {
            (true, false) => Ordering::Less,
            (false, true) => Ordering::Greater,
            _ => Ordering::Equal,
        },
    }
}

/// The mixed exact/inexact leg of the f64-tie recheck: an exact int/decimal LEXICAL
/// against a (finite, non-NaN) f64's exact decimal expansion — string arithmetic
/// throughout, arbitrary precision. An infinite f64 image (a numeric lexical beyond
/// f64's finite range collapsed onto ±INF) bounds every finite exact value directly.
/// sq-wjl8i
#[cold]
pub(crate) fn cmp_exact_lex_f64(lex: &str, f: f64) -> Ordering {
    if f == f64::INFINITY {
        return Ordering::Less;
    }
    if f == f64::NEG_INFINITY {
        return Ordering::Greater;
    }
    match f64_exact_decimal(f) {
        Some(exp) => cmp_decimal_str(lex, &exp).unwrap_or(Ordering::Equal),
        None => Ordering::Equal, // NaN: handled by the caller's NaN rule
    }
}

// sq-2k5py: the lexical-form fallback for temporal sort cells (`cmp_sort_cells_lex`)
// is GONE — `ExactTemporal::compare_total` decides every temporal pair by value now, and a lexical
// fallback inside one temporal kind is exactly the intransitivity this bead removed.

/// Materialises a temporal sort cell's term for the (rare) mixed-type-column
/// comparison against a non-temporal key.
#[cold]
pub(super) fn sort_cell_term(graph: &Graph, local: &LocalVocab, id: Id) -> Value {
    Value::Term(term_of(graph, local, id).expect("sort key id resolves"))
}

/// sq-7d3dj.30.21 — the ZERO-COPY value `&str` of a plain-string-literal dictionary
/// id, borrowed straight from the record store (no allocation). Only called on ids `cell_of`
/// already proved are plain `xsd:string` literals (`Dict::plain_string_value` returned `Some`),
/// so the non-plain-string arm is unreachable; it returns the empty slice as a safe
/// placeholder rather than panic.
#[cfg(feature = "topk-lazy-strkey")]
#[inline]
pub(super) fn str_id_value(graph: &Graph, id: Id) -> &str {
    graph.dict().plain_string_value(id).unwrap_or("")
}

/// sq-7d3dj.30.21 — order a lazy plain-string-literal cell (`StrId(a)`: fixed
/// `TermClass::Literal` rank 3, `LiteralKind::String` rank 4, value = the literal's `value`
/// slice) against an EAGER `Val` cell carrying its own precomputed `(class, kind, key, v)`.
/// This is byte-identical to the `(Val, Val)` arm of [`cmp_sort_cells`] with the string's fixed
/// ranks: compare class ranks first; within the Literal class compare kind ranks; only when
/// BOTH are Literal-class String-kind (the string's kind) do we compare value bytes — the
/// eager String-kind `Val` always carries `key = Some(value_str)` (see `sort_cell_val`), which
/// for a plain string IS the `value()` bytes, so a direct slice compare against
/// `str_id_value(a)` reproduces the eager `(Some, Some) => la.cmp(lb)` order exactly.
#[cfg(feature = "topk-lazy-strkey")]
#[inline]
pub(super) fn cmp_strid_val(graph: &Graph, a: Id, vclass: u8, vkind: u8, vkey: Option<&str>, v: &Value) -> Ordering {
    let str_class = TermClass::Literal as u8;
    let str_kind = LiteralKind::String as u8;
    match str_class.cmp(&vclass) {
        Ordering::Equal => {
            // Both Literal-class. Rank by kind first (String vs the Val's kind).
            if str_kind != vkind {
                return str_kind.cmp(&vkind);
            }
            // Both Literal-class String-kind: value-byte order. A String-kind `Val` always
            // carries a precomputed lexical key; fall back to `value_str` only if (unexpectedly)
            // absent, so the comparison never silently mis-orders.
            match vkey {
                Some(lb) => str_id_value(graph, a).cmp(lb),
                None => match value_str(v) {
                    Some(lb) => str_id_value(graph, a).cmp(lb.as_str()),
                    None => Ordering::Equal,
                },
            }
        }
        ord => ord,
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn string_sample<T>(rows: &[T], mut plain: impl FnMut(&T) -> bool) -> bool {
    let stride = rows.len().div_ceil(8).max(1);
    rows.iter()
        .step_by(stride)
        .chain(rows.last())
        .all(&mut plain)
}

#[cfg(not(target_arch = "wasm32"))]
fn keep_best<K: Ord>(heap: &mut std::collections::BinaryHeap<K>, k: usize, entry: K) {
    if heap.len() < k {
        heap.push(entry);
    } else if heap.peek().is_some_and(|worst| entry < *worst) {
        *heap.peek_mut().expect("full heap") = entry;
    }
}

/// A plain string's lexical bytes are its complete sort key. Retain only
/// the best k borrowed keys, breaking ties by original position even for
/// DESC. Leave the rows untouched on the first non-string or computed ID.
#[cfg(not(target_arch = "wasm32"))]
fn string_top_k<'a, K: Ord>(
    graph: &'a Graph,
    b: &mut Bindings,
    col: usize,
    k: usize,
    key: impl Fn(&'a str) -> K,
) -> Result<bool, String> {
    let string_value = |row: &Row| {
        let id = row[col];
        if id == NO_ID || is_local(id) {
            return None;
        }
        graph.dict().plain_string_value(id)
    };
    // A later UNION arm can change the key type. Sample across the input
    // and always check the tail before allocating a heap. Still check every
    // key below, since an isolated non-string can fall between samples.
    if !string_sample(&b.rows, |row| string_value(row).is_some()) {
        budget::check(0)?;
        return Ok(false);
    }
    #[cfg(test)]
    STRING_HEAP_STARTED.set(true);
    let mut heap = std::collections::BinaryHeap::with_capacity(k);
    for (i, row) in b.rows.iter().enumerate() {
        if i.is_multiple_of(1024) {
            budget::check(0)?;
        }
        let Some(value) = string_value(row) else {
            return Ok(false);
        };
        keep_best(&mut heap, k, (key(value), i));
    }
    reorder_rows(b, heap.into_sorted_vec());
    Ok(true)
}

/// A single open predicate range is already in the ordinary scan's row
/// order. Select on it directly, retaining the same position tiebreaker.
/// Only a strictly losing block can be skipped: none of its entries would
/// change the heap. All other comparisons (including long ties and every
/// replacement) therefore follow the ordinary heap in exactly the same order.
#[cfg(all(feature = "parallel", not(target_arch = "wasm32")))]
pub(super) fn try_string_scan(
    graph: &Graph,
    local: &LocalVocab,
    inner: &GraphPattern,
    order: &[OrderExpression],
    k: usize,
) -> Result<Option<Bindings>, String> {
    use sparq_core::store::Perm;

    let GraphPattern::Bgp { patterns } = inner else {
        return Ok(None);
    };
    let [tp] = patterns.as_slice() else {
        return Ok(None);
    };
    let (TermPattern::Variable(s), NamedNodePattern::NamedNode(_), TermPattern::Variable(o)) =
        (&tp.subject, &tp.predicate, &tp.object)
    else {
        return Ok(None);
    };
    let desc = match order {
        [OrderExpression::Asc(Expression::Variable(v))] if v == o => false,
        [OrderExpression::Desc(Expression::Variable(v))] if v == o => true,
        _ => return Ok(None),
    };
    #[cfg(feature = "zk")]
    if crate::zk::enabled() {
        return Ok(None);
    }
    let store = graph.store();
    if k == 0
        || s == o
        || local.substitute_exists_domains
        || !local.correlation.is_empty()
        || trace::enabled()
        || view::default_is_empty()
        || budget::evaluation_capacity_active()
        || store.is_compressed()
        || !store.has_perm(Perm::Pso)
    {
        return Ok(None);
    }
    budget::check(0)?;
    let (pat, vars, _) = prepare_pattern(graph, tp)?;
    let Some(p) = pat[1] else {
        return Ok(Some(Bindings::unsorted(vec![s.clone(), o.clone()], vec![])));
    };
    if store.has_pending(&pat) {
        return Ok(None);
    }
    let scan = store.scan(&pat);
    let n = scan.rows.len();
    let trial = n >= PAR_THRESHOLD && n > k && scan.perm == Perm::Pso;
    let strings = trial
        && string_sample(&scan.rows, |row| {
            graph.dict().plain_string_value(row[2]).is_some()
        });
    if budget::working_set_limited() && (!strings || budget::keep_ordinary_plan()) {
        return Ok(None);
    }
    if strings {
        let rows = if desc {
            string_rows(
                graph,
                p,
                &scan.rows,
                k,
                std::cmp::Reverse,
                |block, worst| block.compare(worst.0) == Ordering::Less,
            )?
        } else {
            string_rows(
                graph,
                p,
                &scan.rows,
                k,
                std::convert::identity,
                |block, worst| block.compare(worst) == Ordering::Greater,
            )?
        };
        if let Some(rows) = rows {
            #[cfg(test)]
            STRING_HEAP_USED.set(true);
            return Ok(Some(Bindings::unsorted(vec![s.clone(), o.clone()], rows)));
        }
    }
    // Reuse the prepared pattern. An unsampled non-string has already
    // ended the ordinary string trial, so enter general selection directly.
    budget::check(0)?;
    let mut b = scan_to_bindings(
        graph,
        &pat,
        &vars,
        None,
        None,
        None,
        #[cfg(feature = "semijoin-bitmap")]
        None,
    );
    budget::check(0)?;
    if trial {
        order_compiled(
            graph,
            local,
            &mut b,
            &[(desc, CompiledExpr::Var(Some(1)))],
            1,
            Some(k),
        )?;
    } else {
        order_bindings(graph, local, &mut b, order, (k < n).then_some(k))?;
    }
    Ok(Some(b))
}

#[cfg(all(feature = "parallel", not(target_arch = "wasm32")))]
fn string_rows<'a, K: Ord + Copy>(
    graph: &'a Graph,
    predicate: Id,
    rows: &[[Id; 3]],
    k: usize,
    key: impl Fn(&'a str) -> K,
    loses: impl Fn(&sparq_core::store::StringBounds, K) -> bool,
) -> Result<Option<Vec<Row>>, String> {
    let mut heap = std::collections::BinaryHeap::<(K, usize)>::with_capacity(k);
    let complete = graph.scan_string_objects(
        predicate,
        &mut heap,
        |heap, bounds| {
            budget::check_with_width(heap.len(), 2)?;
            Ok::<_, String>(
                heap.len() == k && bounds.is_some_and(|b| loses(b, heap.peek().unwrap().0)),
            )
        },
        |heap, i, v| {
            #[cfg(test)]
            STRING_SCAN_VISITS.set(STRING_SCAN_VISITS.get() + 1);
            keep_best(heap, k, (key(v), i));
        },
    )?;
    // Include the last block, even when a mixed column ends the trial.
    // Each retained position represents the subject and object.
    budget::check_with_width(heap.len(), 2)?;
    Ok(complete.then(|| {
        heap.into_sorted_vec()
            .into_iter()
            .map(|(_, i)| Row::from_slice(&rows[i][1..]))
            .collect()
    }))
}

pub(super) fn reorder_rows<K>(b: &mut Bindings, keyed: Vec<(K, usize)>) {
    if let Some(scope) = b.bnode_scope.get_mut() {
        scope.remap(keyed.iter().map(|(_, i)| *i));
    }
    b.rows = keyed
        .into_iter()
        .map(|(_, i)| std::mem::take(&mut b.rows[i]))
        .collect();
    b.sorted_by = None;
}

fn compile_order(
    exprs: &[OrderExpression],
    b: &Bindings,
    local: &LocalVocab,
) -> Vec<(bool, CompiledExpr)> {
    exprs
        .iter()
        .map(|oe| match oe {
            OrderExpression::Asc(e) => (false, compile_expr(e, b, local)),
            OrderExpression::Desc(e) => (true, compile_expr(e, b, local)),
        })
        .collect()
}

/// Keep the original term for both ORDER BY and extrema.
pub(super) fn canonical_sort_term(v: Value) -> Option<Term> {
    match v {
        Value::Term(term) => Some(term),
        other => value_as_term(&other),
    }
}

/// Evaluate keys before projection, retaining only the projected cells for ties.
pub(super) fn order_canonical(
    graph: &Graph,
    local: &LocalVocab,
    b: &mut Bindings,
    exprs: &[OrderExpression],
    projection: &[Variable],
) -> Result<(), String> {
    let compiled = compile_order(exprs, b, local);
    let keys: Vec<_> = compiled.iter().enumerate().map(|(i, (desc, _))| (i, *desc)).collect();
    let columns: Vec<_> = projection.iter().map(|v| b.col(v)).collect();
    let mut keyed = Vec::with_capacity(b.rows.len());
    for (i, row) in b.rows.iter().enumerate() {
        if i % 1024 == 0 {
            budget::check(0)?;
        }
        let _row = RowIndex::enter(i);
        let mut cells = Vec::with_capacity(keys.len() + columns.len());
        for (_, expr) in &compiled {
            cells.push(canonical_sort_term(eval_compiled(graph, local, b, row, expr)?));
        }
        cells.extend(columns.iter().map(|c| c.and_then(|j| term_of(graph, local, row[j]))));
        keyed.push((cells, i));
    }
    budget::check(0)?;
    keyed.sort_by(|(a, _), (b, _)| {
        crate::canonical::key_order(a, b, &keys).then_with(|| {
            crate::canonical::row_order(&a[keys.len()..], &b[keys.len()..], None)
        })
    });
    budget::check(0)?;
    reorder_rows(b, keyed);
    Ok(())
}

/// Sort or bounded-select the bindings according to `exprs`.
///
/// When `row_budget` is `Some(k)` AND `k < b.rows.len()`, uses bounded selection
/// (quickselect O(n) + sort O(k log k)) instead of a full stable sort O(n log n).
/// The top-k path uses `input_idx` as a tiebreaker to reproduce the stable sort's
/// tie behaviour EXACTLY — byte-identical to `order_bindings(…, None)` + slice
/// `[0..k]` for any k. When `row_budget` is `None` or `k >= n`, uses the full
/// stable sort (unchanged). sq-7d3dj.30.2
///
/// Each ORDER expression is compiled ONCE up front (`compile_expr`) so the
/// Variable → column-index resolution is hoisted out of the per-row loop; both the
/// bounded-selection and full-sort paths share the same `key_of`/`cell_of`, so the
/// hoist and the top-k bound compose without either path re-resolving columns per
/// row. sq-7d3dj.4
pub(super) fn order_bindings(
    graph: &Graph,
    local: &LocalVocab,
    b: &mut Bindings,
    exprs: &[OrderExpression],
    row_budget: Option<usize>,
) -> Result<(), String> {
    let compiled_order = compile_order(exprs, b, local);

    if row_budget == Some(0) {
        b.rows.clear();
        b.sorted_by = None;
        return Ok(());
    }

    #[cfg(not(target_arch = "wasm32"))]
    if let (Some(k), [(desc, CompiledExpr::Var(Some(col)))]) =
        (row_budget, compiled_order.as_slice())
    {
        if k < b.rows.len() && !budget::evaluation_capacity_active() {
            let sorted = if *desc {
                string_top_k(graph, b, *col, k, std::cmp::Reverse)?
            } else {
                string_top_k(graph, b, *col, k, std::convert::identity)?
            };
            if sorted {
                #[cfg(test)]
                STRING_HEAP_USED.set(true);
                return Ok(());
            }
        }
    }

    let keys = exprs.iter().map(|(OrderExpression::Asc(e) | OrderExpression::Desc(e))| e);
    order_compiled(graph, local, b, &compiled_order, budget::rows_for_expressions(keys), row_budget)
}

fn order_compiled(
    graph: &Graph,
    local: &LocalVocab,
    b: &mut Bindings,
    compiled_order: &[(bool, CompiledExpr)],
    cost: usize,
    row_budget: Option<usize>,
) -> Result<(), String> {
    #[cfg(not(target_arch = "wasm32"))]
    if order_keys::try_order_ids(graph, local, b, compiled_order, cost, row_budget)? {
        return Ok(());
    }
    order_general(graph, local, b, compiled_order, cost, row_budget)
}

/// The sort key of a plain variable's value.
pub(super) fn id_sort_cell<'g>(graph: &'g Graph, local: &LocalVocab, id: Id) -> SortCell<'g> {
    if id == NO_ID {
        return sort_cell_val(Value::Unbound);
    }
    if is_local(id) {
        return sort_cell_val(sort_cell_term(graph, local, id));
    }
    if let Some(n) = graph.numeric_value(id) {
        // sq-rikm7: keep the id so an f64 TIE can be rechecked
        // exactly (integers > 2^53 / high-precision decimals sharing one f64).
        return SortCell::Num { f: n, id };
    }
    if let Some(key) = temporal_of_id(graph, id) {
        return SortCell::Temp { id, key };
    }
    // sq-7d3dj.30.21 — LAZY STRING-LITERAL key: a plain `xsd:string`
    // store-literal becomes a zero-allocation `SortCell::StrId(id)` (compared via
    // the literal's ZERO-COPY `Dict::term_parts` `value` bytes) instead of eagerly
    // reconstructing a `Literal` (`term_of`) AND allocating a `value_str` collation
    // key (`sort_cell_val`) for every input row. `plain_string_value` is a single
    // record probe that returns `Some` for EXACTLY the `LiteralKind::String` set
    // (datatype `xsd:string`, no lang tag), so the SPARQL value-order is preserved.
    // The eager `Val{..}` key remains the feature-OFF path (byte-identical order).
    // This targets the SP2Bench q11 residual: N=17663 keyed, k=60 survive.
    #[cfg(feature = "topk-lazy-strkey")]
    if graph.dict().plain_string_value(id).is_some() {
        return SortCell::StrId(id);
    }
    // Neither numeric nor temporal: materialise the term once. For IRI terms,
    // store the IRI string in SortCell::Iri so comparisons are direct &str
    // comparisons with no per-comparison allocation. sq-7d3dj.30.2
    let term = term_of(graph, local, id).expect("bound id resolves");
    if let Term::NamedNode(n) = &term {
        return SortCell::Iri(n.as_str().into());
    }
    sort_cell_val(Value::Term(term))
}

/// The columns to sort by, and whether each is descending. `None` if a key is not one of `vars`.
pub(super) fn sort_columns(
    vars: &[Variable],
    keys: &[OrderExpression],
) -> Option<Vec<(bool, usize)>> {
    let column = |key: &OrderExpression| {
        let (desc, e) = match key {
            OrderExpression::Asc(e) => (false, e),
            OrderExpression::Desc(e) => (true, e),
        };
        let Expression::Variable(v) = e else {
            return None;
        };
        Some((desc, vars.iter().position(|x| x == v)?))
    };
    keys.iter().map(column).collect()
}

/// Compares two rows like [`order_bindings`].
pub(super) fn cmp_columns(
    graph: &Graph,
    local: &LocalVocab,
    columns: &[(bool, usize)],
    a: &Row,
    b: &Row,
) -> Ordering {
    columns.iter().fold(Ordering::Equal, |order, &(desc, c)| {
        order.then_with(|| {
            let order = cmp_ids(graph, local, a[c], b[c]);
            if desc {
                order.reverse()
            } else {
                order
            }
        })
    })
}

fn cmp_ids(graph: &Graph, local: &LocalVocab, a: Id, b: Id) -> Ordering {
    if a == b || (dict::is_inline(a) && dict::is_inline(b)) {
        return a.cmp(&b);
    }
    #[cfg(not(target_arch = "wasm32"))]
    if [a, b]
        .iter()
        .all(|&id| id != NO_ID && !is_local(id) && !dict::is_inline(id))
    {
        let parts = |id| match graph.dict().term_parts(id) {
            dict::TermParts::Iri { prefix, suffix } => Some([prefix.as_bytes(), suffix.as_bytes()]),
            _ => None,
        };
        if let (Some(a), Some(b)) = (parts(a), parts(b)) {
            return order_keys::cmp_joined(a, b);
        }
    }
    cmp_sort_cells(
        graph,
        local,
        &id_sort_cell(graph, local, a),
        &id_sort_cell(graph, local, b),
    )
}

/// Each row counts as `cost` rows while its keys are computed.
pub(super) fn order_general(
    graph: &Graph,
    local: &LocalVocab,
    b: &mut Bindings,
    compiled_order: &[(bool, CompiledExpr)],
    cost: usize,
    row_budget: Option<usize>,
) -> Result<(), String> {
    let n = b.rows.len();
    // The sort key cell for one compiled ORDER expression of one row. Numeric keys use the
    // numerics cache; temporal keys borrow prevalidated exact cache entries. IRI
    // terms precompute the IRI string once (SortCell::Iri) — eliminating per-comparison
    // term_of materialisation + value_str allocation for IRI ORDER BY columns; other
    // expressions fall back to identity-preserving evaluation. The plain-variable case is
    // unpacked here so the column lookup and the cache probes happen exactly once per row
    // (column index was pre-resolved above). sq-7d3dj.4 / sq-7d3dj.30.2 (Iri).
    // Adds the counted bytes of a computed key to `kept`.
    let cell_of = |row: &Row, e: &CompiledExpr, kept: &mut usize| -> Result<SortCell, String> {
        if budget::strict_numeric() {
            return Ok(sort_cell_val(eval_compiled(graph, local, b, row, e)?));
        }
        if let CompiledExpr::Var(Some(c)) = e {
            let id = row[*c];
            if id != NO_ID && !is_local(id) {
                return Ok(id_sort_cell(graph, local, id));
            }
        }
        // A computed key (arithmetic, a BIND-computed local value, any other expression)
        // keeps its EXACT value: an `f64` fast path here collapsed integers beyond 2^53 and
        // high-precision decimals into one tie, kept their input order, and turned an
        // integer/decimal division by zero (a type error, so an unbound key) into infinity.
        // The exact `Value` is ordered by `compare_values`, which already rechecks numeric
        // ties exactly — the same order `cmp_expr` and MIN/MAX give (#3198).
        let value = eval_compiled(graph, local, b, row, e)?;
        // The cell keeps the value and its collation key.
        *kept += 2 * match e {
            CompiledExpr::Var(column) => local.strings.long_bytes(column.map_or(NO_ID, |c| row[c])),
            _ => computed_strings::counted_value(&value),
        };
        Ok(sort_cell_val(value))
    };
    let held = local.strings.mark();
    // Carry the input index with each key so both sorts can gather rows
    // and their BNODE(str) identities in the same order.
    let key_of = |(i, row): (usize, &Row)| -> Result<_, String> {
        budget::check_rows(cost)?;
        let _row = RowIndex::enter(i);
        let mut key = Vec::with_capacity(compiled_order.len());
        for (desc, ce) in compiled_order {
            let mut kept = 0;
            key.push((*desc, cell_of(row, ce, &mut kept)?));
            local.strings.hold_bytes(kept)?;
        }
        Ok((key, i))
    };

    #[cfg(feature = "parallel")]
    let mut keyed: Vec<_> = if n >= PAR_THRESHOLD && !budget::evaluation_capacity_active() {
        use rayon::prelude::*;
        let state = WorkerState::capture();
        let keyed = b
            .rows
            .par_iter()
            .enumerate()
            .map_init(|| state.enter(), |_, entry| key_of(entry))
            .collect::<Result<_, String>>();
        state.finish(keyed)?
    } else {
        b.rows.iter().enumerate().map(key_of).collect::<Result<_, String>>()?
    };
    #[cfg(not(feature = "parallel"))]
    let mut keyed: Vec<_> = b.rows.iter().enumerate().map(key_of).collect::<Result<_, String>>()?;

    let cmp = |a: &(Vec<(bool, SortCell)>, usize), c: &(Vec<(bool, SortCell)>, usize)| {
        for ((desc, av), (_, cv)) in a.0.iter().zip(c.0.iter()) {
            let ord = cmp_sort_cells(graph, local, av, cv);
            let ord = if *desc { ord.reverse() } else { ord };
            if ord != Ordering::Equal {
                return ord;
            }
        }
        Ordering::Equal
    };
    if let Some(k) = row_budget.filter(|&k| k < n) {
        // Partitioning is unstable, so break ties by input position even
        // at the cutoff. LIMIT 0 was handled before key evaluation.
        let total = |a: &_, c: &_| cmp(a, c).then_with(|| a.1.cmp(&c.1));
        keyed.select_nth_unstable_by(k - 1, total);
        keyed.truncate(k);
        keyed.sort_by(total);
    } else {
        // Stable sorting preserves the input order of tied solutions.
        #[cfg(feature = "parallel")]
        if n >= PAR_THRESHOLD && !budget::evaluation_capacity_active() {
            use rayon::prelude::*;
            keyed.par_sort_by(cmp);
        } else {
            keyed.sort_by(cmp);
        }
        #[cfg(not(feature = "parallel"))]
        keyed.sort_by(cmp);
    }

    reorder_rows(b, keyed);
    local.strings.reset(held);
    Ok(())
}

#[cfg(all(test, not(target_arch = "wasm32")))]
thread_local! {
    #[cfg(feature = "parallel")]
    static STRING_SCAN_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static STRING_HEAP_STARTED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static STRING_HEAP_USED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn string_heap_checks_mixed_union_samples_and_unsampled_keys() {
    let mut ttl = String::from(r#"<urn:a> <urn:alias> "alias"@en ; <urn:last> "last" ."#);
    for i in 0..512 {
        ttl.push_str(&format!(r#" <urn:s{i}> <urn:name> "{i}" ."#));
    }
    for i in 0..16 {
        ttl.push_str(&format!(r#" <urn:s{i}> <urn:tagged> "{i}"@en ."#));
    }
    let g = Graph::load_str(&ttl, "turtle").unwrap();
    for (left, right, suffix, starts) in [
        ("name", "alias", "", false),
        ("alias", "name", "", false),
        // Both ends are plain strings, but the middle sample is tagged.
        ("name", "tagged", "UNION { ?s <urn:name> ?v }", false),
        // A final plain string places the tagged key between samples.
        ("name", "alias", "UNION { ?s <urn:last> ?v }", true),
    ] {
        let q = format!(
            "SELECT ?s ?v WHERE {{
                {{ ?s <urn:{left}> ?v }} UNION {{ ?s <urn:{right}> ?v }} {suffix}
            }} ORDER BY DESC(?v)"
        );
        let full = crate::query(&g, &q).unwrap();
        STRING_HEAP_STARTED.set(false);
        STRING_HEAP_USED.set(false);
        let limited = crate::query(&g, &format!("{q} LIMIT 10")).unwrap();
        assert_eq!(limited.rows, full.rows[..10]);
        assert_eq!(STRING_HEAP_STARTED.take(), starts, "{q}");
        assert!(!STRING_HEAP_USED.take(), "{q}");
    }
}

#[cfg(all(feature = "parallel", not(target_arch = "wasm32")))]
#[test]
fn string_blocks_match_stable_slices_and_do_not_retry_a_late_miss() {
    use sparq_core::store::Perm;

    let mut dict = dict::Dict::new();
    let p = dict.intern_iri("urn:p");
    let mixed = dict.intern_iri("urn:mixed");
    let non_string = dict.intern_iri("urn:value");
    let mut triples = Vec::new();
    // Partial final block. The best keys share truncated prefixes, including
    // a split UTF-8 code point and NUL padding. Show ties via the subject.
    let n = 50_037;
    let mut seed = 99_u32;
    for i in 0..n {
        let s = dict.intern_iri(&format!("urn:s{i}"));
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        let value = match i % 709 {
            0 => "".to_string(),
            1 => "\0".to_string(),
            2 => format!("zzzzzzzzzzzzzzzé{}", seed % 3),
            3 => format!("zzzzzzzzzzzzzzzè{}", seed % 3),
            _ => format!("k{}", seed % 1000),
        };
        let v = dict.intern_lit(&value, xsd::STRING.as_str(), None);
        triples.push([s, p, v]);
        triples.push([s, mixed, if i == n - 2 { non_string } else { v }]);
    }
    let mut g = Graph::from_parts(dict, triples);
    let pso = g.store().has_perm(Perm::Pso);
    let live = crate::QueryBudget::cancelled_by(Default::default());
    let check = |g: &Graph, pred: &str, dir: &str, offset, len| {
        let text = format!("SELECT ?s ?v WHERE {{ ?s <urn:{pred}> ?v }} ORDER BY {dir}(?v)");
        let full = crate::query(g, &text).unwrap();
        let q = format!("{text} OFFSET {offset} LIMIT {len}");
        STRING_SCAN_VISITS.take();
        STRING_HEAP_STARTED.take();
        let got = crate::query_with_budget(g, &q, &live).unwrap();
        assert_eq!(got.vars, full.vars);
        assert_eq!(got.rows, full.rows[offset..offset + len], "{q}");
        let visits = STRING_SCAN_VISITS.take();
        if visits != 0 {
            assert!(!STRING_HEAP_STARTED.take(), "repeated the string trial");
        }
        visits
    };
    assert_eq!(check(&g, "p", "DESC", 53, 17), if pso { n } else { 0 });
    for (dir, offset, len) in [("ASC", 60, 70), ("DESC", 75, 25), ("ASC", 0, 1)] {
        let visits = check(&g, "p", dir, offset, len);
        assert_eq!(visits > 0 && visits < n, pso);
    }
    assert_eq!(check(&g, "mixed", "ASC", 0, 3), if pso { n - 2 } else { 0 });
    let q = "SELECT ?s WHERE { ?s <urn:p> ?v } ORDER BY ?v LIMIT 1";
    let limited = crate::QueryBudget {
        max_rows: Some(10),
        ..Default::default()
    };
    let run = || crate::query_with_budget(&g, q, &limited);
    assert!(crate::with_ordinary_plans(run).unwrap_err().contains("max-rows"));
    assert_eq!(STRING_SCAN_VISITS.take(), 0);
    if pso {
        assert_eq!(run().unwrap().rows, crate::query(&g, q).unwrap().rows);
        STRING_SCAN_VISITS.take();
        // Visit every block so a cached bound cannot hide a missed poll.
        let scan = g.store().scan(&[None, Some(p), None]);
        let select = |k, limit: crate::QueryBudget| {
            budget::with_budget(&limit, || {
                string_rows(&g, p, &scan.rows, k, std::convert::identity, |_, _| false)
            })
        };
        // The first block fills the heap. Stop before reading the rest.
        let small = crate::QueryBudget { max_bytes: Some(7), ..Default::default() };
        assert!(select(1, small).unwrap_err().contains("max-bytes"));
        assert!((1..n).contains(&STRING_SCAN_VISITS.take()));
        // With a heap large enough for every row, only the last partial
        // block crosses this cap. Check it before returning the rows.
        let last = crate::QueryBudget { max_rows: Some(n - 1), ..Default::default() };
        assert!(select(n, last).unwrap_err().contains("max-rows"));
        assert_eq!(STRING_SCAN_VISITS.take(), n);

        // A late non-string discards the heap and charges the full scan.
        let mixed = q.replace("urn:p", "urn:mixed");
        assert!(crate::query_with_budget(&g, &mixed, &limited).unwrap_err().contains("max-rows"));
        assert_eq!(STRING_SCAN_VISITS.take(), n - 2);
    }
    g.insert_triple(
        oxrdf::NamedNode::new("urn:extra").unwrap(),
        oxrdf::NamedNode::new("urn:p").unwrap(),
        Literal::new_simple_literal("zzz〜"),
    )
    .unwrap();
    assert!(g.store().has_overlay());
    assert_eq!(check(&g, "p", "DESC", 0, 1), 0);
    g.compact().unwrap();
    assert_eq!(check(&g, "p", "DESC", 0, 1), if pso { n + 1 } else { 0 });
    assert_eq!(check(&g.into_compressed(), "p", "DESC", 0, 3), 0);
}

#[cfg(all(test, feature = "parallel", not(target_arch = "wasm32")))]
mod string_block_mutations {
    use super::*;
    use sparq_core::store::Perm;

    const BEST: usize = PAR_THRESHOLD;

    fn graph(best: usize) -> Graph {
        let mut dict = dict::Dict::new();
        let p = dict.intern_iri("urn:p");
        let triples = (0..=PAR_THRESHOLD)
            .map(|i| {
                let s = dict.intern_iri(&format!("urn:s{i}"));
                let value = match i {
                    0 => "b",
                    _ if i == best => "a",
                    _ => "z",
                };
                [s, p, dict.intern_lit(value, xsd::STRING.as_str(), None)]
            })
            .collect();
        Graph::from_parts(dict, triples)
    }

    fn update(op: &str) -> String {
        format!(r#"{op} DATA {{ <urn:s{BEST}> <urn:p> "a" }}"#)
    }

    fn first(g: &Graph, expected: usize) -> usize {
        let q = "SELECT ?s WHERE { ?s <urn:p> ?v } ORDER BY ?v LIMIT 1";
        let live = crate::QueryBudget::cancelled_by(Default::default());
        STRING_SCAN_VISITS.take();
        let result = crate::query_with_budget(g, q, &live).unwrap();
        let s = oxrdf::NamedNode::new(format!("urn:s{expected}")).unwrap();
        assert_eq!(result.rows, [[Some(Term::NamedNode(s))]]);
        STRING_SCAN_VISITS.take()
    }

    fn check_warm(g: &Graph, best: usize) {
        let visits = first(g, best);
        assert_eq!(
            visits > 0 && visits < g.len(),
            g.store().has_perm(Perm::Pso)
        );
    }

    fn warm(g: &Graph, best: usize) {
        let pso = g.store().has_perm(Perm::Pso);
        assert_eq!(first(g, best), if pso { g.len() } else { 0 });
        check_warm(g, best);
    }

    #[test]
    fn pending_string_scan_only_uses_unchanged_ranges() {
        let g = graph(BEST);
        for (pending, fresh, related) in pending_cases(
            &g,
            r#"<urn:s1> <urn:p> "" ."#,
            &format!(r#"<urn:s{BEST}> <urn:p> "a" ."#),
        ) {
            let q = "SELECT ?s WHERE { ?s <urn:p> ?v } ORDER BY ?v LIMIT 1";
            let expected = crate::query(&fresh, q).unwrap();
            STRING_SCAN_VISITS.take();
            assert_eq!(crate::query(&pending, q).unwrap().rows, expected.rows);
            assert_eq!(
                STRING_SCAN_VISITS.take() > 0,
                !related && g.store().has_perm(Perm::Pso)
            );
        }
    }

    #[test]
    fn deletion_reversal_and_named_replacement_keep_bounds_local() {
        let mut g = graph(BEST);
        warm(&g, BEST);
        let snapshot = g.snapshot();
        warm(&snapshot, BEST);
        crate::update_in_place(&mut g, &update("DELETE")).unwrap();
        assert_eq!(first(&g, 0), 0);
        check_warm(&snapshot, BEST);
        crate::update_in_place(&mut g, &update("INSERT")).unwrap();
        assert!(!g.store().has_overlay());
        check_warm(&g, BEST);

        // Same predicate ID and range length, but the winning block moves.
        let name = Term::NamedNode(oxrdf::NamedNode::new("urn:g").unwrap());
        let mut dataset = Graph::new();
        dataset.add_named(name.clone(), g).unwrap();
        let old = dataset
            .set_named(name.clone(), graph(BEST / 2))
            .unwrap()
            .unwrap();
        warm(dataset.named_graph(&name).unwrap(), BEST / 2);
        check_warm(&old, BEST);
    }

    #[cfg(feature = "txn")]
    #[test]
    fn transaction_commit_and_rollback_preserve_reader_bounds() {
        let manager = crate::txn::TransactionManager::new(graph(BEST));
        let reader = manager.begin_read();
        warm(&reader, BEST);
        for commit in [false, true] {
            let mut tx = manager.begin_write();
            warm(tx.graph(), BEST);
            tx.update(&update("DELETE")).unwrap();
            assert_eq!(first(tx.graph(), 0), 0);
            if commit {
                tx.commit().unwrap();
                assert_eq!(first(&manager.begin_read(), 0), 0);
            } else {
                tx.rollback();
                warm(&manager.begin_read(), BEST);
            }
            check_warm(&reader, BEST);
        }
    }
}

#[cfg(all(feature = "parallel", not(target_arch = "wasm32")))]
#[test]
fn string_slice_prepares_its_input_once() {
    let mut dict = dict::Dict::new();
    let [early, late, mixed, single] =
        ["urn:early", "urn:late", "urn:mixed", "urn:single"].map(|p| dict.intern_iri(p));
    let long = dict.intern_lit(&"z".repeat(300), xsd::STRING.as_str(), None);
    let longer = dict.intern_lit(&"z".repeat(301), xsd::STRING.as_str(), None);
    let number = dict.intern_lit("1", xsd::INTEGER.as_str(), None);
    let losers = [4096, 4097].map(|n| dict.intern_lit(&"a".repeat(n), xsd::STRING.as_str(), None));
    let mut triples = Vec::new();
    for i in 0..60_000 {
        let s = dict.intern_blank(&format!("s{i}"));
        let label = dict.intern_lit(&format!("item{i:05}"), xsd::STRING.as_str(), None);
        // Subject order makes each successive label a better DESC candidate.
        // Each run starts with long, nearly identical losers. A separate
        // heap per partition would needlessly compare them to one another.
        let loser = losers[i % 2];
        let early_value = match i {
            1 => long,
            _ if i % 2048 < 256 => loser,
            _ => label,
        };
        triples.push([s, early, early_value]);
        triples.push([s, single, if i % 2 == 0 { loser } else { label }]);
        triples.push([s, late, if i == 55_000 { long } else { label }]);
        let value = match i {
            0..7_500 => [long, longer][i % 2],
            59_999 => label,
            _ => number,
        };
        triples.push([s, mixed, value]);
    }
    let graph = Graph::from_parts(dict, triples);
    // An interruptible query skips the integer-only index probe.
    let budget = crate::QueryBudget::cancelled_by(Default::default());
    let preparations =
        [("late", 4), ("early", 4), ("mixed", 1), ("single", 1)].map(|(pred, workers)| {
            let pool = rayon::ThreadPoolBuilder::new()
                .num_threads(workers)
                .build()
                .unwrap();
            pool.install(|| {
                let q = format!("SELECT ?v WHERE {{ ?s <urn:{pred}> ?v }} ORDER BY DESC(?v)");
                let full = crate::query_with_budget(&graph, &q, &budget).unwrap();
                PATTERN_PREPARATIONS.take();
                STRING_SCAN_VISITS.take();
                STRING_HEAP_USED.take();
                let actual =
                    crate::query_with_budget(&graph, &format!("{q} LIMIT 100"), &budget).unwrap();
                assert_eq!(actual.rows, full.rows[..100], "{q}");
                assert_eq!(STRING_HEAP_USED.take(), pred != "mixed", "{q}");
                let direct =
                    pred != "mixed" && graph.store().has_perm(sparq_core::store::Perm::Pso);
                assert_eq!(
                    STRING_SCAN_VISITS.take(),
                    if direct { 60_000 } else { 0 },
                    "{q}"
                );
                PATTERN_PREPARATIONS.take()
            })
        });
    assert_eq!(preparations, [1, 1, 1, 1], "late, early, mixed, single");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn string_heap_matches_stable_slices_and_declines_mixed_columns() {
    // Include equal keys on both sides of the cutoff and distinguish them by subject.
    let data = r#"<urn:a> <urn:p> "z" . <urn:b> <urn:p> "" .
        <urn:c> <urn:p> "é" . <urn:d> <urn:p> "10" . <urn:e> <urn:p> "2" .
        <urn:f> <urn:p> "10" . <urn:g> <urn:p> "10" ."#;
    for extra in ["", "1", "<urn:t>", r#""abc"@en"#] {
        let mut ttl = data.to_owned();
        if !extra.is_empty() {
            ttl.push_str(&format!(" <urn:h> <urn:p> {extra} ."));
        }
        let g = Graph::load_str(&ttl, "turtle").unwrap();
        for dir in ["ASC", "DESC"] {
            let q = format!("SELECT ?s WHERE {{ ?s <urn:p> ?v }} ORDER BY {dir}(?v)");
            let full = crate::query(&g, &q).unwrap();
            for (offset, len) in [(0, 1), (1, 2), (3, 2)] {
                STRING_HEAP_USED.set(false);
                let slice = crate::query(&g, &format!("{q} OFFSET {offset} LIMIT {len}")).unwrap();
                assert_eq!(STRING_HEAP_USED.take(), extra.is_empty(), "{q} {extra}");
                assert_eq!(slice.rows, full.rows[offset..offset + len], "{q} {extra}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "dp-planner")]
    #[test]
    fn projected_join_keeps_all_keys_and_duplicate_matches() {
        let vars: Vec<_> = (0..7)
            .map(|i| Variable::new(format!("v{i}")).unwrap())
            .collect();
        let side = |cols: &[usize], values: &[[Id; 4]], sorted: bool| {
            Bindings::new(
                cols.iter().map(|&i| vars[i].clone()).collect(),
                values.iter().map(|row| Row::from_slice(row)).collect(),
                sorted.then(|| vars[0].clone()),
            )
        };
        for (sorted, unbound) in [(true, false), (false, false), (false, true)] {
            // Distinct payloads for the same key expose a change in match
            // order. A near miss agrees on just the primary key.
            let key = if unbound { NO_ID } else { 1 };
            let left = || {
                side(
                    &[0, 1, 2, 3],
                    &[[key, 8, 1, 2], [1, 8, 6, 3], [1, 9, 7, 5], [2, 7, 4, 5]],
                    sorted,
                )
            };
            let right = || {
                side(
                    &[4, 1, 0, 5],
                    &[[9, 8, 1, 6], [5, 8, 1, 3], [9, 7, 1, 7], [3, 7, 2, 8]],
                    sorted,
                )
            };
            for (cols, narrow) in [
                (&[2, 4][..], true),
                (&[4, 2, 6], true),
                (&[1], true),
                (&[2, 3, 4], false),
            ] {
                let selected: Vec<_> = cols.iter().map(|&i| vars[i].clone()).collect();
                let expected = project_bindings(join_bindings(left(), right()), &selected);
                let joined = join_projected(left(), right(), &selected);
                assert_eq!(joined.vars.len() <= Row::new().inline_size(), narrow);
                let actual = project_bindings(joined, &selected);
                assert_eq!(actual.vars, expected.vars);
                assert_eq!(actual.rows, expected.rows);
                assert_eq!(actual.sorted_by, expected.sorted_by);
            }
        }
    }

    #[cfg(feature = "dp-planner")]
    #[test]
    fn projected_join_leaves_the_larger_input_intact_when_one_side_suffices() {
        let vars: Vec<_> = (0..7)
            .map(|i| Variable::new(format!("v{i}")).unwrap())
            .collect();
        let small = || Bindings::unsorted(vars[..4].to_vec(), vec![Row::from_slice(&[1, 2, 3, 4])]);
        let large = || {
            Bindings::unsorted(
                vars[3..].to_vec(),
                vec![
                    Row::from_slice(&[4, 5, 6, 7]),
                    Row::from_slice(&[4, 8, 9, 0]),
                ],
            )
        };
        let selected = &vars[3..4];
        for (left, right) in [(small(), large()), (large(), small())] {
            let joined = join_projected(left, right, selected);
            assert_eq!(joined.vars, large().vars);
            assert_eq!(joined.rows, large().rows);
            assert_eq!(
                project_bindings(joined, selected).rows,
                vec![Row::from_slice(&[4]); 2]
            );
        }
    }

    #[cfg(feature = "parallel")]
    #[test]
    fn parallel_projection_preserves_cells_and_solution_positions() {
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(3)
            .build()
            .unwrap();
        let n = PAR_THRESHOLD + 13;
        let vars: Vec<_> = (0..7)
            .map(|i| Variable::new(format!("v{i}")).unwrap())
            .collect();
        pool.install(|| {
            // Reorder, repeat and omit columns across block boundaries. Include
            // absent variables, unbound values, and rows on both sides of a spill.
            for (width, indices) in [
                (3, &[1, 2][..]),
                (4, &[2, 0, 2, 6]),
                (3, &[]),
                (3, &[2, 1, 0, 6, 0]),
                (6, &[3, 5, 0]),
                (6, &[5, 4, 3, 2, 1, 0]),
            ] {
                let rows: Vec<Row> = (0..n as Id)
                    .map(|i| Row::from_slice(&[i, i % 5, NO_ID, 0, Id::MAX - i, i % 13][..width]))
                    .collect();
                let cols: Vec<_> = indices.iter().map(|&i| (i < width).then_some(i)).collect();
                let projection: Vec<_> = indices.iter().map(|&i| vars[i].clone()).collect();
                let mut serial = rows.clone();
                let recycle = width == indices.len() && width > Row::new().inline_size();
                project_block(&mut serial, &cols, recycle);
                let mut parallel = rows.clone();
                assert!(try_parallel_project(&mut parallel, &cols, recycle));
                assert_eq!(parallel, serial);

                let input_vars = vars[..width].to_vec();
                let mut input = Bindings::new(input_vars, rows, Some(vars[0].clone()));
                let scope = input.bnode_solution(0).0;
                input.bnode_scope.get_mut().unwrap().remap((0..n).rev());
                let buffer = input.rows.as_ptr();
                let output = project_bindings(input, &projection);
                assert_eq!(output.rows.as_ptr(), buffer);
                assert_eq!(output.vars, projection);
                assert_eq!(output.sorted_by.is_some(), indices.contains(&0));
                assert_eq!(output.rows, serial);
                for i in 0..n {
                    assert_eq!(output.bnode_solution(i), (scope, (n - i - 1) as u64));
                }
            }
        });
    }

    #[cfg(feature = "parallel")]
    #[test]
    fn parallel_projection_declines_before_writing() {
        use crate::QueryBudget;

        let free = QueryBudget::unlimited();
        let limited = QueryBudget {
            max_bytes: Some(1 << 24),
            ..free.clone()
        };
        let strict = QueryBudget {
            strict_numeric_capacity: true,
            ..free.clone()
        };
        let cancellable = QueryBudget::cancelled_by(Default::default());
        let vars = [Variable::new("a").unwrap(), Variable::new("b").unwrap()];
        for (workers, n, limits) in [
            (2, PAR_THRESHOLD - 1, &free),
            (1, PAR_THRESHOLD, &free),
            (2, PAR_THRESHOLD, &limited),
            (2, PAR_THRESHOLD, &strict),
            (2, PAR_THRESHOLD, &cancellable),
        ] {
            let pool = rayon::ThreadPoolBuilder::new()
                .num_threads(workers)
                .build()
                .unwrap();
            pool.install(|| {
                budget::with_budget(limits, || {
                    let mut b =
                        Bindings::unsorted(vars.to_vec(), vec![Row::from_slice(&[1, 2]); n]);
                    assert!(!try_parallel_project(&mut b.rows, &[Some(1)], false));
                    assert!(b.rows.iter().all(|r| r.as_slice() == [1, 2]));
                    let out = project_bindings(b, &vars[1..]);
                    assert_eq!(out.rows.len(), n);
                    assert!(out.rows.iter().all(|r| r.as_slice() == [2]));
                })
            });
        }
    }

    #[test]
    fn projection_releases_filtered_rows_before_the_next_subquery() {
        let x = Variable::new("x").unwrap();
        let y = Variable::new("y").unwrap();
        let vars = vec![x.clone(), y.clone()];
        for keep in [0, 1, 8, 255, 256, 512, 1024] {
            for projection in [std::slice::from_ref(&x), vars.as_slice()] {
                let rows = (0..1024).map(|i| Row::from_slice(&[i, i % 2])).collect();
                let mut input = Bindings::new(vars.clone(), rows, Some(x.clone()));
                let scope = input.bnode_solution(0).0;
                input.retain_rows(|row| row[0] >= 1024 - keep);
                let capacity = input.rows.capacity();
                let projected = project_bindings(input, projection);

                assert_eq!(projected.vars, projection);
                assert_eq!(projected.sorted_by.as_ref(), Some(&x));
                assert_eq!(projected.rows.len(), keep as usize);
                for (i, row) in projected.rows.iter().enumerate() {
                    let original = 1024 - keep + i as Id;
                    assert_eq!(row.as_slice(), &[original, original % 2][..projection.len()]);
                    assert_eq!(projected.bnode_solution(i), (scope, u64::from(original)));
                }
                let expected_capacity = if keep < 256 { keep as usize } else { capacity };
                assert_eq!(projected.rows.capacity(), expected_capacity);
            }
        }
    }

    #[test]
    fn projection_reuses_rows_and_distinct_keeps_the_first_solution() {
        // Include repeated, absent and reordered columns, both sides of the
        // compact key cutoff, and rows that spill their inline storage.
        let vars: Vec<_> = (0..6)
            .map(|i| Variable::new(format!("v{i}")).unwrap())
            .collect();
        let rows: Vec<Row> = (0..256)
            .map(|i| Row::from_slice(&[i % 7, i % 3, i % 2, i % 5, NO_ID, u32::MAX - i % 3]))
            .collect();
        for columns in [
            &[][..],
            &[0],
            &[0, 1],
            &[1, 0],
            &[5, 5],
            &[6, 0],
            &[0, 1, 2],
            &[5, 3, 2, 1, 0],
            &[5, 3, 2, 1, 0, 6],
        ] {
            let input = Bindings::new(vars.clone(), rows.clone(), Some(vars[0].clone()));
            let scope_id = input.bnode_solution(0).0;
            let buffer = input.rows.as_ptr();
            let spill = input.rows[0].as_ptr();
            let projection: Vec<_> = columns
                .iter()
                .map(|&i| Variable::new(format!("v{i}")).unwrap())
                .collect();
            let mut b = project_bindings(input, &projection);
            assert_eq!(b.rows.as_ptr(), buffer);
            assert_eq!(b.vars, projection);
            assert_eq!(b.sorted_by.is_some(), columns.contains(&0));
            if columns.len() == vars.len() {
                assert_eq!(b.rows[1].as_ptr(), spill);
            }

            let mut seen = WorkSet::new();
            let mut expected = Vec::new();
            for (i, row) in rows.iter().enumerate() {
                let key: Row = columns
                    .iter()
                    .map(|&c| row.get(c).copied().unwrap_or(NO_ID))
                    .collect();
                assert_eq!(b.rows[i], key);
                if seen.insert(key.clone()) {
                    expected.push((key, (scope_id, i as u64)));
                }
            }
            distinct_bindings(&mut b);
            assert_eq!(b.rows.len(), expected.len());
            for (i, (key, scope)) in expected.iter().enumerate() {
                assert_eq!(&b.rows[i], key);
                assert_eq!(b.bnode_solution(i), *scope);
            }
        }
    }

    #[cfg(all(feature = "parallel", not(target_arch = "wasm32")))]
    #[test]
    fn distinct_preserves_first_positions_across_blocks() {
        let block = usize::from(u16::MAX) + 1;
        let n = block * 2 + 7;
        let vars = [Variable::new("a").unwrap(), Variable::new("b").unwrap()];
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(3)
            .build()
            .unwrap();
        pool.install(|| {
            // Keys repeat within and across blocks. Include a hot unbound
            // key, high IDs, and distinct pairs that agree in just one cell.
            for (width, period) in [(1, 1), (1, block + 1), (2, 97), (2, block - 1), (2, n)] {
                let rows: Vec<Row> = (0..n)
                    .map(|i| {
                        let k = (i % period) as Id;
                        let cells = [
                            if k.is_multiple_of(7) { NO_ID } else { k % 257 },
                            Id::MAX - k / 257,
                        ];
                        Row::from_slice(&cells[..width])
                    })
                    .collect();
                let mut expected = Vec::new();
                let mut seen = WorkSet::new();
                for (i, row) in rows.iter().enumerate() {
                    if seen.insert(row.clone()) {
                        expected.push((row.clone(), (n - i - 1) as u64));
                    }
                }
                let mut b = Bindings::unsorted(vars[..width].to_vec(), rows);
                let scope = b.bnode_solution(0).0;
                b.bnode_scope.get_mut().unwrap().remap((0..n).rev());
                distinct_bindings(&mut b);
                assert_eq!(b.rows.len(), expected.len());
                for (i, (key, original)) in expected.iter().enumerate() {
                    assert_eq!(&b.rows[i], key);
                    assert_eq!(b.bnode_solution(i), (scope, *original));
                }
            }
        });
    }

    #[cfg(all(feature = "parallel", not(target_arch = "wasm32")))]
    #[test]
    fn distinct_across_thresholds_and_budgets() {
        use crate::QueryBudget;

        let vars: Vec<_> = (0..3)
            .map(|i| Variable::new(format!("v{i}")).unwrap())
            .collect();
        let limited = QueryBudget {
            max_rows: Some(PAR_THRESHOLD),
            ..QueryBudget::unlimited()
        };
        let strict = QueryBudget {
            strict_numeric_capacity: true,
            ..QueryBudget::unlimited()
        };
        for (workers, width, n, limits) in [
            (2, 2, PAR_THRESHOLD, QueryBudget::unlimited()),
            (2, 0, PAR_THRESHOLD, QueryBudget::unlimited()),
            (2, 3, PAR_THRESHOLD, QueryBudget::unlimited()),
            (2, 2, PAR_THRESHOLD - 1, QueryBudget::unlimited()),
            (1, 2, PAR_THRESHOLD, QueryBudget::unlimited()),
            (2, 2, PAR_THRESHOLD, limited),
            (2, 2, PAR_THRESHOLD, strict),
        ] {
            let pool = rayon::ThreadPoolBuilder::new()
                .num_threads(workers)
                .build()
                .unwrap();
            pool.install(|| {
                budget::with_budget(&limits, || {
                    let first = Row::from_slice(&[NO_ID, 1, 2][..width]);
                    let last = Row::from_slice(&[NO_ID, 1, 3][..width]);
                    let mut rows = vec![first.clone(); n];
                    rows[n - 1] = last.clone();
                    let mut b = Bindings::unsorted(vars[..width].to_vec(), rows);
                    distinct_bindings(&mut b);
                    let expected = if first == last {
                        vec![first]
                    } else {
                        vec![first, last]
                    };
                    assert_eq!(b.rows, expected);
                })
            });
        }
    }
}
