//! Project away existential witnesses before a many-to-many join. At an
//! unordered DISTINCT root only the existence of a witness for each output
//! matters. Never reorder under a slice or an enclosing algebra operator.

use super::*;

pub(super) fn try_join(
    graph: &Graph,
    local: &LocalVocab,
    inner: &GraphPattern,
) -> Result<Option<Bindings>, String> {
    let GraphPattern::Project { inner, variables } = inner else {
        return Ok(None);
    };

    #[cfg(feature = "zk")]
    if crate::zk::enabled() {
        return Ok(None);
    }
    // An overlay prevents batching index probes, so each new probe
    // can rescan all pending deletions.
    if graph.store().has_overlay()
        || !local.correlation.is_empty()
        || local.substitute_exists_domains
        || view::default_is_empty()
        || budget::working_set_limited()
        || budget::evaluation_capacity_active()
        || trace::enabled()
    {
        return Ok(None);
    }
    let result = match variables.as_slice() {
        [v] => nested_anti(graph, inner, v)?,
        [x, y] if x != y && is_conjunctive(inner) => pairs(graph, inner, variables)?,
        _ => None,
    };
    #[cfg(test)]
    if result.is_some() {
        FIRED.set(true);
    }
    Ok(result.map(|rows| Bindings::unsorted(variables.clone(), rows)))
}

/// Keep the ordinary BGP plan for budget polling and for compressed indexes,
/// where indexed joins can decode a block separately for each key.
fn arm_rows(graph: &Graph, patterns: &[TriplePattern]) -> Result<Bindings, String> {
    #[cfg(feature = "dp-planner")]
    if !budget::active() && !graph.store().has_compressed_indexes() {
        return eval_flat_select(graph, patterns, &[], BgpOutput::PlainSelect);
    }
    budget::check(0)?;
    let rows = eval_bgp(graph, patterns)?;
    budget::check(0)?;
    Ok(rows)
}

/// A OPTIONAL { B OPTIONAL { C } FILTER(!BOUND(c)) } FILTER(!BOUND(b))
/// becomes A MINUS (B MINUS C) when each witness is mandatory on the
/// right, absent on the left, and the domains overlap at both joins.
/// The inner test is evaluated on the merged row, so c must also be
/// absent from A. Only A's projected column survives.
fn nested_anti(
    graph: &Graph,
    body: &GraphPattern,
    output: &Variable,
) -> Result<Option<Vec<Row>>, String> {
    use GraphPattern::{Bgp, Filter, LeftJoin};
    let Filter { expr, inner } = body else {
        return Ok(None);
    };
    let LeftJoin {
        left: a,
        right,
        expression: Some(cond),
    } = inner.as_ref()
    else {
        return Ok(None);
    };
    let LeftJoin {
        left: b,
        right: c,
        expression: None,
    } = right.as_ref()
    else {
        return Ok(None);
    };
    let (Some(outer), Some(inner)) = (as_not_bound_var(expr), as_not_bound_var(cond)) else {
        return Ok(None);
    };
    let (Bgp { patterns: ap }, Bgp { patterns: bp }, Bgp { patterns: cp }) =
        (a.as_ref(), b.as_ref(), c.as_ref())
    else {
        return Ok(None);
    };
    if !theta_antijoin::enabled()
        || [ap, bp, cp]
            .iter()
            .any(|p| p.is_empty() || p.iter().any(has_quoted_triple_term) || !bgp_uses_binary(p))
    {
        return Ok(None);
    }
    let av = collect_vars(ap);
    let bv = collect_vars(bp);
    let cv = collect_vars(cp);
    if !av.contains(output)
        || !bv.contains(&outer)
        || av.contains(&outer)
        || !cv.contains(&inner)
        || bv.contains(&inner)
        || av.contains(&inner)
        || !bv.iter().any(|v| av.contains(v))
        || !cv.iter().any(|v| bv.contains(v))
    {
        return Ok(None);
    }
    // A bare BOUND test has no equality correlation. In builds with
    // static decline, reject the seeded plan before touching A as usual.
    #[cfg(feature = "antijoin-static-decline")]
    if !static_decline(cond, a, &bv.into_iter().collect()) {
        return Ok(None);
    }
    let mandatory = arm_rows(graph, ap)?;
    if mandatory.rows.is_empty() {
        return Ok(Some(Vec::new()));
    }
    let exclude = anti_join(arm_rows(graph, bp)?, arm_rows(graph, cp)?);
    let kept = anti_join(mandatory, exclude);
    let mut result = project_bindings(kept, std::slice::from_ref(output));
    distinct_bindings(&mut result);
    Ok(Some(result.rows))
}

/// These BGPs bind every shared variable. For one key in ascending ID
/// order a single cursor suffices, even with duplicates on either side.
/// Check the actual rows since another scan order can also be monotone
/// on the key. If only the larger input is ordered, sort the smaller one
/// in place as for a single-key OPTIONAL.
fn anti_join(mut left: Bindings, mut right: Bindings) -> Bindings {
    if left.rows.is_empty() || right.rows.is_empty() {
        return left;
    }
    let mut shared = left
        .vars
        .iter()
        .enumerate()
        .filter_map(|(l, v)| right.col(v).map(|r| (l, r)));
    if let (Some((l, r)), None) = (shared.next(), shared.next()) {
        let left_sorted = left.rows.is_sorted_by_key(|row| row[l]);
        let right_sorted = right.rows.is_sorted_by_key(|row| row[r]);
        match (left_sorted, right_sorted) {
            (true, true) => {}
            (false, true) if left.rows.len() < right.rows.len() => {
                left.rows.sort_unstable_by_key(|row| row[l]);
                left.sorted_by = Some(left.vars[l].clone());
            }
            (true, false) if right.rows.len() < left.rows.len() => {
                right.rows.sort_unstable_by_key(|row| row[r]);
            }
            _ => return minus_bindings(left, right),
        }
        #[cfg(test)]
        MERGES.set(MERGES.get() + 1);
        let mut rows = right.rows.as_slice();
        left.retain_rows(|row| {
            let key = row[l];
            rows = &rows[gallop(rows, |other| other[r] < key)..];
            rows.first().is_none_or(|other| other[r] != key)
        });
        return left;
    }
    minus_bindings(left, right)
}

struct Probe<'a> {
    position: usize,
    inputs: SmallVec<[&'a TriplePattern; 4]>,
}

#[derive(Default)]
struct PairPlan<'a> {
    seed_rows: usize,
    #[cfg(feature = "dp-planner")]
    dp_active: bool,
    peak: f64,
    rows: f64,
    probes: FxHashMap<&'a TriplePattern, Probe<'a>>,
}

impl<'a> PairPlan<'a> {
    // A singleton seed makes the first probe cheap, but later joins can
    // expand it. Intersecting filters on a hidden key can also turn a
    // later scan into repeated probes.
    #[cfg(feature = "dp-planner")]
    fn risks_repeated_probes(&self, patterns: &[TriplePattern], plan: &[Prepared]) -> bool {
        // Repeated probes require at least two driver keys.
        if !plan.iter().any(|p| p.prefer_bind(2)) {
            return false;
        }
        let seed_rows = plan[goo_seed(plan)].est;
        let mut restricted = FxHashSet::default();
        patterns.iter().zip(plan).any(|(pattern, p)| {
            let mut vars = p.pos_vars.iter().flatten();
            if let (Some(v), None) = (vars.next(), vars.next()) {
                if !restricted.insert(v) {
                    return true;
                }
            }
            self.probes
                .get(pattern)
                .is_some_and(|probe| seed_rows > 1 || probe.inputs.len() > 1)
        })
    }

    // Under skew the original join can still have only the seed rows
    // after several joins. A large arm seed would force a full scan.
    // For later inputs we need a predicted probe so arm_estimate can
    // verify its direction and the restrictions on its keys.
    fn risks_losing_probe(&self, arm: &[TriplePattern], plan: &[Prepared]) -> bool {
        let seed = goo_seed(plan);
        plan.iter().enumerate().any(|(i, p)| {
            p.prefer_bind(self.seed_rows) && (i == seed || !self.probes.contains_key(&arm[i]))
        })
    }

    fn add_component(
        &mut self,
        graph: &Graph,
        patterns: &'a [TriplePattern],
        prepared: &[Prepared],
    ) {
        let (rows, peak) = binary_cardinalities(graph, prepared, |(i, position, done)| {
            let inputs = patterns
                .iter()
                .zip(done)
                .filter_map(|(p, &joined)| joined.then_some(p))
                .collect();
            self.probes.insert(&patterns[i], Probe { position, inputs });
        });
        self.peak = self.peak.max(peak);
        self.rows += rows;
    }
}

fn pairs(
    graph: &Graph,
    inner: &GraphPattern,
    variables: &[Variable],
) -> Result<Option<Vec<Row>>, String> {
    // Compressed probes cannot share a borrowed range. Even a single
    // restriction can yield far fewer keys than its estimate.
    if graph.store().has_compressed_indexes() {
        return Ok(None);
    }
    let (x, y) = (&variables[0], &variables[1]);
    let mut patterns = Vec::new();
    let mut filters = Vec::new();
    flatten_conjunction(inner, &mut patterns, &mut filters);
    // Bound the search for a separator. Keep cyclic joins, embedded terms
    // and patterns with more than two variables on the ordinary planner.
    if !(3..=32).contains(&patterns.len())
        || patterns.iter().any(|p| {
            has_quoted_triple_term(p) || matches!(p.predicate, NamedNodePattern::Variable(_))
        })
        || !bgp_uses_binary(&patterns)
    {
        return Ok(None);
    }
    budget::check(0)?;
    let binds = |p: &TriplePattern, v| {
        term_pattern_has_var(&p.subject, v) || term_pattern_has_var(&p.object, v)
    };
    let edge = patterns.iter().position(|p| binds(p, x) && binds(p, y));
    // Count every restriction outside the projected edge, including
    // patterns with a hidden subject or object. Their intersection can
    // turn a planned scan into a separate probe for every surviving key.
    let counts = [x, y].map(|v| patterns.iter().filter(|p| binds(p, v)).count());
    if counts.iter().any(|&n| n > 1 + usize::from(edge.is_some())) {
        return Ok(None);
    }
    // For a single isolated pair, let the ordinary value join handle
    // the equality without planning separate membership sets.
    if let Some(i) = edge {
        if counts == [1, 1] {
            let (pat, _, unsat) = prepare_pattern(graph, &patterns[i])?;
            if unsat || graph.store().estimate(&pat) <= 1 {
                return Ok(None);
            }
        }
    }
    // Cost the same components as the ordinary value join. Counting a
    // Cartesian product here would hide selective probes on either side.
    let plan = component_join_plan(&patterns, &filters);
    let components: SmallVec<[&[TriplePattern]; 2]> = match &plan {
        Some(plan) => plan
            .components
            .iter()
            .map(|c| c.patterns.as_slice())
            .collect(),
        None => smallvec::smallvec![patterns.as_slice()],
    };
    let mut original = PairPlan::default();
    for component in components {
        let prepared = prepare_bgp(graph, component)?;
        if prepared.iter().any(|p| p.est == 0) {
            return Ok(None);
        }
        // DP starts at three patterns. Leave enumeration and any budget
        // fallback to the ordinary executor.
        #[cfg(feature = "dp-planner")]
        let dp = crate::dp::active().filter(|_| component.len() >= 3);
        // Only the component containing the projected pair can be split.
        // A disconnected equality has its own independent seed.
        if component.iter().any(|p| binds(p, x)) {
            original.seed_rows = prepared[goo_seed(&prepared)].est;
            #[cfg(feature = "dp-planner")]
            {
                original.dp_active = dp.is_some_and(|cfg| cfg.max_subgraphs > 0);
            }
        }
        original.add_component(graph, component, &prepared);
        #[cfg(feature = "dp-planner")]
        if dp.is_some() && original.risks_repeated_probes(component, &prepared) {
            return Ok(None);
        }
    }
    // Keep the validated greedy order even if an isolated arm fits
    // the DP budget and its original component does not.
    let run = || {
        if let Some(i) = edge {
            let mut rest = patterns.clone();
            let edge = rest.remove(i);
            restrict_edge(graph, edge, rest, variables, &filters, &original)
        } else {
            join_arms(graph, &patterns, variables, &filters, &original)
        }
    };
    #[cfg(feature = "dp-planner")]
    let run = || crate::without_dp_planner(run);
    run()
}

/// Plan every arm from statistics before checking any live index range.
/// A probe on the same endpoint can still reach new keys if the split
/// removes an earlier restriction, even several joins upstream.
fn arm_estimate<'a>(
    graph: &Graph,
    arm: &'a [TriplePattern],
    prepared: &[Prepared],
    original: &PairPlan<'_>,
) -> Option<PairPlan<'a>> {
    let mut candidate = PairPlan::default();
    candidate.add_component(graph, arm, prepared);
    if candidate.peak > original.peak {
        return None;
    }
    for p in arm {
        if let Some(required) = original.probes.get(p) {
            let probe = candidate.probes.get(p)?;
            if probe.position != required.position
                || !required.inputs.iter().all(|v| probe.inputs.contains(v))
            {
                return None;
            }
        }
    }
    candidate.seed_rows = prepared[goo_seed(prepared)].est;
    Some(candidate)
}

fn bounded_arm(
    graph: &Graph,
    arm: &[TriplePattern],
    prepared: &[Prepared],
    candidate: &PairPlan<'_>,
) -> bool {
    // Average fan-out can hide a single hot key. Unary patterns only
    // restrict a connected join. Skip the key checks when even the full
    // product of the binary relations is small.
    let binary = prepared
        .iter()
        .enumerate()
        .filter(|(_, p)| matches!(&p.pos_vars, [Some(s), None, Some(o)] if s != o));
    const SMALL_PRODUCT: usize = 16_384;
    if binary.clone().count() < 2
        || binary
            .clone()
            .fold(1usize, |n, (_, p)| n.saturating_mul(p.est))
            <= SMALL_PRODUCT
    {
        return true;
    }

    // Any connected intermediate can be enumerated from its one
    // expanding relation if every other relation is unique on each
    // shared key. This bounds its size even for a bushy join tree.
    let shared = |v: &Variable| {
        binary
            .clone()
            .filter(|(_, q)| q.var_pos(v).is_some())
            .count()
            > 1
    };
    // A probe may return far fewer rows than its estimated fan-out.
    // Bound each uniqueness scan by the bind crossover from the seed
    // even when a later join is estimated to scan the whole relation.
    let mut expanding = binary.clone().filter(|(i, p)| {
        candidate.probes.contains_key(&arm[*i])
            || p.prefer_bind(candidate.seed_rows)
            || p.pos_vars
                .iter()
                .enumerate()
                .any(|(pos, var)| var.as_ref().is_some_and(&shared) && !unique_on(graph, p, pos))
    });
    expanding.nth(1).is_none()
}

fn unique_on(graph: &Graph, p: &Prepared, pos: usize) -> bool {
    let mut last = None;
    all_keys(graph, p, pos, |id| last.replace(id) != Some(id))
}

fn plain_strings(graph: &Graph, p: &Prepared) -> bool {
    all_keys(graph, p, 2, |id| {
        graph.dict().plain_string_value(id).is_some()
    })
}

/// Check a sorted column of a predicate range. A compact index may lack
/// the requested order.
fn all_keys(graph: &Graph, p: &Prepared, pos: usize, mut accept: impl FnMut(Id) -> bool) -> bool {
    #[cfg(test)]
    eqjoin::observe_scan(p.id_pat);
    graph
        .store()
        .scan_batches(&p.id_pat, Some(pos), |scan| {
            if scan.perm.order()[1] != pos {
                return ControlFlow::Break(());
            }
            for rows in scan.rows.chunks(4096) {
                if budget::exhausted(0) || !rows.iter().all(|r| accept(r[1])) {
                    return ControlFlow::Break(());
                }
            }
            ControlFlow::Continue(())
        })
        .is_continue()
}

/// A triple with both projected endpoints and a fixed predicate already
/// enumerates unique pairs. Each remaining component must constrain exactly
/// one endpoint, so its entire contribution is a set of allowed IDs.
fn restrict_edge(
    graph: &Graph,
    edge: TriplePattern,
    rest: Vec<TriplePattern>,
    vars: &[Variable],
    filters: &[Expression],
    original: &PairPlan<'_>,
) -> Result<Option<Vec<Row>>, String> {
    // A single predicate range must cover both equality keys. Subjects
    // cannot be strings, and different predicates need independent checks.
    let alias = match filters {
        [] => None,
        [expr] => {
            let Some((a, b)) = eqjoin::as_var_eq(expr) else {
                return Ok(None);
            };
            let (target, hidden) = match (vars.contains(a), vars.contains(b)) {
                (true, false) => (a, b),
                (false, true) => (b, a),
                _ => return Ok(None),
            };
            if !term_pattern_has_var(&edge.object, target)
                || rest.iter().any(|p| {
                    term_pattern_has_var(&p.subject, target)
                        || term_pattern_has_var(&p.object, target)
                        || term_pattern_has_var(&p.subject, hidden)
                })
                || !rest.iter().any(|p| {
                    p.predicate == edge.predicate && term_pattern_has_var(&p.object, hidden)
                })
            {
                return Ok(None);
            }
            Some((target, hidden))
        }
        _ => return Ok(None),
    };
    let edge = std::slice::from_ref(&edge);
    let edge_plan = prepare_bgp(graph, edge)?;
    if arm_estimate(graph, edge, &edge_plan, original).is_none() {
        return Ok(None);
    }
    let (labels, n) = pattern_components(&rest, |v| vars.contains(v));
    let mut groups = vec![Vec::new(); n];
    for (tp, label) in rest.into_iter().zip(labels) {
        groups[label].push(tp);
    }
    let p = &edge_plan[0];
    let mut arms = Vec::new();
    for group in &groups {
        let bound = collect_vars(group);
        let (col, key) = if let Some((target, hidden)) = alias.filter(|(_, v)| bound.contains(v)) {
            if vars.iter().any(|v| bound.contains(v)) {
                return Ok(None);
            }
            (usize::from(target == &vars[1]), hidden)
        } else {
            let col = match (bound.contains(&vars[0]), bound.contains(&vars[1])) {
                (true, false) => 0,
                (false, true) => 1,
                _ => return Ok(None),
            };
            (col, &vars[col])
        };
        let plan = prepare_bgp(graph, group)?;
        if vars.contains(key) && original.risks_losing_probe(group, &plan) {
            return Ok(None);
        }
        let Some(candidate) = arm_estimate(graph, group, &plan, original) else {
            return Ok(None);
        };
        arms.push((candidate, group, plan, col, key));
    }
    // Plan in seed order. Only the descriptors move here, before any
    // range checks or row sorts. A disconnected equality cannot seed a
    // probe by term identity, so it comes last.
    arms.sort_by_key(|(arm, _, _, _, key)| (!vars.contains(key), arm.seed_rows));
    // At most one arm restricts each endpoint. Before building a second
    // arm, check whether the first alone could drive an edge probe.
    if let [(candidate, _, plan, _, key), _] = arms.as_slice() {
        let keys = plan
            .iter()
            .filter_map(|q| {
                let pos = q.var_pos(key)?;
                Some(pattern_var_ndv(graph, &q.id_pat, pos, q.est))
            })
            .fold(candidate.rows, f64::min)
            .ceil() as usize;
        if p.prefer_bind(keys) {
            return Ok(None);
        }
    }
    // Rule out non-string ranges before materialising any arm. Never
    // scan a whole column just to qualify a potential indexed probe.
    if (alias.is_some() && (p.prefer_bind(original.seed_rows) || !plain_strings(graph, p)))
        || arms
            .iter()
            .any(|(candidate, group, plan, _, _)| !bounded_arm(graph, group, plan, candidate))
    {
        return Ok(None);
    }

    let mut allowed: [Option<FxHashSet<Id>>; 2] = [None, None];
    let mut equality = None;
    for (_, group, _, col, key) in arms {
        // Skew can make the actual set smaller than the estimate.
        if vars.contains(key) && allowed.iter().flatten().any(|ids| p.prefer_bind(ids.len())) {
            return Ok(None);
        }
        let b = arm_rows(graph, group)?;
        let Some(k) = b.col(key) else {
            return Ok(Some(Vec::new()));
        };
        let ids: FxHashSet<Id> = b.rows.iter().map(|r| r[k]).collect();
        if !vars.contains(key) {
            // Value equality cannot restrict the scan by ID until both
            // columns have passed the string check.
            equality = Some((col, ids));
            continue;
        }
        if ids.is_empty() {
            return Ok(Some(Vec::new()));
        }
        allowed[col] = Some(ids);
        budget::check(0)?;
    }

    // Probe once per surviving key. The edge itself has unique pairs,
    // so projecting the bound rows needs no additional DISTINCT pass.
    let driver = allowed
        .iter()
        .enumerate()
        .filter_map(|(col, set)| set.as_ref().map(|keys| (col, keys)))
        .min_by_key(|(_, keys)| keys.len())
        .filter(|(_, keys)| p.prefer_bind(keys.len()));
    let rows = if let Some((col, keys)) = driver {
        let pos = p.var_pos(&vars[col]).unwrap();
        // A singleton seed can expand before reaching this edge. POS can
        // batch object keys, but SPO needs a separate seek per subject.
        #[cfg(feature = "dp-planner")]
        if original.dp_active && pos == 0 && keys.len() > 1 {
            return Ok(None);
        }
        let rows = keys.iter().map(|&id| smallvec::smallvec![id]).collect();
        let input = Bindings::unsorted(vec![vars[col].clone()], rows);
        allowed[col] = None;
        bind_join(graph, input, &p.id_pat, &p.pos_vars, 0, pos, None)?
    } else {
        arm_rows(graph, edge)?
    };
    let mut pairs = project_bindings(rows, vars);
    for (col, ids) in allowed.into_iter().enumerate() {
        if let Some(ids) = ids {
            pairs.rows.retain(|r| ids.contains(&r[col]));
        }
    }
    if let Some((col, ids)) = equality {
        let keys = pairs.rows.iter().map(|r| r[col]).chain(ids.iter().copied());
        if !eqjoin::string_semijoin(graph, keys) {
            return Ok(None);
        }
        pairs.rows.retain(|r| ids.contains(&r[col]));
    }
    budget::check(pairs.rows.len())?;
    Ok(Some(pairs.rows))
}

/// Find a variable whose removal separates the two outputs. Prefer a
/// balanced split so each arm can finish its local joins before expanding
/// the shared key. Verify connectivity on both sides of the cut.
fn split(
    patterns: &[TriplePattern],
    vars: &[Variable],
) -> Option<(Variable, [Vec<TriplePattern>; 2])> {
    let mut best = None;
    let mut imbalance = usize::MAX;
    for key in collect_vars(patterns) {
        if vars.contains(&key) {
            continue;
        }
        let (labels, n) = pattern_components(patterns, |v| v == &key);
        if n != 2 {
            continue;
        }
        let mut arms = [Vec::new(), Vec::new()];
        for (tp, label) in patterns.iter().zip(labels) {
            arms[label].push(tp.clone());
        }
        let diff = arms[0].len().abs_diff(arms[1].len());
        if diff >= imbalance {
            continue;
        }
        if !collect_vars(&arms[0]).contains(&vars[0]) {
            arms.swap(0, 1);
        }
        if arms.iter().zip(vars).all(|(arm, v)| {
            let bound = collect_vars(arm);
            bound.contains(v) && bound.contains(&key)
        }) {
            best = Some((key, arms));
            imbalance = diff;
        }
    }
    best
}

/// Charge a linear pass to build postings and a comparison sort per arm.
/// Sorting an entire arm bounds the cost of sorting its individual lists.
fn posting_cost(rows: f64) -> f64 {
    rows * (1.0 + rows.max(1.0).log2())
}

/// Split a strict comparison of two projected strings when the estimated
/// join would cost more than building and sorting both arms.
fn join_arms(
    graph: &Graph,
    patterns: &[TriplePattern],
    vars: &[Variable],
    filters: &[Expression],
    original: &PairPlan<'_>,
) -> Result<Option<Vec<Row>>, String> {
    let (a, b) = match filters {
        [Expression::Less(a, b)] | [Expression::Greater(b, a)] => (a, b),
        _ => return Ok(None),
    };
    let (Expression::Variable(a), Expression::Variable(b)) = (a.as_ref(), b.as_ref()) else {
        return Ok(None);
    };
    if a == b || !vars.contains(a) || !vars.contains(b) {
        return Ok(None);
    }
    let Some((key, arms)) = split(patterns, vars) else {
        return Ok(None);
    };
    // Checking a whole object range must not replace an indexed probe.
    // Check a range shared by both arms only once.
    let plans = [prepare_bgp(graph, &arms[0])?, prepare_bgp(graph, &arms[1])?];
    let mut ranges = SmallVec::<[&Prepared; 2]>::new();
    let mut candidates = SmallVec::<[_; 2]>::new();
    let mut setup = 0.0;
    for ((arm, plan), var) in arms.iter().zip(&plans).zip(vars) {
        if original.risks_losing_probe(arm, plan) {
            return Ok(None);
        }
        for (pattern, p) in arm.iter().zip(plan) {
            let Some(pos) = p.var_pos(var) else { continue };
            if pos != 2
                || p.prefer_bind(original.seed_rows)
                || original.probes.contains_key(pattern)
            {
                return Ok(None);
            }
            if !ranges.iter().any(|other| other.id_pat == p.id_pat) {
                ranges.push(p);
            }
        }
        let Some(candidate) = arm_estimate(graph, arm, plan, original) else {
            return Ok(None);
        };
        setup += posting_cost(candidate.rows);
        candidates.push((arm, plan, candidate));
    }
    // Only a profitable split warrants scanning for strings and unique keys.
    if original.rows <= setup
        || !ranges.into_iter().all(|p| plain_strings(graph, p))
        || candidates
            .iter()
            .any(|(arm, plan, candidate)| !bounded_arm(graph, arm, plan, candidate))
    {
        return Ok(None);
    }
    ordered_pairs(graph, vars, &key, &arms, a == &vars[1])
}

fn ordered_pairs(
    graph: &Graph,
    vars: &[Variable],
    key: &Variable,
    arms: &[Vec<TriplePattern>; 2],
    reversed: bool,
) -> Result<Option<Vec<Row>>, String> {
    let mut left = Vec::new();
    let mut right: FxHashMap<Id, Vec<(&str, Id)>> = FxHashMap::default();
    let mut right_rows = 0usize;
    for (i, arm) in arms.iter().enumerate() {
        let rows = arm_rows(graph, arm)?;
        let (Some(k), Some(v)) = (rows.col(key), rows.col(&vars[i])) else {
            return Ok(Some(Vec::new()));
        };
        for (j, r) in rows.rows.iter().enumerate() {
            if j & 4095 == 0 {
                budget::check(0)?;
            }
            if i == 0 {
                left.push((r[v], r[k]));
                right.entry(r[k]).or_default();
            } else if let Some(values) = right.get_mut(&r[k]) {
                let Some(s) = graph.dict().plain_string_value(r[v]) else {
                    return Ok(None);
                };
                values.push((s, r[v]));
                right_rows += 1;
            }
        }
        if left.is_empty() {
            return Ok(Some(Vec::new()));
        }
    }
    // Only keys present on both sides can contribute. Measure the actual
    // product before sorting: distinct-key estimates assume uniform overlap.
    right.retain(|_, values| !values.is_empty());
    let mut product = 0usize;
    left.retain(|&(_, key)| {
        let Some(values) = right.get(&key) else {
            return false;
        };
        product = product.saturating_add(values.len());
        true
    });
    budget::check(0)?;
    if product as f64 <= posting_cost(left.len() as f64) + posting_cost(right_rows as f64) {
        // A long posting can meet very few rows. Compare directly using
        // the matched postings instead of restarting the ordinary plan.
        let order = if reversed {
            Ordering::Greater
        } else {
            Ordering::Less
        };
        let mut pairs = FxHashSet::default();
        for (x, key) in left {
            let Some(s) = graph.dict().plain_string_value(x) else {
                return Ok(None);
            };
            for chunk in right[&key].chunks(4096) {
                budget::check(pairs.len())?;
                for &(t, y) in chunk {
                    if s.cmp(t) == order {
                        pairs.insert((x, y));
                    }
                }
            }
        }
        return Ok(Some(
            pairs
                .into_iter()
                .map(|(x, y)| smallvec::smallvec![x, y])
                .collect(),
        ));
    }
    #[cfg(test)]
    SORTED.set(left.len() + right_rows);
    left.sort_unstable();
    left.dedup();
    for values in right.values_mut() {
        budget::check(0)?;
        values.sort_unstable();
        values.dedup();
    }
    let mut out = Vec::new();
    let mut seen = FxHashSet::default();
    // Group by the first output, not the separator. Even a pair reached
    // through many different keys is emitted only once.
    for group in left.chunk_by(|a, b| a.0 == b.0) {
        budget::check(out.len())?;
        let x = group[0].0;
        let Some(s) = graph.dict().plain_string_value(x) else {
            return Ok(None);
        };
        // Clearing visits the allocated table. Charge that work to the
        // previous group's inserts, dropping excess capacity after skew.
        if seen.capacity() > seen.len().saturating_mul(4) {
            seen = FxHashSet::default();
        } else {
            seen.clear();
        }
        #[cfg(test)]
        RETAINED.set(RETAINED.get() + seen.capacity());
        for &(_, key) in group {
            let values = &right[&key];
            let hits = if reversed {
                &values[..values.partition_point(|&(t, _)| t < s)]
            } else {
                &values[values.partition_point(|&(t, _)| t <= s)..]
            };
            for chunk in hits.chunks(4096) {
                budget::check(out.len())?;
                for &(_, y) in chunk {
                    if group.len() == 1 || seen.insert(y) {
                        out.push(smallvec::smallvec![x, y]);
                    }
                }
            }
        }
    }
    Ok(Some(out))
}

#[cfg(test)]
thread_local! {
    static FIRED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    pub(super) static LAST_PROBE: std::cell::Cell<Option<(IdPattern, usize, usize)>> =
        const { std::cell::Cell::new(None) };
    static MERGES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static RETAINED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static SORTED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{query_with_budget, QueryBudget};

    const DATA: &str = r#"
        @prefix : <urn:test:> .
        :a :name "Ana", "Z" ; :in :g, :h ; :tag :on .
        :b :name "Bob", "Ana" ; :in :h, :g ; :tag :on .
        :c :name "É" ; :in :g ; :tag :on .
        :d :name "Nobody" ; :in :other .
        :l :p :a, :b ; :type :one .
        :m :p :a ; :type :one .
        :n :p :b, :c ; :type :two .
        :i :number 1 ; :in :g .
        :j :number 1.0 ; :decimal 1.0 ; :in :g .
    "#;

    fn compare(q: &str, fires: bool, budget: QueryBudget) -> usize {
        compare_on(DATA, q, fires, budget)
    }

    fn raw_and_compressed(data: &str, format: &str) -> [(Graph, bool); 2] {
        [
            (Graph::load_str(data, format).unwrap(), true),
            (Graph::load_str_compressed(data, format).unwrap(), false),
        ]
    }

    fn compare_on(data: &str, q: &str, fires: bool, budget: QueryBudget) -> usize {
        let graph = Graph::load_str(data, "turtle").unwrap();
        compare_graph(&graph, q, fires, budget)
    }

    fn compare_graph(graph: &Graph, q: &str, fires: bool, budget: QueryBudget) -> usize {
        compare_with_scans(graph, q, fires, budget).0
    }

    fn compare_with_scans(
        graph: &Graph,
        q: &str,
        fires: bool,
        budget: QueryBudget,
    ) -> (usize, Vec<IdPattern>) {
        let text = format!("PREFIX : <urn:test:> {q}");
        let run = |enabled| {
            FIRED.set(false);
            LAST_PROBE.set(None);
            let prev = distinct_pushdown::set_enabled(enabled);
            let result = query_with_budget(graph, &text, &budget);
            distinct_pushdown::set_enabled(prev);
            let mut table = result.unwrap();
            table.rows.sort_by_cached_key(|row| format!("{row:?}"));
            (table.vars, table.rows)
        };
        let expected = run(false);
        eqjoin::PEAK_ROWS.set(0);
        let (actual, scans) = eqjoin::with_scans(|| run(true));
        assert_eq!(actual, expected, "{q}");
        assert_eq!(FIRED.get(), fires, "{q}");
        (actual.1.len(), scans)
    }

    #[test]
    fn ordered_pairs_sort_only_expanding_matches() {
        use std::fmt::Write;
        // Both sides fan out on a few keys, but most keys never meet.
        let mut data = String::from("@prefix : <urn:test:> .");
        // With a compact index the planner cannot prove subject uniqueness.
        let pso = sparq_core::store::BUILT.contains(&sparq_core::store::Perm::Pso);
        for i in 0..512 {
            let j = i % 4;
            writeln!(
                data,
                r#":e{i} :site :l{j} ; :reading "L{i}" . :r{j} :alert "R{i}" ."#
            )
            .unwrap();
        }
        for (readings, alerts, sorted) in [(0, 0, 0), (1, 1, 0), (2, 48, 0), (48, 48, 98)] {
            let mut fixture = data.clone();
            for i in 0..readings {
                writeln!(fixture, r#":event{i} :site :both ; :reading "A{i}" ."#).unwrap();
            }
            for i in 0..alerts {
                writeln!(fixture, r#":both :alert "Z{i}" ."#).unwrap();
            }
            if readings > 0 {
                // Reach the same pair through a second key.
                fixture.push_str(r#":event0 :site :other . :other :alert "Z0" ."#);
            }
            let graph = Graph::load_str(&fixture, "turtle").unwrap();
            for (projection, cmp, expected) in [
                ("?r ?a", "<", readings * alerts),
                ("?a ?r", "<", readings * alerts),
                ("?r ?a", ">", 0),
            ] {
                let q = format!(
                    "SELECT DISTINCT {projection} WHERE {{
                    ?s :alert ?a . ?e :site ?s ; :reading ?r . FILTER(?r {cmp} ?a)
                }}"
                );
                SORTED.set(0);
                let count = compare_graph(&graph, &q, pso, QueryBudget::unlimited());
                assert_eq!(count, expected);
                assert_eq!(SORTED.get(), if pso { sorted } else { 0 }, "{q}");
            }
        }
    }

    fn site_data() -> String {
        use std::fmt::Write;
        let mut data = String::from("@prefix : <urn:test:> .");
        for i in 0..48 {
            writeln!(
                data,
                r#":e{i} :site :s ; :label "A{i}" . :a{i} :at :s ; :alert "Z{i}" ."#
            )
            .unwrap();
        }
        data
    }

    const SITE_PAIRS: &str = "SELECT DISTINCT ?x ?y WHERE {
        ?a :at ?s ; :alert ?y . ?e :site ?s ; :label ?x . FILTER(?x < ?y)
    }";

    #[test]
    fn ordered_pairs_skip_string_checks_on_probed_ranges() {
        use std::fmt::Write;
        let mut data = site_data();
        // The first join can probe the alerts by subject. The split would
        // preserve that probe, but certifying every alert would scan them all.
        for i in 0..512 {
            writeln!(data, r#":unused{i} :alert "Z" ."#).unwrap();
        }
        let graph = Graph::load_str(&data, "turtle").unwrap();
        let check = || check_probe(&graph, SITE_PAIRS, "alert", false, 48 * 48);
        #[cfg(feature = "dp-planner")]
        crate::without_dp_planner(check);
        #[cfg(not(feature = "dp-planner"))]
        check();
    }

    #[test]
    fn ordered_pairs_decline_mixed_ranges_in_either_input_order() {
        use std::fmt::Write;
        let q = "SELECT DISTINCT ?x ?y WHERE {
            ?a :at ?s ; :value ?y . ?e :site ?s ; :value ?x . FILTER(?x < ?y)
        }";
        for first in [0, 1] {
            let mut data = String::from("@prefix : <urn:test:> .");
            // Make each arm large enough to trigger uniqueness checks.
            for i in 0..128 {
                let j = i ^ first;
                let (x, y) = [(r#""A""#, r#""Z""#), ("2", "10")][j % 2];
                writeln!(
                    data,
                    ":e{j} :site :s ; :value {x} . :a{j} :at :s ; :value {y} ."
                )
                .unwrap();
            }
            for (graph, raw) in raw_and_compressed(&data, "trig") {
                let (rows, scans) = compare_with_scans(&graph, q, false, QueryBudget::unlimited());
                assert_eq!(rows, 2);
                // Only raw indexes need the shared range check before fallback.
                assert_eq!(
                    scans.len(),
                    4 + usize::from(raw),
                    "first={first}: {scans:?}"
                );
            }
        }
    }

    #[test]
    fn ordered_pairs_decline_numeric_ranges_before_scanning_arms() {
        use std::fmt::Write;
        // High fan-out predicts a large join, but only one site overlaps.
        for (x, y, fires, count, checks) in [
            ("2", "10", false, 1, 1),
            (r#""A""#, "10", false, 0, 2),
            ("2", r#""Z""#, false, 0, 1),
            (r#""A""#, r#""Z""#, true, 1, 2),
        ] {
            let mut data = String::from("@prefix : <urn:test:> .");
            for i in 0..128 {
                let site = i % 4;
                writeln!(
                    data,
                    ":e{i} :site :s{site} ; :label {x} . :a{i} :at :s{} ; :alert {y} .",
                    site + 3
                )
                .unwrap();
            }
            for (graph, raw) in raw_and_compressed(&data, "turtle") {
                let (rows, scans) =
                    compare_with_scans(&graph, SITE_PAIRS, raw && fires, QueryBudget::unlimited());
                assert_eq!(rows, count);
                // The range checks stop at the first non-string column.
                assert_eq!(
                    scans.len(),
                    4 + if raw { checks } else { 0 },
                    "{x} < {y}: {scans:?}"
                );
            }
        }
    }

    #[test]
    fn pending_deletions_decline_distinct_joins_until_compaction() {
        let membership = "SELECT DISTINCT ?e ?x { ?e :site ?s ; :label ?x . ?a :at ?s }";
        let optional = "SELECT DISTINCT ?e { ?e :site ?s .
            OPTIONAL { ?a :at ?s . OPTIONAL { ?a :alert ?y } FILTER(!BOUND(?y)) }
            FILTER(!BOUND(?a)) }";
        let check = |graph: &Graph, fires| {
            for (q, count) in [(membership, 47), (optional, 47), (SITE_PAIRS, 47 * 48)] {
                let rows = compare_graph(graph, q, fires, QueryBudget::unlimited());
                assert_eq!(rows, count, "{q}");
            }
        };
        let data = site_data();
        for load in [Graph::load_str, Graph::load_str_compressed] {
            let mut graph = load(&data, "turtle").unwrap();
            crate::update_in_place(
                &mut graph,
                "PREFIX : <urn:test:> DELETE DATA { :e0 :site :s }",
            )
            .unwrap();
            assert!(graph.store().has_overlay());
            check(&graph, false);
            graph.compact().unwrap();
            check(&graph, true);
        }
    }

    #[test]
    fn ordered_pairs_decline_mixed_labels_even_on_unmatched_keys() {
        let mut data = site_data();
        data.push_str(r#":other :site :quiet ; :label "A"@en ."#);
        for extra in ["", ":other :site :s ."] {
            data.push_str(extra);
            let graph = Graph::load_str(&data, "turtle").unwrap();
            let (rows, scans) =
                compare_with_scans(&graph, SITE_PAIRS, false, QueryBudget::unlimited());
            assert_eq!(rows, 48 * 48);
            assert_eq!(scans.len(), 5);
        }
    }

    #[test]
    fn ordered_pairs_decline_when_postings_cost_more_than_the_join() {
        use std::fmt::Write;
        // With several labels per subject the estimated join exceeds
        // the combined arm sizes, but still does not pay for sorting.
        for labels in [1, 4] {
            let mut data = String::from("@prefix : <urn:test:> .");
            for i in 0..64 {
                writeln!(data, ":a{i} :in :g{i} .").unwrap();
                for j in 0..labels {
                    writeln!(
                        data,
                        r#":a{i} :label "Z{i}-{j}" . :g{i} :label "A{i}-{j}" ."#
                    )
                    .unwrap();
                }
            }
            let graph = Graph::load_str(&data, "turtle").unwrap();
            for (cmp, count) in [(">", 64 * labels * labels), ("<", 0)] {
                let q = format!(
                    "SELECT DISTINCT ?name ?title WHERE {{
                        ?a :label ?title ; :in ?g . ?g :label ?name . FILTER(?title {cmp} ?name)
                    }}"
                );
                let (rows, scans) = compare_with_scans(&graph, &q, false, QueryBudget::unlimited());
                assert_eq!(rows, count);
                // Only the ordinary join reads the shared label range.
                assert_eq!(scans.len(), 3, "{q}: {scans:?}");
            }
        }
    }

    #[test]
    fn overlapping_arms_emit_each_ordered_pair_once() {
        use std::fmt::Write;
        // Many witnesses for the same pairs make the ordered split worthwhile.
        let mut data = DATA.to_owned();
        for i in 0..48 {
            writeln!(data, r#":other{i} :name "Ana" ; :in :g, :h ; :tag :on ."#).unwrap();
        }
        let graph = Graph::load_str(&data, "turtle").unwrap();
        for (projection, cmp) in [
            ("?x ?y", "?x < ?y"),
            ("?y ?x", "?x < ?y"),
            ("?x ?y", "?x > ?y"),
        ] {
            let q = format!(
                "SELECT DISTINCT {projection} WHERE {{
                ?a :name ?x ; :in ?k ; :tag :on . ?b :in ?k ; :name ?y ; :tag :on .
                FILTER({cmp}) }}"
            );
            assert_eq!(compare_graph(&graph, &q, true, QueryBudget::unlimited()), 6);
            compare_graph(
                &graph,
                &q,
                false,
                QueryBudget {
                    max_rows: Some(10_000),
                    ..QueryBudget::unlimited()
                },
            );
            compare_graph(
                &graph,
                &format!("{q} LIMIT 1"),
                false,
                QueryBudget::unlimited(),
            );
        }
    }

    fn check_probe(
        graph: &Graph,
        q: &str,
        predicate: &str,
        fires: bool,
        expected: usize,
    ) -> IdPattern {
        let iri = oxrdf::NamedNode::new_unchecked(format!("urn:test:{predicate}"));
        let pattern = [
            None,
            Some(graph.id_of(&Term::NamedNode(iri)).unwrap()),
            None,
        ];
        let (rows, scans) = compare_with_scans(graph, q, fires, QueryBudget::unlimited());
        assert_eq!(rows, expected);
        // The prepass materializes each large input once. A separate
        // uniqueness check would add another scan of this predicate.
        #[cfg(feature = "yannakakis")]
        let expected_scans = usize::from(graph.store().estimate(&pattern) >= YANNAKAKIS_MIN_REL);
        #[cfg(not(feature = "yannakakis"))]
        let expected_scans = 0;
        assert_eq!(
            scans.iter().filter(|&&p| p == pattern).count(),
            expected_scans,
            "{scans:?}"
        );
        pattern
    }

    #[test]
    fn membership_declines_before_building_a_selective_key_set() {
        use std::fmt::Write;
        // Many witnesses collapse to ten keys. Vary which remaining
        // range favours probing so neither cost check masks the other.
        let mut data = String::from("@prefix : <urn:test:> .");
        for i in 0..64 {
            writeln!(
                data,
                r#":a{i} :journal :j{} ; :creator :c{i} . :c{i} a :Person ; :name "C{i}" .
                   :j{i} :title "J{i}" ; :issued {i} ."#,
                i % 10
            )
            .unwrap();
        }
        for extra in [":title \"T\"", ":issued 0", ":title \"T\" ; :issued 0"] {
            let mut fixture = data.clone();
            for i in 0..32 {
                writeln!(fixture, ":other{i} {extra} .").unwrap();
            }
            for load in [Graph::load_str, Graph::load_str_compressed] {
                let graph = load(&fixture, "turtle").unwrap();
                for projection in ["?j ?t", "?t ?j"] {
                    let q = format!(
                        "SELECT DISTINCT {projection} WHERE {{
                            ?a :journal ?j ; :creator ?c . ?c a :Person ; :name ?n .
                            ?j :title ?t ; :issued ?year .
                        }}"
                    );
                    let (rows, scans) =
                        compare_with_scans(&graph, &q, false, QueryBudget::unlimited());
                    assert_eq!(rows, 10);
                    // No speculative uniqueness scans or materialised first arm.
                    assert_eq!(scans.len(), 6, "{extra}: {scans:?}");
                }
            }
        }
    }

    #[test]
    fn membership_keeps_the_site_probe_under_skew() {
        check_site_probe("?org ?site", "");
    }

    #[test]
    fn ordered_pairs_keep_the_site_probe_under_skew() {
        check_site_probe("?name ?code", "?org :name ?name FILTER(?name < ?code)");
    }

    fn check_site_probe(projection: &str, tail: &str) {
        use std::fmt::Write;
        let mut data = String::from(
            r#"@prefix : <urn:test:> .
               :pilot :pilotSite :small ; :order :only ; :name "A" . :small :code "Z" ."#,
        );
        // Average orders per organization predict a scan of all codes.
        // The selected organization actually supplies just one probe key.
        for i in 1..2048 {
            writeln!(data, ":org{} :order :o{i} .", i % 7).unwrap();
        }
        for i in 1..1024 {
            writeln!(data, r#":other :code "Z{i}" ."#).unwrap();
        }
        // Exceed the default DP budget so the ordinary plan uses greedy joins.
        let mut flags = String::new();
        for i in 0..11 {
            writeln!(data, ":pilot :flag{i} true .").unwrap();
            write!(flags, "?org :flag{i} true . ").unwrap();
        }
        let graph = Graph::load_str(&data, "turtle").unwrap();
        let q = format!(
            "SELECT DISTINCT {projection} WHERE {{
                ?org :pilotSite ?site ; :order ?o . ?site :code ?code . {flags} {tail}
            }}"
        );
        let (rows, scans) = compare_with_scans(&graph, &q, false, QueryBudget::unlimited());
        assert_eq!(rows, 1);
        // Only the ordinary plan scans the site, flags and (for ordered
        // pairs) name. Neither attempt should scan all orders or codes.
        assert_eq!(scans.len(), 1 + 11 + usize::from(!tail.is_empty()));
        assert!(scans.iter().all(|p| graph.store().estimate(p) == 1));
    }

    #[test]
    fn membership_keeps_the_runtime_code_probe() {
        check_runtime_code_probe("?site ?mgr", "");
    }

    #[test]
    fn ordered_pairs_keep_the_runtime_code_probe() {
        check_runtime_code_probe("?name ?code", "FILTER(?name < ?code)");
    }

    fn check_runtime_code_probe(projection: &str, filter: &str) {
        use std::fmt::Write;
        let n = 60;
        let mut data = String::from("@prefix : <urn:test:> . :unused :manager :unused .");
        // Keep the full join above the default DP budget.
        let flags: String = (0..11).map(|j| format!(" ; :flag{j} true")).collect();
        for i in 0..n {
            writeln!(
                data,
                r#":org{i} :name "A{i}" ; :order :s{i}{flags} . :s{i} :manager :m{i} .
                   :m{i} :code "Z0" . :allowed :includes "Z{i}" ."#
            )
            .unwrap();
            // Only unnamed organizations have many orders. Probing by
            // allowed code instead of manager would reach every other user.
            for j in 0..n {
                writeln!(data, r#":other{i} :order :s{j} . :user{i} :code "Z{j}" ."#).unwrap();
            }
        }
        let graph = Graph::load_str(&data, "turtle").unwrap();
        let q = format!(
            "SELECT DISTINCT {projection} WHERE {{
                ?org :name ?name ; :order ?site{flags} . ?site :manager ?mgr .
                ?mgr :code ?code . :allowed :includes ?code . {filter}
            }}"
        );
        let code = check_probe(&graph, &q, "code", false, n);
        assert_eq!(LAST_PROBE.get(), Some((code, 0, n)));
    }

    #[test]
    fn skewed_membership_probes_the_projected_edge() {
        use std::fmt::Write;
        let mut data = String::from("@prefix : <urn:test:> . :trial :type :Trial .");
        let mut extra = String::new();
        for j in 0..10 {
            write!(extra, "?u :attr{j} ?a{j} . ").unwrap();
        }
        for i in 0..1024 {
            let plan = if i < 4 { "trial" } else { "standard" };
            writeln!(
                data,
                r#":u{i} :plan :{plan} ; :name "N{i}" . :n{i} :labels :u{i} ."#
            )
            .unwrap();
            for j in 0..10 {
                writeln!(data, ":u{i} :attr{j} :v{i} .").unwrap();
            }
        }
        let graph = Graph::load_str(&data, "turtle").unwrap();
        let check = |attrs: &str, probe_subject: bool| {
            for (predicate, pos, edge) in [
                ("name", 0, "?u :name ?name"),
                ("labels", 2, "?name :labels ?u"),
            ] {
                let q = format!(
                    "SELECT DISTINCT ?name ?u WHERE {{
                        {attrs} ?g :type :Trial . ?u :plan ?g . {edge} .
                    }}"
                );
                if pos == 0 && !probe_subject {
                    let rows = compare_graph(&graph, &q, false, QueryBudget::unlimited());
                    assert_eq!(rows, 4);
                    continue;
                }
                let pattern = check_probe(&graph, &q, predicate, attrs.is_empty(), 4);
                assert_eq!(LAST_PROBE.get(), Some((pattern, pos, 4)));
            }
        };
        #[cfg(feature = "dp-planner")]
        crate::without_dp_planner(|| check("", true));
        check("", !cfg!(feature = "dp-planner"));
        // The wide star exceeds the default DP enumeration budget.
        check(&extra, true);
    }

    #[cfg(feature = "dp-planner")]
    #[test]
    fn membership_keeps_probes_when_only_the_arm_fits_the_dp_budget() {
        use std::fmt::Write;
        let mut data = String::from("@prefix : <urn:test:> .");
        let mut q = String::from(
            "SELECT DISTINCT ?m ?email WHERE {
                ?u :kind :Test ; :plan :standard ; :assigned ?m . ?m :mail ?email .",
        );
        for i in 0..1024 {
            writeln!(data, ":u{i} :plan :standard ; :assigned :m{} .", i % 16).unwrap();
            if i < 4 {
                writeln!(data, ":u{i} :kind :Test .").unwrap();
            }
        }
        for i in 0..16 {
            writeln!(data, ":m{i} :mail :email{i} .").unwrap();
            for j in 0..12 {
                writeln!(data, ":m{i} :attr{j} :yes .").unwrap();
            }
        }
        for j in 0..12 {
            write!(q, " ?m :attr{j} ?f{j} .").unwrap();
        }
        q.push('}');
        let graph = Graph::load_str(&data, "turtle").unwrap();
        // The full star exceeds both budgets. Its three-pattern user arm
        // has seven connected subsets and must still start with :kind.
        let check = || check_probe(&graph, &q, "assigned", false, 4);
        for limit in [6, 7] {
            crate::with_dp_planner_budget(limit, check);
        }
        check();
    }

    #[test]
    fn skewed_membership_keeps_probes_beyond_the_first_join() {
        use std::fmt::Write;
        let mut data = String::from("@prefix : <urn:test:> . :trial :kind :Test .");
        for i in 0..1024 {
            let plan = if i < 4 { "trial" } else { "standard" };
            writeln!(data, ":u{i} :plan :{plan} ; :assigned :m{} .", i % 64).unwrap();
        }
        for i in 0..64 {
            writeln!(data, ":m{i} :mail :email{i} .").unwrap();
        }
        let q = "SELECT DISTINCT ?m ?email WHERE {
            ?g :kind :Test . ?u :plan ?g ; :assigned ?m . ?m :mail ?email .
        }";
        // The average plan covers half the users. Only four keys actually
        // reach :assigned. An extra assignment outside the trial should
        // make no difference to either the answer or the probe.
        for load in [Graph::load_str, Graph::load_str_compressed] {
            let mut graph = load(&data, "turtle").unwrap();
            let check = |graph: &Graph| check_probe(graph, q, "assigned", false, 4);
            #[cfg(feature = "dp-planner")]
            let check = |graph: &Graph| crate::without_dp_planner(|| check(graph));
            check(&graph);
            crate::update_in_place(
                &mut graph,
                "PREFIX : <urn:test:> INSERT DATA { :u1023 :assigned :m1 }",
            )
            .unwrap();
            check(&graph);
        }
    }

    #[test]
    fn membership_keeps_restrictions_before_a_same_direction_probe() {
        use std::fmt::Write;
        let mut data = String::from(
            "@prefix : <urn:test:> .
             :a0 :manages :small . :a1 :manages :small . :small :member :u .
             :unnamed :manages :large .",
        );
        let mut flags = String::new();
        for i in 0..12 {
            write!(flags, "?x :flag{i} true . ").unwrap();
        }
        for i in 0..8 {
            writeln!(data, r#":a{i} :name "A{i}" ."#).unwrap();
            for j in 0..12 {
                writeln!(data, ":a{i} :flag{j} true .").unwrap();
            }
        }
        for i in 0..1024 {
            writeln!(data, ":large :member :u{i} .").unwrap();
        }
        let graph = Graph::load_str(&data, "turtle").unwrap();
        let check = |extra: &str| {
            let q = format!(
                "SELECT DISTINCT ?x ?n WHERE {{
                    ?x :name ?n ; :manages ?g . ?g :member ?u . {extra}
                }}"
            );
            let member = check_probe(&graph, &q, "member", false, 2);
            assert_eq!(LAST_PROBE.get(), Some((member, 0, 2)));
        };
        #[cfg(feature = "dp-planner")]
        crate::without_dp_planner(|| check(""));
        #[cfg(not(feature = "dp-planner"))]
        check("");
        check(&flags);
    }

    #[cfg(feature = "yannakakis")]
    #[test]
    fn nested_optional_reduces_unmatched_bags_before_joining_values() {
        use std::fmt::Write;
        let mut data = String::from("@prefix : <urn:test:> . :u :flag true . :v :permit :ok .");
        for i in 0..128 {
            writeln!(data, ":u :has :x{i} ; :bag :b{i} .").unwrap();
        }
        for i in 0..8192 {
            writeln!(data, ":other{i} :active true .").unwrap();
        }
        let q = "SELECT DISTINCT ?u WHERE {
            ?u :flag true .
            OPTIONAL {
                ?u :has ?x ; :bag ?b . ?b :active true .
                OPTIONAL { ?u :permit ?p } FILTER(!BOUND(?p))
            }
            FILTER(!BOUND(?x))
        }";
        for (extra, count) in [("", 1), (":b0 :active true .", 0), (":u :permit :ok .", 1)] {
            data.push_str(extra);
            assert_eq!(compare_on(&data, q, true, QueryBudget::unlimited()), count);
            assert!(eqjoin::PEAK_ROWS.get() <= 128);
        }
    }

    #[test]
    fn selective_joins_keep_the_indexed_probe() {
        use std::fmt::Write;
        let mut data = String::from(
            r#"@prefix : <urn:test:> .
               :p1 :tag :on . :chosen :want "N1" ; :miss "N2" .
               :chosen :pick "N1" ."#,
        );
        for i in 0..1024 {
            writeln!(data, r#":p{i} :name "N{i}" ."#).unwrap();
            if i < 40 {
                writeln!(data, r#":p{i} :tag :active . :chosen :many "N{i}" ."#).unwrap();
            }
        }
        let graph = Graph::load_str(&data, "turtle").unwrap();
        for (body, count) in [
            (
                "?p :name ?n ; :tag :on . :chosen :want ?v FILTER(?n = ?v)",
                1,
            ),
            (
                "?p :name ?n ; :tag :on . :chosen :miss ?v FILTER(?n = ?v)",
                0,
            ),
            (
                ":chosen :pick ?n . ?p :name ?n . :chosen :want ?v FILTER(?n = ?v)",
                1,
            ),
            // The equality join never builds the product of the two
            // smaller inputs, even when their product exceeds the scan.
            (
                ":chosen :many ?v . ?p :name ?n ; :tag :active FILTER(?v = ?n)",
                40,
            ),
        ] {
            let q = format!("SELECT DISTINCT ?p ?n WHERE {{ {body} }}");
            check_probe(&graph, &q, "name", false, count);
        }
    }

    #[test]
    fn selective_membership_keeps_the_bound_endpoint() {
        use std::fmt::Write;
        let mut data = String::from(
            r#"@prefix : <urn:test:> .
               :public :featured true . :private0 :featured true .
               :u0 :badge "A" . :u1 :badge "B" ."#,
        );
        for i in 0..256 {
            writeln!(data, ":u{i} :member :public, :private{i} .").unwrap();
        }
        let mut extra = String::new();
        for i in 0..11 {
            writeln!(data, ":u0 :key{i} true . :u1 :key{i} true .").unwrap();
            write!(extra, "?x :key{i} true . ").unwrap();
        }
        for load in [Graph::load_str, Graph::load_str_compressed] {
            let graph = load(&data, "turtle").unwrap();
            let check = |suffix: &str| {
                let q = format!(
                    "SELECT DISTINCT ?x ?b WHERE {{
                    ?x :badge ?b ; :member ?g . ?g :featured true . {suffix} }}"
                );
                let member = check_probe(&graph, &q, "member", false, 2);
                // Each badge holder has two memberships. Starting from the
                // featured groups instead would enumerate the whole public group.
                assert_eq!(LAST_PROBE.get(), Some((member, 0, 4)));
            };
            #[cfg(feature = "dp-planner")]
            crate::without_dp_planner(|| check(""));
            #[cfg(not(feature = "dp-planner"))]
            check("");
            // The wider star exceeds the default DP planning budget.
            check(&extra);
        }
    }

    #[test]
    fn uniqueness_does_not_scan_a_probed_relation() {
        use std::fmt::Write;
        let mut data = String::from(
            r#"@prefix : <urn:test:> .
               :x :badge "A" . :org1 :name "A" ."#,
        );
        for i in 0..8193 {
            writeln!(data, ":p{i} :member :org{i} .").unwrap();
        }
        let q = "SELECT DISTINCT ?x ?n WHERE {
            ?x :badge ?n . ?p :member ?org . ?org :name ?v . FILTER(?n = ?v)
        }";
        let same = q.replace(":badge", ":name");
        // Without PSO the name relation cannot prove subject uniqueness.
        // A second name also forces fallback, even with that index.
        let pso = sparq_core::store::BUILT.contains(&sparq_core::store::Perm::Pso);
        for (extra, fires, names) in [
            ("", false, 1),
            (r#":y :badge "Y" . :org2 :name "B" ."#, pso, 2),
            (r#":org1 :name "C" ."#, false, 3),
        ] {
            data.push_str(extra);
            for (graph, raw) in raw_and_compressed(&data, "turtle") {
                // Both the different-predicate fallback and the eligible
                // same-predicate split must preserve the membership probe.
                check_probe(&graph, q, "member", false, 1);
                check_probe(&graph, &same, "member", raw && fires, names);
            }
        }
    }

    #[test]
    fn estimated_join_output_cannot_authorize_a_full_edge_scan() {
        use std::fmt::Write;
        let mut data = String::from(r#"@prefix : <urn:test:> . :chosen :want "C1" ."#);
        // With as many selected subjects as subjects having codes, the
        // estimated join output can equal the entire code relation.
        for i in 0..32 {
            for j in 0..64 {
                writeln!(data, r#":org{i} :code "C{j}" ."#).unwrap();
            }
            writeln!(data, ":other{i} :type :rare .").unwrap();
        }
        let q = "SELECT DISTINCT ?x ?n WHERE {
            ?x :code ?n ; :type :rare . :chosen :want ?v . FILTER(?n = ?v)
        }";
        for count in [0, 1] {
            let graph = Graph::load_str(&data, "turtle").unwrap();
            check_probe(&graph, q, "code", false, count);
            data.push_str(":org0 :type :rare .");
        }

        // An isolated group can also lose a probe when its new seed
        // is a broad relation that used to join to the projected edge.
        for i in 0..32 {
            writeln!(data, r#":other{i} :badge "C{i}" ."#).unwrap();
        }
        for i in 0..2048 {
            writeln!(data, ":other{i} :flag :key{i} .").unwrap();
        }
        let graph = Graph::load_str(&data, "turtle").unwrap();
        let q = "SELECT DISTINCT ?x ?n WHERE {
            ?x :badge ?n ; :code ?code . ?other :flag ?code . :chosen :want ?v . FILTER(?n = ?v)
        }";
        let check = || check_probe(&graph, q, "code", false, 0);
        #[cfg(feature = "dp-planner")]
        crate::without_dp_planner(check);
        #[cfg(not(feature = "dp-planner"))]
        check();
    }

    #[test]
    fn mixed_order_nested_optional_merges_the_smaller_input_on_either_side() {
        // TriG assigns IDs in encounter order. Tickets are out of user
        // order in PSO, and emails are ordered on the user in either index.
        let data = "@prefix : <urn:test:> .
            :a :status :flagged . :b :status :flagged .
            :c :status :flagged . :d :status :flagged .
            :a :email :e1, :e2 . :c :email :e3 . :d :email :e4, :e5 .
            :t1 :assignedTo :d . :t2 :assignedTo :b .
            :t3 :assignedTo :a . :t4 :assignedTo :b .";
        let graph = Graph::load_str(data, "trig").unwrap();
        let tickets = "?t :assignedTo ?u";
        let emails = "?u :email ?e";
        for (left, right, inner, outer) in
            [(tickets, emails, "?e", "?t"), (emails, tickets, "?t", "?e")]
        {
            let q = format!(
                "SELECT DISTINCT ?u WHERE {{
                ?u :status :flagged .
                OPTIONAL {{ {left} OPTIONAL {{ {right} }} FILTER(!BOUND({inner})) }}
                FILTER(!BOUND({outer})) }}"
            );
            MERGES.set(0);
            assert_eq!(compare_graph(&graph, &q, true, QueryBudget::unlimited()), 3);
            assert_eq!(MERGES.get(), 2, "{q}");
        }
    }

    #[test]
    fn sorted_nested_optional_merges_without_materializing_witnesses() {
        let q = "SELECT DISTINCT ?x WHERE {
            ?x :type :rare .
            OPTIONAL {
                ?x :addr ?n . OPTIONAL { ?c :member ?x } FILTER(!BOUND(?c))
            }
            FILTER(!BOUND(?n))
        }";
        // Assign IDs in key order in both input permutations.
        let mut data = String::from(
            "@prefix : <urn:test:> .
             :a :type :rare . :b :type :rare . :c :type :rare . :d :type :rare .
             :a :addr :u . :b :addr :v . :c :addr :w .
             :p :member :a . :q :member :b . :r :member :c .",
        );
        // An out-of-order key must still match. With POS only, the
        // membership scan is already in object order.
        let shuffled = data.replace(
            ":q :member :b . :r :member :c",
            ":r :member :c . :q :member :b",
        );
        let graph = Graph::load_str(&shuffled, "trig").unwrap();
        let pso = sparq_core::store::BUILT.contains(&sparq_core::store::Perm::Pso);
        MERGES.set(0);
        assert_eq!(compare_graph(&graph, q, true, QueryBudget::unlimited()), 4);
        assert_eq!(MERGES.get(), usize::from(!pso));

        for (extra, count, merges) in [
            ("", 4, 1),
            (":d :addr :x, :y .", 3, 2),
            (":s :member :d . :t :member :d .", 4, 1),
        ] {
            data.push_str(extra);
            let graph = Graph::load_str(&data, "trig").unwrap();
            MERGES.set(0);
            assert_eq!(
                compare_graph(&graph, q, true, QueryBudget::unlimited()),
                count
            );
            assert_eq!(MERGES.get(), merges);
        }
    }

    #[test]
    fn small_groups_release_oversized_pair_storage() {
        use std::fmt::Write;
        let mut data = String::from(
            r#"@prefix : <urn:test:> .
               :big :name "A" ; :tag :many, :shared .
               :first :for :shared, :small ; :alt "Z0" .
               :second :for :small ; :alt "Z1" ."#,
        );
        // Make sorting worthwhile without changing the distinct pairs.
        for i in 0..24 {
            writeln!(data, r#":another{i} :name "A" ; :tag :many ."#).unwrap();
        }
        // Keep the shared key in object position on both sides so compact
        // indexes have exact distinct counts for the expansion estimate.
        for i in 0..120 {
            writeln!(data, r#":alt{i} :for :many ; :alt "Z{i}" ."#).unwrap();
        }
        for i in 0..64 {
            writeln!(data, r#":item{i} :name "B{i}" ; :tag :small, :shared ."#).unwrap();
        }
        let q = "SELECT DISTINCT ?x ?y WHERE {
            ?other :for ?k ; :alt ?y . ?item :tag ?k ; :name ?x . FILTER(?x < ?y)
        }";
        RETAINED.set(0);
        // The serial TriG reader assigns the large group the first name ID.
        let graph = Graph::load_str(&data, "trig").unwrap();
        let rows = compare_graph(&graph, q, true, QueryBudget::unlimited());
        assert_eq!(rows, 120 + 64 * 2);
        // Clearing a table costs its capacity. A single large group must
        // not make that cost recur for every subsequent pair of hits.
        assert!(
            (1..4 * rows).contains(&RETAINED.get()),
            "retained {}",
            RETAINED.get()
        );
    }

    #[test]
    fn selective_endpoint_prevents_expanding_a_hot_arm() {
        check_hot_arm(false);
    }

    #[test]
    fn cold_keys_do_not_hide_a_hot_arm() {
        check_hot_arm(true);
    }

    fn check_hot_arm(skewed: bool) {
        use std::fmt::Write;
        let mut data = String::from(r#"@prefix : <urn:test:> . :absent :name "N" . "#);
        let n = 256;
        for i in 0..n {
            writeln!(
                data,
                r#":team :member :p{i} ; :zip :z{i} ; :label "Z{i}" ."#
            )
            .unwrap();
            if skewed {
                // Raise the distinct subject count without reducing the
                // number of matches for the one team with members.
                writeln!(data, ":cold{i} :zip :z{i} .").unwrap();
            }
        }
        let q = "SELECT DISTINCT ?x ?name WHERE {
            ?x :name ?name . ?team :member ?x ; :zip ?zip .
        }";
        // The selective name relation has no witness. Joining the team
        // predicates first would enumerate every member/zip combination.
        assert_eq!(compare_on(&data, q, false, QueryBudget::unlimited()), 0);
        data.push_str(r#":p1 :name "Z" ."#);
        assert_eq!(compare_on(&data, q, false, QueryBudget::unlimited()), 1);

        let q = "SELECT DISTINCT ?x ?y WHERE {
            ?p :name ?x ; :city ?k . ?team :zip ?k ; :label ?y . FILTER(?x < ?y)
        }";
        data.push_str(" :absent :city :elsewhere .");
        assert_eq!(compare_on(&data, q, false, QueryBudget::unlimited()), 0);
        data.push_str(" :absent :city :z1 .");
        assert_eq!(compare_on(&data, q, false, QueryBudget::unlimited()), n);
    }

    #[test]
    fn object_keys_use_live_multiplicity() {
        use std::fmt::Write;
        let mut data = String::from(r#"@prefix : <urn:test:> . :p1 :name "N" ."#);
        for i in 0..256 {
            // Keep the name scan comparable in size so only the live key
            // multiplicity, not a cheaper indexed probe, changes the plan.
            writeln!(
                data,
                r#":p{i} :memberOf :team . :z{i} :zipOf :cold{i} ; :name "Z" ."#
            )
            .unwrap();
        }
        let [(mut graph, _), (compressed, _)] = raw_and_compressed(&data, "turtle");
        let q = "SELECT DISTINCT ?x ?name WHERE {
            ?x :name ?name ; :memberOf ?team . ?zip :zipOf ?team .
        }";
        assert_eq!(
            compare_graph(&compressed, q, false, QueryBudget::unlimited()),
            0
        );
        // The object key is unique in the ZIP relation until the update.
        assert_eq!(compare_graph(&graph, q, true, QueryBudget::unlimited()), 0);
        crate::update_in_place(
            &mut graph,
            "PREFIX : <urn:test:> INSERT DATA {
            :a :zipOf :team . :b :zipOf :team .
        }",
        )
        .unwrap();
        // Exercise the multiplicity check without the overlay guard.
        graph.compact().unwrap();
        assert_eq!(compare_graph(&graph, q, false, QueryBudget::unlimited()), 1);
    }

    #[test]
    fn empty_mandatory_input_skips_both_optional_scans() {
        let graph = Graph::load_str(DATA, "turtle").unwrap();
        let q = "PREFIX : <urn:test:> SELECT DISTINCT ?x WHERE {
            ?x :missing :on .
            OPTIONAL {
                ?team :p ?x ; :type ?t .
                OPTIONAL { ?team :p ?f }
                FILTER(!BOUND(?f))
            }
            FILTER(!BOUND(?team))
        }";
        FIRED.set(false);
        let (result, scans) = eqjoin::with_scans(|| crate::query(&graph, q).unwrap());
        assert!(FIRED.get());
        assert_eq!(result.vars, [Variable::new_unchecked("x")]);
        assert!(result.rows.is_empty());
        // The mandatory predicate is absent from the dictionary, so
        // preparation alone can rule out every row.
        assert!(scans.is_empty(), "unexpected scans: {scans:?}");
    }

    #[test]
    fn hot_posting_checks_budget_during_expansion() {
        use std::fmt::Write;
        let mut data = String::from(
            r#"@prefix : <urn:test:> .
               :a :left "A", "B" ; :in :hot .
               :b :in :hot .
               :c :right "cold" ; :in :other .
            "#,
        );
        // Additional witnesses keep the long posting on the sorted path.
        for i in 0..16 {
            writeln!(data, r#":w{i} :left "A" ; :in :hot ."#).unwrap();
        }
        for i in 0..4097 {
            writeln!(data, r#":b :right "Z{i}" ."#).unwrap();
        }
        let graph = Graph::load_str(&data, "turtle").unwrap();
        let q = spargebra::SparqlParser::new()
            .parse_query(
                "PREFIX : <urn:test:> SELECT ?x ?y WHERE {
                    ?a :left ?x ; :in ?k . ?b :right ?y ; :in ?k . FILTER(?x < ?y)
                }",
            )
            .unwrap();
        let spargebra::Query::Select {
            pattern: GraphPattern::Project { inner, variables },
            ..
        } = q
        else {
            panic!()
        };
        // Call the kernel directly. The public entry declines row limits,
        // but a row limit gives a deterministic probe of the deadline poll.
        // Both inputs and the first posting fit. Only a poll inside the
        // last posting can see the excess before returning the result.
        let mut patterns = Vec::new();
        flatten_conjunction(&inner, &mut patterns, &mut Vec::new());
        let (key, arms) = split(&patterns, &variables).unwrap();
        let run = || ordered_pairs(&graph, &variables, &key, &arms, false);
        assert_eq!(run().unwrap().unwrap().len(), 8194);
        let limit = QueryBudget {
            max_rows: Some(6000),
            ..QueryBudget::unlimited()
        };
        let err = budget::with_budget(&limit, run).unwrap_err();
        assert_eq!(err, "query budget exceeded (max-rows)");
    }

    #[test]
    fn nested_optional_needs_two_mandatory_witnesses() {
        for (inner, outer, fires) in [
            ("?z :tag :on", "?v", true),
            ("?z :type :missing", "?v", true),
            ("?z :name \"Z\"", "?v", true),
            ("?z :type :two", "?x", false),
            ("?w :type :two FILTER(?z = ?w)", "?v", false),
            ("?z :type :two FILTER(false)", "?v", false),
        ] {
            let q = format!(
                "SELECT DISTINCT ?x WHERE {{
                ?who :name ?x .
                OPTIONAL {{ ?v :p ?who . OPTIONAL {{ ?v :p ?z . {inner} }} FILTER(!BOUND(?z)) }}
                FILTER(!BOUND({outer})) }}"
            );
            compare(&q, fires, QueryBudget::unlimited());
            compare(
                &q.replace("?v :p ?z", "?w :p ?z"),
                false,
                QueryBudget::unlimited(),
            );
            compare(
                &q.replace("?who :name ?x", "?who :name ?x ; :in ?z"),
                false,
                QueryBudget::unlimited(),
            );
        }
    }

    #[test]
    fn projected_edge_has_independent_witnesses() {
        for (join, count, fires) in [
            ("?r :p ?who", 2, false),
            ("?r :p ?v . ?v :name ?name", 3, true),
            ("?r :p ?v . ?v :name ?other FILTER(?other = ?name)", 3, true),
            ("?r :p ?v . ?v :name ?other FILTER(?name = ?other)", 3, true),
            (
                "?r :p ?v . ?v :name ?other . ?z :name ?name FILTER(?other = ?name)",
                3,
                false,
            ),
            (
                "?r :p ?v . ?v :name ?other FILTER(?name = ?other) FILTER(false)",
                0,
                false,
            ),
        ] {
            let q = format!(
                "SELECT DISTINCT ?name ?who WHERE {{
                ?l :type :one ; :p ?who . ?who :name ?name . ?r :type :two . {join} }}"
            );
            assert_eq!(compare(&q, fires, QueryBudget::unlimited()), count);
        }
    }

    #[test]
    fn membership_declines_other_equality_keys_before_scanning_arms() {
        let graph = Graph::load_str(
            r#"@prefix : <urn:test:> .
               :a :name "Ana" ; :uid 1 ; :status :active ; :region :west .
               :b :name "Bob" ; :uid 2 ; :status :active ; :region :west .
               :r :manager :a ; :number 1.0 . :t :manager :b ."#,
            "turtle",
        )
        .unwrap();
        for (edge, other, restricted, filter, expected) in [
            (":uid ?v", "?r :number ?id", "?s", "?v = ?id", 1),
            (":name ?v", "?r :manager ?id", "?s", "?s = ?id", 2),
            (":name ?v", "?r :name ?id", "?r", "?s = ?id", 0),
            (":name ?v", "?id :name ?other", "?s", "?id = ?v", 0),
            (":manager ?v", "?r :manager ?id", "?id", "?id = ?v", 2),
        ] {
            let q = format!(
                "SELECT DISTINCT ?s ?v WHERE {{
                    ?s {edge} . {other} . {restricted} :status :active ; :region :west .
                    FILTER({filter})
                }}"
            );
            let (rows, scans) = compare_with_scans(&graph, &q, false, QueryBudget::unlimited());
            assert_eq!(rows, expected, "{q}");
            assert_eq!(scans.len(), 4, "{q}: {scans:?}");
        }
    }

    #[test]
    fn membership_checks_the_live_string_range_before_scanning_arms() {
        let q = "SELECT DISTINCT ?s ?v WHERE {
            ?s :name ?v ; :tag :on . ?r :name ?id FILTER(?id = ?v)
        }";
        for (mut graph, raw) in raw_and_compressed(DATA, "turtle") {
            assert_eq!(compare_graph(&graph, q, raw, QueryBudget::unlimited()), 5);
            crate::update_in_place(
                &mut graph,
                "PREFIX : <urn:test:> INSERT DATA { :other :name 42 }",
            )
            .unwrap();
            let (rows, scans) = compare_with_scans(&graph, q, false, QueryBudget::unlimited());
            assert_eq!(rows, 5);
            // Even an insert-only overlay declines before the range check.
            assert_eq!(scans.len(), 3, "{scans:?}");
            graph.compact().unwrap();
            let (rows, scans) = compare_with_scans(&graph, q, false, QueryBudget::unlimited());
            assert_eq!(rows, 5);
            // One live range check plus the ordinary plan's three scans.
            assert_eq!(scans.len(), 4, "{scans:?}");
        }
    }

    #[test]
    fn decline_preserves_value_semantics_and_shared_witnesses() {
        // The integer and decimal compare equal but have different IDs.
        assert_eq!(compare(
            "SELECT DISTINCT ?x ?y WHERE { ?x :number ?y ; :in :g . ?z :decimal ?w FILTER(?y = ?w) }",
            false,
            QueryBudget::unlimited(),
        ), 2);
        for body in [
            "?x :name ?y ; :in ?k . ?b :in ?k ; :name ?other FILTER(?y = ?other)",
            "?a :name ?x ; :in ?k . ?b :in ?k ; :number ?y FILTER(?x < ?y)",
            "?a :name ?x ; :in ?k . ?b :in ?k ; :name ?y FILTER(?x != ?y)",
            "?a :name ?x ; :in ?k . ?b :in ?z ; :name ?y FILTER(?x < ?y)",
            "?a :name ?x ; :in ?k . OPTIONAL { ?b :in ?k ; :name ?y } FILTER(?x < ?y)",
        ] {
            compare(
                &format!("SELECT DISTINCT ?x ?y WHERE {{ {body} }}"),
                false,
                QueryBudget::unlimited(),
            );
        }
    }
}
