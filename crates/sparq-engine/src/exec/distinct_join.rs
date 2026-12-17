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
    if !local.correlation.is_empty()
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

/// These arms are plain, nonempty and acyclic. Their order is unobservable,
/// so the same indexed plans as a plain SELECT are available with a deadline.
fn arm_rows(graph: &Graph, patterns: &[TriplePattern]) -> Result<Bindings, String> {
    budget::check(0)?;
    let rows = eval_flat_binary_inner::<false>(graph, patterns, &[], &[], None, None, true)?;
    budget::check(0)?;
    Ok(rows.unwrap_or_else(|| Bindings::unsorted(collect_vars(patterns), vec![])))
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
    let exclude = minus_bindings(arm_rows(graph, bp)?, arm_rows(graph, cp)?);
    let kept = minus_bindings(arm_rows(graph, ap)?, exclude);
    let mut result = project_bindings(kept, std::slice::from_ref(output));
    distinct_bindings(&mut result);
    Ok(Some(result.rows))
}

fn pairs(
    graph: &Graph,
    inner: &GraphPattern,
    variables: &[Variable],
) -> Result<Option<Vec<Row>>, String> {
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
    // A selective endpoint can keep a high-fan-out arm small in the
    // original plan. Do not isolate an arm if it would then build a
    // larger intermediate than the planner expects for the whole join.
    let prepared = prepare_bgp(graph, &patterns)?;
    if prepared.iter().any(|p| p.est == 0) {
        return Ok(None);
    }
    let (_, peak) = binary_cardinalities(graph, &prepared);
    if let Some(i) = patterns.iter().position(|p| {
        let vars = collect_vars(std::slice::from_ref(p));
        vars.contains(x) && vars.contains(y)
    }) {
        let edge = patterns.remove(i);
        restrict_edge(graph, edge, &patterns, variables, &filters, peak)
    } else {
        join_arms(graph, &patterns, variables, &filters, peak)
    }
}

fn arm_exceeds_plan(graph: &Graph, arm: &[TriplePattern], peak: f64) -> Result<bool, String> {
    Ok(arm.len() > 1 && binary_cardinalities(graph, &prepare_bgp(graph, arm)?).1 > peak)
}

/// A triple with both projected endpoints and a fixed predicate already
/// enumerates unique pairs. Each remaining component must constrain exactly
/// one endpoint, so its entire contribution is a set of allowed IDs.
fn restrict_edge(
    graph: &Graph,
    edge: TriplePattern,
    rest: &[TriplePattern],
    vars: &[Variable],
    filters: &[Expression],
    peak: f64,
) -> Result<Option<Vec<Row>>, String> {
    // A sole equality may connect a disconnected arm to an endpoint. ID
    // membership implements value equality only after proving both columns
    // are plain strings in this graph. Other terms use the general value join.
    let alias = match filters {
        [] => None,
        [expr] => {
            let Some((a, b)) = eqjoin::as_var_eq(expr) else {
                return Ok(None);
            };
            match (vars.contains(a), vars.contains(b)) {
                (true, false) => Some((a, b)),
                (false, true) => Some((b, a)),
                _ => return Ok(None),
            }
        }
        _ => return Ok(None),
    };
    let (labels, n) = pattern_components(rest, |v| vars.contains(v));
    let mut groups = vec![Vec::new(); n];
    for (tp, label) in rest.iter().zip(labels) {
        groups[label].push(tp.clone());
    }
    let mut arms = Vec::new();
    let mut used_alias = false;
    for group in groups {
        let bound = collect_vars(&group);
        let (col, key) = if let Some((target, hidden)) = alias.filter(|(_, v)| bound.contains(v)) {
            if vars.iter().any(|v| bound.contains(v)) {
                return Ok(None);
            }
            used_alias = true;
            (usize::from(target == &vars[1]), hidden)
        } else {
            let col = match (bound.contains(&vars[0]), bound.contains(&vars[1])) {
                (true, false) => 0,
                (false, true) => 1,
                _ => return Ok(None),
            };
            (col, &vars[col])
        };
        if arm_exceeds_plan(graph, &group, peak)? {
            return Ok(None);
        }
        arms.push((group, col, key));
    }
    if alias.is_some() && !used_alias {
        return Ok(None);
    }

    let mut pairs = project_bindings(arm_rows(graph, &[edge])?, vars);
    for (group, col, key) in arms {
        if pairs.rows.is_empty() {
            break;
        }
        let b = arm_rows(graph, &group)?;
        let Some(k) = b.col(key) else {
            return Ok(Some(Vec::new()));
        };
        if !vars.contains(key) {
            let keys = pairs
                .rows
                .iter()
                .map(|r| r[col])
                .chain(b.rows.iter().map(|r| r[k]));
            if !eqjoin::string_semijoin(graph, keys) {
                return Ok(None);
            }
        }
        let ids: FxHashSet<Id> = b.rows.iter().map(|r| r[k]).collect();
        pairs.rows.retain(|r| ids.contains(&r[col]));
        budget::check(pairs.rows.len())?;
    }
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

/// For a strict comparison of the two projected strings, sort each right
/// posting list lexically. A single seek skips all non-matches for a left
/// value. The dictionary check excludes other SPARQL comparison families.
fn join_arms(
    graph: &Graph,
    patterns: &[TriplePattern],
    vars: &[Variable],
    filters: &[Expression],
    peak: f64,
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
    for arm in &arms {
        if arm_exceeds_plan(graph, arm, peak)? {
            return Ok(None);
        }
    }
    let reversed = a == &vars[1];
    let mut left = Vec::new();
    let mut right: FxHashMap<Id, Vec<(&str, Id)>> = FxHashMap::default();
    for (i, arm) in arms.iter().enumerate() {
        let rows = arm_rows(graph, arm)?;
        let (Some(k), Some(v)) = (rows.col(&key), rows.col(&vars[i])) else {
            return Ok(Some(Vec::new()));
        };
        for (j, r) in rows.rows.iter().enumerate() {
            if j & 4095 == 0 {
                budget::check(0)?;
            }
            let Some(s) = graph.dict().plain_string_value(r[v]) else {
                return Ok(None);
            };
            if i == 0 {
                left.push((r[v], r[k]));
            } else {
                right.entry(r[k]).or_default().push((s, r[v]));
            }
        }
    }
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
        let s = graph.dict().plain_string_value(x).unwrap();
        seen.clear();
        for &(_, key) in group {
            let Some(values) = right.get(&key) else {
                continue;
            };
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

    fn compare_on(data: &str, q: &str, fires: bool, budget: QueryBudget) -> usize {
        let graph = Graph::load_str(data, "turtle").unwrap();
        let text = format!("PREFIX : <urn:test:> {q}");
        let run = |enabled| {
            FIRED.set(false);
            let prev = distinct_pushdown::set_enabled(enabled);
            let result = query_with_budget(&graph, &text, &budget);
            distinct_pushdown::set_enabled(prev);
            let mut table = result.unwrap();
            table.rows.sort_by_cached_key(|row| format!("{row:?}"));
            (table.vars, table.rows)
        };
        let expected = run(false);
        let actual = run(true);
        assert_eq!(actual, expected, "{q}");
        assert_eq!(FIRED.get(), fires, "{q}");
        actual.1.len()
    }

    #[test]
    fn overlapping_arms_emit_each_ordered_pair_once() {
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
            assert_eq!(compare(&q, true, QueryBudget::unlimited()), 6);
            compare(
                &q,
                false,
                QueryBudget {
                    max_rows: Some(1000),
                    ..QueryBudget::unlimited()
                },
            );
            compare(&format!("{q} LIMIT 1"), false, QueryBudget::unlimited());
        }
    }

    #[test]
    fn selective_endpoint_prevents_expanding_a_hot_arm() {
        use std::fmt::Write;
        let mut data = String::from(r#"@prefix : <urn:test:> . :absent :name "N" . "#);
        for i in 0..100 {
            writeln!(
                data,
                r#":team :member :p{i} ; :zip :z{i} ; :label "Z{i}" ."#
            )
            .unwrap();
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
        assert_eq!(compare_on(&data, q, false, QueryBudget::unlimited()), 100);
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
        let run = || pairs(&graph, &inner, &variables);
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
        for (join, count) in [
            ("?r :p ?who", 2),
            ("?r :p ?v . ?v :name ?other FILTER(?other = ?name)", 3),
            ("?r :p ?v . ?v :name ?other FILTER(?name = ?other)", 3),
            (
                "?r :p ?v . ?v :name ?other FILTER(?name = ?other) FILTER(false)",
                0,
            ),
        ] {
            let q = format!(
                "SELECT DISTINCT ?name ?who WHERE {{
                ?l :type :one ; :p ?who . ?who :name ?name . ?r :type :two . {join} }}"
            );
            assert_eq!(compare(&q, count != 0, QueryBudget::unlimited()), count);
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
