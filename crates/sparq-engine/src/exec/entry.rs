use super::*;
use std::borrow::Cow;

pub fn eval_select(graph: &Graph, pattern: &GraphPattern) -> Result<QueryResult, String> {
    eval_select_inner(graph, pattern, None)
}

pub(crate) fn eval_select_inner(
    graph: &Graph,
    pattern: &GraphPattern,
    destination: Option<&Graph>,
) -> Result<QueryResult, String> {
    let mut local = LocalVocab::for_evaluation(graph, destination);
    let bindings = select_bindings(graph, &mut local, pattern, None)?;
    materialise_select(graph, &local, bindings)
}

pub(crate) fn eval_select_with_pattern_source(
    graph: &Graph,
    patterns: &[TriplePattern],
    alternate: (usize, &sparq_core::store::TripleStore),
    input: Option<&GraphPattern>,
) -> Result<QueryResult, String> {
    budget::check(0)?;
    let mut local = LocalVocab::for_dataset(graph);
    let initial = input
        .map(|pattern| eval_modified(graph, &mut local, pattern))
        .transpose()?;
    let mut bindings = eval_bgp_from::<true>(graph, patterns, Some(alternate), initial)?;
    if bindings.rows.is_empty() {
        // The plan can stop before visiting every relation. Recover the full
        // schema from the original patterns, including nested triple terms.
        bindings.vars = input.map(in_scope_vars).unwrap_or_default();
        for pattern in patterns {
            collect_quoted_vars(pattern, &mut bindings.vars);
        }
    }
    budget::check_with_width(bindings.rows.len(), bindings.vars.len())?;
    materialise_select(graph, &local, bindings)
}

fn materialise_select(
    graph: &Graph,
    local: &LocalVocab,
    bindings: Bindings,
) -> Result<QueryResult, String> {
    // Final budget gate: converts a row-capped/timed-out evaluation (including the
    // uninstrumented rayon branches) into the error before the expensive term
    // materialisation below.
    budget::check(bindings.rows.len())?;
    #[cfg(test)]
    materialise_budget_tests::BEFORE_MATERIALISE.with(|hook| hook.take().map(|f| f()));

    // SELECT * exposes only real variables, never synthetic blank-node variables.
    let out_vars: Vec<Variable> = bindings
        .vars
        .iter()
        .filter(|v| !v.as_str().starts_with(BNODE_VAR_PREFIX))
        .cloned()
        .collect();

    let col_of: Vec<Option<usize>> = out_vars.iter().map(|v| bindings.col(v)).collect();
    local.strings.check_output(bindings.rows.iter().map(|row| &row[..]), &col_of)?;
    // Materialise each solution row's terms. This reconstructs an `oxrdf::Term` (an
    // IRI/string allocation) per cell and is the dominant cost of returning a large
    // result — but every row is independent, so do it in parallel on native (the wasm
    // build has no threads and keeps the sequential path). Order is preserved.
    let materialise = |row: &Row| -> Vec<Option<Term>> {
        col_of.iter().map(|c| c.and_then(|i| term_of(graph, local, row[i]))).collect()
    };
    // The gate after materialising turns a deadline or cancellation that falls due during it
    // (the sequential path stops early on one) into the budget error, so a late result is
    // never returned (#4344).
    let sequential = || materialise_budgeted(&bindings.rows, materialise);
    #[cfg(feature = "parallel")]
    let rows: Vec<Vec<Option<Term>>> = if bindings.rows.len() >= PAR_THRESHOLD && !budget::evaluation_capacity_active() {
        use rayon::prelude::*;
        let limits = budget::snapshot();
        // Once a worker sees that the query must stop, the rest of the rows are empty and the
        // gate below fails.
        let stopped = std::sync::OnceLock::new();
        let rows = bindings
            .rows
            .par_iter()
            .enumerate()
            .map(|(i, row)| {
                if i % 1024 == 0 {
                    if let Err(cause) = limits.worker_check(0) {
                        let _ = stopped.set(cause);
                    }
                }
                if stopped.get().is_some() { Vec::new() } else { materialise(row) }
            })
            .collect();
        if let Some(cause) = stopped.into_inner() {
            budget::record_worker_failure(cause);
        }
        rows
    } else {
        sequential()
    };
    #[cfg(not(feature = "parallel"))]
    let rows: Vec<Vec<Option<Term>>> = sequential();
    budget::check(bindings.rows.len())?;
    Ok(QueryResult { vars: out_vars, rows })
}

/// Only the root can prove the BGP has no surrounding slice, filter, VALUES
/// or expression. Recursive modifier and seeded evaluations keep their plans.
pub(super) fn select_bindings(
    graph: &Graph,
    local: &mut LocalVocab,
    pattern: &GraphPattern,
    sink: Option<&mut Sink>,
) -> Result<Bindings, String> {
    // A flat BGP cannot have a predicate FILTER or a seeded UNION.
    #[cfg(feature = "dp-planner")]
    if let GraphPattern::Project { inner, variables } = pattern {
        if let GraphPattern::Bgp { patterns } = inner.as_ref() {
            if patterns.len() >= 3
                // Deadlines and cancellation allow indexed joins. Keep the
                // original intermediates for capacity checks.
                && !budget::evaluation_capacity_active()
                && ordered_reads_allowed(graph)
                && flat_dp_candidate(patterns)
                && bgp_uses_binary(patterns)
                && !budget::ordinary_plan_required()
            {
                // The flat path can still fall back to an ordinary parallel scan.
                budget::check(0)?;
                let mut output = sink.map(|s| JoinSink::new(s, graph, local, patterns, &[]));
                let b = eval_flat_select(
                    graph, patterns, &[], BgpOutput::PlainSelect(variables), output.as_mut(),
                )?;
                budget::check_with_width(b.rows.len(), b.vars.len())?;
                return Ok(project_bindings(b, variables));
            }
        }
    }
    #[cfg(feature = "algebra-rewrite")]
    if let GraphPattern::Project { inner, variables } = pattern {
        if let Some(b) = predicate_bind_filter(graph, inner)? {
            budget::check_with_width(b.rows.len(), b.vars.len())?;
            #[cfg(test)]
            IRI_FILTER_USED.set(true);
            return Ok(project_bindings(b, variables));
        }
    }
    #[cfg(all(feature = "value-join", feature = "dp-planner"))]
    if let Some(b) = filter_probe::try_root(graph, local, pattern, false)? {
        return Ok(b);
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        local.path_groups = path_group::projected(pattern) && path_group::enabled(pattern);
    }
    eval_modifiers(graph, local, pattern, true, sink)
}

#[cfg(all(test, feature = "dp-planner", not(target_arch = "wasm32")))]
fn select_deadline() -> crate::QueryBudget {
    crate::QueryBudget {
        deadline: Some(std::time::Instant::now() + std::time::Duration::from_secs(60)),
        ..Default::default()
    }
}

#[cfg(all(test, feature = "dp-planner", not(target_arch = "wasm32")))]
#[test]
fn empty_range_leaves_wide_projection_to_select() {
    // All terms exist, but the last predicate never has :s as its object.
    let g = Graph::load_str(
        "@prefix : <urn:> . :s :p :t . :t :q :u . :u :r :v .",
        "turtle",
    )
    .unwrap();
    let extra = (0..256).map(|i| format!(" ?v{i}")).collect::<String>();
    let q = crate::PreparedQuery::parse(&format!(
        "PREFIX : <urn:> SELECT ?s{extra} WHERE {{ ?s :p ?t . ?t :q ?u . ?u :r :s }}"
    ))
    .unwrap();
    let spargebra::Query::Select {
        pattern: GraphPattern::Project { inner, variables },
        ..
    } = q.query()
    else {
        panic!()
    };
    let GraphPattern::Bgp { patterns } = inner.as_ref() else {
        panic!()
    };
    let deadline = select_deadline();
    let input = budget::with_budget(&deadline, || {
        eval_flat_select(&g, patterns, &[], BgpOutput::PlainSelect(variables), None)
    })
    .unwrap();
    assert!(input.rows.is_empty());
    assert!(
        input.vars.is_empty(),
        "projection would search these columns"
    );
    let result = crate::query_prepared_with_budget(&g, &q, &deadline).unwrap();
    assert_eq!(&result.vars, variables);
    assert!(result.is_empty());
    assert_eq!(
        crate::count_prepared_with_budget(&g, &q, &deadline).unwrap(),
        0
    );
}

#[cfg(all(
    test,
    feature = "dp-planner",
    feature = "algebra-rewrite",
    feature = "value-join",
    not(target_arch = "wasm32"),
    not(feature = "yannakakis")
))]
#[test]
fn deadline_keeps_single_pattern_scans_and_ask_probes() {
    let g = Graph::load_str(
        "@prefix : <urn:> . :a a :T ; :p :b . :b :p :c . :x :member :a, :b .",
        "turtle",
    )
    .unwrap();
    let deadline = select_deadline();
    let prepare = |q: &str| prepare_without_rewrite(&format!("PREFIX : <urn:> {q}"));
    // A missing term, a missing combination of known terms and a hit.
    for (subject, hit) in [(":missing", false), (":b", false), (":a", true)] {
        let ask = prepare(&format!("ASK {{ {subject} a :T }}"));
        let select = prepare(&format!("SELECT ?t WHERE {{ {subject} a ?t }}"));
        BGP_PREPARATIONS.set(0);
        filter_probe::ROOT_CHECKED.set(false);
        let answer = crate::ask_prepared_with_budget(&g, &ask, &deadline).unwrap();
        assert_eq!(answer, hit, "{subject}");
        let json = crate::query_json_prepared_with_budget(&g, &select, &deadline).unwrap();
        let result: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(result["head"]["vars"], serde_json::json!(["t"]));
        let expected = if hit {
            serde_json::json!([{"t": {"type": "uri", "value": "urn:T"}}])
        } else {
            serde_json::json!([])
        };
        assert_eq!(result["results"]["bindings"], expected, "{subject}");
        // The index count and direct JSON scan need no join preparation.
        assert_eq!(BGP_PREPARATIONS.take(), 0, "{subject}");
        assert!(!filter_probe::ROOT_CHECKED.take(), "{subject}");
    }

    let union = prepare(
        "ASK { ?s a :T ; :p :b .
           { ?x :member ?s, ?o . ?o a ?t FILTER(?o != ?s) } UNION
           { ?x :member ?s, ?o . ?o :p ?v FILTER(?o != ?s) } }",
    );
    assert!(crate::ask_prepared_with_budget(&g, &union, &deadline).unwrap());
    assert!(filter_probe::ROOT_CHECKED.take());
    assert_eq!(BGP_PREPARATIONS.take(), 3, "prefix and both arms");
}

#[cfg(all(test, feature = "dp-planner"))]
#[test]
fn cancelled_merge_stops_before_projection() {
    let mut ttl = String::from("@prefix : <http://ex/> . :a :r :warm, :hot .\n");
    // Complete one group before the larger product. Merge polls report
    // completed groups even while expanding the next group.
    for i in 0..32 {
        ttl.push_str(&format!(":x{i} :p :warm . :y{i} :q :warm .\n"));
    }
    for i in 0..128 {
        ttl.push_str(&format!(":x{i} :p :hot . :y{i} :q :hot . :a :r :k{i} .\n"));
    }
    let g = Graph::load_str(&ttl, "turtle").unwrap();
    let q = crate::PreparedQuery::parse(
        "PREFIX : <http://ex/> SELECT ?x ?y ?k WHERE { ?x :p ?k . ?y :q ?k . :a :r ?k }",
    )
    .unwrap();
    let spargebra::Query::Select { pattern, .. } = q.query() else {
        unreachable!()
    };
    let run = || select_bindings(&g, &mut LocalVocab::for_dataset(&g), pattern, None);
    // Only the final merge can reach this range. Exercise the binding
    // boundary directly so the materialiser's final check cannot mask it.
    let result = bind_join_run_grouping::cancel_at(1024..2048, 0, |b| budget::with_budget(b, run));
    assert_eq!(
        result.err().as_deref(),
        Some("query budget exceeded (cancelled)")
    );
    // The same plan with the flag left clear must preserve merge order.
    let live = crate::QueryBudget::cancelled_by(Default::default());
    let projected = budget::with_budget(&live, run).unwrap();
    assert_eq!(projected.sorted_by, Some(Variable::new("k").unwrap()));
    assert_eq!(projected.rows.len(), 32 * 32 + 128 * 128);
    assert!(projected.rows.iter().all(|row| row.len() == 3));
}

/// Join a one-column subject range with an all-variable pattern whose
/// predicate is fixed by an IRI equality. Keep the predicate column.
#[cfg(feature = "algebra-rewrite")]
fn predicate_bind_filter(graph: &Graph, inner: &GraphPattern) -> Result<Option<Bindings>, String> {
    let GraphPattern::Filter { expr, inner } = inner else {
        return Ok(None);
    };
    let GraphPattern::Bgp { patterns } = inner.as_ref() else {
        return Ok(None);
    };
    let Some((var, iri)) = crate::rewrite::as_iri_equality(expr) else {
        return Ok(None);
    };
    if patterns.len() != 2
        || cfg!(feature = "yannakakis")
        || trace::enabled()
        || view::default_is_empty()
        || !filter_reordering_allowed()
        || !ordered_reads_allowed(graph)
    {
        return Ok(None);
    }
    // Decline other shapes before resolving constants or estimating index ranges.
    let Some(i) = patterns
        .iter()
        .position(|p| pattern_var_pos(p, var) == Some(1))
    else {
        return Ok(None);
    };
    let seed = 1 - i;
    let (anchor, lookup) = (&patterns[seed], &patterns[i]);
    if !matches!(lookup.subject, TermPattern::Variable(_))
        || !matches!(lookup.object, TermPattern::Variable(_))
        || has_intra_triple_repeated_var(lookup)
        || anchor.subject != lookup.subject
        || !matches!(anchor.predicate, NamedNodePattern::NamedNode(_))
        || !matches!(
            anchor.object,
            TermPattern::NamedNode(_) | TermPattern::Literal(_)
        )
    {
        return Ok(None);
    }
    budget::check(0)?;
    let prepared = prepare_bgp(graph, patterns)?;
    if prepared[seed].est == 0 {
        return Ok(Some(Bindings::unsorted(collect_vars(patterns), vec![])));
    }
    if goo_seed(&prepared) != seed
        || !prepared[i].prefer_bind(prepared[seed].est)
        || budget::keep_ordinary_plan()
    {
        return Ok(None);
    }
    let id = graph.id_of(&Term::NamedNode(iri.clone())).unwrap_or(NO_ID);
    let store = graph.store();
    let scan_limit = prepared[seed].est.saturating_mul(BIND_PROBE_COST);
    // The grouped bind join opens its own predicate range. Decline common
    // predicates from the stored count before touching that index. Check
    // the actual range below too, since statistics are only a planning hint.
    // On a compressed store that join decodes a block for every subject.
    let least = if store.is_compressed() {
        sparq_core::compress::BLOCK
    } else {
        CAPPED_SEED_BLOCK
    };
    if prepared[seed].est >= least
        && store
            .pred_stat(id)
            .is_none_or(|stat| stat.count <= scan_limit)
    {
        if let Some(rows) = seek_predicate(graph, id, &prepared[seed], scan_limit)? {
            let vars = collect_vars(std::slice::from_ref(lookup));
            return Ok(Some(Bindings::unsorted(vars, rows)));
        }
    }
    let mut filters = [None; 2];
    filters[i] = Some((1, ScanCmp::Predicate(id)));
    eval_bgp_binary(graph, patterns, &filters).map(Some)
}

/// Seek the filtered predicate's subjects in the unique anchor range. Both
/// scans are subject-ordered. Keep their buffers off the ordinary SELECT path.
#[cfg(feature = "algebra-rewrite")]
#[inline(never)]
fn seek_predicate(
    graph: &Graph,
    id: Id,
    anchor: &Prepared,
    scan_limit: usize,
) -> Result<Option<Vec<Row>>, String> {
    use sparq_core::store::Perm;
    let pattern = [None, Some(id), None];
    if graph.store().estimate(&pattern) > scan_limit {
        return Ok(None);
    }
    let Some(matches) = graph.store().scan_perm(&pattern, Perm::Pso) else {
        return Ok(None);
    };
    #[cfg(test)]
    bind_join_run_grouping::observe_scan(matches.perm);
    let subjects = graph.store().scan(&anchor.id_pat);
    let mut rest = subjects.rows.as_ref();
    let mut rows = Vec::new();
    'blocks: for block in matches.rows.chunks(1024) {
        budget::check_with_width(rows.len(), 3)?;
        #[cfg(all(
            feature = "dp-planner",
            feature = "parallel",
            not(target_arch = "wasm32")
        ))]
        let block = {
            let mut probes = block;
            if matches.rows.len() <= subjects.rows.len() / BIND_PROBE_COST {
                while let Some(batch) = sparse_subjects::<1>(&mut probes, &mut rest) {
                    for (&[p, s, o], found) in batch {
                        if found {
                            rows.push(smallvec::smallvec![s, p, o]);
                        }
                    }
                }
            }
            probes
        };
        for &[p, s, o] in block {
            // Two bound slots leave the subject last in either index.
            rest = &rest[bind_seek(rest, 2, s)..];
            let Some(first) = rest.first() else {
                break 'blocks;
            };
            if first[2] == s {
                rows.push(smallvec::smallvec![s, p, o]);
            }
        }
    }
    Ok(Some(rows))
}

#[cfg(feature = "dp-planner")]
pub(super) fn flat_dp_candidate(patterns: &[TriplePattern]) -> bool {
    #[cfg(feature = "zk")]
    if crate::zk::enabled() {
        return false;
    }
    (2..=crate::dp::MAX_PATTERNS).contains(&patterns.len())
        && crate::dp::active().is_some_and(|cfg| cfg.max_subgraphs > 0)
        && !trace::enabled()
        && !view::default_is_empty()
        && !patterns.iter().any(has_quoted_triple_term)
        && (!budget::working_set_limited() || pattern_components(patterns, |_| false).1 == 1)
}

pub(super) fn eval_flat_select(
    graph: &Graph,
    patterns: &[TriplePattern],
    filters: &[Option<(usize, ScanCmp)>],
    #[cfg(feature = "dp-planner")] output: BgpOutput,
    sink: Option<&mut JoinSink>,
) -> Result<Bindings, String> {
    Ok(eval_flat_binary_inner::<false>(
        graph, patterns, filters, &[], None, None,
        #[cfg(feature = "dp-planner")]
        output,
        sink,
    )?.unwrap_or_else(|| Bindings::unsorted(collect_vars(patterns), vec![])))
}

/// Map `rows` through `materialise`, re-checking the installed budget's deadline and
/// cancellation every 1024 rows and stopping early once it is exhausted: the caller's
/// `budget::check` then reports the error instead of returning the shortened result.
fn materialise_budgeted<T>(rows: &[Row], materialise: impl Fn(&Row) -> T) -> Vec<T> {
    let mut out = Vec::with_capacity(rows.len());
    for (i, row) in rows.iter().enumerate() {
        if i & 1023 == 0 && budget::exhausted(0) {
            break;
        }
        out.push(materialise(row));
    }
    out
}

/// Writes one binding's JSON value directly from its id — no intermediate `oxrdf::Term`
/// for the common (dictionary) case, which is the allocator-bound cost of materialising.
#[inline]
pub(super) fn write_id_json(graph: &Graph, local: &LocalVocab, id: Id, s: &mut String) {
    #[cfg(all(test, feature = "parallel"))]
    parallel_json_tests::CELLS.with(|n| n.set(n.get() + 1));
    if dict::is_inline(id) {
        crate::json::inline_int_json(s, id - dict::INLINE_BASE);
    } else if is_local(id) {
        // Computed terms (BIND / aggregates) are rare; reconstruct just these.
        crate::json::term_to_json(s, local.term(id));
    } else {
        write_store_id_json(graph, id, s);
    }
}

/// Writes one binding value's JSON directly from a STORE id (never a local-vocab id,
/// so no `LocalVocab` needed) — for the streaming single-pattern scan path. An RDF 1.2
/// triple-term id recurses through its component ids (which are always store/inline
/// ids), producing the SPARQL 1.2 `{"type":"triple","value":{…}}` JSON encoding.
pub(super) fn write_store_id_json(graph: &Graph, id: Id, s: &mut String) {
    if dict::is_inline(id) {
        crate::json::inline_int_json(s, id - dict::INLINE_BASE);
    } else {
        match graph.dict().term_parts(id) {
            dict::TermParts::Triple([ts, tp, to]) => {
                s.push_str("{\"type\":\"triple\",\"value\":{\"subject\":");
                write_store_id_json(graph, ts, s);
                s.push_str(",\"predicate\":");
                write_store_id_json(graph, tp, s);
                s.push_str(",\"object\":");
                write_store_id_json(graph, to, s);
                s.push_str("}}");
            }
            parts => crate::json::parts_to_json(s, parts),
        }
    }
}

// Byte ranges refer only to the current output string. A repeated ID
// within that fragment needs neither a dictionary lookup nor escaping.
pub(super) const RECENT_TERMS: usize = 64;
pub(super) type RecentTerm = Option<(Id, usize, usize)>;

#[inline]
fn write_recent_term(
    out: &mut String,
    id: Id,
    recent: &mut [RecentTerm],
    write: impl FnOnce(&mut String),
) {
    let slot = recent.get_mut(id as usize % RECENT_TERMS);
    if let Some(&Some((cached, start, end))) = slot.as_deref() {
        if cached == id {
            out.extend_from_within(start..end);
            return;
        }
    }
    let start = out.len();
    write(out);
    if let Some(slot) = slot {
        *slot = Some((id, start, out.len()));
    }
}

/// The opening of a results document, and the escaped key and column of each variable that
/// every solution binds. Unbound projected variables appear only in the header.
pub(super) fn json_layout(
    vars: &[Variable],
    col_of: impl Fn(&Variable) -> Option<usize>,
) -> (String, Vec<(String, usize)>) {
    let mut cols = Vec::with_capacity(vars.len());
    let mut head = String::from("{\"head\":{\"vars\":[");
    for (i, v) in vars.iter().enumerate() {
        if i > 0 {
            head.push(',');
        }
        let start = head.len();
        head.push('"');
        crate::json::escape_into(&mut head, v.as_str());
        head.push('"');
        if let Some(c) = col_of(v) {
            let mut key = String::with_capacity(head.len() - start + 2);
            if !cols.is_empty() {
                key.push(',');
            }
            key.push_str(&head[start..]);
            key.push(':');
            cols.push((key, c));
        }
    }
    head.push_str("]},\"results\":{\"bindings\":[");
    (head, cols)
}

/// Writes one solution of store ids in the layout of [`json_layout`].
#[inline]
pub(super) fn write_bound_row(
    graph: &Graph,
    cols: &[(String, usize)],
    row: &[Id],
    s: &mut String,
    recent: &mut [RecentTerm],
) {
    write_store_row::<false>(graph, cols, row, s, recent);
}

#[inline]
pub(super) fn write_store_row<const SPARSE: bool>(
    graph: &Graph,
    cols: &[(String, usize)],
    row: &[Id],
    s: &mut String,
    recent: &mut [RecentTerm],
) {
    write_row::<SPARSE>(cols, row, s, recent, |s, id| {
        write_store_id_json(graph, id, s)
    });
}

/// [`write_store_row`] with another writer for the terms. Always inlined: the loop is hot, and a call
/// per term is measurable.
#[inline(always)]
pub(super) fn write_row<const SPARSE: bool>(
    cols: &[(String, usize)],
    row: &[Id],
    s: &mut String,
    recent: &mut [RecentTerm],
    term: impl Fn(&mut String, Id),
) {
    s.push('{');
    let mut first = true;
    for (key, c) in cols {
        let id = row[*c];
        if SPARSE && id == NO_ID {
            continue;
        }
        s.push_str(if SPARSE && first { key.trim_start_matches(',') } else { key });
        first = false;
        write_recent_term(s, id, recent, |s| term(s, id));
    }
    s.push('}');
}

/// Concatenates JSON chunks back into the single-string form (the non-streamed API).
pub(super) fn join_chunks(mut chunks: Vec<String>) -> String {
    if chunks.len() == 1 {
        chunks.pop().expect("len checked")
    } else {
        chunks.concat()
    }
}

/// The scan of [`single_pattern_scan_json_emit`].
pub(super) struct ScanPlan<'p> {
    pub(super) pattern: [Option<Id>; 3],
    /// Column and comparison of a FILTER that runs inside the scan.
    pub(super) filter: Option<(usize, ScanCmp<'p>)>,
    pub(super) head: String,
    pub(super) cols: Vec<(String, usize)>,
    /// A constant of the pattern is not in the store.
    pub(super) empty: bool,
}

impl ScanPlan<'_> {
    pub(super) fn sort_col(&self) -> Option<usize> {
        self.filter.map(|(c, _)| c)
    }

    #[inline]
    pub(super) fn matching(
        &self,
        graph: &Graph,
        scan: &sparq_core::store::Scan,
        row: &[Id; 3],
    ) -> Option<[Id; 3]> {
        let spo = scan.to_spo(row);
        self.filter
            .is_none_or(|(pos, cmp)| cmp.test_id(graph, spo[pos]))
            .then_some(spo)
    }
}

/// Runs `f` with the scan that answers `pattern`. `None` if the query is not a single pattern,
/// optionally projected and filtered.
pub(super) fn with_scan_plan<T>(
    graph: &Graph,
    pattern: &GraphPattern,
    f: impl FnOnce(ScanPlan) -> T,
) -> Option<T> {
    // zk-trace: this streaming path serialises straight from the scan without
    // materialising Bindings, so it never hits the scan-recording hook. Fall
    // through to the Bindings path (which records) while a recorder is armed —
    // result-equivalent, only the plan changes.
    #[cfg(feature = "zk")]
    if crate::zk::enabled() {
        return None;
    }
    if view::default_is_empty() {
        return None; // empty-default view: the general path short-circuits at the BGP
    }
    let (proj, inner): (Option<&[Variable]>, &GraphPattern) = match pattern {
        GraphPattern::Project { inner, variables } => (Some(variables), inner),
        other => (None, other),
    };
    let (patterns, filters) = scan_conjunction(inner)?;
    if patterns.len() != 1 {
        return None;
    }
    // Only pushed-down numeric or temporal comparisons can run inside the scan.
    let (pat_filters, residual) = split_sargable(graph, &patterns, &filters);
    if !residual.is_empty() {
        return None;
    }
    let (id_pat, pos_vars, empty) = prepare_pattern(graph, &patterns[0]).ok()?;
    if !distinct_pattern_vars(&pos_vars) {
        return None; // a repeated variable needs the consistency check — use the general path
    }
    let out_vars: Vec<Variable> = match proj {
        Some(vs) => vs.iter().filter(|v| !v.as_str().starts_with(BNODE_VAR_PREFIX)).cloned().collect(),
        None => pos_vars.iter().flatten().filter(|v| !v.as_str().starts_with(BNODE_VAR_PREFIX)).cloned().collect(),
    };
    let (head, cols) = json_layout(&out_vars, |v| {
        pos_vars.iter().position(|x| x.as_ref() == Some(v))
    });
    Some(f(ScanPlan {
        pattern: id_pat,
        filter: pat_filters[0],
        head,
        cols,
        empty,
    }))
}

/// Streaming fast path: `SELECT ... WHERE { <one triple pattern> }` (optionally
/// projected) serialised straight from the index scan to SPARQL-JSON — no `Bindings`,
/// no per-row `Row`, no `Term`. Returns `None` if the query is not this shape (the
/// caller falls back to the general evaluator). The vector-at-a-time idea for the most
/// common (single-pattern) browser query. Output is a chunk sequence (see
/// [`eval_select_json_chunks`]); concatenated it is the exact JSON document.
///
/// (sq-7d3dj.34.2) Emit-based: hands each serialised chunk to `emit` **as it is
/// produced** instead of collecting a `Vec<String>`, so the server can begin writing the
/// results header + early solutions to the socket before the whole result is serialised
/// (TTFB streaming). `emit` returns [`ControlFlow::Break`] when the consumer has gone away
/// (the HTTP client disconnected); the scan then stops early. Returns `Some(())` when this
/// shape was handled (fell into the streaming path), `None` when the caller must use the
/// general evaluator. The concatenation of the chunks handed to `emit` is byte-identical to
/// the pre-emit `Vec<String>` output.
pub(super) fn single_pattern_scan_json_emit(
    graph: &Graph,
    pattern: &GraphPattern,
    flush: Option<usize>,
    emit: &mut dyn FnMut(String) -> ControlFlow<()>,
) -> Option<()> {
    with_scan_plan(graph, pattern, |plan| {
        emit_scan_json(graph, plan, flush, emit)
    })
}

fn emit_scan_json(
    graph: &Graph,
    plan: ScanPlan,
    flush: Option<usize>,
    emit: &mut dyn FnMut(String) -> ControlFlow<()>,
) {
    let mut s = plan.head.clone();
    if plan.empty {
        s.push_str("]}}");
        let _ = emit(s);
        return;
    }

    let mut recent = [None; RECENT_TERMS];
    let mut written = 0;
    let mut write_batch = |scan: sparq_core::store::Scan<'_>| {
        #[cfg(test)]
        lazy_scan_tests::INPUT.with(|counts| {
            let (batches, rows) = counts.get();
            counts.set((batches + 1, rows + scan.rows.len()));
        });
        // A pruned batch may have no surviving rows. Still check for cancellation
        // before fetching the next block.
        if budget::exhausted(written) {
            return ControlFlow::Break(());
        }
        let (_, rows) = pruned_scan_rows(&scan, &plan.pattern, plan.filter);
        let matching = |row: &[Id; 3]| plan.matching(graph, &scan, row);

        // Only a buffered, single-string request can afford to collect all the
        // fragments. Streaming must reach the sink without waiting for Rayon.
        #[cfg(feature = "parallel")]
        if flush.is_none() && rows.len() >= PAR_THRESHOLD && !budget::evaluation_capacity_active() {
            if let Some(limits) = budget::parallel_json_fanout() {
                use rayon::prelude::*;
                let chunk = rows.len().div_ceil(rayon::current_num_threads() * 4).max(1);
                let frags: Vec<_> = rows
                    .par_chunks(chunk)
                    .map(|part| {
                        let mut n = 0;
                        let mut fragment = String::new();
                        for rows in part.chunks(1024) {
                            limits.worker_check(0)?;
                            for spo in rows.iter().filter_map(matching) {
                                if n != 0 {
                                    fragment.push(',');
                                }
                                write_bound_row(graph, &plan.cols, &spo, &mut fragment, &mut []);
                                n += 1;
                            }
                        }
                        Ok((n, fragment))
                    })
                    .collect::<Result<_, _>>()
                    .unwrap_or_else(budget::failed_worker_rows);
                if budget::exhausted(0) {
                    return ControlFlow::Break(());
                }
                for (n, fragment) in frags {
                    if n == 0 {
                        continue;
                    }
                    if written != 0 {
                        s.push(',');
                    }
                    s.push_str(&fragment);
                    written += n;
                }
                return ControlFlow::Continue(());
            }
        }

        for (i, row) in rows.iter().enumerate() {
            if i != 0 && i & 1023 == 0 && budget::exhausted(written) {
                return ControlFlow::Break(());
            }
            let Some(spo) = matching(row) else { continue };
            if written != 0 {
                s.push(',');
            }
            written += 1;
            write_bound_row(graph, &plan.cols, &spo, &mut s, &mut recent);
            if flush.is_some_and(|n| s.len() >= n) {
                if budget::exhausted(written) {
                    return ControlFlow::Break(());
                }
                emit(std::mem::take(&mut s))?;
                recent.fill(None);
                if budget::exhausted(written) {
                    return ControlFlow::Break(());
                }
            }
        }
        ControlFlow::Continue(())
    };

    let flow = if flush.is_some() {
        graph
            .store()
            .scan_batches(&plan.pattern, plan.sort_col(), write_batch)
    } else {
        write_batch(match plan.sort_col() {
            Some(c) => graph.store().scan_sorted(&plan.pattern, c),
            None => graph.store().scan(&plan.pattern),
        })
    };
    if flow.is_break() {
        return;
    }
    // Never close a document that was cut short by the budget.
    if !budget::exhausted(written) {
        s.push_str("]}}");
    }
    if !s.is_empty() {
        let _ = emit(s);
    }
}

/// Evaluates a SELECT and serialises it straight to SPARQL-JSON, skipping the
/// `QueryResult` (and its per-cell `oxrdf::Term` allocation). On native the per-row
/// fragments are built in parallel; the wasm build is sequential.
pub fn eval_select_json(graph: &Graph, pattern: &GraphPattern) -> Result<String, String> {
    Ok(join_chunks(eval_select_json_chunks(graph, pattern, None)?))
}

/// [`eval_select_json`] as an ordered chunk sequence: the concatenation of the chunks
/// is the single-string result, in the order that [`eval_select_json_emit`] describes.
/// `flush = Some(n)` starts a new chunk roughly every `n` serialised bytes (and hands each
/// parallel fragment over without re-copying); `flush = None` produces the single-string layout (one chunk on the
/// sequential paths, head+fragments concatenated on the parallel path — exactly the
/// old behaviour and allocation profile).
pub fn eval_select_json_chunks(graph: &Graph, pattern: &GraphPattern, flush: Option<usize>) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = Vec::new();
    eval_select_json_emit(graph, pattern, flush, &mut |c| {
        out.push(c);
        ControlFlow::Continue(())
    })?;
    Ok(out)
}

/// [`eval_select_json_chunks`] driven through a per-chunk `emit` callback instead of a
/// collected `Vec<String>`.
///
/// (sq-7d3dj.34.2) This is the emit core both the buffered `Vec` API (above)
/// and the server's TTFB-streaming HTTP body ([`crate::query_json_stream_with_budget`])
/// share, so the byte layout is defined once. Each serialised chunk is handed to `emit`
/// **as it is produced**: on the streaming path the server writes the results header +
/// early solutions to the socket before the whole result is serialised, and — for the
/// single-pattern scan fast path and large joins — before evaluation finishes. `emit` returns
/// [`ControlFlow::Break`] to abandon the rest of the work (the HTTP client disconnected).
///
/// A final join can drain blocks into the same JSON layout in probe order.
/// With the same plan, deterministic solutions concatenate to the buffered bytes.
///
/// A cooperative budget (row / byte cap or deadline) that trips is surfaced by the caller's
/// `budget::check` as an `Err` exactly as before — but note that on the streaming path
/// early chunks may already have been flushed when the trip is detected (the server maps a
/// post-first-byte trip to a truncated body, since the HTTP status is already committed).
///
/// (sq-yfcu2) The budget also bounds the SERIALIZE step, not just evaluation:
/// the general (multi-pattern) path re-checks it mid-serialize and gates the final chunk on
/// `budget::check`, so a deadline that falls due *while the materialised set is being
/// serialised* is reported as `Err("query budget exceeded (timeout)")` rather than answered
/// with a complete-but-late result. That is a deliberate behaviour change for late-but-
/// complete results — the budget is a bound on the whole request, and a caller that has
/// stopped waiting must not be charged for a body produced after its deadline.
pub fn eval_select_json_emit(
    graph: &Graph,
    pattern: &GraphPattern,
    flush: Option<usize>,
    emit: &mut dyn FnMut(String) -> ControlFlow<()>,
) -> Result<(), String> {
    // Refuse an exhausted budget before scanning, emitting a header, or
    // queuing Rayon work: chunk checks cannot bound time spent waiting for a busy pool.
    budget::check(0)?;
    // Streaming fast paths — no Bindings materialised at all.
    if single_pattern_scan_json_emit(graph, pattern, flush, emit).is_some() {
        budget::check(0)?; // sticky: the streaming loop may have stopped mid-scan
        return Ok(());
    }
    let mut local = LocalVocab::for_dataset(graph);
    let mut sink = flush.and_then(|n| Sink::new(pattern, n, emit, None));
    let bindings = select_bindings(graph, &mut local, pattern, sink.as_mut())?;
    if let Some(sink) = sink.filter(|s| s.started()) {
        return sink.finish();
    }
    budget::check(bindings.rows.len())?; // final gate (see eval_select)

    let out_vars: Vec<&Variable> = bindings.vars.iter().filter(|v| !v.as_str().starts_with(BNODE_VAR_PREFIX)).collect();
    let col_of: Vec<Option<usize>> = out_vars.iter().map(|v| bindings.col(v)).collect();
    local.strings.check_output(bindings.rows.iter().map(|row| &row[..]), &col_of)?;

    let mut head = String::from("{\"head\":{\"vars\":[");
    for (i, v) in out_vars.iter().enumerate() {
        if i > 0 {
            head.push(',');
        }
        head.push('"');
        crate::json::escape_into(&mut head, v.as_str());
        head.push('"');
    }
    head.push_str("]},\"results\":{\"bindings\":[");

    let write_row = |row: &Row, s: &mut String, recent: &mut [RecentTerm]| {
        s.push('{');
        let mut first = true;
        for (vi, &col) in col_of.iter().enumerate() {
            let Some(ci) = col else { continue };
            let id = row[ci];
            if id == NO_ID {
                continue; // unbound (e.g. OPTIONAL) — omitted from the binding
            }
            if !first {
                s.push(',');
            }
            first = false;
            s.push('"');
            crate::json::escape_into(s, out_vars[vi].as_str());
            s.push_str("\":");
            write_recent_term(s, id, recent, |s| write_id_json(graph, &local, id, s));
        }
        s.push('}');
    };

    let mut s = head;
    // (sq-yfcu2) The serialize loops below are budget-checked too: the
    // pre-serialize `budget::check` above prices the ROW / BYTE caps exactly (the rows
    // are already materialised, so the count is known — unlike the single-pattern
    // streaming path, which is why this path may fan out under any budget), but
    // serialising a large materialised set is itself unbounded WORK, so a DEADLINE (or a
    // cancellation) can fall due *during* it. Both branches therefore re-check the budget
    // mid-serialize and gate the final chunk on `budget::check` — a late-but-complete
    // result is reported as the budget error, never returned as if it were in time.
    #[cfg(feature = "parallel")]
    if bindings.rows.len() >= PAR_THRESHOLD && !budget::evaluation_capacity_active() {
        use rayon::prelude::*;
        // Limit snapshot the workers re-check as they go (the installing thread's sticky flag is
        // out of reach inside rayon).
        let limits = budget::snapshot();
        // One string per chunk (≈ per worker), not per row. Chunks stay in order → identical bytes.
        let chunk = bindings.rows.len().div_ceil(rayon::current_num_threads() * 4).max(1);
        let frags: Vec<String> = bindings
            .rows
            .par_chunks(chunk)
            .map(|rows| {
                let mut f = String::new();
                // Offsets belong to this fragment and never cross a flush boundary.
                let mut recent = [None; RECENT_TERMS];
                for (k, row) in rows.iter().enumerate() {
                    if k % 1024 == 0 {
                        limits.worker_check(0)?;
                    }
                    if k > 0 {
                        f.push(',');
                    }
                    write_row(row, &mut f, &mut recent);
                }
                Ok(f)
            })
            .collect::<Result<_, _>>()
            .unwrap_or_else(budget::failed_worker_rows);
        // Accumulate into `s` (which already holds the head) and hand a chunk to `emit` at
        // each flush boundary. The concatenation is byte-identical to the old `emit_chunk`
        // Vec layout. Every successful chunk contains at least one row.
        for (i, f) in frags.into_iter().enumerate() {
            if i != 0 {
                s.push(',');
            }
            s.push_str(&f);
            if flush.is_some_and(|n| s.len() >= n) {
                // The previous sink call may have cancelled the query.
                budget::check(bindings.rows.len())?;
                if emit(std::mem::take(&mut s)).is_break() {
                    return Ok(());
                }
            }
        }
        // Post-serialization gate: a deadline that fell due (or a cancellation raised)
        // while the fan-out ran is the query's answer, not this now-late result.
        budget::check(bindings.rows.len())?;
        s.push_str("]}}");
        let _ = emit(s);
        return Ok(());
    }
    for (i, row) in bindings.rows.iter().enumerate() {
        // Coarse re-check every 1024 serialised rows; the post-loop gate turns the early
        // stop into the budget error, so a truncated body is never returned as success.
        if i & 1023 == 0 && budget::exhausted(bindings.rows.len()) {
            break;
        }
        if i > 0 {
            s.push(',');
        }
        write_row(row, &mut s, &mut []);
        if flush.is_some_and(|n| s.len() >= n) && emit(std::mem::take(&mut s)).is_break() {
            return Ok(());
        }
    }
    budget::check(bindings.rows.len())?; // post-serialization gate (sticky)
    s.push_str("]}}");
    let _ = emit(s);
    Ok(())
}

/// The modifier spine used by both ASK execution and plan replay.
/// Borrow an unchanged plan so index counts and existence probes can finish
/// without copying the query tree.
pub(crate) fn ask_plan(pattern: &GraphPattern) -> Cow<'_, GraphPattern> {
    #[cfg(feature = "zk")]
    if crate::zk::enabled() {
        // Proof markers reference the original tree.
        return Cow::Borrowed(pattern);
    }
    ask_simplify(pattern).map_or(Cow::Borrowed(pattern), Cow::Owned)
}

/// ASK evaluation: `true` iff `pattern` has at least one solution. ASK observes only
/// solution EXISTENCE, so the plan is first simplified shape-locally (`ask_simplify`:
/// ORDER BY / DISTINCT stripped where provably emptiness-neutral) and then wrapped in
/// a `LIMIT 1` slice. Standalone cyclic BGPs stop at the first complete
/// solution. Scans, binary joins, UNION and OPTIONAL can also stop early
/// through `try_capped`. Shapes without a capped path evaluate normally
/// (the row count is irrelevant — only emptiness is observed).
/// (sq-7d3dj.30.8)
pub fn eval_ask(graph: &Graph, pattern: &GraphPattern) -> Result<bool, String> {
    let simplified = ask_plan(pattern);
    // Exact-count fast path (a single-pattern BGP answers from the index).
    if let Some(n) = try_count(graph, &simplified) {
        budget::check(0)?;
        return Ok(n > 0);
    }
    let mut local = LocalVocab::for_dataset(graph);
    #[cfg(feature = "value-join")]
    if let Some(answer) = eqjoin::try_ask(graph, &mut local, &simplified)? {
        budget::check(0)?;
        return Ok(answer);
    }
    #[cfg(all(feature = "value-join", feature = "dp-planner"))]
    if let Some(b) = filter_probe::try_root(graph, &mut local, &simplified, true)? {
        budget::check(b.rows.len())?;
        return Ok(!b.rows.is_empty());
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        local.path_groups = path_group::enabled(&simplified);
    }
    let sliced = GraphPattern::Slice {
        inner: Box::new(simplified.into_owned()),
        start: 0,
        length: Some(1),
    };
    let b = eval_query_root(graph, &mut local, &sliced)?;
    budget::check(b.rows.len())?;
    Ok(!b.rows.is_empty())
}

/// Shape-local ASK plan simplification (sq-7d3dj.30.8): strips solution modifiers
/// that provably cannot change solution EXISTENCE, along the top "modifier spine"
/// only — `Project` / `Distinct` / `Reduced` / `OrderBy` chains and `Union`
/// branches, exactly the operators through which emptiness of the root is a function
/// of emptiness of the subtree. `ORDER BY` only reorders rows and `DISTINCT` only
/// removes duplicates, so neither turns an empty result non-empty or vice versa;
/// stripping them lets the LIMIT-1 capped evaluation stop at the first solution
/// instead of sorting / deduplicating a full result nothing observes.
///
/// Deliberately conservative — the recursion STOPS (subtree kept verbatim) at:
/// * `Slice` — OFFSET observes the inner COUNT (`DISTINCT` below an `OFFSET 2` can
///   flip the boolean) and which rows survive a slice depends on the inner order, so
///   everything below a `Slice` stays exactly as written;
/// * every non-modifier operator (`Join` / `Filter` / `Group` / …) whose output
///   depends on the actual rows. In particular aggregation / HAVING is NEVER
///   touched: an empty-group aggregate still yields a solution, so `Group` must
///   evaluate as-is.
///
/// Return `None` when the whole subtree can be reused.
fn ask_simplify(p: &GraphPattern) -> Option<GraphPattern> {
    match p {
        GraphPattern::OrderBy { inner, .. }
        | GraphPattern::Distinct { inner }
        | GraphPattern::Reduced { inner } => {
            Some(ask_simplify(inner).unwrap_or_else(|| inner.as_ref().clone()))
        }
        GraphPattern::Project { inner, variables } => Some(GraphPattern::Project {
            inner: Box::new(ask_simplify(inner)?),
            variables: variables.clone(),
        }),
        GraphPattern::Union { left, right } => {
            let new_left = ask_simplify(left);
            let new_right = ask_simplify(right);
            if new_left.is_none() && new_right.is_none() {
                return None;
            }
            Some(GraphPattern::Union {
                left: new_left.map(Box::new).unwrap_or_else(|| left.clone()),
                right: new_right.map(Box::new).unwrap_or_else(|| right.clone()),
            })
        }
        _ => None,
    }
}

#[cfg(test)]
thread_local! {
    static FIRST_COUNT_PATTERN: std::cell::Cell<*const GraphPattern> =
        const { std::cell::Cell::new(std::ptr::null()) };
}

#[test]
fn ground_ask_passes_the_prepared_pattern_to_try_count() {
    let g = Graph::load_str("<urn:a> <urn:p> 1 .", "turtle").unwrap();
    let ask = crate::PreparedQuery::parse("ASK { <urn:a> <urn:p> 1 }").unwrap();
    let spargebra::Query::Ask { pattern, .. } = ask.query() else {
        unreachable!()
    };
    FIRST_COUNT_PATTERN.take();
    assert!(crate::ask_prepared(&g, &ask).unwrap());
    assert!(std::ptr::eq(FIRST_COUNT_PATTERN.take(), pattern));
}

#[test]
fn ask_borrows_unchanged_plans_and_preserves_modifier_scope() {
    let g = Graph::load_str("<urn:a> <urn:p> 1, 2 .", "turtle").unwrap();
    for (body, borrowed, answer) in [
        ("{ <urn:a> <urn:p> 1 }", true, true),
        ("{ <urn:b> <urn:p> 1 }", true, false),
        ("{ ?s <urn:p> ?n FILTER(?n > 2) }", true, false),
        ("{ { ?s <urn:p> 3 } UNION { ?s <urn:p> 2 } }", true, true),
        ("{ ?s <urn:p> ?n } ORDER BY ?n", false, true),
        (
            "{ SELECT DISTINCT ?s WHERE { ?s <urn:p> ?n } OFFSET 1 }",
            true,
            false,
        ),
        (
            "{ { SELECT DISTINCT ?s WHERE { ?s <urn:p> 1 } }
               UNION { SELECT REDUCED ?s WHERE { ?s <urn:p> 3 } } }",
            false,
            true,
        ),
        (
            "{ { SELECT DISTINCT ?s WHERE { ?s <urn:p> 3 } } UNION { ?s <urn:p> 2 } }",
            false,
            true,
        ),
        (
            "{ { ?s <urn:p> 2 } UNION { SELECT REDUCED ?s WHERE { ?s <urn:p> 3 } } }",
            false,
            true,
        ),
    ] {
        let ask = crate::PreparedQuery::parse(&format!("ASK {body}")).unwrap();
        let spargebra::Query::Ask { pattern, .. } = ask.query() else {
            unreachable!()
        };
        let (_, plan) = crate::explain::query_form_pattern(ask.query());
        assert_eq!(std::ptr::eq(plan.as_ref(), pattern), borrowed, "{body}");
        let rows = eval_select(&g, pattern).unwrap();
        assert_eq!(!rows.rows.is_empty(), answer, "{body}");
        assert_eq!(crate::ask_prepared(&g, &ask).unwrap(), answer, "{body}");
    }
}

/// Evaluates a SELECT but returns only the solution count. When the count can be
/// derived without materialising the result (a single-pattern scan, possibly under
/// projection / LIMIT — like QLever's lazy count) it short-circuits; otherwise it
/// evaluates and counts the rows.
pub fn count_select(graph: &Graph, pattern: &GraphPattern) -> Result<usize, String> {
    if let Some(n) = try_count(graph, pattern) {
        budget::check(0)?;
        return Ok(n);
    }
    let mut local = LocalVocab::for_dataset(graph);
    let bindings = select_bindings(graph, &mut local, pattern, None)?;
    budget::check(bindings.rows.len())?; // final gate (see eval_select)
    Ok(bindings.rows.len())
}

/// The solution count without materialising, for shapes whose count is exact from
/// the index: a single-pattern BGP (range size) under projection / OFFSET-LIMIT.
pub(super) fn try_count(graph: &Graph, p: &GraphPattern) -> Option<usize> {
    // Recursive calls under a projection must not replace the caller's pattern.
    #[cfg(test)]
    if FIRST_COUNT_PATTERN.get().is_null() {
        FIRST_COUNT_PATTERN.set(p);
    }
    // zk-trace: a count/ASK answered from the index range consumes NO
    // attributable input triples, so an armed recorder would capture an
    // empty (insufficient) witness set. Disable the pushdown while recording
    // — the result is identical via the materialising path, only the plan
    // changes (zk module docs: "result-preserving plan changes").
    #[cfg(feature = "zk")]
    if crate::zk::enabled() {
        return None;
    }
    if view::default_is_empty() {
        return None; // empty-default view: the index ranges are not the active dataset
    }
    match p {
        GraphPattern::Project { inner, .. } | GraphPattern::Reduced { inner } => try_count(graph, inner),
        GraphPattern::Slice { inner, start, length } => try_count(graph, inner).map(|n| {
            let after_offset = n.saturating_sub(*start);
            length.map_or(after_offset, |l| after_offset.min(l))
        }),
        // OPTIONAL: count the left join without materialising (Σ over the join var).
        GraphPattern::LeftJoin { left, right, expression } => {
            count_leftjoin(graph, left, right, expression.as_ref())
        }
        // A single-pattern, filter-free BGP: the range size is the exact count.
        _ => count_pushdown(graph, p),
    }
}

/// The single triple pattern of a filter-free one-pattern BGP, else `None`.
pub(super) fn single_pattern(p: &GraphPattern) -> Option<TriplePattern> {
    if !is_conjunctive(p) {
        return None;
    }
    let mut patterns = Vec::new();
    let mut filters = Vec::new();
    flatten_conjunction(p, &mut patterns, &mut filters);
    (patterns.len() == 1 && filters.is_empty()).then(|| patterns.pop().unwrap())
}

/// Exact solution count of `left OPTIONAL right` for the common shape — `left` and
/// `right` each a single filter-free pattern sharing exactly one variable `v`, with
/// no OPTIONAL filter — as `Σ_v c_left(v)·max(1, c_right(v))`, streamed from the
/// sorted indexes (each left binding survives, joined with its ≥1 right matches or
/// kept once with the right vars unbound). Returns `None` otherwise.
pub(super) fn count_leftjoin(
    graph: &Graph,
    left: &GraphPattern,
    right: &GraphPattern,
    expression: Option<&Expression>,
) -> Option<usize> {
    if expression.is_some() {
        return None; // an OPTIONAL filter changes which right rows are compatible.
    }
    let (lp, rp) = (single_pattern(left)?, single_pattern(right)?);
    let (lip, lpv, lu) = prepare_pattern(graph, &lp).ok()?;
    if lu {
        return Some(0); // no left bindings at all.
    }
    if !distinct_pattern_vars(&lpv) {
        return None;
    }
    let (rip, rpv, ru) = prepare_pattern(graph, &rp).ok()?;
    if !distinct_pattern_vars(&rpv) {
        return None;
    }
    // Exactly one shared variable, at positions (lpos, rpos).
    let shared: Vec<(usize, usize)> = lpv
        .iter()
        .enumerate()
        .filter_map(|(i, v)| v.as_ref().and_then(|v| rpv.iter().position(|x| x.as_ref() == Some(v)).map(|j| (i, j))))
        .collect();
    let [(lpos, rpos)] = shared[..] else {
        return None;
    };
    // Σ_v c_left(v)·max(1, c_right(v)), streamed by merging the two sorted group-count
    // streams — left drives, right advances to match — so neither side is materialised.
    let mut left = GroupStream::new(graph, &lip, lpos);
    // Right unsatisfiable: every left binding is kept once with the right unbound.
    if ru {
        let mut total = 0usize;
        while let Some((_, cl)) = left.next() {
            total += cl;
        }
        return Some(total);
    }
    let mut right = GroupStream::new(graph, &rip, rpos);
    let mut rhead = right.next();
    let mut total = 0usize;
    while let Some((v, cl)) = left.next() {
        while let Some((rv, _)) = rhead {
            if rv < v {
                rhead = right.next();
            } else {
                break;
            }
        }
        let cr = match rhead {
            Some((rv, rc)) if rv == v => rc,
            _ => 0,
        };
        total += cl * cr.max(1);
    }
    Some(total)
}

#[cfg(test)]
mod lazy_scan_tests {
    use super::*;
    use crate::{query, query_json, query_json_stream_with_budget, QueryBudget};
    use std::fmt::Write;

    thread_local! {
        // Count input batches and rows handed to the serializer, including
        // rows that a pushed-down predicate will subsequently discard.
        pub(super) static INPUT: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
    }

    const DUMP: &str = "SELECT ?s ?p ?o WHERE { ?s ?p ?o }";

    fn stream(graph: &Graph, q: &str) -> (String, usize) {
        INPUT.set((0, 0));
        let mut body = String::new();
        query_json_stream_with_budget(graph, q, &QueryBudget::unlimited(), |chunk| {
            body.push_str(&chunk);
            ControlFlow::Continue(())
        })
        .unwrap();
        (body, INPUT.get().0)
    }

    #[test]
    fn repeated_terms_require_an_exact_id_even_after_a_collision() {
        let graph = Graph::load_str(r#"<http://ex/s> <http://ex/p> "stored" ."#, "turtle").unwrap();
        let store = graph
            .dict()
            .lookup(&Term::Literal(Literal::new_simple_literal("stored")));
        assert_ne!(store, NO_ID);
        let mut local = LocalVocab::for_dataset(&graph);
        let computed = local.intern(Term::Literal(Literal::new_simple_literal(
            "Ω\n\"".repeat(100),
        )));
        let inline = dict::INLINE_BASE;
        let ids = [
            store, store, inline, computed, computed, inline, inline, store,
        ];
        let mut expected = String::new();
        for id in ids {
            write_id_json(&graph, &local, id, &mut expected);
        }
        // The local and inline IDs compete for one slot. The stored
        // term survives in another, even as the string grows.
        for (slots, misses) in [(0, ids.len()), (RECENT_TERMS, 4)] {
            let mut recent = vec![None; slots];
            let mut actual = String::new();
            let mut writes = 0;
            for id in ids {
                write_recent_term(&mut actual, id, &mut recent, |s| {
                    writes += 1;
                    write_id_json(&graph, &local, id, s);
                });
            }
            assert_eq!(actual, expected);
            assert_eq!(writes, misses);
        }
    }

    #[test]
    fn first_flush_can_stop_a_compressed_dump_before_the_scan_finishes() {
        let nt: String = (0..4000)
            .map(|i| format!("<http://ex/s{i}> <http://ex/p> \"v{i}\" .\n"))
            .collect();
        let graph = Graph::load_str_compressed(&nt, "ntriples").unwrap();
        INPUT.set((0, 0));
        let mut at_break = None;
        query_json_stream_with_budget(&graph, DUMP, &QueryBudget::unlimited(), |chunk| {
            assert!(at_break.is_none());
            assert!(chunk.starts_with("{\"head\""));
            // The flush can overshoot the target by at most one binding.
            assert!((64 * 1024..64 * 1024 + 256).contains(&chunk.len()));
            let (batches, rows) = INPUT.get();
            assert!(
                batches > 1 && rows < graph.len(),
                "input at first flush: {rows}"
            );
            at_break = Some((batches, rows));
            ControlFlow::Break(())
        })
        .unwrap();
        assert_eq!(at_break, Some(INPUT.get()), "scan continued after Break");

        // A cap spans blocks, even when the sink would otherwise stop at the
        // first flush. A later batch cannot reset the count or hide the error.
        let budget = QueryBudget {
            max_rows: Some(200),
            ..QueryBudget::unlimited()
        };
        let result = query_json_stream_with_budget(&graph, DUMP, &budget, |_| {
            panic!("an over-budget chunk reached the sink")
        });
        assert_eq!(result.unwrap_err(), "query budget exceeded (max-rows)");
    }

    #[test]
    fn randomized_scan_bytes_match_materialized_terms() {
        let mut state = 0xbc12_73dfu32;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state
        };
        let mut ttl = String::from("@prefix e: <http://ex/> .\ne:remove e:n 222 .\n");
        for i in 0..1500 {
            let value = next() % 512;
            let mixed = match next() % 4 {
                0 => format!("{value}.5"),
                1 => format!("\"quoted \\\"{value}\\\" Ω\"@fr"),
                2 => format!("e:s{value}"),
                _ => value.to_string(),
            };
            writeln!(ttl, "e:s{i} e:n {value} ; e:m {mixed} .").unwrap();
        }
        for (compressed, mut graph) in [
            (false, Graph::load_str(&ttl, "turtle").unwrap()),
            (true, Graph::load_str_compressed(&ttl, "turtle").unwrap()),
        ] {
            for overlay in [false, true] {
                if overlay {
                    crate::update_in_place(
                        &mut graph,
                        "PREFIX e: <http://ex/> DELETE DATA { e:remove e:n 222 }; INSERT DATA { e:new e:n 123 }",
                    )
                    .unwrap();
                    assert!(graph.store().has_overlay());
                }
                // Only scans that include e:n intersect the pending changes.
                let check = |q: &str, includes_n: bool| {
                    let (body, batches) = stream(&graph, q);
                    if compressed || (overlay && includes_n) {
                        assert!(batches > 1, "expected incremental batches for {q}");
                    } else {
                        assert_eq!(batches, 1, "expected a single raw range for {q}");
                    }
                    let expected = crate::json::to_sparql_json(&query(&graph, q).unwrap());
                    assert!(body == expected, "materialized terms differ for {q}");
                    assert!(
                        body == query_json(&graph, q).unwrap(),
                        "buffered bytes differ for {q}"
                    );
                };
                check(DUMP, true);
                check("SELECT ?o ?absent ?s WHERE { ?s <http://ex/n> ?o }", true);
                check(
                    "SELECT ?s WHERE { ?s <http://ex/n> ?o FILTER(?o < 0) }",
                    true,
                );
                for op in ["<", "<=", "=", ">=", ">"] {
                    for p in ["m", "n"] {
                        let k = next() % 512;
                        let q = format!(
                            "SELECT ?o ?s WHERE {{ ?s <http://ex/{p}> ?o FILTER(?o {op} {k}) }}"
                        );
                        check(&q, p == "n");
                    }
                }
            }
        }
    }

    #[test]
    fn lazy_scan_declines_without_bypassing_the_general_evaluator() {
        let ttl: String = (0..300)
            .map(|i| format!("<http://ex/s{i}> <http://ex/p> <http://ex/s0> .\n"))
            .collect();
        let g = Graph::load_str_compressed(&ttl, "ntriples").unwrap();
        let (dump, batches) = stream(&g, DUMP);
        assert!(batches > 1);
        let exact = "SELECT * WHERE { <http://ex/s0> <http://ex/p> <http://ex/s0> }";
        assert_eq!(
            stream(&g, exact),
            (crate::json::to_sparql_json(&query(&g, exact).unwrap()), 1)
        );
        for q in [
            "SELECT ?x WHERE { ?x ?p ?x }",
            "SELECT ?s WHERE { ?s ?p ?o FILTER(isIRI(?s)) }",
            "SELECT ?s WHERE { ?s ?p ?o } LIMIT 1",
        ] {
            let (body, batches) = stream(&g, q);
            assert_eq!(batches, 0, "failed to decline {q}");
            assert_eq!(body, crate::json::to_sparql_json(&query(&g, q).unwrap()));
        }
        let view = crate::DatasetView {
            base: &g,
            named: Default::default(),
            default: crate::DefaultGraphMode::Empty,
        };
        let (empty, batches) = crate::with_view(&view, || stream(&g, DUMP));
        assert_eq!(batches, 0);
        assert!(empty.ends_with("\"bindings\":[]}}"));
        assert_ne!(empty, dump);

        #[cfg(feature = "zk")]
        {
            let _guard = crate::zk::install();
            assert_eq!(stream(&g, DUMP), (dump, 0));
            let trace = crate::zk::take();
            assert_eq!(trace.patterns.len(), 1);
            assert_eq!(trace.patterns[0].triples.len(), g.len());
        }
    }
}

#[cfg(test)]
mod materialise_budget_tests {
    use super::*;
    use crate::QueryBudget;
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;

    thread_local! {
        /// Runs once in `eval_select`, after its pre-materialisation budget check.
        pub(super) static BEFORE_MATERIALISE: std::cell::Cell<Option<Box<dyn FnOnce()>>> =
            const { std::cell::Cell::new(None) };
    }

    /// A query cancelled after evaluation but while its terms are materialised returns the
    /// budget error, not a complete or shortened result, on the sequential path and (with
    /// `parallel`, at `PAR_THRESHOLD` rows or more) the parallel one.
    #[test]
    fn a_select_cancelled_while_materialising_returns_the_budget_error() {
        // The larger size takes the parallel branch when `parallel` is on.
        #[cfg(feature = "parallel")]
        const _: () = assert!(PAR_THRESHOLD < 51_000);
        for n in [3_000, 51_000] {
            let nt: String = (0..n).map(|i| format!("<http://ex/s{i}> <http://ex/p> \"v{i}\" .\n")).collect();
            let graph = Graph::load_str(&nt, "ntriples").unwrap();
            let flag = Arc::new(AtomicBool::new(false));
            let budget = QueryBudget::cancelled_by(Arc::clone(&flag));
            let q = "SELECT ?s ?v WHERE { ?s <http://ex/p> ?v }";
            assert_eq!(crate::query_with_budget(&graph, q, &budget).unwrap().rows.len(), n);
            let set = Arc::clone(&flag);
            BEFORE_MATERIALISE.with(|hook| {
                hook.set(Some(Box::new(move || set.store(true, std::sync::atomic::Ordering::Relaxed))))
            });
            let Err(err) = crate::query_with_budget(&graph, q, &budget) else {
                panic!("{n} rows: the result was returned");
            };
            assert!(err.contains("query budget exceeded (cancelled"), "{n} rows: {err}");
        }
    }

    /// A budget that falls due while rows are materialised stops the loop early, and the gate
    /// after it reports the budget error rather than the shortened result; an untripped budget
    /// materialises every row (#4344).
    #[test]
    fn materialising_stops_and_errors_once_the_budget_trips() {
        let rows: Vec<Row> = (0..5000u64).map(|i| std::iter::once(i as Id).collect()).collect();
        let tripped = QueryBudget::cancelled_by(Arc::new(AtomicBool::new(true)));
        let (done, gate) = budget::with_budget(&tripped, || {
            let done = materialise_budgeted(&rows, |r| r[0]);
            (done.len(), budget::check(rows.len()))
        });
        assert_eq!(done, 0, "the loop stops at the first re-check");
        assert!(gate.unwrap_err().contains("budget exceeded"));
        let (done, gate) = budget::with_budget(&QueryBudget::unlimited(), || {
            let done = materialise_budgeted(&rows, |r| r[0]);
            (done, budget::check(rows.len()))
        });
        assert!(gate.is_ok());
        assert_eq!(done, (0..5000u64).map(|i| i as Id).collect::<Vec<_>>());
    }
}

#[cfg(all(test, feature = "algebra-rewrite"))]
thread_local! {
    static IRI_FILTER_USED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(all(test, feature = "algebra-rewrite"))]
pub(super) fn prepare_without_rewrite(q: &str) -> crate::PreparedQuery {
    let (raw, versions) = crate::parse_versioned_query(spargebra::SparqlParser::new(), q).unwrap();
    crate::PreparedQuery::from_query_with_versions(raw, versions).unwrap()
}

#[cfg(all(test, feature = "algebra-rewrite", not(feature = "yannakakis")))]
#[test]
fn declined_iri_filters_prepare_the_bgp_once() {
    let g = Graph::load_str_compressed(
        r#"<urn:d> <urn:title> "T" ; <urn:by> <urn:a>, <urn:b> ; a <urn:Article> ;
                   <urn:self> <urn:self> ."#,
        "turtle",
    )
    .unwrap();
    for (lookup, filter) in [
        ("?d <urn:by> ?a", "?a = <urn:a>"),
        ("?d a ?a", "<urn:Article> = ?a"),
        ("?d ?p ?a", "?a = <urn:a>"),
        ("?d ?p <urn:a>", "?p = <urn:by>"),
        ("?d ?p ?p", "sameTerm(?p, <urn:self>)"),
    ] {
        let q = format!(r#"SELECT ?d WHERE {{ ?d <urn:title> "T" . {lookup} FILTER({filter}) }}"#);
        let prepared = prepare_without_rewrite(&q);
        BGP_PREPARATIONS.set(0);
        let result = crate::query_prepared(&g, &prepared).unwrap();
        let subject = Term::NamedNode(oxrdf::NamedNode::new("urn:d").unwrap());
        assert_eq!(result.rows, [[Some(subject)]], "{q}");
        assert_eq!(BGP_PREPARATIONS.get(), 1, "{q}");
    }
}

#[cfg(all(test, feature = "algebra-rewrite", not(feature = "yannakakis")))]
#[test]
fn missing_filter_anchors_prepare_the_bgp_once() {
    let g = Graph::load_str_compressed(
        r#"@prefix : <urn:> .
           :a a :Employee ; :id "A" ; :team :t ; :role :lead .
           :idle a :Team .
           :b :role :staff ; :team :other . :project :member :a, :b ; :reviewer :a, :b ."#,
        "turtle",
    )
    .unwrap();
    let general = crate::QueryBudget {
        strict_numeric_capacity: true,
        ..Default::default()
    };
    let check = |q: &str| {
        let prepared = prepare_without_rewrite(&format!("PREFIX : <urn:> {q}"));
        let expected = crate::query_prepared_with_budget(&g, &prepared, &general).unwrap();
        assert!(expected.is_empty(), "{q}");
        BGP_PREPARATIONS.set(0);
        let actual = crate::query_prepared(&g, &prepared).unwrap();
        assert_eq!(actual.vars, expected.vars, "{q}");
        assert_eq!(actual.rows, expected.rows, "{q}");
        assert_eq!(BGP_PREPARATIONS.get(), 1, "{q}");
    };
    check(r#"SELECT ?v WHERE { ?s :id "absent" . ?s ?p ?v FILTER(?p = :role) }"#);
    check("SELECT ?v ?s WHERE { ?s ?p ?v . ?s :team :absent FILTER(?p = :role) }");
    check("SELECT ?v ?s WHERE { ?s ?p ?v . ?s :team :idle FILTER(?p = :role) }");
    #[cfg(all(feature = "value-join", feature = "dp-planner"))]
    for (form, prefix) in [
        ("ASK", r#"?s a :Employee ; :id "absent""#),
        ("SELECT ?r ?s", r#"?s a :absent ; :id "A""#),
        ("SELECT DISTINCT ?r", r#"?s :unknown "A" ; a :Employee"#),
        ("ASK", "?s a :Employee ; :team :idle"),
        ("ASK", r#"?s :id "A" ; :team :other"#),
        ("SELECT ?r ?s", r#"?s :team :other ; :id "A""#),
        ("SELECT ?r ?s", "?s :team :idle ; a :Employee"),
    ] {
        check(&format!(
            r#"{form} WHERE {{
                {prefix} .
                {{ ?p :member ?s, ?o . ?o :role ?r FILTER(?o != ?s) }}
                UNION
                {{ ?p :reviewer ?s, ?o . ?o :role ?r FILTER(?o != ?s) }}
            }}"#
        ));
    }
}

#[cfg(all(test, feature = "dp-planner", feature = "value-join"))]
#[test]
fn flat_projection_skips_filtered_root_checks() {
    let g = Graph::load_str(
        "@prefix : <urn:> . :a :p :b . :b :q :c . :c :r :d, :e .",
        "turtle",
    )
    .unwrap();
    let q = "PREFIX : <urn:> SELECT ?s WHERE { ?s :p ?x . ?x :q ?y . ?y :r ?z }";
    let limited = crate::QueryBudget {
        max_rows: Some(100),
        ..Default::default()
    };
    let expected = crate::query_with_budget(&g, q, &limited).unwrap();
    filter_probe::ROOT_CHECKED.take();
    bind_join_run_grouping::DP_PLAN.take();
    let live = crate::QueryBudget::cancelled_by(Default::default());
    let actual = crate::query_with_budget(&g, q, &live).unwrap();
    assert!(bind_join_run_grouping::DP_PLAN.take().is_some());
    assert_eq!(actual.len(), 2);
    assert_eq!(actual.rows, expected.rows);
    assert!(!filter_probe::ROOT_CHECKED.take());
}

#[cfg(all(test, feature = "algebra-rewrite", not(feature = "yannakakis")))]
#[test]
fn indexed_predicate_preserves_duplicate_subjects_and_bound_predicates() {
    // The two widest predicates straddle the bind crossover by one
    // non-matching triple. Both must preserve the same subject multiplicities.
    let mut data = String::from("@prefix : <urn:> . :outside :rare 0 ; :wide 0 .");
    for i in 0..1100 {
        data.push_str(&format!(
            " :s{i} a :T ; :common 0,1,2,3,4,5,6,7 ; :wide 0,1,2,3,4,5,6,7 ."
        ));
        data.push_str(&format!(" :x{i} :disjoint 0 ; :mixed 0 ."));
        if i % 2 == 0 {
            data.push_str(&format!(" :s{i} :mixed 1,2,3 ."));
        }
    }
    data.push_str(" :s1 :rare 1, 2 . :s1099 :rare 3 . :other :rare 4 .");
    // Retain both sides of the former rare-predicate threshold on one subject.
    for i in 0..137 {
        data.push_str(&format!(" :s2 :below {i} ; :above {i} ."));
    }
    data.push_str(" :s2 :above 137 .");
    let g = Graph::load_str(&data, "turtle").unwrap();
    let general = crate::QueryBudget {
        strict_numeric_capacity: true,
        ..Default::default()
    };
    for (filter, n, indexed) in [
        ("?p = :rare", 3, true),
        ("sameTerm(:rare, ?p)", 3, true),
        ("?p = :mixed", 1650, true),
        ("?p = :disjoint", 0, true),
        ("?p = :common", 8800, true),
        ("?p = :wide", 8800, false),
        ("?p = :below", 137, true),
        ("?p = :above", 138, true),
        ("?p = :outside", 0, true),
    ] {
        for (projection, bgp) in [
            ("?s", "?s a :T . ?s ?p ?v"),
            ("?s", "?s ?p ?v . ?s a :T"),
            ("?v ?s ?p", "?s ?p ?v . ?s a :T"),
        ] {
            let q =
                format!("PREFIX : <urn:> SELECT {projection} WHERE {{ {bgp} FILTER({filter}) }}");
            let prepared = prepare_without_rewrite(&q);
            let expected = crate::query_prepared_with_budget(&g, &prepared, &general).unwrap();
            bind_join_run_grouping::take_observed();
            IRI_FILTER_USED.take();
            #[cfg(feature = "dp-planner")]
            bind_join_run_grouping::DP_PLAN.take();
            let actual = crate::query_prepared(&g, &prepared).unwrap();
            // The protocol retains the predicate equality. Even when only
            // the subject is projected this must bypass the star planner.
            assert!(IRI_FILTER_USED.take(), "{q}");
            #[cfg(feature = "dp-planner")]
            assert!(bind_join_run_grouping::DP_PLAN.take().is_none(), "{q}");
            let probes = bind_join_run_grouping::take_observed().1;
            // A subject intersection opens just PSO. The grouped join opens the
            // first subject and its batch, without a speculative PSO scan.
            let indexed = indexed && g.store().has_perm(sparq_core::store::Perm::Pso);
            assert_eq!(probes, if indexed { 1 } else { 2 }, "{q}");
            assert_eq!(actual.vars, expected.vars);
            assert_eq!(actual.len(), n);
            assert_eq!(actual.rows, expected.rows, "{q}");

            // The server supplies the original predicate FILTER and a live deadline.
            #[cfg(all(feature = "dp-planner", not(target_arch = "wasm32")))]
            {
                IRI_FILTER_USED.set(false);
                wcoj_tests::KEYED_STAR_STEPS.take();
                BGP_PREPARATIONS.set(0);
                let live =
                    crate::query_prepared_with_budget(&g, &prepared, &select_deadline()).unwrap();
                assert!(IRI_FILTER_USED.take(), "{q}");
                if indexed {
                    assert_eq!(BGP_PREPARATIONS.take(), 1, "{q}");
                }
                assert!(wcoj_tests::KEYED_STAR_STEPS.take().is_none(), "{q}");
                assert_eq!(live.vars, expected.vars);
                assert_eq!(live.rows, expected.rows, "{q}");
            }
        }
    }
}

#[cfg(all(test, feature = "algebra-rewrite"))]
#[test]
fn prepared_predicate_filters_keep_the_bound_subject_and_projected_bag() {
    let g = Graph::load_str(
        r#"<urn:a> a <urn:T> ; <urn:p> 1, 2 ; <urn:q> 3 .
           <urn:b> a <urn:T> ; <urn:q> 1 .
           <urn:x> <urn:extra> <urn:y> ; <urn:q> 1,2,3,4,5,6,7,8,9,10,11 ."#,
        "turtle",
    )
    .unwrap();
    let mut updated = g.fork();
    updated
        .apply_delta_nquads("", "<urn:x> <urn:extra> <urn:y> .")
        .unwrap();
    assert!(updated.store().has_overlay());
    let general = crate::QueryBudget {
        strict_numeric_capacity: true,
        ..Default::default()
    };
    for (filter, fires, n) in [
        ("?p = <urn:p>", true, 2),
        ("?v = <urn:T>", false, 2),
        ("<urn:q> = ?p", true, 2),
        ("sameTerm(?p, <urn:missing>)", true, 0),
        ("?v = 1.0", false, 2),
        ("?p = <urn:p> || ?p = <urn:q>", false, 4),
    ] {
        for projection in ["?s", "?s ?p ?v"] {
            let q = format!(
                "SELECT {projection} WHERE {{
                ?s a <urn:T> . ?s ?p ?v FILTER({filter}) }}"
            );
            let prepared = prepare_without_rewrite(&q);
            IRI_FILTER_USED.set(false);
            bind_join_run_grouping::take_observed();
            let actual = crate::query_prepared(&g, &prepared).unwrap();
            let lookups = bind_join_run_grouping::take_observed();
            assert_eq!(
                IRI_FILTER_USED.take(),
                fires && !cfg!(feature = "yannakakis"),
                "{q}"
            );
            let expected = crate::query_prepared_with_budget(&g, &prepared, &general).unwrap();
            assert_eq!(lookups, bind_join_run_grouping::take_observed(), "{q}");
            assert!(!IRI_FILTER_USED.take());
            assert_eq!(actual.vars, expected.vars);
            assert_eq!(actual.len(), n, "{q}");
            let bag = |r: crate::QueryResult| {
                let mut rows: Vec<_> = r.rows.iter().map(|row| format!("{row:?}")).collect();
                rows.sort();
                rows
            };
            let expected = bag(expected);
            assert_eq!(bag(actual), expected, "{q}");
            // An unrelated deletion preserves the same plan and bag.
            let pending = crate::query_prepared(&updated, &prepared).unwrap();
            assert_eq!(
                IRI_FILTER_USED.take(),
                fires && !cfg!(feature = "yannakakis"),
                "{q}"
            );
            assert_eq!(
                bag(crate::query_prepared_with_budget(&updated, &prepared, &general).unwrap()),
                expected
            );
            assert_eq!(bag(pending), expected, "{q}");
        }
    }
}

#[cfg(all(test, feature = "parallel"))]
mod parallel_json_tests {
    use super::*;
    use crate::{query_json_stream_with_budget, QueryBudget};
    use std::cell::Cell;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    thread_local! {
        pub(super) static CELLS: Cell<usize> = const { Cell::new(0) };
    }

    fn materialised_json() -> (Graph, String, String, usize) {
        let graph = Graph::load_str(
            r#"<http://ex/s> <http://ex/p> "line\n\"quote\""@en ."#,
            "turtle",
        )
        .unwrap();
        // A non-divisible tail, unbound cells on either side of a bound
        // variable, escaped data, local terms, and a UTF-8 variable name.
        let values = (0..255).map(|n| format!(" {n}")).collect::<String>();
        let q = format!(
            "SELECT ?missing ?é ?x ?y ?last WHERE {{
                ?s ?p ?é VALUES ?x {{ UNDEF {values} \"local\" }} VALUES ?y {{ 1 {values} UNDEF }}
            }}"
        );
        let result = crate::query(&graph, &q).unwrap();
        assert_eq!(result.len(), 257 * 257);
        assert!(result.len() >= PAR_THRESHOLD);
        let expected = crate::json::to_sparql_json(&result);
        let bound = result.rows.iter().flatten().flatten().count();
        (graph, q, expected, bound)
    }

    #[test]
    fn other_streams_finish_encoding_on_the_pool_while_a_sink_is_busy() {
        let (graph, q, expected, bound) = materialised_json();
        assert!(crate::query_json(&graph, &q).unwrap() == expected);
        // An active evaluation capacity keeps serialization sequential.
        let serial = QueryBudget {
            strict_numeric_capacity: true,
            ..QueryBudget::unlimited()
        };
        CELLS.set(0);
        let chunks = crate::query_json_chunks_with_budget(&graph, &q, &serial).unwrap();
        assert!(chunks.concat() == expected);
        assert_eq!(CELLS.get(), bound);

        let budget = QueryBudget::unlimited();
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(2)
            .build()
            .unwrap();

        let stream = || {
            let mut body = String::new();
            CELLS.set(0);
            query_json_stream_with_budget(&graph, &q, &budget, |chunk| {
                // A worker may help with the initial fan-out. After delivery
                // starts, neither kind of caller should encode cells inline.
                if body.is_empty() && rayon::current_thread_index().is_some() {
                    CELLS.set(0);
                }
                body.push_str(&chunk);
                ControlFlow::Continue(())
            })
            .unwrap();
            assert!(body == expected, "different solution order or bytes");
            CELLS.get()
        };

        // Keep the outer sink on the stack while both kinds of caller run.
        // Its final callback still holds any stream-lifetime resources.
        let mut inline = None;
        query_json_stream_with_budget(&graph, &q, &budget, |chunk| {
            if chunk.ends_with("]}}") {
                inline = Some((stream(), pool.install(stream)));
            }
            ControlFlow::Continue(())
        })
        .unwrap();
        assert_eq!(inline, Some((0, 0)), "inline cells (external, Rayon)");
    }

    #[test]
    fn complete_fragments_reach_the_sink_in_order() {
        // A single worker encodes four equal fragments. Exercise the reviewed
        // accumulator through the real emitter, including coalesced flushes.
        let graph = Graph::new();
        let n = PAR_THRESHOLD.next_multiple_of(4);
        let pattern = GraphPattern::Values {
            variables: Vec::new(),
            bindings: vec![Vec::new(); n],
        };
        let first = r#"{"head":{"vars":[]},"results":{"bindings":[{}"#;
        let expected = first.to_owned() + &",{}".repeat(n - 1) + "]}}";
        let part = 3 * (n / 4);
        let head = first.len() - 3;
        rayon::ThreadPoolBuilder::new()
            .num_threads(1)
            .build()
            .unwrap()
            .install(|| {
                for (flush, lengths) in [
                    (Some(1), vec![head + part, part, part, part, 3]),
                    (Some(part + 1), vec![head + part, 2 * part, part + 3]),
                    (Some(expected.len()), vec![expected.len()]),
                    (None, vec![expected.len()]),
                ] {
                    let chunks = eval_select_json_chunks(&graph, &pattern, flush).unwrap();
                    assert_eq!(chunks.concat(), expected);
                    assert_eq!(chunks.iter().map(String::len).collect::<Vec<_>>(), lengths);
                }
            });
    }

    #[test]
    fn parallel_batches_preserve_json_bytes_and_stop_at_cancel() {
        let (graph, q, expected, bound) = materialised_json();
        for workers in [1, 3] {
            let pool = rayon::ThreadPoolBuilder::new()
                .num_threads(workers)
                .build()
                .unwrap();
            pool.install(|| {
                CELLS.set(0);
                let mut body = String::new();
                let mut chunks = 0;
                let mut encoded_at_first_flush = None;
                query_json_stream_with_budget(&graph, &q, &QueryBudget::unlimited(), |chunk| {
                    encoded_at_first_flush.get_or_insert(CELLS.get());
                    chunks += 1;
                    body.push_str(&chunk);
                    ControlFlow::Continue(())
                })
                .unwrap();
                assert!(chunks > 2);
                assert!(body == expected, "different solution order or bytes");
                if workers == 1 {
                    // Every worker call was on this thread. Repetitions
                    // must bypass the term writer inside each fragment.
                    assert!((1..bound).contains(&CELLS.get()));
                    assert_eq!(encoded_at_first_flush, Some(CELLS.get()));
                }

                // All fragments are ready, but cancellation must stop delivery.
                for stop in [1, 2] {
                    let flag = Arc::new(AtomicBool::new(false));
                    let budget = QueryBudget::cancelled_by(flag.clone());
                    let mut prefix = String::new();
                    let mut emitted = 0;
                    let error = query_json_stream_with_budget(&graph, &q, &budget, |chunk| {
                        emitted += 1;
                        prefix.push_str(&chunk);
                        if emitted == stop {
                            flag.store(true, Ordering::Relaxed);
                        }
                        ControlFlow::Continue(())
                    })
                    .unwrap_err();
                    assert_eq!(error, "query budget exceeded (cancelled)");
                    assert_eq!(emitted, stop, "delivered more fragments after cancellation");
                    assert!(expected.starts_with(&prefix));
                    assert!(!prefix.ends_with("]}}"));
                }
                let mut calls = 0;
                query_json_stream_with_budget(&graph, &q, &QueryBudget::unlimited(), |_| {
                    calls += 1;
                    ControlFlow::Break(())
                })
                .unwrap();
                assert_eq!(calls, 1);
            });
        }
    }
}

#[cfg(all(
    test,
    feature = "dp-planner",
    feature = "algebra-rewrite",
    feature = "value-join",
    not(feature = "yannakakis"),
    not(target_arch = "wasm32")
))]
#[test]
fn pending_filter_and_ask_plans_respect_interruptible_sort_limit() {
    let mut g = Graph::load_str(
        "@prefix : <urn:> . :s :type :T ; :id :one ; :p :k . :a :name :k .
         :d :by :s, :a ; :ed :s, :a . :b :type :U ; :link :t . :t :name :k .
         :s :link :a . :pad :q 1,2,3,4,5,6,7,8,9,10 .",
        "turtle",
    )
    .unwrap();
    let prepare = |body: &str| {
        prepare_without_rewrite(&format!("PREFIX : <urn:> SELECT * WHERE {{ {body} }}"))
    };
    let predicate = prepare("?s :type :T . ?s ?p ?o FILTER(?p = :p)");
    let union = prepare(
        "?s :type :T ; :id :one .
        { ?d :by ?s, ?a . ?a :name ?n FILTER(?s != ?a) }
        UNION { ?d :ed ?s, ?a . ?a :name ?n FILTER(?s != ?a) }",
    );
    let paths = prepare(
        "?s :type :T ; :link ?x . ?b :type :U ; :link ?y .
        ?x :name ?i . ?y :name ?j FILTER(?i = ?j)",
    );
    let pattern = |q: &crate::PreparedQuery| {
        let spargebra::Query::Select { pattern, .. } = q.query() else {
            panic!()
        };
        pattern.clone()
    };
    let (arms, ask) = (pattern(&union), pattern(&paths));
    let live = crate::QueryBudget::cancelled_by(Default::default());
    let check = |g: &Graph, budget: &crate::QueryBudget, accept| {
        IRI_FILTER_USED.take();
        let got = crate::query_prepared_with_budget(g, &predicate, budget).unwrap();
        assert_eq!(IRI_FILTER_USED.take(), accept);
        budget::with_budget(budget, || {
            let mut local = LocalVocab::for_dataset(g);
            filter_probe::ARM_PLANS.take();
            let bindings = filter_probe::try_root(g, &mut local, &arms, false).unwrap();
            assert_eq!(bindings.is_some(), accept);
            assert_eq!(filter_probe::ARM_PLANS.take(), if accept { 2 } else { 0 });
            assert_eq!(
                eqjoin::try_ask(g, &mut local, &ask).unwrap().is_some(),
                accept
            );
        });
        got
    };
    for (pending, fresh, _) in pending_cases(
        &g,
        "<urn:a> <urn:name> <urn:other> .",
        "<urn:a> <urn:name> <urn:k> .",
    ) {
        check(&pending, &live, true);
        let mut expected = crate::query_prepared(&fresh, &union).unwrap().rows;
        let mut got = crate::query_prepared_with_budget(&pending, &union, &live)
            .unwrap()
            .rows;
        let key = |row: &Vec<Option<Term>>| format!("{row:?}");
        got.sort_by_key(key);
        expected.sort_by_key(key);
        assert_eq!(got, expected);
        assert_eq!(
            eval_ask(&pending, &ask).unwrap(),
            !crate::query_prepared(&fresh, &paths).unwrap().is_empty()
        );
    }
    for (pending, fresh, _) in pending_cases(
        &g,
        "<urn:s> <urn:p> <urn:new> .",
        "<urn:s> <urn:p> <urn:k> .",
    ) {
        assert_eq!(
            check(&pending, &live, true).rows,
            crate::query_prepared(&fresh, &predicate).unwrap().rows
        );
    }
    let data: String = (0..65_536)
        .map(|i| format!("<urn:x{i}> <urn:other> <urn:y> .\n"))
        .collect();
    g.apply_delta_nquads(&data, "").unwrap();
    let expected = check(&g, &live, true);
    g.apply_delta_nquads("<urn:last> <urn:other> <urn:y> .", "")
        .unwrap();
    assert_eq!(g.store().overlay_len(), 65_537);
    assert_eq!(check(&g, &live, false).rows, expected.rows);
    assert_eq!(
        check(&g, &crate::QueryBudget::unlimited(), true).rows,
        expected.rows
    );
}

#[cfg(all(
    test,
    feature = "algebra-rewrite",
    not(feature = "yannakakis"),
    not(target_arch = "wasm32")
))]
#[test]
fn pending_predicate_seek_checks_live_count_before_opening_pso() {
    use sparq_core::store::Perm;
    let mut data = String::from("@prefix : <urn:> .");
    for i in 0..1024 {
        data.push_str(&format!(" :s{i} :type :T ; :p :v,1,2,3,4,5,6,7 ."));
    }
    let base = Graph::load_str(&data, "turtle").unwrap();
    let q = prepare_without_rewrite(
        "PREFIX : <urn:> SELECT ?s ?p ?o WHERE { ?s :type :T . ?s ?p ?o FILTER(?p = :p) }",
    );
    let live = crate::QueryBudget::cancelled_by(Default::default());
    let general = crate::QueryBudget {
        strict_numeric_capacity: true,
        ..Default::default()
    };
    for (pending, fresh, _) in pending_cases(
        &base,
        "<urn:s1023> <urn:p> <urn:new> .",
        "<urn:s1022> <urn:p> <urn:v> .",
    ) {
        let expected = crate::query_prepared_with_budget(&fresh, &q, &general).unwrap();
        bind_join_run_grouping::take_observed();
        IRI_FILTER_USED.take();
        let actual = crate::query_prepared_with_budget(&pending, &q, &live).unwrap();
        assert!(IRI_FILTER_USED.take());
        assert_eq!(actual.rows, expected.rows);
        // The saved count is exactly at the crossover. Only the insertion
        // alone makes it too large. The fallback must probe each subject.
        // Compact indexes lack PSO and the whole SPO range has changes.
        let scans = if expected.len() <= 8192 && base.store().has_perm(Perm::Pso) {
            1
        } else {
            1024
        };
        assert_eq!(bind_join_run_grouping::take_observed().1, scans);
    }
}
