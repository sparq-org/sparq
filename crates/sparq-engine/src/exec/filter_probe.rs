//! Index probes for unordered, filtered roots. Only the outer SELECT and ASK
//! know that the consumer observes only a bag or a boolean, respectively.

use super::*;

struct Step {
    pattern: IdPattern,
    work_left: usize,
    inputs: [Option<usize>; 3],
    outputs: [Option<usize>; 3],
    tests: Vec<CompiledExpr>,
}

struct Probe {
    steps: Vec<Step>,
    result: Bindings,
    remaining: usize,
    ask: bool,
    identity_probe: bool,
}

#[derive(Clone, Copy)]
enum ProbeMode {
    Select,
    RootAsk,
    UnionAsk,
}

/// A bind join can sort the accumulated rows on any single shared
/// variable. Only the first join has exact seed key statistics.
fn prefer_grouped_bind(
    graph: &Graph,
    bound: &Bindings,
    rows: usize,
    seed: Option<&Prepared>,
    rhs: &Prepared,
) -> bool {
    // Only the seed is an exact range count. A later join estimated at
    // one row can still expand into many ordered lookup keys.
    if seed.is_some_and(|p| p.est < 2) || !rhs.prefer_bind(rows) {
        return false;
    }
    let mut shared = bound
        .vars
        .iter()
        .filter_map(|v| rhs.var_pos(v).map(|pos| (v, pos)));
    let (Some((key, pos)), None) = (shared.next(), shared.next()) else {
        return false;
    };
    if seed.is_some_and(|s| repeated_bind_key(graph, s, s.var_pos(key).unwrap())) {
        return true;
    }

    // The permutation depends only on bound positions. An empty lookup
    // reveals whether bind_join can walk a borrowed range after the prefix.
    let mut bound = rhs.id_pat;
    bound[pos] = Some(NO_ID);
    let scan = graph.store().scan(&bound);
    matches!(scan.rows, std::borrow::Cow::Borrowed(_))
        && scan.perm.order()[rhs.id_pat.iter().flatten().count()] == pos
}

fn repeated_bind_key(graph: &Graph, seed: &Prepared, key: usize) -> bool {
    // A single variable is unique in a triple range. Otherwise a fixed
    // predicate supplies exact distinct counts, except for subjects on
    // compact indexes without PSO.
    if seed.pos_vars.iter().flatten().count() == 1 {
        return false;
    }
    let store = graph.store();
    if let Some(stat) = seed.id_pat[1].and_then(|p| store.pred_stat(p)) {
        if key == 2 {
            return stat.ndv_obj < seed.est;
        }
        if store
            .scan_perm(&[Some(NO_ID); 3], sparq_core::store::Perm::Pso)
            .is_some()
        {
            return stat.ndv_subj < seed.est;
        }
    }

    // No exact statistic. Check only a bounded seed, leaving larger
    // equality searches to the ordinary join without materializing them.
    if seed.est > CAPPED_SEED_BLOCK {
        return true;
    }
    let seed_scan = store.scan(&seed.id_pat);
    let mut seen = FxHashSet::default();
    seed_scan
        .rows
        .iter()
        .any(|row| !seen.insert(seed_scan.to_spo(row)[key]))
}

/// These checks are independent of which IRIs the prefix supplies.
fn filtered_bgp(arm: &GraphPattern) -> Option<(&Expression, &[TriplePattern])> {
    let GraphPattern::Filter { expr, inner } = arm else {
        return None;
    };
    let GraphPattern::Bgp { patterns } = inner.as_ref() else {
        return None;
    };
    ((2..=8).contains(&patterns.len()) && eqjoin::eligible(patterns, std::slice::from_ref(expr)))
        .then_some((expr, patterns))
}

impl Probe {
    fn plan(
        graph: &Graph,
        local: &LocalVocab,
        arm: &GraphPattern,
        mode: ProbeMode,
    ) -> Result<Option<Self>, String> {
        let ask = !matches!(mode, ProbeMode::Select);
        let Some((expr, patterns)) = filtered_bgp(arm) else {
            return Ok(None);
        };
        // Decline unusual slots so every variable written by a scan has a unique position.
        if !is_conjunctive(arm)
            || !bgp_uses_binary(patterns)
            || patterns.iter().any(|p| {
                has_intra_triple_repeated_var(p)
                    || matches!(p.subject, TermPattern::BlankNode(_))
                    || matches!(p.object, TermPattern::BlankNode(_))
            })
        {
            return Ok(None);
        }
        let simple =
            |e: &Expression| matches!(e, Expression::Variable(_) | Expression::NamedNode(_));
        let mut tests = Vec::new();
        let mut alias = None;
        for test in eqjoin::top_conjuncts(expr) {
            match test {
                Expression::Not(e) if matches!(e.as_ref(), Expression::Equal(a, b) if simple(a) && simple(b)) =>
                    {}
                Expression::Equal(..) if ask => {
                    let Some(edge) = eqjoin::as_var_eq(test) else {
                        return Ok(None);
                    };
                    alias = Some(edge);
                }
                _ => return Ok(None),
            }
            let mut vars = FxHashSet::default();
            eqjoin::expr_vars(test, &mut vars);
            tests.push((vars, test));
        }
        let prepared = prepare_bgp(graph, patterns)?;
        let seed = goo_seed(&prepared);
        let seed_rows = prepared[seed].est;
        if prepared.iter().any(|p| p.unsatisfiable)
            || (alias.is_none() && seed_rows > CAPPED_SEED_BLOCK)
        {
            return Ok(None);
        }
        // An identity miss still costs the entire value join. Sample sublinearly,
        // allowing at least one complete path even on a tiny seed.
        let remaining = if alias.is_some() {
            seed_rows
                .isqrt()
                .clamp(patterns.len() + 1, CAPPED_SEED_BLOCK)
        } else {
            CAPPED_SEED_BLOCK_2
        };

        let mut result = Bindings::unsorted(Vec::new(), Vec::new());
        let mut steps = Vec::with_capacity(prepared.len());
        let mut done = vec![false; prepared.len()];
        let mut cs = CsCtx::new(&prepared);
        let mut ndv = FxHashMap::default();
        let mut card = seed_rows as f64;
        let mut estimated_rows = seed_rows;
        let mut i = seed;
        // Only a standalone ASK falls back to the capped greedy chain.
        // A substituted UNION arm, like SELECT, can use a bushy tree.
        let capped = matches!(mode, ProbeMode::RootAsk);
        #[cfg(feature = "dp-planner")]
        let greedy = capped
            || patterns.len() == 2
            || crate::dp::active().is_none_or(|cfg| cfg.max_subgraphs == 0);
        #[cfg(not(feature = "dp-planner"))]
        let greedy = true;
        // Allow setup on tiny relations and at most one range scan on larger ones.
        let allowance = |p: &Prepared| p.est.max(Prepared::BIND_COST.pow(2));
        loop {
            // For ASK only, an equal ID on the opposite side of a mandatory
            // equality is worth probing. It can prove existence, never absence.
            let input = |v: &Variable| {
                result.col(v).or_else(|| match alias {
                    Some((a, b)) if a == v => result.col(b),
                    Some((a, b)) if b == v => result.col(a),
                    _ => None,
                })
            };
            let p = &prepared[i];
            let inputs = p.pos_vars.each_ref().map(|v| v.as_ref().and_then(input));
            let outputs = p.pos_vars.each_ref().map(|v| {
                let v = v.as_ref()?;
                if result.col(v).is_some() {
                    return None;
                }
                result.vars.push(v.clone());
                Some(result.vars.len() - 1)
            });
            let mut ready = Vec::new();
            tests.retain(|(vars, expr)| {
                if vars.iter().all(|v| result.col(v).is_some()) {
                    ready.push(compile_expr(expr, &result, local));
                    false
                } else {
                    true
                }
            });
            steps.push(Step {
                pattern: p.id_pat,
                work_left: allowance(p),
                inputs,
                outputs,
                tests: ready,
            });
            if steps.len() == prepared.len() {
                break;
            }

            // Score the next lookup on the bindings already available, including
            // the opposite endpoint of an equality used as an index input.
            done[i] = true;
            cs.note_done(i);
            record_pattern_ndv(graph, &prepared, i, card, &mut ndv, &cs);
            if let Some((a, b)) = alias {
                for (v, other) in [(a, b), (b, a)] {
                    if let Some(&n) = ndv.get(v) {
                        ndv.entry(other.clone()).or_insert(n);
                    }
                }
            }
            let (next, out, connected) = goo_pick(graph, &prepared, &done, &ndv, card, &cs);
            if !connected {
                return Ok(None);
            }
            // ASK caps the first seed block, but later joins see its full
            // expansion. Equality aliases are not ordinary shared columns.
            let first = (steps.len() == 1).then_some(&prepared[seed]);
            let rows = if capped && first.is_some() {
                seed_rows.min(CAPPED_SEED_BLOCK)
            } else {
                card.ceil() as usize
            };
            if greedy && prefer_grouped_bind(graph, &result, rows, first, &prepared[next]) {
                return Ok(None);
            }
            // Match visit's charges for both seeks and returned candidates.
            // An identity search samples only a bounded part of the join.
            let driver = rows.min(remaining);
            let candidates = (out.ceil() as usize).min(remaining);
            // SELECT must also finish all steps within the shared row cap.
            // ASK can stop at a witness.
            estimated_rows = estimated_rows.saturating_add(candidates);
            if (!ask && estimated_rows >= remaining)
                || driver * Prepared::BIND_COST + candidates >= allowance(&prepared[next])
            {
                return Ok(None);
            }
            i = next;
            card = out;
        }
        if !tests.is_empty() {
            return Ok(None);
        }
        Ok(Some(Self {
            steps,
            result,
            remaining,
            ask,
            identity_probe: alias.is_some(),
        }))
    }

    fn run(mut self, graph: &Graph, local: &LocalVocab) -> Result<Option<Bindings>, String> {
        let mut row = Row::new();
        row.resize(self.result.vars.len(), NO_ID);
        self.visit(graph, local, &mut row, 0)?;
        // An exhaustive inequality search can prove absence. A truncated
        // search or a miss on equal IDs cannot rule out a value match.
        if self.remaining == 0 || (self.identity_probe && self.result.rows.is_empty()) {
            return Ok(None);
        }
        Ok(Some(self.result))
    }

    fn visit(
        &mut self,
        graph: &Graph,
        local: &LocalVocab,
        row: &mut Row,
        depth: usize,
    ) -> Result<(), String> {
        // The seed is a single range scan, including when empty. Charge
        // each bound lookup even on a miss, plus each candidate it returns.
        // Skew can exhaust the allowance long before the row cap.
        let step = &mut self.steps[depth];
        if depth != 0 {
            let Some(left) = step.work_left.checked_sub(Prepared::BIND_COST) else {
                self.remaining = 0;
                return Ok(());
            };
            step.work_left = left;
        }
        let mut pattern = step.pattern;
        for (slot, col) in pattern.iter_mut().zip(step.inputs) {
            if let Some(c) = col {
                *slot = Some(row[c]);
            }
        }
        #[cfg(test)]
        eqjoin::PROBE_SCANS.set(eqjoin::PROBE_SCANS.get() + 1);
        let mut error = None;
        let _ = graph.store().scan_batches(&pattern, None, |batch| {
            'candidate: for triple in batch.rows.iter() {
                #[cfg(test)]
                eqjoin::PROBE_ROWS.set(eqjoin::PROBE_ROWS.get() + 1);
                self.remaining -= 1;
                if self.remaining == 0 || self.steps[depth].work_left == 0 {
                    self.remaining = 0;
                    return ControlFlow::Break(());
                }
                self.steps[depth].work_left -= 1;
                if self.remaining.is_multiple_of(256) {
                    if let Err(e) = budget::check(0) {
                        error = Some(e);
                        return ControlFlow::Break(());
                    }
                }
                let step = &self.steps[depth];
                for (col, id) in step.outputs.iter().zip(batch.to_spo(triple)) {
                    if let Some(c) = col {
                        row[*c] = id;
                    }
                }
                for test in &step.tests {
                    match eval_compiled(graph, local, &self.result, row, test) {
                        Ok(v) if effective_boolean(&v, local.ebv_semantics) => (),
                        Ok(_) => continue 'candidate,
                        Err(e) => {
                            error = Some(e);
                            return ControlFlow::Break(());
                        }
                    }
                }
                if depth + 1 == self.steps.len() {
                    self.result.rows.push(row.clone());
                } else if let Err(e) = self.visit(graph, local, row, depth + 1) {
                    error = Some(e);
                    return ControlFlow::Break(());
                }
                if self.remaining == 0 || (self.ask && !self.result.rows.is_empty()) {
                    return ControlFlow::Break(());
                }
            }
            ControlFlow::Continue(())
        });
        error.map_or(Ok(()), Err)
    }
}

/// Evaluate a UNION after the correlated join has substituted the
/// group's shared IRIs. A witness can skip the other arm only if the
/// caller established that no remaining shared column can reject it.
pub(super) fn try_union(
    graph: &Graph,
    local: &mut LocalVocab,
    union: &GraphPattern,
    ask: bool,
    probes_only: bool,
) -> Result<Option<Bindings>, String> {
    let GraphPattern::Union { left, right } = union else {
        return Ok(None);
    };
    let mode = if ask {
        ProbeMode::UnionAsk
    } else {
        ProbeMode::Select
    };
    let l = Probe::plan(graph, local, left, mode)?;
    let r = Probe::plan(graph, local, right, mode)?;
    if l.is_none() && r.is_none() {
        return Ok(None);
    }
    eqjoin::record_probe();
    // A sibling that prefers a grouped bind or runs out of work can
    // still be skipped if the other arm supplies an ASK witness.
    let run = |plan: Option<Probe>| match plan {
        Some(p) => p.run(graph, local),
        None => Ok(None),
    };
    let l = run(l)?;
    if ask && l.as_ref().is_some_and(|b| !b.rows.is_empty()) {
        return Ok(l);
    }
    let r = run(r)?;
    if ask && r.as_ref().is_some_and(|b| !b.rows.is_empty()) {
        return Ok(r);
    }
    // Only two exhaustive misses rule out a speculative IRI.
    if probes_only && (l.is_none() || r.is_none()) {
        return Ok(None);
    }
    let mut finish = |result, arm| match result {
        Some(b) => Ok(b),
        None => eval_graph_pattern(graph, local, arm),
    };
    Ok(Some(union_bindings(finish(l, left)?, finish(r, right)?)))
}

pub(super) fn try_root(
    graph: &Graph,
    local: &mut LocalVocab,
    root: &GraphPattern,
    ask: bool,
) -> Result<Option<Bindings>, String> {
    use GraphPattern as G;
    let (inner, distinct) = match root {
        G::Distinct { inner } => (inner.as_ref(), true),
        _ => (root, false),
    };
    let G::Project { inner, variables } = inner else {
        return Ok(None);
    };
    if !matches!(inner.as_ref(), G::Filter { .. } | G::Join { .. })
        // A bound lookup can traverse every pending deletion.
        || graph.store().has_overlay()
        || trace::enabled()
        || view::default_is_empty()
    {
        return Ok(None);
    }
    budget::check(0)?;
    let mut result = match inner.as_ref() {
        G::Filter { .. } => {
            let mode = if ask {
                ProbeMode::RootAsk
            } else {
                ProbeMode::Select
            };
            let Some(plan) = Probe::plan(graph, local, inner, mode)? else {
                return Ok(None);
            };
            let Some(b) = plan.run(graph, local)? else {
                return Ok(None);
            };
            eqjoin::record_probe();
            b
        }
        G::Join { left, right } => {
            let (G::Bgp { patterns }, G::Union { left: l, right: r }) =
                (left.as_ref(), right.as_ref())
            else {
                return Ok(None);
            };
            if !sip::enabled()
                || filtered_bgp(l).is_none()
                || filtered_bgp(r).is_none()
                || !(1..=2).contains(&patterns.len())
                || !eqjoin::eligible(patterns, &[])
                || collect_vars(patterns).len() != 1
            {
                return Ok(None);
            }
            let prefix_plan = prepare_bgp(graph, patterns)?;
            if prefix_plan
                .iter()
                .any(|p| p.pos_vars.iter().all(Option::is_none))
                || prefix_plan[goo_seed(&prefix_plan)].est > SIP_MAX_SMALL_ROWS
            {
                return Ok(None);
            }
            let mut prefix = eval_graph_pattern(graph, local, left)?;
            if prefix.rows.is_empty() {
                return Ok(Some(project_bindings(prefix, variables)));
            }
            // Capped ASK takes one key from a single scan, but a joined
            // prefix can return mixed keys together. Keep those together
            // so substituting the first IRI cannot disconnect the UNION arms.
            let first = prefix.rows[0][0];
            let deferred: Vec<_> = if ask && patterns.len() == 1 && prefix.rows.len() > 1 {
                prefix
                    .rows
                    .extract_if(.., |row| {
                        !matches!(term_of(graph, local, row[0]), Some(Term::NamedNode(_)))
                    })
                    .collect()
            } else {
                Vec::new()
            };
            let join = SipJoin::FilteredRoot {
                ask,
                mixed_first: (!deferred.is_empty()).then_some(first),
            };
            match try_sip_join(graph, local, &prefix, right, join)? {
                Some(joined) if deferred.is_empty() || !joined.rows.is_empty() => joined,
                probe => {
                    // Only an exhaustive miss rules out the IRIs.
                    if probe.is_some() {
                        prefix.rows = deferred;
                    } else if !deferred.is_empty() {
                        prefix.rows.extend(deferred);
                        prefix.sorted_by = None;
                    }
                    join_bindings(prefix, eval_graph_pattern(graph, local, right)?)
                }
            }
        }
        _ => return Ok(None),
    };
    result = project_bindings(result, variables);
    if distinct {
        distinct_bindings(&mut result);
    }
    Ok(Some(result))
}
