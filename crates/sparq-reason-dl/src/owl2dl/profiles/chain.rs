//! EL §2.2.6. Only explicit simple inclusions contribute edges.

use super::{term, Kind, ProfileCheck, ProfileViolation};
use crate::owl2dl::dl_profile::{canonical_class, sources_of, Unchecked};
use crate::owl2dl::model::{Axiom, ClassExpression, ObjectProperty::Named, Ontology};
use rustc_hash::{FxHashMap, FxHashSet};
use sparq_core::dict::{Dict, Id};

type Graph = FxHashMap<Id, Vec<Id>>;

// Iterative Kosaraju. Starting the first pass at ranges in the reversed
// graph excludes every property that cannot inherit any range. The second
// pass numbers components from sinks to sources.
fn components(
    subs: &Graph,
    supers: &Graph,
    roots: impl Iterator<Item = Id>,
) -> (FxHashMap<Id, usize>, usize) {
    let mut seen = FxHashSet::default();
    let mut order = Vec::new();
    let mut stack = Vec::new();
    for root in roots {
        stack.push((root, false));
        while let Some((p, exit)) = stack.pop() {
            if exit {
                order.push(p);
            } else if seen.insert(p) {
                stack.push((p, true));
                if let Some(children) = subs.get(&p) {
                    stack.extend(children.iter().map(|&c| (c, false)));
                }
            }
        }
    }
    let mut component = FxHashMap::default();
    let mut work = Vec::new();
    let mut count = 0;
    for root in order.into_iter().rev() {
        if !seen.contains(&root) {
            continue;
        }
        work.push(root);
        while let Some(p) = work.pop() {
            if seen.remove(&p) {
                component.insert(p, count);
                if let Some(parents) = supers.get(&p) {
                    work.extend(parents);
                }
            }
        }
        count += 1;
    }
    (component, count)
}

pub(super) fn check_chain_ranges(
    dict: &Dict,
    onto: &Ontology,
    el: &mut ProfileCheck,
    mut budget: usize,
) {
    let mut subs = Graph::default();
    let mut supers = Graph::default();
    let mut chains = Vec::new();
    let mut ranges = Vec::new();
    for (i, rec) in onto.axioms.iter().enumerate() {
        if let Axiom::SubObjectPropertyOf(chain, Named(head)) = &rec.axiom {
            if let [Named(sub)] = chain.as_slice() {
                supers.entry(*sub).or_default().push(*head);
                subs.entry(*head).or_default().push(*sub);
            } else if let [_, .., Named(last)] = chain.as_slice() {
                chains.push((*head, *last, rec));
            }
        }
        if let Axiom::ObjectPropertyRange(Named(p), c) = &rec.axiom {
            ranges.push((*p, i, c));
        }
    }
    if chains.is_empty() || ranges.is_empty() {
        return;
    }

    let (component, count) = components(&subs, &supers, ranges.iter().map(|r| r.0));
    let mut edges = Vec::new();
    for (sub, parents) in supers {
        if let Some(&from) = component.get(&sub) {
            for parent in parents {
                if let Some(&to) = component.get(&parent) {
                    if from != to {
                        edges.push((from, to));
                    }
                }
            }
        }
    }
    edges.sort_unstable_by(|a, b| b.cmp(a));
    edges.dedup();

    // Keep original chain order for evidence. Equal pairs need just one bit.
    let mut pairs = Vec::new();
    let mut index = FxHashMap::default();
    let mut witnesses = Vec::new();
    for (head, last, chain) in chains {
        let Some(&h) = component.get(&head) else {
            continue;
        };
        let l = component.get(&last).copied();
        if l == Some(h) {
            continue;
        }
        let pair = *index.entry((h, l)).or_insert_with(|| {
            pairs.push((h, l));
            pairs.len() - 1
        });
        witnesses.push((pair, head, last, chain));
    }
    if pairs.is_empty() {
        return;
    }
    let mut classes = FxHashMap::default();
    let ranges: Vec<_> = ranges
        .into_iter()
        .map(|(p, i, c)| {
            let next = classes.len();
            let class = *classes.entry(canonical_class(c)).or_insert(next);
            (component[&p], class, p, i, c)
        })
        .collect();

    let mut first = vec![None; pairs.len()];
    let mut masks = vec![(0u64, 0u64); count];
    let mut supplied = vec![0u64; classes.len()];
    let cost = edges.len().saturating_add(ranges.len().saturating_mul(2));
    for (batch, answers) in pairs.chunks(64).zip(first.chunks_mut(64)) {
        // Reserve both range scans and the edge sweep before starting a
        // batch. Never draw a conclusion from partial reachability.
        let Some(left) = budget.checked_sub(cost) else {
            el.unchecked.push(Unchecked {
                rule: "EL property chain range restriction (§2.2.6) work budget exhausted",
                source: Vec::new(),
            });
            break;
        };
        budget = left;
        masks.fill((0, 0));
        supplied.fill(0);
        for (i, &(h, l)) in batch.iter().enumerate() {
            masks[h].0 |= 1 << i;
            if let Some(last) = l {
                masks[last].1 |= 1 << i;
            }
        }
        for &(from, to) in &edges {
            let (heads, lasts) = masks[from];
            masks[to].0 |= heads;
            masks[to].1 |= lasts;
        }
        for &(node, class, ..) in &ranges {
            supplied[class] |= masks[node].1;
        }
        let mut reported = 0;
        for &(node, class, p, i, c) in &ranges {
            let mut missing = masks[node].0 & !supplied[class] & !reported;
            reported |= missing;
            while missing != 0 {
                answers[missing.trailing_zeros() as usize] = Some((p, i, c));
                missing &= missing - 1;
            }
        }
    }

    for (pair, head, last, chain) in witnesses {
        let Some((carrier, i, class)) = first[pair] else {
            continue;
        };
        let range = if let ClassExpression::Class(id) = class {
            term(dict, *id)
        } else if class == &ClassExpression::Thing {
            "owl:Thing".into()
        } else if class == &ClassExpression::Nothing {
            "owl:Nothing".into()
        } else {
            format!("class expression in axiom {i}")
        };
        // The range expression may be large and shared by every chain.
        let mut source = sources_of(&[chain]);
        if let Some(&at) = onto.axioms[i].source.first() {
            if let Err(pos) = source.binary_search(&at) {
                source.insert(pos, at);
            }
        }
        el.violations.push(ProfileViolation {
            kind: Kind::ChainRange,
            message: format!(
                "ObjectPropertyChain for {} ends in {}, which lacks the range {range} \
                 imposed by ObjectPropertyRange on {} (§2.2.6)",
                term(dict, head),
                term(dict, last),
                term(dict, carrier)
            )
            .into(),
            source: source.into(),
        });
    }
}
