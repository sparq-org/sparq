//! Reduce materialization in filtered UNION arms after SIP has
//! bound a single subject. ASK can stop at a verified match in a short arm.
//! SELECT and the ASK fallback keep the DP trees and original index ranges.

use super::*;
use crate::dp::JoinTree;

struct Arm<'a> {
    prepared: Vec<Prepared>,
    tree: Option<JoinTree>,
    expr: Expression,
    excluded: &'a Variable,
}

/// Check both arms before evaluating the prefix. After seeding,
/// the first pattern has only its subject free. Its sibling introduces
/// the variable compared to the key and joins the rest of the path.
fn eligible_arm(arm: &GraphPattern, key: &Variable) -> bool {
    let GraphPattern::Filter { expr, inner } = arm else {
        return false;
    };
    let GraphPattern::Bgp { patterns } = inner.as_ref() else {
        return false;
    };
    let [anchor, sibling, rest @ ..] = &patterns[..] else {
        return false;
    };
    let TermPattern::Variable(excluded) = &sibling.object else {
        return false;
    };
    if !matches!(patterns.len(), 3 | 5)
        || !matches!(&anchor.object, TermPattern::Variable(v) if v == key)
        || anchor.subject != sibling.subject
        || anchor.predicate != sibling.predicate
        || !rest.iter().any(|p| pattern_var_pos(p, excluded).is_some())
        || patterns.iter().any(|p| {
            !matches!(p.subject, TermPattern::Variable(_))
                || !matches!(p.predicate, NamedNodePattern::NamedNode(_))
                || !matches!(p.object, TermPattern::Variable(_))
                || has_intra_triple_repeated_var(p)
        })
        || patterns[1..]
            .iter()
            .any(|p| pattern_var_pos(p, key).is_some())
        || collect_vars(patterns).len() != patterns.len() + 1
    {
        return false;
    }
    // Walk the left-associated chain without flattening it. Each right
    // operand must be a single inequality, as must the final left operand.
    let mut mandatory = false;
    let mut remaining = expr;
    loop {
        let (next, test) = match remaining {
            Expression::And(left, right) => (Some(left.as_ref()), right.as_ref()),
            test => (None, test),
        };
        let Expression::Not(inner) = test else {
            return false;
        };
        let Some((a, b)) = eqjoin::as_var_eq(inner) else {
            return false;
        };
        // The ordinary ID filter can compare two triple terms by ID.
        // A subject or the substituted IRI rules out that pair.
        if cfg!(feature = "id-filter-fastpath")
            && a != key
            && b != key
            && !patterns
                .iter()
                .any(|p| matches!(&p.subject, TermPattern::Variable(v) if v == a || v == b))
        {
            return false;
        }
        mandatory |= (a == key && b == excluded) || (b == key && a == excluded);
        let Some(left) = next else { break };
        remaining = left;
    }
    mandatory && eqjoin::eligible(patterns, std::slice::from_ref(expr))
}

fn can_defer_plan(patterns: &[TriplePattern]) -> bool {
    // After substitution eligible_arm leaves n variables on n patterns.
    // The anchor binds one. If every later edge touches the prefix, it
    // must add exactly one new variable, so this is a connected tree.
    // Assigning each pattern to either child or neither bounds both
    // the subgraph and split counts, even with a custom DP budget.
    crate::dp::active().is_some_and(|cfg| cfg.max_subgraphs >= 3usize.pow(patterns.len() as u32))
        && patterns.iter().enumerate().skip(1).all(|(i, p)| {
            let (TermPattern::Variable(s), TermPattern::Variable(o)) = (&p.subject, &p.object)
            else {
                return false;
            };
            patterns[..i].iter().any(|prior| {
                pattern_var_pos(prior, s).is_some() || pattern_var_pos(prior, o).is_some()
            })
        })
}

impl<'a> Arm<'a> {
    fn prepare(
        graph: &Graph,
        arm: &'a GraphPattern,
        seed: (&Variable, Id),
        sub: &FxHashMap<Variable, oxrdf::NamedNode>,
        probe: bool,
    ) -> Result<Option<Self>, String> {
        let GraphPattern::Filter { expr, inner } = arm else {
            return Ok(None);
        };
        let GraphPattern::Bgp { patterns } = inner.as_ref() else {
            return Ok(None);
        };
        let TermPattern::Variable(excluded) = &patterns[1].object else {
            return Ok(None);
        };
        // The key occurs only in the anchor, so the cycle check drops
        // it as a degree-one variable even before seeding.
        let defer = probe && can_defer_plan(patterns);
        if !defer && !bgp_uses_binary(patterns) {
            return Ok(None);
        }
        let prepared = prepare_bgp_seeded(graph, patterns, &[seed])?;
        if prepared.iter().any(|p| p.unsatisfiable) {
            return Ok(None);
        }
        let Some(expr) = subst_expr(expr, sub) else {
            return Ok(None);
        };
        let mut arm = Self {
            prepared,
            tree: None,
            expr,
            excluded,
        };
        if !defer {
            let Some(tree) = arm.plan(graph) else {
                return Ok(None);
            };
            arm.tree = Some(tree);
        }
        Ok(Some(arm))
    }

    fn plan(&mut self, graph: &Graph) -> Option<JoinTree> {
        if let Some(tree) = self.tree.take() {
            return Some(tree);
        }
        #[cfg(test)]
        ARM_PLANS.set(ARM_PLANS.get() + 1);
        Some(plan_bgp_dp(graph, &self.prepared, crate::dp::active()?, None)?.0)
    }

    // Once SIP has substituted the only shared variable with an IRI,
    // a single complete solution of either arm proves the ASK.
    fn witness(
        &self,
        graph: &Graph,
        local: &LocalVocab,
        key: Id,
        remaining: &mut usize,
    ) -> Result<Option<Bindings>, String> {
        let [anchor, sibling, end] = self.prepared.as_slice() else {
            return Ok(None);
        };
        if end.pos_vars[0].as_ref() != Some(self.excluded)
            || end.est < eqjoin::MIN_PROBE_RANGE
            || sibling.est < eqjoin::MIN_PROBE_RANGE
        {
            return Ok(None);
        }
        let steps = [(anchor.id_pat, 2), (sibling.id_pat, 0), (end.id_pat, 0)];
        let mut path = smallvec::smallvec![key];
        // eligible_arm proved that the inequality with the key is mandatory.
        if !eqjoin::probe_chain(graph, &steps, &mut path, remaining, &|p| p[2] != key) {
            return Ok(None);
        }
        path.remove(0); // The prefix already binds the key.
        let mut b = Bindings::unsorted(
            vec![
                anchor.pos_vars[0].clone().unwrap(),
                self.excluded.clone(),
                end.pos_vars[2].clone().unwrap(),
            ],
            vec![path],
        );
        apply_filter(graph, local, &mut b, &self.expr)?;
        Ok((!b.rows.is_empty()).then_some(b))
    }

    fn run(
        self,
        graph: &Graph,
        local: &LocalVocab,
        key: Id,
        tree: JoinTree,
    ) -> Result<Bindings, String> {
        let mut b = self.eval(graph, key, &tree, None);
        budget::check(0)?;
        apply_filter(graph, local, &mut b, &self.expr)?;
        Ok(b)
    }

    // Each leaf still scans once, in the same permutation as eval_join_tree.
    // A small sibling can rule out rows before they become bindings.
    fn eval(
        &self,
        graph: &Graph,
        key: Id,
        tree: &JoinTree,
        sibling: Option<&Bindings>,
    ) -> Bindings {
        match tree {
            JoinTree::Leaf(i) => {
                let p = &self.prepared[*i];
                let excluded = p.var_pos(self.excluded);
                let restriction = sibling
                    .filter(|b| b.rows.len() <= CAPPED_SEED_BLOCK_2 && p.prefer_bind(b.rows.len()))
                    .and_then(|b| {
                        let (col, pos) = b
                            .vars
                            .iter()
                            .enumerate()
                            .find_map(|(col, v)| p.var_pos(v).map(|pos| (col, pos)))?;
                        let ids: FxHashSet<_> = b.rows.iter().map(|r| r[col]).collect();
                        Some((pos, ids))
                    });
                let accepts = |row: [Id; 3]| {
                    excluded.is_none_or(|pos| row[pos] != key)
                        && restriction
                            .as_ref()
                            .is_none_or(|(pos, ids)| ids.contains(&row[*pos]))
                };
                scan_to_bindings_from(
                    (graph, graph.store(), accepts),
                    &p.id_pat,
                    &p.pos_vars,
                    None,
                    None,
                    None,
                    #[cfg(feature = "semijoin-bitmap")]
                    None,
                )
            }
            JoinTree::Join(l, r) => {
                // Keep the DP traversal order. The leftmost leaf of a
                // subtree can also use the preceding subtree's bindings.
                let left = self.eval(graph, key, l, sibling);
                let right = self.eval(graph, key, r, Some(&left));
                let out = join_bindings(left, right);
                budget::charge_intermediate(out.rows.len(), out.vars.len());
                out
            }
        }
    }
}

/// The solutions of the UNION for the one key, or some of them if `ask` is the whole pattern
/// of an ASK.
fn try_union(
    graph: &Graph,
    local: &mut LocalVocab,
    union: &GraphPattern,
    seed: (&Variable, Id),
    ask: Option<&GraphPattern>,
) -> Result<Option<Bindings>, String> {
    let GraphPattern::Union { left, right } = union else {
        return Ok(None);
    };
    // Both filters see this key in their own BGP (eligible_arm).
    // Only the expressions need rewriting. Seed the scans by ID.
    if local.substitute_exists_domains {
        return Ok(None);
    }
    let (var, key) = seed;
    let Some(Term::NamedNode(iri)) = term_of(graph, local, key) else {
        return Ok(None);
    };
    if graph.id_of(&Term::NamedNode(iri.clone())) != Some(key) {
        return Ok(None);
    }
    let mut sub = FxHashMap::default();
    sub.insert(var.clone(), iri);
    let probe = ask.is_some() && !graph.store().is_compressed();
    let Some(mut l) = Arm::prepare(graph, left, seed, &sub, probe)? else {
        return Ok(None);
    };
    let Some(mut r) = Arm::prepare(graph, right, seed, &sub, probe)? else {
        return Ok(None);
    };
    eqjoin::record_probe();
    if probe {
        let mut remaining = eqjoin::ASK_PROBE_LIMIT;
        for arm in [&l, &r] {
            if let Some(b) = arm.witness(graph, local, key, &mut remaining)? {
                return Ok(Some(b));
            }
            budget::check(0)?;
            if remaining == 0 {
                break;
            }
        }
    }
    if let Some(p) = ask {
        // Its solutions have the key too, so they fit the prefix.
        if let Some(b) = capped_union::try_arms(graph, local, p, 1)? {
            return Ok(Some(b));
        }
    }
    let (Some(lt), Some(rt)) = (l.plan(graph), r.plan(graph)) else {
        return Ok(None);
    };
    Ok(Some(union_bindings(
        l.run(graph, local, key, lt)?,
        r.run(graph, local, key, rt)?,
    )))
}

#[cfg(test)]
thread_local! {
    pub(super) static ARM_PLANS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static ROOT_CHECKED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Restrict the shortcut to unordered roots. Two constant tests on the same
/// subject with a singleton seed can produce at most one binding. The
/// capped binary plan therefore evaluates the complete prefix for SELECT too.
pub(super) fn try_root(
    graph: &Graph,
    local: &mut LocalVocab,
    root: &GraphPattern,
    ask: bool,
) -> Result<Option<Bindings>, String> {
    use GraphPattern as G;
    #[cfg(test)]
    ROOT_CHECKED.set(true);
    let (project, distinct) = match root {
        G::Distinct { inner } => (inner.as_ref(), true),
        _ => (root, false),
    };
    let G::Project { inner, variables } = project else {
        return Ok(None);
    };
    let G::Join { left, right } = inner.as_ref() else {
        return Ok(None);
    };
    let (G::Bgp { patterns }, G::Union { left: l, right: r }) = (left.as_ref(), right.as_ref())
    else {
        return Ok(None);
    };
    let [first, second] = &patterns[..] else {
        return Ok(None);
    };
    let TermPattern::Variable(key) = &first.subject else {
        return Ok(None);
    };
    if first.subject != second.subject
        || !patterns.iter().all(|p| {
            matches!(p.predicate, NamedNodePattern::NamedNode(_))
                && matches!(
                    p.object,
                    TermPattern::NamedNode(_) | TermPattern::Literal(_)
                )
        })
        || !sip::enabled()
        || trace::enabled()
        || !ordered_reads_allowed(graph)
        || view::default_is_empty()
        || cfg!(feature = "yannakakis")
        || crate::dp::active().is_none()
        || !eligible_arm(l, key)
        || !eligible_arm(r, key)
    {
        return Ok(None);
    }
    budget::check(0)?;
    let prepared = prepare_bgp(graph, patterns)?;
    // The smallest mandatory range is empty for both dictionary and index misses.
    let n = prepared[goo_seed(&prepared)].est;
    if n > 1 || budget::keep_ordinary_plan() {
        return Ok(None);
    }
    if n == 0 {
        return Ok(Some(Bindings::unsorted(variables.clone(), vec![])));
    }
    let prefix = eval_bgp_binary_capped(graph, local, patterns, &[], 1, prepared, None)?;
    // Nonempty ranges can still be disjoint. Neither arm can add a solution.
    if prefix.rows.is_empty() {
        return Ok(Some(Bindings::unsorted(variables.clone(), vec![])));
    }
    // The prefix is one row with one variable, certain in both arms.
    // No grouping or reconstruction of the left partition is needed.
    let seed = (key, prefix.rows[0][0]);
    let joined = if let Some(child) = try_union(graph, local, right, seed, ask.then_some(inner))? {
        budget::check_with_width(child.rows.len(), child.vars.len())?;
        sip::record(child.rows.len(), 1);
        join_bindings(prefix, child)
    } else if let Some(b) = try_sip_join(graph, local, &prefix, right, SipJoin::Inner)? {
        b
    } else {
        join_bindings(prefix, eval_graph_pattern(graph, local, right)?)
    };
    budget::check_with_width(joined.rows.len(), joined.vars.len())?;
    let mut b = project_bindings(joined, variables);
    if distinct {
        distinct_bindings(&mut b);
    }
    Ok(Some(b))
}
