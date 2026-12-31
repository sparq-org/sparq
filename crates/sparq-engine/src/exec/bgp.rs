use super::*;

// ---- BGP evaluation ----------------------------------------------------------

/// Evaluates a basic graph pattern, dispatching between a binary join plan and a
/// worst-case-optimal (Leapfrog Triejoin) plan. Cyclic BGPs — where binary plans
/// can blow up to an intermediate result far larger than the final answer (e.g.
/// triangles) — go to WCOJ, which runs in time `Õ(AGM bound)` and so is provably
/// optimal in the worst case. Acyclic (tree-shaped) BGPs use binary joins, which
/// are optimal for them and avoid LFTJ's per-tuple overhead. Both paths are
/// differentially tested to produce identical results.
/// Evaluate a SPARQL property path `subject <path> object` into bindings over its endpoint
/// variables. Computes the path's (start,end) id-pair relation recursively — transitive `+`/`*`
/// via BFS, zero-length `*`/`?` add identity over the graph's nodes — then constrains it by any
/// bound or repeated endpoint. Bound endpoints are PUSHED DOWN into the relation computation
/// ([`PathEnds`]): a bound subject turns `+`/`*` into a single-source directed BFS over sorted
/// range scans, a bound object traverses in reverse, and both-bound is a reachability test with
/// early exit — so `:s p+ ?x` costs `O(edges reachable)`, not the all-pairs closure. The
/// post-filter below stays as the correctness backstop (the pushdown contract allows supersets).
pub(super) fn eval_path(
    graph: &Graph,
    local: &mut LocalVocab,
    subject: &TermPattern,
    path: &PropertyPathExpression,
    object: &TermPattern,
) -> Result<Bindings, String> {
    enum End {
        Var(Variable),
        /// Whether it stands for a term of the pattern, in the sense of [`PathEnds`].
        Bound(Id, bool),
    }
    // LATERAL joins a path with the captured terms, so its endpoints stay variables.
    #[cfg(feature = "lateral")]
    let captured_is_term = local.lateral.is_none();
    #[cfg(not(feature = "lateral"))]
    let captured_is_term = true;
    let mut resolve = |t: &TermPattern| -> Result<End, String> {
        Ok(match t {
            TermPattern::Variable(v) => {
                let captured = local
                    .substitute_exists_domains
                    .then(|| local.correlation.get(v))
                    .flatten()
                    .map(|term| Term::clone(term));
                match captured {
                    Some(term) => {
                        let id = graph.id_of(&term).unwrap_or_else(|| local.intern(term));
                        End::Bound(id, captured_is_term)
                    }
                    None => End::Var(v.clone()),
                }
            }
            TermPattern::BlankNode(b) => End::Var(bnode_var(b)),
            other => {
                let term = term_pattern_to_term(other)?;
                // Keep absent constants as ordinary local IDs throughout
                // the recursive relation, so alternatives retain each identity.
                End::Bound(graph.id_of(&term).unwrap_or_else(|| local.intern(term)), true)
            }
        })
    };
    let (s_end, o_end) = (resolve(subject)?, resolve(object)?);
    let s_var = if let End::Var(v) = &s_end {
        Some(v.clone())
    } else {
        None
    };
    let o_var = if let End::Var(v) = &o_end {
        Some(v.clone())
    } else {
        None
    };
    let same_var = matches!((&s_var, &o_var), (Some(a), Some(b)) if a == b);
    let mut vars: Vec<Variable> = Vec::new();
    if let Some(v) = &s_var {
        vars.push(v.clone());
    }
    if let Some(v) = &o_var {
        if !same_var {
            vars.push(v.clone());
        }
    }
    let bound = |end| match end {
        End::Bound(id, is_term) => (Some(id), is_term),
        End::Var(_) => (None, false),
    };
    let ((s_bound, s_term), (o_bound, o_term)) = (bound(s_end), bound(o_end));
    let ends = PathEnds { s: s_bound, o: o_bound, s_term, o_term };
    // Use the same recursive rules on an empty active default graph. Its node
    // domain is empty, but concrete endpoints retain their original local IDs.
    let empty_graph;
    let active = if view::default_is_empty() {
        empty_graph = Graph::new();
        &empty_graph
    } else {
        graph
    };
    let pairs: Vec<(Id, Id)> = if same_var {
        match path {
            PropertyPathExpression::ZeroOrMore(_) | PropertyPathExpression::ZeroOrOne(_) => {
                graph_nodes(active)?.into_iter().map(|n| (n, n)).collect()
            }
            PropertyPathExpression::OneOrMore(a) => cyclic_nodes(active, a)?
                .into_iter()
                .map(|n| (n, n))
                .collect(),
            _ => path_bag_pairs(active, path, ends)?,
        }
    } else {
        path_bag_pairs(active, path, ends)?
    };
    let mut rows = Vec::new();
    for (s, o) in pairs {
        if s_bound.is_some_and(|b| s != b)
            || o_bound.is_some_and(|b| o != b)
            || (same_var && s != o)
        {
            continue;
        }
        check_path_growth(rows.len(), 1)?;
        let mut row: Row = SmallVec::new();
        if s_var.is_some() {
            row.push(s);
        }
        if o_var.is_some() && !same_var {
            row.push(o);
        }
        rows.push(row);
    }
    Ok(Bindings::unsorted(vars, rows))
}

/// Endpoint roles and optional scan hints. A concrete RDF term can
/// seed a nullable path even outside nodes(G); a variable merely constrained
/// by an optimization cannot. In particular, sequence midpoints remain
/// variables. Hints may return supersets, but must never invent relation pairs.
#[derive(Clone, Copy, Default)]
pub(super) struct PathEnds {
    pub(super) s: Option<Id>,
    pub(super) o: Option<Id>,
    pub(super) s_term: bool,
    pub(super) o_term: bool,
}

impl PathEnds {
    pub(super) const NONE: Self = Self {
        s: None,
        o: None,
        s_term: false,
        o_term: false,
    };

    pub(super) fn terms(s: Option<Id>, o: Option<Id>) -> Self {
        Self {
            s,
            o,
            s_term: s.is_some(),
            o_term: o.is_some(),
        }
    }

    /// Left side of a sequence: the midpoint is always a fresh variable.
    pub(super) fn left(self, midpoint: Option<Id>) -> Self {
        Self {
            s: self.s,
            o: midpoint,
            s_term: self.s_term,
            o_term: false,
        }
    }

    pub(super) fn right(self, midpoint: Option<Id>) -> Self {
        Self {
            s: midpoint,
            o: self.o,
            s_term: false,
            o_term: self.o_term,
        }
    }

    #[inline]
    pub(super) fn swapped(self) -> Self {
        Self {
            s: self.o,
            o: self.s,
            s_term: self.o_term,
            o_term: self.s_term,
        }
    }

    /// Concrete endpoints take precedence over variable hints when selecting
    /// a traversal seed (SPARQL 1.1 §18.4 term-var versus var-term rules).
    pub(super) fn seed(self) -> Option<(Id, Option<Id>, Dir, bool)> {
        if self.s_term || (!self.o_term && self.s.is_some()) {
            self.s.map(|s| (s, self.o, Dir::Fwd, self.s_term))
        } else {
            self.o.map(|o| (o, self.s, Dir::Rev, self.o_term))
        }
    }
}

/// When a `Sequence` has a bound outer endpoint, the midpoints reached by the
/// near hop are pushed one at a time into the far hop — but only while the
/// fan-out stays below this limit. Above it, the per-midpoint sub-evaluations
/// (each at least a binary search; a whole traversal for a recursive hop)
/// can exceed the single bulk evaluation they replace, so the far hop then
/// DELIBERATELY gets only the outer endpoint pushed and the midpoints meet in
/// the hash join instead.
pub(super) const SEQ_MIDPOINT_FANOUT_LIMIT: usize = 1024;

// SPARQL 1.1 §18.4 defines alternatives as multiset union and
// sequences as join followed by projection. Reachability operators deliberately
// retain the set evaluator below, so duplicate routes do not multiply p*/p+.
pub(super) fn path_bag_pairs(
    graph: &Graph,
    path: &PropertyPathExpression,
    ends: PathEnds,
) -> Result<Vec<(Id, Id)>, String> {
    use PropertyPathExpression as P;
    budget::check(0)?;
    match path {
        P::Reverse(inner) => Ok(path_bag_pairs(graph, inner, ends.swapped())?
            .into_iter()
            .map(|(s, o)| (o, s))
            .collect()),
        P::Alternative(left, right) => {
            let mut pairs = path_bag_pairs(graph, left, ends)?;
            let more = path_bag_pairs(graph, right, ends)?;
            check_path_growth(pairs.len(), more.len())?;
            pairs.extend(more);
            Ok(pairs)
        }
        P::Sequence(left, right) => {
            if let Some(s) = ends.s {
                let near = path_bag_pairs(graph, left, ends.left(None))?;
                let mut mids: FxHashMap<Id, usize> = FxHashMap::default();
                for &(start, mid) in &near {
                    if start == s {
                        *mids.entry(mid).or_default() += 1;
                    }
                }
                if mids.len() <= SEQ_MIDPOINT_FANOUT_LIMIT {
                    let mut pairs = Vec::new();
                    for (mid, count) in mids {
                        for (start, o) in path_bag_pairs(graph, right, ends.right(Some(mid)))? {
                            if start == mid {
                                check_path_growth(pairs.len(), count)?;
                                pairs.extend(std::iter::repeat_n((s, o), count));
                            }
                        }
                    }
                    return Ok(pairs);
                }
                join_path_bags(near, path_bag_pairs(graph, right, ends.right(None))?)
            } else if let Some(o) = ends.o {
                let near = path_bag_pairs(graph, right, ends.right(None))?;
                let mut mids: FxHashMap<Id, usize> = FxHashMap::default();
                for &(mid, end) in &near {
                    if end == o {
                        *mids.entry(mid).or_default() += 1;
                    }
                }
                if mids.len() <= SEQ_MIDPOINT_FANOUT_LIMIT {
                    let mut pairs = Vec::new();
                    for (mid, count) in mids {
                        for (s, end) in path_bag_pairs(graph, left, ends.left(Some(mid)))? {
                            if end == mid {
                                check_path_growth(pairs.len(), count)?;
                                pairs.extend(std::iter::repeat_n((s, o), count));
                            }
                        }
                    }
                    return Ok(pairs);
                }
                join_path_bags(path_bag_pairs(graph, left, PathEnds::NONE)?, near)
            } else {
                join_path_bags(
                    path_bag_pairs(graph, left, PathEnds::NONE)?,
                    path_bag_pairs(graph, right, PathEnds::NONE)?,
                )
            }
        }
        _ => {
            let pairs = path_pairs(graph, path, ends)?;
            budget::check(pairs.len())?;
            Ok(pairs.into_iter().collect())
        }
    }
}

pub(super) fn check_path_growth(current: usize, added: usize) -> Result<(), String> {
    let total = current
        .checked_add(added)
        .ok_or("property path multiplicity overflow")?;
    budget::check(total)
}

pub(super) fn join_path_bags(left: Vec<(Id, Id)>, right: Vec<(Id, Id)>) -> Result<Vec<(Id, Id)>, String> {
    let mut by_start: FxHashMap<Id, Vec<Id>> = FxHashMap::default();
    for (mid, end) in right {
        budget::check_row()?;
        by_start.entry(mid).or_default().push(end);
    }
    let mut pairs = Vec::new();
    for (start, mid) in left {
        budget::check(pairs.len())?;
        if let Some(ends) = by_start.get(&mid) {
            check_path_growth(pairs.len(), ends.len())?;
            pairs.extend(ends.iter().map(|&end| (start, end)));
        }
    }
    Ok(pairs)
}

/// All `(subject, object)` id pairs connected by a property path expression,
/// narrowed by any bound endpoints (see [`PathEnds`] for the exact contract).
/// Bound endpoints reach the leaves as range-scan prefixes and turn the
/// recursive operators into single-source directed traversals.
pub(super) fn path_pairs(
    graph: &Graph,
    path: &PropertyPathExpression,
    ends: PathEnds,
) -> Result<FxHashSet<(Id, Id)>, String> {
    use PropertyPathExpression as P;
    budget::check(0)?;
    Ok(match path {
        P::NamedNode(p) => predicate_pairs(graph, p, ends)?,
        P::Reverse(a) => path_pairs(graph, a, ends.swapped())?
            .into_iter()
            .map(|(s, o)| (o, s))
            .collect(),
        P::Sequence(a, c) => {
            if let Some(s) = ends.s {
                // Bound start: evaluate the near hop from `s` only, then push each
                // reached midpoint into the far hop (which also receives the bound
                // object, enabling early exit deeper down).
                let av = path_pairs(graph, a, ends.left(None))?;
                let mids: FxHashSet<Id> = av
                    .iter()
                    .filter(|&&(x, _)| x == s)
                    .map(|&(_, m)| m)
                    .collect();
                if mids.len() <= SEQ_MIDPOINT_FANOUT_LIMIT {
                    let mut out = FxHashSet::default();
                    for &m in &mids {
                        budget::check(out.len())?;
                        for (m2, o) in path_pairs(graph, c, ends.right(Some(m)))? {
                            if m2 == m {
                                out.insert((s, o));
                            }
                        }
                    }
                    out
                } else {
                    // Fan-out too large for per-midpoint pushes: the far hop gets
                    // only the outer bound endpoint.
                    join_seq(av, path_pairs(graph, c, ends.right(None))?)?
                }
            } else if let Some(o) = ends.o {
                // Bound object only: mirror image — far hop backwards from `o`,
                // midpoints pushed into the near hop as bound objects.
                let cv = path_pairs(graph, c, ends.right(None))?;
                let mids: FxHashSet<Id> = cv
                    .iter()
                    .filter(|&&(_, y)| y == o)
                    .map(|&(m, _)| m)
                    .collect();
                if mids.len() <= SEQ_MIDPOINT_FANOUT_LIMIT {
                    let mut out = FxHashSet::default();
                    for &m in &mids {
                        budget::check(out.len())?;
                        for (s, m2) in path_pairs(graph, a, ends.left(Some(m)))? {
                            if m2 == m {
                                out.insert((s, o));
                            }
                        }
                    }
                    out
                } else {
                    join_seq(path_pairs(graph, a, PathEnds::NONE)?, cv)?
                }
            } else {
                join_seq(
                    path_pairs(graph, a, PathEnds::NONE)?,
                    path_pairs(graph, c, PathEnds::NONE)?,
                )?
            }
        }
        // Endpoints push into BOTH branches of an alternative unchanged.
        P::Alternative(a, c) => {
            let mut s = path_pairs(graph, a, ends)?;
            s.extend(path_pairs(graph, c, ends)?);
            s
        }
        P::OneOrMore(a) | P::ZeroOrMore(a) => {
            let reflexive = matches!(path, P::ZeroOrMore(_));
            if let Some((start, target, dir, is_term)) = ends.seed() {
                // A variable hint outside nodes(G) cannot become a new ALP
                // source. Checking the two indexes avoids a full node scan.
                if !is_term && !is_graph_node(graph, start) {
                    FxHashSet::default()
                } else {
                    let mut reached = directed_reach(graph, a, start, target, dir)?;
                    if reflexive {
                        reached.insert(start);
                    }
                    reached
                        .into_iter()
                        .map(|end| match dir {
                            Dir::Fwd => (start, end),
                            Dir::Rev => (end, start),
                        })
                        .collect()
                }
            } else {
                let mut pairs = transitive_closure_pairs(path_pairs(graph, a, PathEnds::NONE)?)?;
                if reflexive {
                    pairs.extend(graph_nodes(graph)?.into_iter().map(|n| (n, n)));
                }
                pairs
            }
        }
        P::ZeroOrOne(a) => {
            let mut pairs = path_pairs(graph, a, ends)?;
            if let Some((node, target, _, is_term)) = ends.seed() {
                if target.is_none_or(|target| target == node)
                    && (is_term || is_graph_node(graph, node))
                {
                    pairs.insert((node, node));
                }
            } else {
                pairs.extend(graph_nodes(graph)?.into_iter().map(|n| (n, n)));
            }
            pairs
        }
        P::NegatedPropertySet(props) => negated_property_pairs(graph, props, ends)?,
    })
}

/// Hash join of two path relations on the shared midpoint (`a.end == c.start`). The output can
/// have many times the pairs of its inputs, and one midpoint can hold most of them.
pub(super) fn join_seq(
    av: FxHashSet<(Id, Id)>,
    cv: FxHashSet<(Id, Id)>,
) -> Result<FxHashSet<(Id, Id)>, String> {
    let mut by_start: FxHashMap<Id, Vec<Id>> = FxHashMap::default();
    for (m, o) in cv {
        budget::check_row()?;
        by_start.entry(m).or_default().push(o);
    }
    let mut out = FxHashSet::default();
    let mut unchecked = 0;
    for (s, m) in av {
        let ends = by_start.get(&m).map_or(&[][..], Vec::as_slice);
        unchecked += 1;
        for part in ends.chunks(budget::ROWS_PER_CHECK) {
            unchecked += part.len();
            if unchecked >= budget::ROWS_PER_CHECK {
                unchecked = 0;
                budget::check(out.len())?;
            }
            out.extend(part.iter().map(|&o| (s, o)));
        }
    }
    budget::check(out.len())?;
    Ok(out)
}

/// Traversal direction for [`directed_reach`]: forward follows the sub-path
/// from a bound SUBJECT; reverse walks it backwards from a bound OBJECT (the
/// O-leading permutations answer the reversed leaf scans).
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Dir {
    Fwd,
    Rev,
}

/// Single-source reachability (one or more steps) from `start` under the
/// sub-path: a budget-checked BFS whose frontier expansion is a bounded
/// sub-evaluation — for a plain-predicate sub-path, one sorted range scan
/// (`[Some(n), Some(p), None]`, or `[None, Some(p), Some(n)]` reversed) per
/// node. With `target` bound the walk is a reachability TEST and stops as soon
/// as the target is reached.
pub(super) fn directed_reach(
    graph: &Graph,
    sub: &PropertyPathExpression,
    start: Id,
    target: Option<Id>,
    dir: Dir,
) -> Result<FxHashSet<Id>, String> {
    // Plain-predicate fast path: successors come straight from a range scan
    // (no per-node relation set). `Some(None)` = predicate not in the
    // dictionary, hence no edges at all.
    let pid: Option<Option<Id>> = match sub {
        PropertyPathExpression::NamedNode(p) => Some(graph.id_of(&Term::NamedNode(p.clone()))),
        _ => None,
    };
    let step = |node: Id, out: &mut Vec<Id>| -> Result<(), String> {
        match pid {
            Some(None) => {}
            Some(Some(pid)) => {
                let pat: IdPattern = match dir {
                    Dir::Fwd => [Some(node), Some(pid), None],
                    Dir::Rev => [None, Some(pid), Some(node)],
                };
                let scan = graph.store().scan(&pat);
                let col = match dir {
                    Dir::Fwd => 2,
                    Dir::Rev => 0,
                };
                out.extend(scan.rows.iter().map(|r| scan.to_spo(r)[col]));
            }
            // Composite sub-path: one bounded sub-evaluation per node (its own
            // endpoints push recursively). The filter enforces the contract's
            // "may return extra relation pairs" clause.
            None => {
                let ends = match dir {
                    Dir::Fwd => PathEnds::terms(Some(node), None),
                    Dir::Rev => PathEnds::terms(None, Some(node)),
                };
                for (s, o) in path_pairs(graph, sub, ends)? {
                    match dir {
                        Dir::Fwd if s == node => out.push(o),
                        Dir::Rev if o == node => out.push(s),
                        _ => {}
                    }
                }
            }
        }
        Ok(())
    };
    let mut seen: FxHashSet<Id> = FxHashSet::default();
    let mut stack: Vec<Id> = Vec::new();
    let mut nexts: Vec<Id> = Vec::new();
    step(start, &mut nexts)?;
    loop {
        // Only new nodes go on the stack, so it never holds more than the graph has.
        for next in nexts.drain(..) {
            budget::check_row()?;
            if seen.insert(next) {
                if target == Some(next) {
                    return Ok(seen);
                }
                stack.push(next);
            }
        }
        budget::check(seen.len())?;
        let Some(n) = stack.pop() else { break };
        step(n, &mut nexts)?;
    }
    Ok(seen)
}

/// The nodes lying on a directed cycle of the sub-path's relation — exactly the
/// solutions of `?x p+ ?x` — via Kosaraju SCC over the base relation: every
/// member of an SCC of size >= 2, plus self-loop nodes. `O(V + E)` instead of
/// the all-pairs closure's `O(V·E)`.
pub(super) fn cyclic_nodes(graph: &Graph, sub: &PropertyPathExpression) -> Result<FxHashSet<Id>, String> {
    let base = path_pairs(graph, sub, PathEnds::NONE)?;
    let mut adj: FxHashMap<Id, Vec<Id>> = FxHashMap::default();
    let mut radj: FxHashMap<Id, Vec<Id>> = FxHashMap::default();
    let mut cyclic: FxHashSet<Id> = FxHashSet::default();
    for &(s, o) in &base {
        if s == o {
            cyclic.insert(s); // self-loop: a 1-cycle
        }
        adj.entry(s).or_default().push(o);
        radj.entry(o).or_default().push(s);
    }
    // Pass 1: iterative DFS post-order (every node with an out-edge is a root
    // candidate; sinks are reached as children — a cycle member always has an
    // out-edge, so coverage is complete).
    let mut order: Vec<Id> = Vec::new();
    let mut visited: FxHashSet<Id> = FxHashSet::default();
    let mut steps = 0usize;
    let roots: Vec<Id> = adj.keys().copied().collect();
    for &root in &roots {
        if !visited.insert(root) {
            continue;
        }
        let mut stack: Vec<(Id, usize)> = vec![(root, 0)];
        while let Some(frame) = stack.last_mut() {
            steps += 1;
            if steps & 0x3FF == 0 {
                budget::check(order.len())?;
            }
            let (n, i) = *frame;
            match adj.get(&n).and_then(|v| v.get(i).copied()) {
                Some(m) => {
                    frame.1 += 1;
                    if visited.insert(m) {
                        stack.push((m, 0));
                    }
                }
                None => {
                    order.push(n);
                    stack.pop();
                }
            }
        }
    }
    // Pass 2: components of the TRANSPOSE graph, roots taken in reverse
    // post-order; a component of >= 2 members is a cycle through all of them.
    let mut assigned: FxHashSet<Id> = FxHashSet::default();
    for &root in order.iter().rev() {
        if !assigned.insert(root) {
            continue;
        }
        let mut members: Vec<Id> = vec![root];
        let mut stack: Vec<Id> = vec![root];
        while let Some(n) = stack.pop() {
            steps += 1;
            if steps & 0x3FF == 0 {
                budget::check(members.len())?;
            }
            if let Some(ps) = radj.get(&n) {
                for &m in ps {
                    if assigned.insert(m) {
                        members.push(m);
                        stack.push(m);
                    }
                }
            }
        }
        if members.len() >= 2 {
            cyclic.extend(members);
        }
    }
    Ok(cyclic)
}

/// Visit the triples of `pattern` in batches, without holding a merged or decoded
/// range. A long range polls for interrupts as it goes. It is not generic: a call per batch
/// costs nothing, and a copy per caller adds up in the browser bundle.
fn visit_range(
    graph: &Graph,
    pattern: &IdPattern,
    sort_col: Option<usize>,
    visit: &mut dyn FnMut(&sparq_core::store::Scan<'_>, &[[Id; 3]]),
) -> Result<(), String> {
    let mut poll = RangePoll::default();
    let flow = graph.store().scan_batches(pattern, sort_col, |scan| {
        for rows in scan.rows.chunks(DISTINCT_POLL_MASK + 1) {
            if poll.interrupted(rows.len()) {
                return ControlFlow::Break(());
            }
            visit(&scan, rows);
        }
        ControlFlow::Continue(())
    });
    match flow {
        // The budget keeps the reason for the interrupt.
        ControlFlow::Break(()) => budget::check(0),
        ControlFlow::Continue(()) => Ok(()),
    }
}

/// All `(s, o)` for a single predicate IRI (empty if the predicate isn't in the
/// graph), narrowed by any bound endpoints — `[s?, p, o?]` is always a single
/// contiguous range in some built permutation.
pub(super) fn predicate_pairs(
    graph: &Graph,
    p: &oxrdf::NamedNode,
    ends: PathEnds,
) -> Result<FxHashSet<(Id, Id)>, String> {
    let mut out = FxHashSet::default();
    if let Some(pid) = graph.id_of(&Term::NamedNode(p.clone())) {
        visit_range(graph, &[ends.s, Some(pid), ends.o], None, &mut |scan, rows| {
            if out.is_empty() {
                out.reserve(scan.rows.len());
            }
            out.extend(rows.iter().map(|r| {
                let t = scan.to_spo(r);
                (t[0], t[2])
            }));
        })?;
    }
    Ok(out)
}

/// `!(...)` — every edge whose predicate is NOT in the excluded set. A bound
/// endpoint narrows the scan to that one node's triples; the fully-unbound case
/// walks a P-leading permutation and skips each excluded predicate's block within
/// a batch by binary search, with no set probe per excluded triple.
pub(super) fn negated_property_pairs(
    graph: &Graph,
    props: &[oxrdf::NamedNode],
    ends: PathEnds,
) -> Result<FxHashSet<(Id, Id)>, String> {
    let excluded: FxHashSet<Id> = props.iter().filter_map(|p| graph.id_of(&Term::NamedNode(p.clone()))).collect();
    let mut out = FxHashSet::default();
    // Both BUILT index sets contain a P-leading permutation (PSO full / POS
    // compact) for the unbound case. Any other order probes each triple.
    let open = ends.s.is_none() && ends.o.is_none();
    visit_range(graph, &[ends.s, None, ends.o], open.then_some(1), &mut |scan, rows| {
        if scan.perm.order()[0] != 1 {
            for r in rows {
                let t = scan.to_spo(r);
                if !excluded.contains(&t[1]) {
                    out.insert((t[0], t[2]));
                }
            }
            return;
        }
        let mut i = 0;
        while i < rows.len() {
            let p = rows[i][0];
            let j = i + rows[i..].partition_point(|r| r[0] == p);
            if !excluded.contains(&p) {
                for r in &rows[i..j] {
                    let t = scan.to_spo(r);
                    out.insert((t[0], t[2]));
                }
            }
            i = j;
        }
    })?;
    Ok(out)
}

// Structural nullability is a conservative substitution guard; the
// actual relation still follows endpoint roles and sequence's fresh midpoint.
pub(super) fn path_nullable(path: &PropertyPathExpression) -> bool {
    use PropertyPathExpression as P;
    match path {
        P::NamedNode(_) | P::NegatedPropertySet(_) => false,
        P::ZeroOrMore(_) | P::ZeroOrOne(_) => true,
        P::Reverse(inner) | P::OneOrMore(inner) => path_nullable(inner),
        P::Sequence(left, right) => path_nullable(left) && path_nullable(right),
        P::Alternative(left, right) => path_nullable(left) || path_nullable(right),
    }
}

// Dictionary membership also includes predicate-only terms.
pub(super) fn is_graph_node(graph: &Graph, id: Id) -> bool {
    [[Some(id), None, None], [None, None, Some(id)]].iter().any(|pattern| {
        let first = graph.store().scan_batches(pattern, None, |_| ControlFlow::Break(()));
        first.is_break()
    })
}

/// Every id that appears as a subject or object (the domain of zero-length path matches).
pub(super) fn graph_nodes(graph: &Graph) -> Result<FxHashSet<Id>, String> {
    let mut s = FxHashSet::default();
    visit_range(graph, &[None; 3], None, &mut |scan, rows| {
        for r in rows {
            let t = scan.to_spo(r);
            s.insert(t[0]);
            s.insert(t[2]);
        }
    })?;
    Ok(s)
}

/// Transitive (NOT reflexive) closure of a pair relation — a walk of reachability from each start.
pub(super) fn transitive_closure_pairs(pairs: FxHashSet<(Id, Id)>) -> Result<FxHashSet<(Id, Id)>, String> {
    let mut adj: FxHashMap<Id, Vec<Id>> = FxHashMap::default();
    for (s, o) in pairs {
        budget::check_row()?;
        adj.entry(s).or_default().push(o);
    }
    let mut out: FxHashSet<(Id, Id)> = FxHashSet::default();
    let mut seen: FxHashSet<Id> = FxHashSet::default();
    let mut stack: Vec<Id> = Vec::new();
    let mut pops = 0;
    for &start in adj.keys() {
        budget::check(out.len())?;
        seen.clear();
        let mut node = Some(start);
        while let Some(n) = node {
            // Only new nodes go on the stack, so it never holds more than the graph has.
            for &next in adj.get(&n).into_iter().flatten() {
                budget::check_row()?;
                if seen.insert(next) {
                    out.insert((start, next));
                    stack.push(next);
                }
            }
            node = stack.pop();
            pops += 1;
            if pops % budget::ROWS_PER_CHECK == 0 {
                budget::check(out.len())?;
            }
        }
    }
    budget::check(out.len())?;
    Ok(out)
}

pub(super) fn eval_bgp(graph: &Graph, patterns: &[TriplePattern]) -> Result<Bindings, String> {
    eval_bgp_from::<false>(graph, patterns, None, None)
}

/// Keep the alternate index out of ordinary queries, including lean builds
/// where only the default graph planner is reachable.
pub(super) fn eval_bgp_from<const MIXED: bool>(
    graph: &Graph,
    patterns: &[TriplePattern],
    alternate: Option<(usize, &sparq_core::store::TripleStore)>,
    input: Option<Bindings>,
) -> Result<Bindings, String> {
    let (alternate, input) = if MIXED {
        (alternate, input)
    } else {
        (None, None)
    };
    if input.as_ref().is_some_and(|table| table.rows.is_empty()) {
        // The entry point recovers the full schema on an empty result.
        return Ok(Bindings::unsorted(vec![], vec![]));
    }
    if patterns.is_empty() {
        return Ok(input.unwrap_or_else(|| Bindings::unsorted(vec![], vec![Row::new()])));
    }
    // DefaultGraphMode::Empty (L1 dataset view): a non-empty BGP at top-level
    // graph scope has ZERO rows, with its normal variable schema (the empty BGP
    // above keeps its unit row; GRAPH scope suspends the flag).
    if view::default_is_empty() {
        return Ok(Bindings::unsorted(collect_vars(patterns), vec![]));
    }
    // RDF 1.2 triple-term patterns with variables decompose into synthetic-variable
    // slots + structural-unification relations, joined by the ordinary machinery (F14).
    let (rewritten, constraints) = extract_quoted_constraints(patterns);
    if !constraints.is_empty() && input.is_none() {
        // zk-trace: structural-unification relations scan the store without
        // per-pattern attribution — mark Op::QuotedTriples so a consumer
        // fails closed (ZkTrace::first_uncaptured).
        #[cfg(feature = "zk")]
        let _zk = crate::zk::op_scope(crate::zk::Op::QuotedTriples);
        let bindings = eval_bgp_from::<MIXED>(graph, &rewritten, alternate, None)?;
        return join_quoted_constraints(graph, bindings, &constraints);
    }
    // Even an acyclic block can form a cycle with the input table. If a
    // scan supplies only part of the key, joining on it can multiply rows
    // before another scan or triple-term constraint supplies the rest.
    if !constraints.is_empty()
        || !bgp_uses_binary(patterns)
        || input
            .as_ref()
            .is_some_and(|table| split_input_keys(patterns, table))
    {
        let bindings = eval_bgp_wcoj(graph, &rewritten, alternate, input.as_ref(), &constraints, usize::MAX)?;
        // The key trie is a semijoin. Restore multiplicity, unbound cells
        // and the columns that were private to the input.
        return Ok(match input {
            Some(input) => join_bindings(input, bindings),
            None => bindings,
        });
    }
    // (sq-5zf8i / §A4) Acyclic BGP: optionally run the Yannakakis bottom-up
    // full-semijoin PREPASS before the binary join (opt-in `yannakakis` feature, OFF by
    // default). Routed here, on the SAME acyclic branch that already chooses the binary
    // plan over LFTJ — so cyclic BGPs (handled above) keep the existing LFTJ unchanged.
    // The prepass internally cost-gates and falls back to `eval_bgp_binary` when there is
    // nothing to gain; its result is identical to the binary plan (semijoin reduction is
    // answer-preserving), so with the feature OFF this is byte-identical to before.
    #[cfg(feature = "yannakakis")]
    if !MIXED && patterns.len() >= 2 {
        return eval_bgp_yannakakis(graph, patterns, &[]);
    }
    eval_bgp_binary_from::<MIXED>(graph, patterns, &[], &[], alternate, input)
}
