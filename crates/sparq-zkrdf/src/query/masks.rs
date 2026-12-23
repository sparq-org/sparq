//! Holder-only selection of rows that agree on each signed position.
use super::{draw_index, Plan, Row, Witnesses};
use crate::{Fact, Result, Selection, MAX_SELECTIONS};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::ops::Range;
use std::rc::Rc;

// One allowance for extra orders across the wallet, issuer choices and
// smaller covers. Each evaluation still gets its ordinary forward pass.
#[derive(Default)]
pub(crate) struct MaskBudget {
    orders: Cell<usize>,
    rows: Cell<usize>,
    cache: RefCell<Evaluations>,
}

struct Bindings {
    rows: Vec<Row>,
    masks: Masks,
    prices: Vec<(i128, usize)>,
}

#[derive(Default)]
struct Evaluations {
    selections: usize,
    // The same ordinal on a later slice reuses its reservation. The
    // issuer product is truncated before we choose an ordinal.
    covers: HashMap<(usize, bool), usize>,
    reductions: usize,
    alternatives: usize,
    retained: usize,
    inputs: HashMap<Vec<Fact>, Result<Rc<Bindings>>>,
}

#[derive(Clone, Copy)]
pub(crate) enum Stage {
    Selection,
    Reduced,
    Cover { choice: usize, reduced: bool },
    Alternative,
}

impl MaskBudget {
    // One plan per proof. Key by the actual ordered inputs so reusing a
    // selection never changes the engine's order within a projection tie.
    // Cache failures as well. Reserve the initial wallet and issuer choices
    // separately from smaller covers and optional witness orders.
    fn bindings(&self, plan: &Plan, facts: Vec<Fact>, stage: Stage) -> Result<Rc<Bindings>> {
        let mut cache = self.cache.borrow_mut();
        if let Some(hit) = cache.inputs.get(&facts) {
            return hit.clone();
        }
        let (used, limit) = match stage {
            Stage::Selection => (&mut cache.selections, MAX_SELECTIONS + 1),
            Stage::Reduced => (&mut cache.reductions, MAX_SELECTIONS),
            Stage::Cover { choice, reduced } => {
                if choice >= MAX_SELECTIONS {
                    return Err(crate::Error::Capacity);
                }
                (
                    cache.covers.entry((choice, reduced)).or_default(),
                    MAX_SELECTIONS,
                )
            }
            Stage::Alternative => (&mut cache.alternatives, MAX_SELECTIONS),
        };
        if *used >= limit {
            return Err(crate::Error::Capacity);
        }
        *used += 1;
        let result = plan.prepare_masks(facts.clone()).map(Rc::new);
        let size = facts.len()
            + result.as_ref().map_or(0, |b| {
                b.rows.len() + b.masks.rows.iter().map(Vec::len).sum::<usize>()
            });
        if size <= super::MAX_ROWS - cache.retained {
            cache.retained += size;
            cache.inputs.insert(facts, result.clone());
        }
        result
    }

    pub(super) fn fits(&self, count: usize) -> bool {
        self.orders.get() < MAX_SELECTIONS && count <= super::MAX_ROWS - self.rows.get()
    }

    pub(super) fn take(&self, count: usize) -> bool {
        if !self.fits(count) {
            return false;
        }
        self.orders.set(self.orders.get() + 1);
        self.rows.set(self.rows.get() + count);
        true
    }
}

type Mask = [bool; 3];

struct Masks {
    slots: usize,
    rows: Vec<Vec<(usize, Mask)>>,
}

impl Masks {
    // Intern the signed positions once. The mandatory statements have
    // public predicates and objects and share their root subject.
    fn new(plan: &Plan, rows: &[Row], mut prices: Option<&mut Vec<(i128, usize)>>) -> Result<Self> {
        let mut ids = HashMap::<Vec<oxrdf::Term>, usize>::new();
        let mut requirements = Vec::with_capacity(rows.len());
        for row in rows {
            let (facts, local) = plan.row_disclosure(row)?;
            let mut slots = Vec::with_capacity(facts.len());
            for (i, fact) in facts.iter().enumerate() {
                let key = if crate::rdf::required(fact) {
                    &fact[..1]
                } else {
                    &fact[..]
                };
                let id = ids.get(key).copied().unwrap_or_else(|| {
                    let next = ids.len();
                    ids.insert(key.to_vec(), next);
                    next
                });
                let mask = std::array::from_fn(|j| local.classes[3 * i + j].is_some());
                slots.push((id, mask));
            }
            slots.sort_unstable();
            slots.dedup();
            requirements.push(slots);
            if let Some(prices) = prices.as_mut() {
                prices.push(plan.disclosure_cost(row, Ok((facts, local))));
            }
        }
        Ok(Self {
            slots: ids.len(),
            rows: requirements,
        })
    }

    // Check every requirement before reserving any slot for the row.
    fn compatible(&self, order: &[usize]) -> Vec<usize> {
        let mut visible = vec![None; self.slots];
        let mut kept = Vec::new();
        for &i in order {
            let required = &self.rows[i];
            if required
                .iter()
                .any(|&(id, mask)| visible[id].is_some_and(|m| m != mask))
            {
                continue;
            }
            for &(id, mask) in required {
                visible[id] = Some(mask);
            }
            kept.push(i);
        }
        kept
    }

    // Mutually compatible rows cannot change each other's admission,
    // even if earlier projections have already occupied some positions.
    fn conflicts(&self, group: Range<usize>) -> bool {
        let mut seen = HashMap::new();
        self.rows[group]
            .iter()
            .flatten()
            .any(|&(id, mask)| seen.insert(id, mask).is_some_and(|old| old != mask))
    }
}

struct Tie {
    range: Range<usize>,
    interior: Vec<usize>,
}

// Preserve the forward, reverse and mixed reversal prefix. Then try
// placing an interior witness first, including across independent ties.
struct Orders {
    ties: Vec<Tie>,
    reversed: usize,
    digits: Vec<usize>,
}

impl Orders {
    fn next(&mut self, order: &mut [usize]) -> bool {
        let end = (1usize << self.ties.len().min(usize::BITS as usize - 1)) - 1;
        if self.reversed < end {
            for (i, digit) in self.digits.iter_mut().enumerate() {
                *digit = usize::from(
                    self.reversed == 0 || self.reversed.checked_shr(i as u32).unwrap_or(0) & 1 != 0,
                );
            }
            self.reversed += 1;
        } else {
            if self.reversed == end {
                self.digits.fill(0);
                self.reversed += 1;
            }
            // Reaching this phase means all binary orders already fit
            // the allowance. Skip those few repeated combinations.
            loop {
                let advanced = self.digits.iter_mut().zip(&self.ties).any(|(digit, tie)| {
                    *digit = (*digit + 1) % (tie.interior.len() + 2);
                    *digit != 0
                });
                if !advanced {
                    return false;
                }
                if self.digits.iter().any(|&d| d > 1) {
                    break;
                }
            }
        }
        for (tie, &digit) in self.ties.iter().zip(&self.digits) {
            let group = &mut order[tie.range.clone()];
            for (index, slot) in tie.range.clone().zip(group.iter_mut()) {
                *slot = index;
            }
            match digit {
                0 => (),
                1 => group.reverse(),
                i => group[..=tie.interior[i - 2]].rotate_right(1),
            }
        }
        true
    }
}

pub(crate) struct Alternatives<'a> {
    bindings: Rc<Bindings>,
    orders: Orders,
    order: Vec<usize>,
    // Encode the same grouping and projection as witnesses() with
    // integer IDs. A bag keeps every occurrence, even for equal masks.
    keys: Vec<usize>,
    projections: Vec<usize>,
    limit: usize,
    seen: HashSet<Vec<usize>>,
    pending: VecDeque<Vec<usize>>,
    budget: &'a MaskBudget,
}

impl Alternatives<'_> {
    fn slice(&self, indices: &[usize]) -> Vec<usize> {
        let mut seen = HashSet::new();
        indices
            .iter()
            .copied()
            .filter(|&i| self.keys.is_empty() || seen.insert(self.keys[i]))
            .take(self.limit)
            .map(|i| self.projections[i])
            .collect()
    }

    fn advance(&mut self) -> Option<Vec<usize>> {
        while self.budget.fits(self.bindings.rows.len()) && self.orders.next(&mut self.order) {
            self.budget.take(self.bindings.rows.len());
            let kept = self.bindings.masks.compatible(&self.order);
            let slice = self.slice(&kept);
            if slice.len() == self.limit && self.seen.insert(slice) {
                return Some(kept);
            }
        }
        None
    }

    fn materialize(&self, indices: Vec<usize>) -> Vec<Row> {
        indices
            .into_iter()
            .map(|i| self.bindings.rows[i].clone())
            .collect()
    }
}

impl Iterator for Alternatives<'_> {
    type Item = Vec<Row>;

    fn next(&mut self) -> Option<Self::Item> {
        let indices = self.pending.pop_front().or_else(|| self.advance())?;
        Some(self.materialize(indices))
    }
}

impl Plan {
    fn prepare_masks(&self, facts: Vec<Fact>) -> Result<Bindings> {
        let mut rows = self.wallet_bindings(facts, Selection::Available)?;
        self.sort_rows(&mut rows, |row| row);
        // A single tied pair has only the forward and reverse orders.
        let price = rows
            .windows(2)
            .filter(|p| self.same_projection(&p[0], &p[1]))
            .nth(1)
            .is_some();
        let mut prices = Vec::new();
        let masks = Masks::new(self, &rows, price.then_some(&mut prices))?;
        Ok(Bindings {
            rows,
            masks,
            prices,
        })
    }

    pub(crate) fn wallet_selection<'a>(
        &self,
        facts: Vec<Fact>,
        policy: Selection,
        budget: &'a MaskBudget,
        stage: Stage,
        preferred: &[Row],
    ) -> Result<(Vec<Row>, Option<Alternatives<'a>>)> {
        if policy != Selection::SeparateMasks {
            return Ok((self.wallet_bindings(facts, policy)?, None));
        }
        let prefer_wallet = matches!(stage, Stage::Selection | Stage::Reduced);
        let bindings = budget.bindings(self, facts, stage)?;
        let rows = &bindings.rows;
        let masks = &bindings.masks;
        let order: Vec<_> = (0..rows.len()).collect();
        let forward = masks.compatible(&order);
        let just_forward =
            |kept: Vec<usize>| (kept.into_iter().map(|i| rows[i].clone()).collect(), None);
        let Some(limit) = self.limit.filter(|&n| {
            rows.len() >= n
                && forward.len() < rows.len()
                && (!preferred.is_empty() || budget.fits(rows.len()))
        }) else {
            return Ok(just_forward(forward));
        };
        let mut ties = Vec::new();
        let mut projections = vec![0; rows.len()];
        for group in order.chunk_by(|&i, &j| self.same_projection(&rows[i], &rows[j])) {
            let start = group[0];
            let range = start..start + group.len();
            projections[range.clone()].fill(start);
            if group.len() > 1 && masks.conflicts(range.clone()) {
                let mut seen = HashSet::from([&masks.rows[start], &masks.rows[range.end - 1]]);
                let interior = (1..group.len() - 1)
                    .filter(|&i| seen.insert(&masks.rows[start + i]))
                    .collect();
                ties.push(Tie { range, interior });
            }
        }
        if ties.is_empty() && preferred.is_empty() {
            return Ok(just_forward(forward));
        }
        let mut keys = Vec::new();
        if let Some(vars) = self.witness_keys() {
            let mut ids = HashMap::new();
            for row in rows {
                let key = vars.iter().map(|v| &row[v]).collect::<Vec<_>>();
                let id = ids.len();
                keys.push(*ids.entry(key).or_insert(id));
            }
        }
        let orders = Orders {
            digits: vec![0; ties.len()],
            ties,
            reversed: 0,
        };
        let mut choices = Alternatives {
            bindings: Rc::clone(&bindings),
            orders,
            order,
            keys,
            projections,
            limit,
            seen: HashSet::new(),
            pending: VecDeque::new(),
            budget,
        };
        let target = choices.slice(&choices.order);
        if target.len() != limit {
            return Ok(just_forward(forward));
        }
        // Always keep the local forward pass. A subset can need a
        // different order to obtain the same answer as the wallet.
        let current = choices.slice(&forward);
        let mut first = forward;
        if current.len() == limit {
            choices.seen.insert(current.clone());
        }
        // Reserve an independent pass for the complete compatible set.
        // First admit the rows present locally across all ties, then try
        // the rest. Restore projection order before grouping or slicing.
        if !preferred.is_empty() && current != target {
            let key = |row: &Row| {
                row.iter()
                    .map(|(v, t)| (v.clone(), t.clone()))
                    .collect::<BTreeMap<_, _>>()
            };
            let wanted: HashSet<_> = preferred.iter().map(key).collect();
            let mut seeded = choices.order.clone();
            seeded.sort_by_cached_key(|&i| !wanted.contains(&key(&rows[i])));
            let mut other = masks.compatible(&seeded);
            other.sort_unstable();
            let slice = choices.slice(&other);
            if slice.len() == limit && choices.seen.insert(slice.clone()) {
                if current.len() < limit || (prefer_wallet && slice == target) {
                    if current.len() == limit {
                        choices.pending.push_back(first);
                    }
                    first = other;
                } else {
                    choices.pending.push_back(other);
                }
            }
        }
        if prefer_wallet && !choices.seen.contains(&target) {
            if choices.slice(&first).len() == limit {
                choices.pending.push_front(first.clone());
            }
            while let Some(other) = choices.advance() {
                if choices.seen.contains(&target) {
                    return Ok((choices.materialize(other), Some(choices)));
                }
                choices.pending.push_back(other);
            }
            if let Some(other) = choices.pending.pop_front() {
                first = other;
            }
            if choices.pending.is_empty() {
                return Ok(just_forward(first));
            }
        }
        Ok((choices.materialize(first), Some(choices)))
    }

    fn same_projection(&self, a: &Row, b: &Row) -> bool {
        self.form.projection().iter().all(|v| a[v] == b[v])
    }

    // A projection can stay identical for every order even though only
    // one of the compatible witness sets fits the presentation. Retain
    // the opposite order, then try one independent price order across
    // ties. The caller checks the answer and measures the actual frame.
    pub(crate) fn alternate_masks(
        &self,
        facts: Vec<Fact>,
        shuffle: bool,
        budget: &MaskBudget,
    ) -> Vec<Witnesses> {
        if !budget.fits(1) {
            return Vec::new();
        }
        let Ok(bindings) = budget.bindings(self, facts, Stage::Alternative) else {
            return Vec::new();
        };
        let Bindings {
            rows,
            masks,
            prices,
        } = &*bindings;
        let count = rows.len();
        if !budget.take(count) {
            return Vec::new();
        }
        let mut order: Vec<_> = (0..count).collect();
        if shuffle {
            for i in (1..count).rev() {
                order.swap(i, draw_index(i + 1));
            }
            // The stable sort restores projection order and keeps each
            // random permutation inside its tie.
            let mut group = 0;
            let mut projections = vec![0; count];
            for i in 1..count {
                if !self.same_projection(&rows[i - 1], &rows[i]) {
                    group += 1;
                }
                projections[i] = group;
            }
            order.sort_by_key(|&i| projections[i]);
        } else {
            for group in order.chunk_by_mut(|&i, &j| self.same_projection(&rows[i], &rows[j])) {
                group.reverse();
            }
        }
        let reverse = masks.compatible(&order);
        if reverse.len() == count {
            return Vec::new();
        }
        let mut alternatives = Vec::new();
        if !shuffle && !prices.is_empty() && budget.fits(count) {
            let mut ranked: Vec<_> = (0..count).collect();
            for group in ranked.chunk_by_mut(|&i, &j| self.same_projection(&rows[i], &rows[j])) {
                let start = group[0];
                if group.len() > 1 && masks.conflicts(start..start + group.len()) {
                    group.sort_by_key(|&i| prices[i]);
                }
            }
            if ranked != order && !ranked.is_sorted() && budget.take(count) {
                let indices = masks.compatible(&ranked);
                if indices != reverse {
                    alternatives.push(
                        self.witnesses(indices.into_iter().map(|i| rows[i].clone()).collect()),
                    );
                }
            }
        }
        alternatives.insert(
            0,
            self.witnesses(reverse.into_iter().map(|i| rows[i].clone()).collect()),
        );
        alternatives
    }
}

#[cfg(test)]
thread_local! {
    pub(super) static DISCLOSURES: Cell<usize> = const { Cell::new(0) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Profile;

    #[test]
    fn all_mask_orders_share_one_proof_allowance() {
        let plan = Plan::parse(
            "PREFIX : <urn:> SELECT DISTINCT ?s {
            { ?s :p ?y } UNION { ?z :p ?s }
            UNION { VALUES ?s { :b } ?x :p :a }
        } LIMIT 2",
            Profile::Matches,
        )
        .unwrap();
        let facts =
            vec![["urn:a", "urn:p", "urn:a"].map(|s| oxrdf::NamedNode::new(s).unwrap().into())];
        let budget = MaskBudget::default();
        let choose = || {
            plan.wallet_selection(
                facts.clone(),
                Selection::SeparateMasks,
                &budget,
                Stage::Selection,
                &[],
            )
            .unwrap()
            .0
            .len()
        };
        assert_eq!(choose(), 2);
        assert_eq!(budget.orders.get(), 1);
        assert_eq!(budget.rows.get(), 3);
        for _ in 1..MAX_SELECTIONS {
            assert!(budget.take(1));
        }
        assert_eq!(choose(), 1);
        assert!(plan
            .alternate_masks(facts.clone(), false, &budget)
            .is_empty());
        assert_eq!(budget.orders.get(), MAX_SELECTIONS);
        let fresh = MaskBudget::default();
        assert!(fresh.take(super::super::MAX_ROWS - 3));
        assert_eq!(plan.alternate_masks(facts.clone(), false, &fresh).len(), 1);
        assert!(plan.alternate_masks(facts, true, &fresh).is_empty());
        assert_eq!(fresh.orders.get(), 2);
    }

    #[test]
    fn identical_value_rows_do_not_consume_the_mask_order_budget() {
        let query = "PREFIX : <urn:> SELECT DISTINCT ?s {
            { VALUES ?s { :j1 :j2 :j3 :j4 :j5 :j6 :j1 :j2 :j3 :j4 :j5 :j6 } :s :r :o }
            UNION { VALUES ?s { :ma } ?s :p ?y }
            UNION { VALUES ?s { :ma } ?z :p ?s . ?z :q ?w }
            UNION { VALUES ?s { :mb } ?z :p ?s . ?z :q ?w }
            UNION { VALUES ?s { :mb } ?s :p ?y }
            UNION { VALUES ?s { :mc } ?x :p :ma }
            UNION { VALUES ?s { :md } ?x :p :mb }
        } LIMIT 10";
        let facts: Vec<Fact> = [
            ["s", "r", "o"],
            ["ma", "p", "ma"],
            ["ma", "q", "v"],
            ["mb", "p", "mb"],
            ["mb", "q", "v"],
        ]
        .map(|fact| fact.map(|term| oxrdf::NamedNode::new(format!("urn:{term}")).unwrap().into()))
        .into();
        for profile in [Profile::Matches, Profile::TypedMatches] {
            let plan = Plan::parse(query, profile).unwrap();
            let budget = MaskBudget::default();
            DISCLOSURES.set(0);
            let (first, _) = plan
                .wallet_selection(
                    facts.clone(),
                    Selection::SeparateMasks,
                    &budget,
                    Stage::Selection,
                    &[],
                )
                .unwrap();
            assert_eq!(DISCLOSURES.get(), 18);
            assert_eq!(budget.orders.get(), 2);
            assert_eq!(budget.rows.get(), 36);
            // Both copies stay available to the ordinary witness search.
            assert_eq!(first.len(), 16);
            assert_eq!(plan.witnesses(first).count, 10);
        }
    }

    #[test]
    fn mixed_reversals_precede_interior_leaders_and_preserve_occurrences() {
        let mut orders = Orders {
            ties: vec![
                Tie {
                    range: 0..3,
                    interior: vec![1],
                },
                Tie {
                    range: 4..7,
                    interior: vec![1],
                },
            ],
            reversed: 0,
            digits: vec![0; 2],
        };
        let mut order = [0, 1, 2, 3, 4, 5, 6];
        let mut heads = vec![];
        while orders.next(&mut order) {
            assert_eq!(order[3], 3);
            let mut sorted = order;
            sorted.sort_unstable();
            assert_eq!(sorted, [0, 1, 2, 3, 4, 5, 6]);
            heads.push((order[0], order[4]));
        }
        assert_eq!(
            heads,
            [
                (2, 6),
                (2, 4),
                (0, 6),
                (1, 4),
                (1, 6),
                (0, 5),
                (2, 5),
                (1, 5)
            ]
        );
    }
    #[test]
    fn evaluated_inputs_share_one_cache_with_independent_stage_limits() {
        let plan = Plan::parse("SELECT DISTINCT ?s { ?s <urn:p> ?o }", Profile::Matches).unwrap();
        let facts = |i| {
            vec![[format!("urn:s{i}"), "urn:p".into(), "urn:o".into()]
                .map(|s| oxrdf::NamedNode::new(s).unwrap().into())]
        };
        let budget = MaskBudget::default();
        DISCLOSURES.set(0);
        let cover = |choice, reduced| Stage::Cover { choice, reduced };
        let first = budget.bindings(&plan, facts(0), Stage::Selection).unwrap();
        for i in 1..=MAX_SELECTIONS {
            budget.bindings(&plan, facts(i), cover(0, false)).unwrap();
        }
        assert!(matches!(
            budget.bindings(&plan, facts(MAX_SELECTIONS + 1), cover(0, false)),
            Err(crate::Error::Capacity)
        ));
        for stage in [cover(0, false), Stage::Selection, Stage::Alternative] {
            let again = budget.bindings(&plan, facts(0), stage).unwrap();
            assert!(Rc::ptr_eq(&first, &again));
        }
        assert_eq!(DISCLOSURES.get(), MAX_SELECTIONS + 1);
        let next = facts(MAX_SELECTIONS + 1);
        budget
            .bindings(&plan, next.clone(), cover(1, false))
            .unwrap();
        budget
            .bindings(&plan, next.clone(), Stage::Selection)
            .unwrap();
        budget.bindings(&plan, next, Stage::Alternative).unwrap();
        budget
            .bindings(&plan, facts(MAX_SELECTIONS + 2), cover(0, true))
            .unwrap();
        let cache = budget.cache.borrow();
        assert_eq!(cache.covers[&(0, false)], MAX_SELECTIONS);
        assert_eq!(cache.covers[&(1, false)], 1);
        assert_eq!(cache.covers[&(0, true)], 1);
        assert_eq!((cache.selections, cache.alternatives), (1, 0));
        assert_eq!(DISCLOSURES.get(), MAX_SELECTIONS + 3);
    }

    #[test]
    fn uncached_selections_reserve_a_reduced_pass() {
        let plan = Plan::parse("SELECT ?s { ?s <urn:p> ?o }", Profile::Matches).unwrap();
        let facts =
            vec![["urn:s", "urn:p", "urn:o"].map(|t| oxrdf::NamedNode::new(t).unwrap().into())];
        let budget = MaskBudget::default();
        budget.cache.borrow_mut().retained = super::super::MAX_ROWS;
        for _ in 0..=MAX_SELECTIONS {
            budget
                .bindings(&plan, facts.clone(), Stage::Selection)
                .unwrap();
        }
        assert!(matches!(
            budget.bindings(&plan, facts.clone(), Stage::Selection),
            Err(crate::Error::Capacity)
        ));
        let result = budget.bindings(&plan, facts, Stage::Reduced).unwrap();
        assert_eq!(result.rows.len(), 1);
        assert_eq!(budget.cache.borrow().reductions, 1);
        assert!(budget.cache.borrow().inputs.is_empty());
    }

    #[test]
    fn proving_reuses_evaluated_bindings_across_issuer_choices_and_covers() {
        use crate::tests::{cover_document, cover_request};
        let keys = [1, 2].map(|n| crate::bbs::SecretKey::from_bytes(&[n; 32]).unwrap());
        let req = cover_request(
            "PREFIX : <urn:> SELECT DISTINCT ?s {
            { ?s :p ?y } UNION { ?z :p ?s }
            UNION { VALUES ?s { :b } ?x :p :a } UNION { ?s :r :o }
        } LIMIT 3",
            &keys,
        );
        let a = "<urn:a> <urn:p> <urn:a> .";
        let c = "<urn:c> <urn:r> <urn:o> .";
        let wallet = [
            cover_document(&keys, 0, &format!("{a}\n{c}")),
            cover_document(&keys, 0, a),
            cover_document(&keys, 1, c),
        ];
        let orders = MaskBudget::default();
        let p = crate::prove_with(
            &req,
            &wallet,
            crate::Holder {
                choice: 0,
                policy: Selection::SeparateMasks,
                budget: &|_| usize::MAX,
                orders: &orders,
            },
        )
        .unwrap();
        assert_eq!(
            crate::verify(&req, &p),
            Ok(crate::ResultKind::AuthenticatedMatches)
        );
        assert_eq!(p.view.len(), 1);
        let cache = orders.cache.borrow();
        // The wallet, each issuer choice and each single document. The
        // competing orders on those same inputs must use cached masks.
        assert_eq!((cache.selections, cache.alternatives), (3, 0));
        // One shared single-issuer input is a hit under the other choice.
        assert_eq!(cache.covers.len(), 2);
        assert_eq!(cache.covers.values().sum::<usize>(), 3);
        assert_eq!(cache.inputs.len(), 6);
        assert!(orders.orders.get() > 1 && orders.orders.get() <= MAX_SELECTIONS);
    }
}
