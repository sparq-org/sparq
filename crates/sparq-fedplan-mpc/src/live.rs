//! **Phase 6 into Phase 3**: enumerate the source-combinations that can still contribute an
//! answer, and route only what they need.
//!
//! [`prune_source_combinations`] reports which combinations (one source per pattern) are proved
//! dead, but drops nothing itself. [`route_live_combinations`] acts on that report. It walks the
//! combinations, skips the dead ones without expanding them, narrows the Phase-2 selection to
//! the candidates that some live combination uses, and runs [`route_operators`] on the result.
//!
//! # What is and is not saved
//!
//! [`LiveRouting::holders_to_ask`] gives `sparq-mpc`'s pipeline the holders for each pattern
//! ([`run_federated_by_pattern`](sparq_mpc::run_federated_by_pattern)). A holder is not asked for
//! a pattern that only dead combinations take from it, so it evaluates less and discloses fewer
//! rows. The pipeline joins the disclosed rows in the clear, once per pattern and not once per
//! combination: a dead combination adds no row to that join, and leaving it out would save
//! nothing. Its secure sum and comparison cover every holder, so they cost the same as before.
//!
//! An executor that joins under MPC, one combination at a time, would do one unit of work for
//! each entry of [`LiveRouting::live`] instead of one for each member of the cross-product. There
//! is none.
//!
//! # Narrowing does not change who takes part
//!
//! While at least one combination is live, every selected source stays in the plan. Take a live
//! combination without source `A` and give one of `A`'s patterns to `A`: `A` now occurs once, and
//! only a *pair* of patterns at the same source can be dead, so the result is live too. The set
//! of sources whose policies decide the routing, and which must ratify the envelope, is therefore
//! the one Phase 2 selected. Only the patterns that a source is asked about can become fewer.
//!
//! That set is the one selected for the BGP given here. A source that only an `OPTIONAL` or
//! another `UNION` branch needs is not in it, so its policy is not asked. Therefore this pass
//! takes only operators that read this BGP, and refuses one that names another predicate.
//!
//! This is planning over public summaries. It performs **no** MPC and makes **no** privacy or
//! soundness claim; see the crate `README.md`.

use std::collections::BTreeSet;

use sparq_fedplan::{Bgp, SourceDescriptor, Term};
use sparq_mpc::{HolderId, Routing};

use crate::combination::{prune_source_combinations, PrunedCombinations};
use crate::routing::{route_operators, QueryOperator, RoutingPolicy};
use crate::seam::{PrivateRouting, SeamError, SeamPhase};
use crate::selection::{PrivatePatternSources, SelectedPrivateSources};
use crate::SourcePrivacyDescriptor;

/// Search steps per pattern that are always allowed on top of `max_combinations`, so that a small
/// limit does not refuse a small search with many dead ends.
const EXTRA_STEPS_PER_PATTERN: usize = 1024;

/// The combinations that can contribute an answer, and the routing for them.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct LiveRouting {
    /// How many combinations the Phase-2 selection allows: the product of the candidate counts,
    /// saturating at `u128::MAX`.
    pub total: u128,
    /// The combinations not proved dead, in lexicographic order. Each holds one source index per
    /// BGP pattern, in pattern order.
    pub live: Vec<Vec<usize>>,
    /// The Phase-2 selection with only the candidates that a live combination uses, in BGP
    /// pattern order. Every candidate list is empty when nothing is live. Its cross-product can
    /// still contain dead combinations. They have no answers, so they matter only to an executor
    /// that pays for each combination: it evaluates [`live`](Self::live) instead.
    pub selected: SelectedPrivateSources,
    /// The routing of the operators, or `None` when nothing is live: the BGP then has no answer
    /// and nothing has to run.
    pub routing: Option<PrivateRouting>,
}

impl LiveRouting {
    /// How many combinations were skipped.
    pub fn skipped(&self) -> u128 {
        self.total.saturating_sub(self.live.len() as u128)
    }

    /// The holders to ask for each pattern of `bgp`, for
    /// [`run_federated_by_pattern`](sparq_mpc::run_federated_by_pattern): those that some live
    /// combination uses. The id of a source has to be the id of its holder. Nobody is asked when
    /// nothing is live.
    ///
    /// `bgp` and `operators` are the ones that this routing was computed from. The pipeline joins
    /// the rows in the clear, so every predicate that it asks for has to be disclosed by the plan:
    /// at least one operator reads it, and all that do are routed
    /// [`Disclosed`](sparq_mpc::Routing::Disclosed). So leave the pattern of the private input out
    /// of `bgp`, and route the operators on it apart from these: every holder takes part in the
    /// secure sum, whatever is live.
    ///
    /// # Errors
    ///
    /// [`SeamError::PatternNotDisclosed`] if that is not so for a pattern.
    pub fn holders_to_ask(
        &self,
        bgp: &Bgp,
        operators: &[QueryOperator],
    ) -> Result<Vec<Vec<HolderId>>, SeamError> {
        let candidates = self.selected.per_pattern.iter();
        if let Some(PrivateRouting { routing }) = &self.routing {
            for (pattern, triple) in bgp.patterns.iter().enumerate() {
                let mut routes = operators
                    .iter()
                    .zip(routing)
                    .filter(|(operator, _)| {
                        let mut reads = operator.operands.iter().map(|o| o.predicate());
                        triple
                            .predicate_iri()
                            .is_some_and(|p| reads.any(|r| r == p))
                    })
                    .map(|(_, routed)| routed.routing)
                    .peekable();
                if routes.peek().is_none() || routes.any(|route| route != Routing::Disclosed) {
                    return Err(SeamError::PatternNotDisclosed { pattern });
                }
            }
        }
        Ok(candidates
            .map(|p| {
                p.candidates
                    .iter()
                    .map(|c| HolderId::new(c.source_id.0.as_str()))
                    .collect()
            })
            .collect())
    }
}

/// Route a query over only those source-combinations that can contribute an answer.
///
/// `bgp`, `sources` and `selected` are as for [`prune_source_combinations`]; `privacy`,
/// `operators` and `policy` are as for [`route_operators`]. The prune is about answers to the
/// whole `bgp`, so pass only patterns that every answer must match: leave out the patterns of an
/// `OPTIONAL`, and call this once for each branch of a `UNION`.
///
/// `operators` must read nothing but the bindings of `bgp`. Route an operator that also reads an
/// `OPTIONAL` or several `UNION` branches with [`route_operators`], over a selection for all the
/// patterns it reads: with the selection for `bgp` alone, the policy of a source that matters
/// only for the other patterns would be ignored. This function refuses an operator that names a
/// predicate which `bgp` cannot bind. It cannot see an operator that reads another pattern with
/// a predicate that `bgp` has too, with any predicate if `bgp` has a variable one, or through a
/// [`GlobalIri`](crate::Operand::GlobalIri) operand that names no predicate.
///
/// `max_combinations` bounds the list, whose length can grow exponentially with the number of
/// patterns.
///
/// # Errors
///
/// - [`SeamError::TooManyCombinations`] if more than `max_combinations` are live, or if the
///   search for them takes too many steps.
/// - [`SeamError::OperandOutsideBgp`] if an operator names a predicate that `bgp` cannot bind.
/// - [`SeamError::DescriptorMismatch`] from either pass that this one runs, or if `selected`
///   lists a source twice for one pattern.
pub fn route_live_combinations(
    bgp: &Bgp,
    sources: &[SourceDescriptor],
    selected: &SelectedPrivateSources,
    privacy: &[SourcePrivacyDescriptor],
    operators: &[QueryOperator],
    policy: RoutingPolicy,
    max_combinations: usize,
) -> Result<LiveRouting, SeamError> {
    let pruned = prune_source_combinations(bgp, sources, selected)?;
    require_operands_in(bgp, operators)?;

    // The prune has checked that the pattern ids are a permutation of the BGP's, so after
    // sorting, position and pattern id agree.
    let mut patterns: Vec<&PrivatePatternSources> = selected.per_pattern.iter().collect();
    patterns.sort_by_key(|p| p.pattern);
    for p in &patterns {
        let mut seen = BTreeSet::new();
        if let Some(twice) = p.candidates.iter().find(|c| !seen.insert(c.source)) {
            return Err(SeamError::DescriptorMismatch {
                phase: SeamPhase::SourceCombination,
                source_id: twice.source_id.0.clone(),
                detail: "listed twice as a candidate for one pattern",
            });
        }
    }

    let total = patterns
        .iter()
        .fold(1u128, |n, p| n.saturating_mul(p.candidates.len() as u128));
    let live = live_combinations(&pruned, &patterns, max_combinations)?;

    let used: BTreeSet<(usize, usize)> = live
        .iter()
        .flat_map(|combination| combination.iter().copied().enumerate())
        .collect();
    let narrowed = SelectedPrivateSources {
        per_pattern: patterns
            .iter()
            .map(|p| PrivatePatternSources {
                pattern: p.pattern,
                candidates: p
                    .candidates
                    .iter()
                    .filter(|c| used.contains(&(p.pattern, c.source)))
                    .cloned()
                    .collect(),
            })
            .collect(),
        pruned: selected.pruned.clone(),
    };

    // `route_operators` reads an empty selection as "no selection given" and then consults every
    // descriptor, so it must not be asked about a plan in which nothing runs. (An empty BGP has
    // one live combination, the empty one. Every descriptor is consulted then, and that can only
    // hide more.)
    let routing = if live.is_empty() {
        None
    } else {
        Some(route_operators(&narrowed, privacy, operators, policy)?)
    };
    Ok(LiveRouting {
        total,
        live,
        selected: narrowed,
        routing,
    })
}

/// Refuse an operator that names a predicate which no pattern of `bgp` can bind.
pub(crate) fn require_operands_in(bgp: &Bgp, operators: &[QueryOperator]) -> Result<(), SeamError> {
    let mut predicates = BTreeSet::new();
    for pattern in &bgp.patterns {
        match &pattern.predicate {
            Term::Var(_) => return Ok(()),
            Term::Iri(iri) => {
                predicates.insert(iri.as_str());
            }
            _ => {}
        }
    }
    for operator in operators {
        for operand in &operator.operands {
            let predicate = operand.predicate();
            // The empty string is a global IRI that binds no predicate.
            if !predicate.is_empty() && !predicates.contains(predicate) {
                return Err(SeamError::OperandOutsideBgp {
                    operator: operator.operator.clone(),
                    predicate: predicate.to_string(),
                });
            }
        }
    }
    Ok(())
}

/// Depth-first search over the patterns that abandons a prefix as soon as it holds a dead
/// pairing. `patterns` is in pattern order.
fn live_combinations(
    pruned: &PrunedCombinations,
    patterns: &[&PrivatePatternSources],
    max_combinations: usize,
) -> Result<Vec<Vec<usize>>, SeamError> {
    if pruned.is_bgp_dead() {
        return Ok(Vec::new());
    }
    let too_many = || SeamError::TooManyCombinations {
        limit: max_combinations,
    };
    let dead: BTreeSet<(usize, usize, usize)> = pruned
        .dead_pairings
        .iter()
        .map(|d| (d.patterns.0, d.patterns.1, d.source))
        .collect();
    let max_steps = max_combinations
        .saturating_add(EXTRA_STEPS_PER_PATTERN)
        .saturating_mul(patterns.len());

    let mut live: Vec<Vec<usize>> = Vec::new();
    let mut steps = 0usize;
    // The sources chosen so far, and for each open level the next candidate to try. The levels
    // are explicit, so a long BGP cannot exhaust the stack.
    let mut chosen: Vec<usize> = Vec::with_capacity(patterns.len());
    let mut next: Vec<usize> = vec![0];
    while let Some(position) = next.last_mut() {
        let level = chosen.len();
        let candidate = patterns.get(level).map(|p| p.candidates.get(*position));
        match candidate {
            // Every pattern has a source.
            None => {
                if live.len() == max_combinations {
                    return Err(too_many());
                }
                live.push(chosen.clone());
                next.pop();
                chosen.pop();
            }
            // Every candidate of this pattern has been tried.
            Some(None) => {
                next.pop();
                chosen.pop();
            }
            Some(Some(candidate)) => {
                *position += 1;
                let source = candidate.source;
                let is_dead = chosen
                    .iter()
                    .enumerate()
                    .any(|(earlier, &s)| s == source && dead.contains(&(earlier, level, source)));
                if !is_dead {
                    steps += 1;
                    if steps > max_steps {
                        return Err(too_many());
                    }
                    chosen.push(source);
                    next.push(0);
                }
            }
        }
    }
    Ok(live)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sparq_fedplan::{CharSet, PredPartition, SourceId, Term, TriplePattern, Var};
    use sparq_mpc::backend::OperatorClass;
    use sparq_mpc::pipeline::Routing;

    use crate::routing::Operand;
    use crate::{assemble_leakage_envelope, commit_plan, ratify_envelope, select_private_sources};

    const P: [&str; 4] = [
        "http://ex/p0",
        "http://ex/p1",
        "http://ex/p2",
        "http://ex/p3",
    ];

    /// `?s p0 ?o0 . ?s p1 ?o1 . …`
    fn star(patterns: usize) -> Bgp {
        Bgp::new(
            (0..patterns)
                .map(|i| {
                    TriplePattern::new(
                        Term::Var(Var::new("s")),
                        Term::Iri(P[i].to_string()),
                        Term::Var(Var::new(format!("o{i}"))),
                    )
                })
                .collect(),
        )
    }

    /// A source whose subjects have exactly these predicate sets (as indices into `P`), one
    /// subject for each set.
    fn source(id: &str, sets: &[&[usize]]) -> SourceDescriptor {
        let mut b = SourceDescriptor::builder(SourceId::new(id)).total_triples(100);
        for (i, p) in P.iter().enumerate() {
            let subjects = sets.iter().filter(|s| s.contains(&i)).count() as u64;
            if subjects > 0 {
                b = b.predicate(PredPartition {
                    predicate: (*p).to_string(),
                    triples: subjects,
                    distinct_subjects: subjects,
                    distinct_objects: subjects,
                });
            }
        }
        for set in sets {
            b = b.char_set(CharSet {
                predicates: set.iter().map(|&i| P[i].to_string()).collect(),
                subjects: 1,
                avg_multiplicity: vec![1.0; set.len()],
            });
        }
        b.build()
    }

    fn operators() -> Vec<QueryOperator> {
        vec![
            QueryOperator::new(
                "join",
                OperatorClass::EqualityJoin,
                vec![Operand::Predicate(P[0].to_string())],
            ),
            QueryOperator::new(
                "sum",
                OperatorClass::LinearAggregate,
                vec![Operand::Predicate(P[1].to_string())],
            ),
        ]
    }

    /// Every source discloses `P[0]` and nothing else.
    fn policies(sources: &[SourceDescriptor]) -> Vec<SourcePrivacyDescriptor> {
        sources
            .iter()
            .map(|s| {
                SourcePrivacyDescriptor::builder(s.id().clone())
                    .public_predicate(P[0])
                    .build()
            })
            .collect()
    }

    fn route(
        bgp: &Bgp,
        sources: &[SourceDescriptor],
        max: usize,
    ) -> Result<LiveRouting, SeamError> {
        let privacy = policies(sources);
        let selected = select_private_sources(bgp, sources, &privacy).unwrap();
        route_live_combinations(
            bgp,
            sources,
            &selected,
            &privacy,
            &operators(),
            RoutingPolicy::Default,
            max,
        )
    }

    /// The cross-product, filtered one combination at a time by the prune's own test.
    fn filtered_cross_product(bgp: &Bgp, sources: &[SourceDescriptor]) -> (usize, Vec<Vec<usize>>) {
        let selected = select_private_sources(bgp, sources, &[]).unwrap();
        let pruned = prune_source_combinations(bgp, sources, &selected).unwrap();
        let mut all: Vec<Vec<usize>> = vec![vec![]];
        for p in &selected.per_pattern {
            all = all
                .iter()
                .flat_map(|prefix| {
                    p.candidates.iter().map(move |c| {
                        let mut next = prefix.clone();
                        next.push(c.source);
                        next
                    })
                })
                .collect();
        }
        let total = all.len();
        all.retain(|a| !pruned.combination_is_dead(a));
        (total, all)
    }

    /// Two sources in which no subject has both predicates, and one in which a subject does: of
    /// the nine combinations, the two that stay inside one of the first two sources are skipped.
    #[test]
    fn fewer_combinations_reach_the_routing() {
        let sources = [
            source("http://a/", &[&[0], &[1]]),
            source("http://b/", &[&[0], &[1]]),
            source("http://c/", &[&[0, 1]]),
        ];
        let out = route(&star(2), &sources, 7).unwrap();
        assert_eq!((out.total, out.skipped()), (9, 2));
        assert_eq!(
            out.live,
            [[0, 1], [0, 2], [1, 0], [1, 2], [2, 0], [2, 1], [2, 2]]
        );
        let routing = out.routing.unwrap().routing;
        assert_eq!(routing[0].routing, Routing::Disclosed);
        assert_eq!(
            routing[1].routing,
            Routing::Hidden(OperatorClass::LinearAggregate)
        );
    }

    /// The search gives the same list as filtering the cross-product, and the narrowed selection
    /// holds exactly the candidates in it, over every way to give two sources two of these
    /// predicate sets. No source leaves the plan while something is live.
    #[test]
    fn the_search_agrees_with_filtering_the_cross_product() {
        let sets: [&[usize]; 6] = [&[0], &[1], &[2], &[0, 1], &[1, 2], &[0, 1, 2]];
        let bgp = star(3);
        let (mut live_seen, mut dead_seen, mut narrowed_seen) = (0, 0, 0);
        for a in 0..sets.len() {
            for b in 0..sets.len() {
                for c in 0..sets.len() {
                    if a == b {
                        continue; // a repeated predicate set is no partition
                    }
                    let sources = [
                        source("http://a/", &[sets[a], sets[b]]),
                        source("http://b/", &[sets[c]]),
                        source("http://c/", &[&[2], &[0]]),
                    ];
                    let (total, expected) = filtered_cross_product(&bgp, &sources);
                    let out = route(&bgp, &sources, 27).unwrap();
                    assert_eq!(out.live, expected, "{a} {b} {c}");
                    assert_eq!(out.total, total as u128);
                    assert_eq!(out.routing.is_none(), expected.is_empty());

                    let before = select_private_sources(&bgp, &sources, &[]).unwrap();
                    for (old, new) in before.per_pattern.iter().zip(&out.selected.per_pattern) {
                        assert_eq!(old.pattern, new.pattern);
                        for cand in &old.candidates {
                            let used = expected.iter().any(|e| e[old.pattern] == cand.source);
                            assert_eq!(new.candidates.contains(cand), used);
                            narrowed_seen += usize::from(!used && !expected.is_empty());
                        }
                    }
                    if expected.is_empty() {
                        dead_seen += 1;
                    } else {
                        live_seen += 1;
                        assert_eq!(
                            out.selected.participating_sources(),
                            before.participating_sources()
                        );
                    }
                }
            }
        }
        assert!(live_seen > 0 && dead_seen > 0 && narrowed_seen > 0);
    }

    /// With no live combination nothing is routed. The sources' policies would let an empty
    /// selection disclose `P[0]`.
    #[test]
    fn a_dead_bgp_routes_nothing() {
        let sources = [source("http://a/", &[&[0], &[1]])];
        let out = route(&star(2), &sources, 10).unwrap();
        assert_eq!((out.total, out.skipped()), (1, 1));
        assert!(out.live.is_empty() && out.routing.is_none() && out.selected.is_empty());
        assert_eq!(out.selected.per_pattern.len(), 2);
    }

    /// Three patterns over two sources, each pair dead at each source. Every pattern has two
    /// candidates, so the prune calls no single candidate dead, but there is no combination.
    #[test]
    fn combinations_can_all_be_dead_although_no_candidate_is() {
        let split: [&[usize]; 3] = [&[0], &[1], &[2]];
        let sources = [source("http://a/", &split), source("http://b/", &split)];
        let selected = select_private_sources(&star(3), &sources, &[]).unwrap();
        let pruned = prune_source_combinations(&star(3), &sources, &selected).unwrap();
        assert!(!pruned.is_bgp_dead() && pruned.pruned.is_empty());

        let out = route(&star(3), &sources, 0).unwrap();
        assert_eq!((out.total, out.live.len()), (8, 0));
        assert!(out.routing.is_none());
    }

    #[test]
    fn too_many_combinations_are_refused() {
        let sources = [
            source("http://a/", &[&[0], &[1]]),
            source("http://b/", &[&[0], &[1]]),
            source("http://c/", &[&[0, 1]]),
        ];
        let err = route(&star(2), &sources, 6).unwrap_err();
        assert_eq!(err, SeamError::TooManyCombinations { limit: 6 });
        assert!(err.to_string().contains("more than 6"));
    }

    /// A search made almost entirely of dead ends stops. The last three patterns admit no
    /// combination, and the free patterns before them multiply the dead ends.
    #[test]
    fn a_search_with_too_many_dead_ends_is_refused() {
        let split: [&[usize]; 3] = [&[0], &[1], &[2]];
        let sources = [source("http://a/", &split), source("http://b/", &split)];
        let mut patterns: Vec<TriplePattern> = (0..40)
            .map(|i| {
                TriplePattern::new(
                    Term::Var(Var::new(format!("x{i}"))),
                    Term::Iri(P[0].to_string()),
                    Term::Var(Var::new(format!("y{i}"))),
                )
            })
            .collect();
        patterns.extend(star(3).patterns);
        let err = route(&Bgp::new(patterns), &sources, 10).unwrap_err();
        assert_eq!(err, SeamError::TooManyCombinations { limit: 10 });
    }

    /// `{ ?s p0 ?o0 OPTIONAL { ?s p1 ?o1 } }`, where only b holds p1 and keeps it private. The
    /// required part selects a alone, whose policy would disclose p1, so the operator on p1 is
    /// refused here. Over a selection for both patterns it is hidden.
    #[test]
    fn an_operator_on_an_optional_pattern_is_refused() {
        let sources = [source("http://a/", &[&[0]]), source("http://b/", &[&[1]])];
        let privacy = [
            SourcePrivacyDescriptor::builder(SourceId::new("http://a/"))
                .public_predicate(P[0])
                .public_predicate(P[1])
                .build(),
            SourcePrivacyDescriptor::builder(SourceId::new("http://b/")).build(),
        ];
        let sum = [operators().remove(1)];
        let live = |bgp: &Bgp| {
            let selected = select_private_sources(bgp, &sources, &privacy).unwrap();
            route_live_combinations(
                bgp,
                &sources,
                &selected,
                &privacy,
                &sum,
                RoutingPolicy::Strict,
                9,
            )
        };
        let err = live(&star(1)).unwrap_err();
        assert_eq!(
            err,
            SeamError::OperandOutsideBgp {
                operator: "sum".into(),
                predicate: P[1].into(),
            }
        );
        assert!(err.to_string().contains("no pattern of this BGP"));

        let whole = select_private_sources(&star(2), &sources, &privacy).unwrap();
        let routed = route_operators(&whole, &privacy, &sum, RoutingPolicy::Strict).unwrap();
        assert_eq!(
            routed.routing[0].routing,
            Routing::Hidden(OperatorClass::LinearAggregate)
        );

        // A variable predicate can bind p1, and then b is selected and its policy counts.
        let any = Bgp::new(vec![TriplePattern::new(
            Term::Var(Var::new("s")),
            Term::Var(Var::new("p")),
            Term::Var(Var::new("o")),
        )]);
        let routing = live(&any).unwrap().routing.unwrap().routing;
        assert_eq!(
            routing[0].routing,
            Routing::Hidden(OperatorClass::LinearAggregate)
        );
    }

    #[test]
    fn a_source_listed_twice_for_a_pattern_is_refused() {
        let sources = [source("http://a/", &[&[0, 1]])];
        let privacy = policies(&sources);
        let mut selected = select_private_sources(&star(2), &sources, &privacy).unwrap();
        let again = selected.per_pattern[1].candidates[0].clone();
        selected.per_pattern[1].candidates.push(again);
        let routed = route_live_combinations(
            &star(2),
            &sources,
            &selected,
            &privacy,
            &operators(),
            RoutingPolicy::Default,
            9,
        );
        assert!(matches!(
            routed,
            Err(SeamError::DescriptorMismatch {
                phase: SeamPhase::SourceCombination,
                detail: "listed twice as a candidate for one pattern",
                ..
            })
        ));
    }

    /// The narrowed selection goes through the envelope, the ratification and the commitment, and
    /// a reordered selection gives the same plan.
    #[test]
    fn the_later_phases_accept_the_narrowed_selection() {
        // Source a has no subject with both, and b has only p0: a must answer p1, so b answers p0.
        let sources = [
            source("http://a/", &[&[0], &[1]]),
            source("http://b/", &[&[0]]),
        ];
        let bgp = star(2);
        let privacy = policies(&sources);
        let mut selected = select_private_sources(&bgp, &sources, &privacy).unwrap();
        assert_eq!(selected.per_pattern[0].candidates.len(), 2);
        let plan = |selected: &SelectedPrivateSources| {
            route_live_combinations(
                &bgp,
                &sources,
                selected,
                &privacy,
                &operators(),
                RoutingPolicy::Strict,
                5,
            )
            .unwrap()
        };
        let out = plan(&selected);
        assert_eq!(out.live, [[1, 0]]);
        assert_eq!(out.selected.per_pattern[0].candidates.len(), 1);

        let routing = out.routing.unwrap();
        let envelope = assemble_leakage_envelope(&routing, &operators(), &out.selected).unwrap();
        assert!(ratify_envelope(&envelope, &privacy, Some(1)).is_ratified());
        commit_plan(&out.selected, &operators(), &routing, &envelope).unwrap();

        selected.per_pattern.reverse();
        let reordered = plan(&selected);
        assert_eq!(reordered.live, [[1, 0]]);
        assert_eq!(reordered.selected, out.selected);
    }
}
