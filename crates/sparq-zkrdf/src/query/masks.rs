//! Holder-only selection of rows that agree on each signed position.
use super::{draw_index, Plan, Row, Witnesses};
use crate::{Fact, Result, Selection, MAX_CREDENTIALS, MAX_SELECTIONS};
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::ops::Range;
use std::rc::{Rc, Weak};

// Count cache misses, including failed evaluations, across every
// wallet slice, issuer choice, cover, reduced bag and final removal.
// With no cache hits, a successful single removal at every size
// visits n, n - 1, ... , 2 remainders. Each set still to be reduced
// is evaluated as well, for the rows that guide its remainders.
const FINAL_EVALUATIONS: usize = (MAX_CREDENTIALS - 1) * (MAX_CREDENTIALS + 4) / 2;
const MAX_EVALUATIONS: usize =
    1 + 3 * MAX_SELECTIONS + 2 * MAX_SELECTIONS * MAX_SELECTIONS + FINAL_EVALUATIONS;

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
    ties: Vec<Tie>,
    prices: OnceCell<Prices>,
    passes: RefCell<Vec<Pass>>,
}

type Key = BTreeMap<oxrdf::Variable, oxrdf::Term>;
type Prices = Vec<OnceCell<(i128, usize)>>;

// Build the membership set once per parent, independently of the
// number of subsets. The subset still keeps every occurrence.
#[derive(Default)]
pub(crate) struct Preferred(HashSet<Key>);

impl Preferred {
    pub(crate) fn new(rows: &[Row]) -> Self {
        Self(rows.iter().map(key).collect())
    }
}

fn key(row: &Row) -> Key {
    row.iter().map(|(v, t)| (v.clone(), t.clone())).collect()
}

// Across the whole proof the number of saved indices in each column
// cannot exceed the extra row visits. Preserve equal occurrences.
struct Pass {
    order: Vec<usize>,
    kept: Rc<[usize]>,
}

impl Bindings {
    fn seeded(&self, preferred: &Preferred) -> Vec<usize> {
        let rows = &self.rows;
        let masks = &self.masks;
        let mut seeded: Vec<_> = (0..rows.len()).collect();
        seeded.sort_by_cached_key(|&i| !preferred.0.contains(&key(&rows[i])));
        let mut other = masks.compatible(&seeded);
        other.sort_unstable();
        other
    }

    fn pass(&self, order: &[usize], budget: &MaskBudget) -> Option<Rc<[usize]>> {
        let mut passes = self.passes.borrow_mut();
        if let Some(saved) = passes.iter().find(|p| p.order == order) {
            return Some(Rc::clone(&saved.kept));
        }
        if !budget.take(order.len()) {
            return None;
        }
        let kept: Rc<[usize]> = self.masks.compatible(order).into();
        passes.push(Pass {
            order: order.to_vec(),
            kept: Rc::clone(&kept),
        });
        Some(kept)
    }

    fn orders(&self) -> Orders {
        Orders {
            digits: vec![0; self.ties.len()],
            ties: self.ties.clone(),
            reversed: 0,
        }
    }

    // Prices are independent of the order. Reuse them when grouping
    // surviving rows, even if a different tie chose another mask.
    fn cost(&self, plan: &Plan, i: usize) -> (i128, usize) {
        let prices = self
            .prices
            .get_or_init(|| vec![OnceCell::new(); self.rows.len()]);
        *prices[i].get_or_init(|| plan.witness_cost(&self.rows[i]))
    }

    fn ranked(&self, plan: &Plan) -> Vec<usize> {
        let mut ranked: Vec<_> = (0..self.rows.len()).collect();
        for tie in &self.ties {
            ranked[tie.range.clone()].sort_by_cached_key(|&i| self.cost(plan, i));
        }
        ranked
    }

    fn witnesses(&self, plan: &Plan, indices: &[usize]) -> Witnesses {
        let groups = plan.grouped(
            indices.iter().map(|&i| (i, &self.rows[i])).collect(),
            plan.witness_keys(),
            |item| item.1,
            |item| self.cost(plan, item.0),
            || 0,
        );
        Witnesses {
            groups: groups
                .groups
                .into_iter()
                .map(|group| group.into_iter().map(|(_, row)| row.clone()).collect())
                .collect(),
            count: groups.count,
            tied_from: groups.tied_from,
        }
    }

    fn materialize(&self, order: &[usize]) -> Vec<Row> {
        order.iter().map(|&i| self.rows[i].clone()).collect()
    }
}

// Keep the two ordinary orders with the input that produced them.
// A large input may not fit the proof-wide cache. It still receives
// both passes, even after the extra orders have run out.
pub(crate) struct LocalOrders {
    bindings: Rc<Bindings>,
    natural: Vec<usize>,
    seeded: Option<Vec<usize>>,
}

impl LocalOrders {
    fn new(bindings: Rc<Bindings>, preferred: &Preferred) -> Self {
        let order: Vec<_> = (0..bindings.rows.len()).collect();
        let natural = bindings.masks.compatible(&order);
        let seeded = (!preferred.0.is_empty() && natural.len() != order.len())
            .then(|| bindings.seeded(preferred))
            .filter(|other| *other != natural);
        Self {
            bindings,
            natural,
            seeded,
        }
    }

    // A skipped row can introduce a supplier that no admitted row
    // uses. Keep the positive matches separate from the mask passes.
    pub(crate) fn available(&self) -> &[Row] {
        &self.bindings.rows
    }

    pub(crate) fn has_seeded(&self) -> bool {
        self.seeded.is_some()
    }

    pub(crate) fn rows(&self) -> impl Iterator<Item = Vec<Row>> + '_ {
        std::iter::once(&self.natural)
            .chain(&self.seeded)
            .map(|indices| self.bindings.materialize(indices))
    }

    // The winning bag holds one witness per projection. Include every
    // other row shown alongside it when choosing what a subset keeps.
    pub(crate) fn guide(&self) -> Preferred {
        let kept = self.seeded.as_ref().unwrap_or(&self.natural);
        Preferred(kept.iter().map(|&i| key(&self.bindings.rows[i])).collect())
    }
}

pub(crate) struct WalletRows<'a> {
    pub first: Vec<Row>,
    pub others: Option<Alternatives<'a>>,
    pub local: Option<LocalOrders>,
}

impl WalletRows<'_> {
    pub(crate) fn single(first: Vec<Row>) -> Self {
        Self {
            first,
            others: None,
            local: None,
        }
    }
}

#[derive(Default)]
struct Evaluations {
    started: usize,
    removals: usize,
    selections: usize,
    // The same ordinal on a later slice reuses its reservation. The
    // issuer product is truncated before we choose an ordinal.
    covers: HashMap<(usize, bool), usize>,
    reductions: usize,
    alternatives: usize,
    retained: usize,
    inputs: HashMap<Vec<Fact>, Result<Rc<Bindings>>>,
    // A live slice iterator already owns this evaluation even when it
    // is too large to retain in the ordinary cache.
    active: HashMap<Vec<Fact>, Weak<Bindings>>,
}

#[derive(Clone, Copy)]
pub(crate) enum Stage<'a> {
    Selection,
    Choice {
        target: &'a crate::Answer,
        max_size: usize,
    },
    Reduced,
    Cover {
        choice: usize,
        reduced: bool,
    },
    Alternative,
    Removal,
}

impl MaskBudget {
    // One plan per proof. Key by the actual ordered inputs so reusing a
    // selection never changes the engine's order within a projection tie.
    // Cache failures as well. Reserve the initial wallet and issuer choices
    // separately from smaller covers and optional witness orders.
    fn bindings(&self, plan: &Plan, facts: Vec<Fact>, stage: Stage<'_>) -> Result<Rc<Bindings>> {
        let mut cache = self.cache.borrow_mut();
        if let Some(hit) = cache.inputs.get(&facts) {
            return hit.clone();
        }
        if let Some(active) = cache.active.get(&facts).and_then(Weak::upgrade) {
            return Ok(active);
        }
        if cache.started >= MAX_EVALUATIONS {
            return Err(crate::Error::Capacity);
        }
        let (used, limit) = match stage {
            Stage::Removal => (&mut cache.removals, FINAL_EVALUATIONS),
            Stage::Selection | Stage::Choice { .. } => (&mut cache.selections, MAX_SELECTIONS + 1),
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
        cache.started += 1;
        let result = plan.prepare_masks(facts.clone()).map(Rc::new);
        let size = facts.len()
            + result.as_ref().map_or(0, |b| {
                b.rows.len() + b.masks.rows.iter().map(Vec::len).sum::<usize>()
            });
        if size <= super::MAX_ROWS - cache.retained {
            cache.retained += size;
            cache.inputs.insert(facts, result.clone());
        } else if let Ok(active) = &result {
            cache.active.retain(|_, b| b.strong_count() > 0);
            cache.active.insert(facts, Rc::downgrade(active));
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
    fn new(plan: &Plan, rows: &[Row]) -> Result<Self> {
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

#[derive(Clone)]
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
    saved: usize,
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
        // Reuse the other frame search's passes, including price
        // orders that need not occur in the ordinary prefix.
        loop {
            let saved = self
                .bindings
                .passes
                .borrow()
                .get(self.saved)
                .map(|p| Rc::clone(&p.kept));
            if let Some(kept) = saved {
                self.saved += 1;
                let slice = self.slice(&kept);
                if slice.len() == self.limit && self.seen.insert(slice) {
                    return Some(kept.to_vec());
                }
            } else if self.orders.next(&mut self.order) {
                self.bindings.pass(&self.order, self.budget)?;
            } else {
                return None;
            }
        }
    }

    // Ordinary passes are free and may hold an entire uncached join.
    // Consume them while this issuer choice is live. If saved passes
    // would exceed the queue limit, drain those in place as well.
    pub(crate) fn immediate(&mut self, retained: usize) -> Option<Vec<Row>> {
        if self.pending.is_empty() && self.bindings.rows.len() <= super::MAX_ROWS - retained {
            return None;
        }
        self.next()
    }

    // Only a paid order may keep its bindings alive past this choice.
    // Count the whole input even when a cached pass served its indices.
    pub(crate) fn defer(mut self, retained: &mut usize) -> Option<Self> {
        debug_assert!(self.pending.is_empty());
        let count = self.bindings.rows.len();
        if count > super::MAX_ROWS - *retained {
            return None;
        }
        let next = self.advance()?;
        *retained += count;
        self.pending.push_back(next);
        Some(self)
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
        #[cfg(test)]
        PREPARATIONS.with_borrow_mut(|counts| {
            if let Some(counts) = counts {
                *counts.entry(facts.clone()).or_default() += 1;
            }
        });
        let mut rows = self.wallet_bindings(facts, Selection::Available)?;
        self.sort_rows(&mut rows, |row| row);
        let masks = Masks::new(self, &rows)?;
        let mut ties = Vec::new();
        let mut end = 0;
        for group in rows.chunk_by(|a, b| self.same_projection(a, b)) {
            let start = end;
            end += group.len();
            let range = start..end;
            if group.len() > 1 && masks.conflicts(range.clone()) {
                let mut seen = HashSet::from([&masks.rows[start], &masks.rows[end - 1]]);
                let interior = (1..group.len() - 1)
                    .filter(|&i| seen.insert(&masks.rows[start + i]))
                    .collect();
                ties.push(Tie { range, interior });
            }
        }
        #[cfg(test)]
        LIVE_ROWS.with(|counts| {
            if let Some((live, peak)) = counts.get() {
                let live = live + rows.len();
                counts.set(Some((live, peak.max(live))));
            }
        });
        Ok(Bindings {
            rows,
            masks,
            ties,
            prices: OnceCell::new(),
            passes: RefCell::new(Vec::new()),
        })
    }

    #[cfg(test)]
    pub(crate) fn columns(&self, row: &Row) -> Vec<oxrdf::Term> {
        self.form.projection().iter().map(|v| row[v].clone()).collect()
    }

    // Whether every row of a bag can be shown with separate masks.
    #[cfg(test)]
    pub(crate) fn mutually_compatible(&self, rows: &[Row]) -> bool {
        let order: Vec<_> = (0..rows.len()).collect();
        Masks::new(self, rows).unwrap().compatible(&order).len() == rows.len()
    }

    pub(crate) fn wallet_selection<'a>(
        &self,
        facts: Vec<Fact>,
        policy: Selection,
        budget: &'a MaskBudget,
        stage: Stage<'_>,
        preferred: &Preferred,
    ) -> Result<WalletRows<'a>> {
        if policy != Selection::SeparateMasks {
            return Ok(WalletRows::single(self.wallet_bindings(facts, policy)?));
        }
        let local = LocalOrders::new(budget.bindings(self, facts, stage)?, preferred);
        let (first, others) = self.mask_slices(&local, budget, stage);
        Ok(WalletRows {
            first,
            others,
            local: (local.natural.len() < local.available().len()).then_some(local),
        })
    }

    // A seeded pass can change the entire answer, not just the cost
    // of a witness. LIMIT answers already go through mask_slices.
    pub(crate) fn unsliced_seed<'a>(
        &self,
        local: Option<&'a LocalOrders>,
    ) -> impl Iterator<Item = Vec<Row>> + 'a {
        local
            .filter(|_| self.limit.is_none())
            .into_iter()
            .filter_map(|order| {
                order
                    .seeded
                    .as_ref()
                    .map(|indices| order.bindings.materialize(indices))
            })
    }

    fn mask_slices<'a>(
        &self,
        local: &LocalOrders,
        budget: &'a MaskBudget,
        stage: Stage<'_>,
    ) -> (Vec<Row>, Option<Alternatives<'a>>) {
        let prefer_wallet = matches!(
            stage,
            Stage::Selection | Stage::Choice { .. } | Stage::Reduced
        );
        let bindings = &local.bindings;
        let rows = &bindings.rows;
        let just_forward = || (bindings.materialize(&local.natural), None);
        let Some(limit) = self.limit.filter(|&n| {
            rows.len() >= n
                && local.natural.len() < rows.len()
                && (local.seeded.is_some() || budget.fits(rows.len()))
        }) else {
            return just_forward();
        };
        let order: Vec<_> = (0..rows.len()).collect();
        let mut projections = vec![0; rows.len()];
        for group in order.chunk_by(|&i, &j| self.same_projection(&rows[i], &rows[j])) {
            let start = group[0];
            projections[start..start + group.len()].fill(start);
        }
        if bindings.ties.is_empty() && local.seeded.is_none() {
            return just_forward();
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
        let mut choices = Alternatives {
            bindings: Rc::clone(bindings),
            orders: bindings.orders(),
            saved: 0,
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
            return just_forward();
        }
        // Always keep the local forward pass. A subset can need a
        // different order to obtain the same answer as the wallet.
        // A later choice has the wallet's actual answer as its target.
        // Its lexical slice can differ even for the very same query.
        let matches_wallet = |slice: &[usize]| match stage {
            Stage::Choice { target, max_size } if slice.len() == limit => {
                self.answer(&bindings.materialize(slice), None, max_size)
                    .as_ref()
                    == Ok(target)
            }
            _ => false,
        };
        let current = choices.slice(&local.natural);
        let mut reached = matches_wallet(&current);
        let mut first = local.natural.clone();
        if current.len() == limit {
            choices.seen.insert(current.clone());
        }
        // Reserve an independent pass for the complete compatible set.
        // First admit the rows present locally across all ties, then try
        // the rest. Restore projection order before grouping or slicing.
        if let Some(other) = &local.seeded {
            let slice = choices.slice(other);
            if slice.len() == limit && choices.seen.insert(slice.clone()) {
                let seeded_matches = matches_wallet(&slice);
                if current.len() < limit
                    || (!reached && (seeded_matches || (prefer_wallet && slice == target)))
                {
                    reached = seeded_matches;
                    if current.len() == limit {
                        choices.pending.push_back(first);
                    }
                    first = other.clone();
                } else {
                    choices.pending.push_back(other.clone());
                }
            }
        }
        if prefer_wallet && !reached && !choices.seen.contains(&target) {
            if choices.slice(&first).len() == limit {
                choices.pending.push_front(first.clone());
            }
            while let Some(other) = choices.advance() {
                if choices.seen.contains(&target) || matches_wallet(&choices.slice(&other)) {
                    return (choices.materialize(other), Some(choices));
                }
                choices.pending.push_back(other);
            }
            if let Some(other) = choices.pending.pop_front() {
                first = other;
            }
            if choices.pending.is_empty() {
                return (bindings.materialize(&first), None);
            }
        }
        (choices.materialize(first), Some(choices))
    }

    pub(crate) fn removal_orders(
        &self,
        facts: Vec<Fact>,
        preferred: &Preferred,
        budget: &MaskBudget,
    ) -> Result<LocalOrders> {
        Ok(LocalOrders::new(
            budget.bindings(self, facts, Stage::Removal)?,
            preferred,
        ))
    }

    fn same_projection(&self, a: &Row, b: &Row) -> bool {
        self.form.projection().iter().all(|v| a[v] == b[v])
    }

    // Score different bags even for an unchanged projection. The
    // caller rechecks the answer and measures each actual frame.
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
        let rows = &bindings.rows;
        let count = rows.len();
        if bindings.ties.is_empty() || !budget.fits(count) {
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
            budget.take(count);
            return vec![bindings.witnesses(self, &bindings.masks.compatible(&order))];
        }

        // Reverse only conflicting groups. Permuting the rest cannot
        // affect admission and must not cost a second pass.
        let mut orders = bindings.orders();
        if !orders.next(&mut order) {
            return Vec::new();
        }
        let mut kept = Vec::new();
        let mut add = |order: &[usize]| {
            let Some(indices) = bindings.pass(order, budget) else {
                return false;
            };
            if !kept.contains(&indices) {
                kept.push(indices);
            }
            true
        };
        add(&order);
        if budget.fits(count) && (bindings.ties.len() > 1 || bindings.ties[0].range.len() > 2) {
            let ranked = bindings.ranked(self);
            if !ranked.is_sorted() && ranked != order {
                add(&ranked);
            }
        }
        // Small products can share statements across ties. Independent
        // estimates cannot see these savings. Retain each actual bag.
        let combinations = bindings
            .ties
            .iter()
            .fold(1usize, |n, tie| n.saturating_mul(tie.interior.len() + 2));
        if combinations <= MAX_SELECTIONS
            && (combinations - 1).saturating_mul(count) <= super::MAX_ROWS
        {
            while orders.next(&mut order) && add(&order) {}
        }
        kept.iter()
            .map(|indices| bindings.witnesses(self, indices))
            .collect()
    }
}

#[cfg(test)]
thread_local! {
    // Measure live rows and starts independently of cache counters.
    static LIVE_ROWS: Cell<Option<(usize, usize)>> = const { Cell::new(None) };
    static PREPARATIONS: RefCell<Option<HashMap<Vec<Fact>, usize>>> = const { RefCell::new(None) };
    pub(super) static COSTS: Cell<usize> = const { Cell::new(0) };
    pub(super) static DISCLOSURES: Cell<usize> = const { Cell::new(0) };
}

#[cfg(test)]
impl Drop for Bindings {
    fn drop(&mut self) {
        LIVE_ROWS.with(|counts| {
            if let Some((live, peak)) = counts.get() {
                counts.set(Some((live - self.rows.len(), peak)));
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Profile;

    #[test]
    fn compatible_mask_groups_need_no_speculative_prices() {
        let plan = Plan::parse("SELECT DISTINCT ?s { ?s <urn:p> ?o }", Profile::Matches).unwrap();
        let facts: Vec<Fact> = ["urn:a", "urn:b", "urn:c"]
            .map(|o| ["urn:s", "urn:p", o].map(|t| oxrdf::NamedNode::new(t).unwrap().into()))
            .into();
        let budget = MaskBudget::default();
        COSTS.set(0);
        let rows = plan
            .wallet_selection(
                facts.clone(),
                Selection::SeparateMasks,
                &budget,
                Stage::Selection,
                &Preferred::default(),
            )
            .unwrap();
        assert_eq!(rows.first.len(), 3);
        for shuffle in [false, true] {
            assert!(plan
                .alternate_masks(facts.clone(), shuffle, &budget)
                .is_empty());
        }
        assert_eq!(budget.orders.get(), 0);
        assert_eq!(COSTS.get(), 0);
        // The ordinary distinct group still has to rank the witnesses.
        assert_eq!(plan.witnesses(rows.first).count, 1);
        assert_eq!(COSTS.get(), 3);
    }

    #[test]
    fn mask_prices_are_reused_after_a_conflicting_order() {
        let plan = Plan::parse(
            "PREFIX : <urn:> SELECT DISTINCT ?s {
            { ?s :p ?o . ?s :q ?v } UNION { ?x :p ?s }
        }",
            Profile::Matches,
        )
        .unwrap();
        let facts: Vec<Fact> = [
            ["a", "p", "a"],
            ["a", "q", "v"],
            ["a", "q", "w"],
            ["b", "p", "b"],
            ["b", "q", "v"],
            ["b", "q", "w"],
        ]
        .map(|f| f.map(|t| oxrdf::NamedNode::new(format!("urn:{t}")).unwrap().into()))
        .into();
        let budget = MaskBudget::default();
        COSTS.set(0);
        for _ in 0..2 {
            assert!(!plan
                .alternate_masks(facts.clone(), false, &budget)
                .is_empty());
            assert_eq!(COSTS.get(), 6);
        }
    }

    #[test]
    fn a_mask_pass_can_supply_the_next_slice_after_the_last_visit() {
        let plan = Plan::parse(
            "PREFIX : <urn:> SELECT DISTINCT ?s {
            { ?z :p ?s . ?z :q ?w } UNION { ?s :p ?y }
            UNION { VALUES ?s { :b } ?x :p :a } UNION { ?s :r ?v }
            UNION { ?s :t ?o }
        } LIMIT 2",
            Profile::Matches,
        )
        .unwrap();
        let facts: Vec<Fact> = [
            ["a", "p", "a"],
            ["a", "q", "v"],
            ["c", "r", "o"],
            ["z", "t", "u"],
            ["z", "t", "v"],
        ]
        .map(|f| f.map(|t| oxrdf::NamedNode::new(format!("urn:{t}")).unwrap().into()))
        .into();
        for retained in [0, super::super::MAX_ROWS] {
            for free in [0, 5, 6, super::super::MAX_ROWS] {
                let budget = MaskBudget::default();
                budget.cache.borrow_mut().retained = retained;
                let mut selection = plan
                    .wallet_selection(
                        facts.clone(),
                        Selection::SeparateMasks,
                        &budget,
                        Stage::Selection,
                        &Preferred::default(),
                    )
                    .unwrap();
                let first = plan.witnesses(selection.first);
                assert_eq!(first.count, 2);
                let other = plan.alternate_masks(facts.clone(), false, &budget);
                assert_eq!(other.len(), 1);
                assert_eq!(budget.orders.get(), 1);
                assert_eq!(budget.rows.get(), 6);
                assert_eq!(budget.cache.borrow().started, 1);
                assert!(budget.take(super::super::MAX_ROWS - 6));
                let mut slices = selection.others.take().unwrap();
                // Reuse the previously paid pass regardless of queue room.
                // Retention includes rows past the LIMIT.
                let mut queued = super::super::MAX_ROWS - free;
                let rows = if free < 6 {
                    slices.immediate(queued).unwrap()
                } else {
                    assert!(slices.immediate(queued).is_none());
                    slices = slices.defer(&mut queued).unwrap();
                    assert_eq!(queued, super::super::MAX_ROWS - free + 6);
                    slices.next().unwrap()
                };
                let next = plan.witnesses(rows);
                assert_eq!(next.count, 2);
                assert_ne!(next.first(), first.first());
                assert_eq!(next.first(), other[0].first());
                assert!(slices.next().is_none());
                assert_eq!(budget.orders.get(), 2);
            }
        }
    }

    #[test]
    fn uncached_reduced_bag_still_gets_the_last_issuer_choice() {
        use crate::tests::{cover_document, cover_request};
        let keys = [crate::bbs::SecretKey::from_bytes(&[1; 32]).unwrap()];
        let mut req = cover_request("SELECT ?s { ?s <urn:p> ?x . ?s <urn:q> ?y }", &keys);
        req.max_result_size = 1;
        let shared: String = (0..24)
            .map(|i| format!("<urn:s> <urn:p> <urn:x{i}> .\n<urn:s> <urn:q> <urn:y{i}> .\n"))
            .collect();
        let last = (0..8)
            .map(|i| cover_document(&keys, 0, &format!("{shared}<urn:k> <urn:t> <urn:v{i}> .")))
            .max_by_key(|doc| doc.document_hash())
            .unwrap();
        let mut wallet: Vec<_> = (0..512)
            .map(|i| {
                cover_document(
                    &keys,
                    0,
                    &format!("{shared}<urn:s{i}> <urn:p> <urn:x> .\n<urn:s{i}> <urn:q> <urn:y> ."),
                )
            })
            .filter(|doc| doc.document_hash() < last.document_hash())
            .take(MAX_SELECTIONS - 1)
            .collect();
        wallet.push(last);
        assert_eq!(wallet.len(), MAX_SELECTIONS);
        let graph = sparq_core::Graph::load_str(&shared, "nt").unwrap();
        let plain = sparq_engine::query(&graph, &req.query).unwrap();
        assert_eq!(plain.rows.len(), 24 * 24);
        for retained in [0, super::super::MAX_ROWS] {
            let budget = MaskBudget::default();
            budget.cache.borrow_mut().retained = retained;
            let p = crate::prove_with(
                &req,
                &wallet,
                crate::Holder {
                    choice: 0,
                    pricing: crate::Pricing::Search(None),
                    policy: Selection::SeparateMasks,
                    budget: &|_| usize::MAX,
                    orders: &budget,
                },
            )
            .unwrap();
            assert_eq!(
                p.result,
                crate::Answer::Select {
                    variables: vec!["s".into()],
                    rows: vec![vec![plain.rows[0][0].clone().unwrap()]],
                }
            );
            assert_eq!(
                crate::verify(&req, &p),
                Ok(crate::ResultKind::AuthenticatedMatches)
            );
            let cache = budget.cache.borrow();
            assert_eq!(cache.selections, MAX_SELECTIONS + 1);
            assert!(cache.reductions > 0);
            if retained > 0 {
                assert_eq!(cache.reductions, MAX_SELECTIONS);
            }
            wallet.reverse();
        }
    }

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
                &Preferred::default(),
            )
            .unwrap()
            .first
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
            let WalletRows { first, .. } = plan
                .wallet_selection(
                    facts.clone(),
                    Selection::SeparateMasks,
                    &budget,
                    Stage::Selection,
                    &Preferred::default(),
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
        let stages = [
            (Stage::Selection, MAX_SELECTIONS + 1),
            (cover(0, false), MAX_SELECTIONS),
            (Stage::Alternative, MAX_SELECTIONS),
            (Stage::Reduced, MAX_SELECTIONS),
            (Stage::Removal, FINAL_EVALUATIONS),
        ];
        let mut saved = Vec::new();
        let mut next = 0;
        for (stage, limit) in stages {
            // Use disjoint inputs. A hit could otherwise conceal an
            // undersized reservation or an exhausted alternative pool.
            for i in next..next + limit {
                let result = budget.bindings(&plan, facts(i), stage).unwrap();
                if i == next {
                    saved.push((i, result));
                }
            }
            next += limit;
            assert!(matches!(
                budget.bindings(&plan, facts(next), stage),
                Err(crate::Error::Capacity)
            ));
            assert_eq!(DISCLOSURES.get(), next);
        }
        for (stage, _) in stages {
            for (i, expected) in &saved {
                let again = budget.bindings(&plan, facts(*i), stage).unwrap();
                assert!(Rc::ptr_eq(expected, &again));
            }
        }
        assert_eq!(DISCLOSURES.get(), next);
        budget
            .bindings(&plan, facts(next), cover(1, false))
            .unwrap();
        budget
            .bindings(&plan, facts(next + 1), cover(0, true))
            .unwrap();
        let cache = budget.cache.borrow();
        assert_eq!(cache.covers[&(0, false)], MAX_SELECTIONS);
        assert_eq!(cache.covers[&(1, false)], 1);
        assert_eq!(cache.covers[&(0, true)], 1);
        assert_eq!(cache.selections, MAX_SELECTIONS + 1);
        assert_eq!(cache.alternatives, MAX_SELECTIONS);
        assert_eq!(cache.reductions, MAX_SELECTIONS);
        assert_eq!(cache.removals, FINAL_EVALUATIONS);
        assert_eq!(cache.started, next + 2);
        assert_eq!(DISCLOSURES.get(), next + 2);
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
        let input: String = wallet
            .iter()
            .flat_map(|doc| &doc.facts)
            .map(|[s, p, o]| format!("{s} {p} {o} .\n"))
            .collect();
        let graph = sparq_core::Graph::load_str(&input, "nt").unwrap();
        let mut expected: Vec<_> = sparq_engine::query(&graph, &req.query)
            .unwrap()
            .rows
            .into_iter()
            .map(|r| vec![r[0].clone().unwrap()])
            .collect();
        expected.sort_by_key(|r| r[0].to_string());
        assert_eq!(
            expected
                .iter()
                .map(|r| r[0].to_string())
                .collect::<Vec<_>>(),
            ["<urn:a>", "<urn:b>", "<urn:c>"]
        );
        let orders = MaskBudget::default();
        PREPARATIONS.set(Some(HashMap::new()));
        let p = crate::prove_with(
            &req,
            &wallet,
            crate::Holder {
                choice: 0,
                pricing: crate::Pricing::Search(None),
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
        let starts = PREPARATIONS.take().unwrap();
        assert_eq!(
            p.result,
            crate::Answer::Select {
                variables: vec!["s".into()],
                rows: expected
            }
        );
        assert_eq!(p.view.len(), 1);
        assert_eq!(p.view[0].issuer, 0);
        let cache = orders.cache.borrow();
        // The wallet, each issuer choice and each single document. The
        // competing orders on those same inputs must use cached masks.
        assert_eq!((cache.selections, cache.alternatives), (3, 0));
        // One shared single-issuer input is a hit under the other choice.
        assert_eq!(cache.covers.len(), 2);
        assert_eq!(cache.covers.values().sum::<usize>(), 3);
        assert_eq!(cache.inputs.len(), 6);
        assert_eq!(cache.started, 6);
        assert_eq!(starts.len(), cache.inputs.len());
        for input in cache.inputs.keys() {
            assert_eq!(starts.get(input), Some(&1));
        }
        assert!(orders.orders.get() > 1 && orders.orders.get() <= MAX_SELECTIONS);
    }

    #[test]
    fn mask_evaluation_ceiling_includes_every_stage_and_final_removals() {
        let plan = Plan::parse("SELECT ?s { ?s <urn:p> ?o }", Profile::Matches).unwrap();
        let budget = MaskBudget::default();
        // Force misses even when all inputs agree.
        budget.cache.borrow_mut().retained = super::super::MAX_ROWS;
        let facts =
            vec![["urn:s", "urn:p", "urn:o"].map(|t| oxrdf::NamedNode::new(t).unwrap().into())];
        let exhaust = |stage, n| {
            for _ in 0..n {
                budget.bindings(&plan, facts.clone(), stage).unwrap();
            }
            assert!(matches!(
                budget.bindings(&plan, facts.clone(), stage),
                Err(crate::Error::Capacity)
            ));
        };
        exhaust(Stage::Selection, MAX_SELECTIONS + 1);
        exhaust(Stage::Reduced, MAX_SELECTIONS);
        exhaust(Stage::Alternative, MAX_SELECTIONS);
        for choice in 0..MAX_SELECTIONS {
            for reduced in [false, true] {
                exhaust(Stage::Cover { choice, reduced }, MAX_SELECTIONS);
            }
        }
        assert_eq!(
            budget.cache.borrow().started,
            MAX_EVALUATIONS - FINAL_EVALUATIONS
        );
        exhaust(Stage::Removal, FINAL_EVALUATIONS);
        assert_eq!(budget.cache.borrow().started, 8_397);
        assert_eq!(MAX_EVALUATIONS, 8_397);
    }

    #[test]
    fn final_mask_removal_keeps_the_answer_after_other_orders_run_out() {
        use crate::tests::{cover_document, cover_request};
        let keys = [1, 2].map(|n| crate::bbs::SecretKey::from_bytes(&[n; 32]).unwrap());
        let req = cover_request("SELECT DISTINCT ?s { ?s <urn:p> ?o }", &keys);
        let plan = req.plan().unwrap();
        let b = "<urn:b> <urn:p> <urn:v> .";
        let both = cover_document(&keys, 0, &format!("<urn:a> <urn:p> <urn:v> .\n{b}"));
        let other = cover_document(&keys, 1, b);
        let docs = [&both, &other];
        let rows = plan
            .wallet_rows(crate::facts(&docs), Selection::Available)
            .unwrap();
        let answer = plan.answer(&rows, None, 2).unwrap();
        let origins = plan.origins(&rows);
        let selected = origins
            .iter()
            .map(|f| (f, usize::from(f[0].to_string() == "<urn:b>")))
            .collect();
        let budget = MaskBudget::default();
        budget.orders.set(MAX_SELECTIONS);
        let holder = crate::Holder {
            choice: 0,
            pricing: crate::Pricing::Search(None),
            policy: Selection::SeparateMasks,
            budget: &|_| usize::MAX,
            orders: &budget,
        };
        let full =
            crate::prepare_candidate(&req, &plan, &docs, &rows, answer.clone(), selected, holder)
                .unwrap();
        assert_eq!(full.view.len(), 2);
        let winner = full.minimize(&req, &plan, holder);
        assert_eq!(winner.view.len(), 1);
        assert_eq!(winner.result, answer);
        let p = winner.finish(&req).unwrap();
        assert_eq!(
            crate::verify(&req, &p),
            Ok(crate::ResultKind::AuthenticatedMatches)
        );
        assert_eq!(budget.cache.borrow().removals, 2);
        assert_eq!(budget.cache.borrow().started, 2);
    }

    #[test]
    fn both_mask_orders_are_priced_even_without_cache_or_extra_orders() {
        use crate::tests::{cover_document, cover_request};
        let keys = [1, 2].map(|n| crate::bbs::SecretKey::from_bytes(&[n; 32]).unwrap());
        let p = "<urn:s> <urn:p> <urn:s> .";
        let predicate = format!("<urn:{}>", "q".repeat(512));
        let q = format!("<urn:s> {predicate} <urn:v> .");
        let pair = cover_document(&keys, 0, &format!("{p}\n{q}"));
        let docs = [&pair];
        for suffix in ["", " LIMIT 1"] {
            let query = format!(
                "PREFIX : <urn:> SELECT DISTINCT ?s {{
                {{ VALUES ?s {{ :s }} :s :p ?y . :s {predicate} ?v }} UNION {{ VALUES ?s {{ :s }} ?z :p :s }}
            }}{suffix}"
            );
            let req = cover_request(&query, &keys);
            let plan = req.plan().unwrap();
            let rows = plan
                .wallet_rows(crate::facts(&docs), Selection::Available)
                .unwrap();
            assert_eq!(rows.len(), 2);
            let budget = MaskBudget::default();
            budget.cache.borrow_mut().retained = super::super::MAX_ROWS;
            budget.orders.set(MAX_SELECTIONS);
            let selected = plan
                .wallet_selection(
                    crate::facts(&docs),
                    Selection::SeparateMasks,
                    &budget,
                    Stage::Selection,
                    &Preferred::new(&rows[1..]),
                )
                .unwrap();
            let local = selected.local.as_ref().unwrap();
            assert_eq!(local.rows().count(), 2);
            let holder = crate::Holder {
                choice: 0,
                pricing: crate::Pricing::Search(Some(local)),
                policy: Selection::SeparateMasks,
                budget: &|_| usize::MAX,
                orders: &budget,
            };
            // Start from the more expensive order in both cases. It
            // fits, yet the competing order needs one fewer statement.
            let expensive = local.rows().find(|r| plan.origins(r).len() == 2).unwrap();
            let target = plan.answer(&expensive, None, 1).unwrap();
            let control = crate::try_cover(
                &req,
                &plan,
                &docs,
                &plan.witnesses(expensive.clone()),
                &target,
                crate::Holder {
                    pricing: crate::Pricing::Removal,
                    ..holder
                },
                &mut 0,
            )
            .unwrap();
            assert_eq!(control.cost().2, 4);
            let winner = crate::try_cover(
                &req,
                &plan,
                &docs,
                &plan.witnesses(expensive),
                &target,
                holder,
                &mut 0,
            )
            .unwrap();
            assert!(winner.cost().1 < control.cost().1);
            let proof = winner.finish(&req).unwrap();
            assert_eq!(proof.view[0].statements.iter().flatten().count(), 3);
            assert_eq!(proof.result, target);
            assert_eq!(
                crate::verify(&req, &proof),
                Ok(crate::ResultKind::AuthenticatedMatches)
            );
            assert_eq!(budget.cache.borrow().started, 1);
            assert_eq!(budget.cache.borrow().alternatives, 0);
            assert!(budget.cache.borrow().inputs.is_empty());
            assert_eq!(budget.orders.get(), MAX_SELECTIONS);
        }
    }

    #[test]
    fn seeded_mask_bag_does_not_consume_the_next_primary_witness() {
        use crate::tests::{cover_document, cover_request};
        let keys = [crate::bbs::SecretKey::from_bytes(&[1; 32]).unwrap()];
        let req = cover_request(
            "PREFIX : <urn:> SELECT DISTINCT ?x {
             { ?x :p ?y . ?y :q ?a } UNION { ?z :p ?x . ?z :r ?b }
         }",
            &keys,
        );
        let plan = req.plan().unwrap();
        for count in [2, 3] {
            let extra = if count == 3 {
                "<urn:a> <urn:q> <urn:w> .\n<urn:a> <urn:r> <urn:w> ."
            } else {
                ""
            };
            let doc = cover_document(
                &keys,
                0,
                &format!(
                    "<urn:a> <urn:p> <urn:a> .
             <urn:a> <urn:q> <urn:y> .
             <urn:a> <urn:q> <urn:z> .
             <urn:a> <urn:r> <urn:y> .
             <urn:a> <urn:r> <urn:z> .\n{extra}"
                ),
            );
            let docs = [&doc];
            let rows = plan
                .wallet_rows(crate::facts(&docs), Selection::Available)
                .unwrap();
            assert_eq!(rows.len(), 2 * count);
            let budget = MaskBudget::default();
            budget.orders.set(MAX_SELECTIONS);
            let selected = plan
                .wallet_selection(
                    crate::facts(&docs),
                    Selection::SeparateMasks,
                    &budget,
                    Stage::Selection,
                    &Preferred::new(&rows[count..]),
                )
                .unwrap();
            let local = selected.local.as_ref().unwrap();
            let holder = crate::Holder {
                choice: 0,
                pricing: crate::Pricing::Search(Some(local)),
                policy: Selection::SeparateMasks,
                budget: &|_| usize::MAX,
                orders: &budget,
            };
            let choices = plan.witnesses(selected.first);
            assert_eq!(choices.selections().count(), count);
            let target = plan.answer(&choices.first(), None, 1).unwrap();
            let indices: &'static [usize] = if count == 2 { &[0] } else { &[1] };
            let winner = crate::tests::with_indices(indices, || {
                crate::try_cover(&req, &plan, &docs, &choices, &target, holder, &mut 0)
            })
            .unwrap();
            // Each order contributed its first bag. One unseen primary
            // witness can join the draw, with credit only for itself.
            assert_eq!(winner.ties, 3);
            let proof = winner.finish(&req).unwrap();
            assert_eq!(
                crate::verify(&req, &proof),
                Ok(crate::ResultKind::AuthenticatedMatches)
            );
        }
    }

    #[test]
    fn mask_slices_share_each_smaller_cover_evaluation() {
        use crate::tests::{cover_document, cover_request};
        let keys = [1, 2, 3, 4].map(|n| crate::bbs::SecretKey::from_bytes(&[n; 32]).unwrap());
        let mut wallet = Vec::new();
        let mut arms = Vec::new();
        for i in 0..4 {
            let mut body = format!("<urn:a{i}> <urn:p> <urn:a{i}> .\n");
            for j in 0..5 {
                body.push_str(&format!("<urn:s{i}{j}> <urn:r> <urn:o> .\n"));
            }
            wallet.push(cover_document(&keys, i, &body));
            arms.extend([
                format!("{{ VALUES ?s {{ :a{i} }} ?s :p ?y }}"),
                format!("{{ VALUES ?s {{ :a{i} }} ?z :p ?s }}"),
                format!("{{ VALUES ?s {{ :x{i} }} :a{i} :p ?y }}"),
                format!("{{ VALUES ?s {{ :y{i} }} ?z :p :a{i} }}"),
            ]);
        }
        arms.push("{ ?s :r :o }".into());
        let mut req = cover_request(
            &format!(
                "PREFIX : <urn:> SELECT DISTINCT ?s {{ {} }} LIMIT 28",
                arms.join(" UNION ")
            ),
            &keys,
        );
        req.max_result_size = 28;
        req.max_presentation_bytes = 1000;
        for _ in 0..2 {
            let budget = MaskBudget::default();
            let holder = crate::Holder {
                choice: 0,
                pricing: crate::Pricing::Search(None),
                policy: Selection::SeparateMasks,
                budget: &|_| usize::MAX,
                orders: &budget,
            };
            assert!(matches!(
                crate::prove_with(&req, &wallet, holder),
                Err(crate::Error::Capacity)
            ));
            let cache = budget.cache.borrow();
            // Every proper nonempty subset is short of the LIMIT.
            // The same subsets recur under different full-wallet slices.
            assert_eq!(cache.selections, 1);
            assert_eq!(cache.covers[&(0, false)], 14);
            assert_eq!(cache.started, 15);
            assert!(budget.orders.get() >= 15 && budget.orders.get() <= MAX_SELECTIONS);
            wallet.reverse();
        }
    }

    #[test]
    fn uncached_mask_choices_release_pending_rows_without_speculation() {
        use crate::tests::{cover_document, cover_request};
        let keys = [crate::bbs::SecretKey::from_bytes(&[1; 32]).unwrap()];
        let mut req = cover_request(
            "PREFIX : <urn:> SELECT DISTINCT ?s {
                { VALUES ?s { :a } ?x :p ?s . ?k :q :o . ?u :walletMarker ?v }
                UNION { VALUES ?s { :a } ?s :p ?y . ?k :q :o }
                UNION { VALUES ?s { :a } ?x :p ?s . ?k :q :o }
                UNION { VALUES ?s { :c } ?x :p :a }
                UNION { VALUES ?s { :b } :k :q ?y }
                UNION { VALUES ?s { :d } ?z :r :o }
                UNION { VALUES ?s { :z } ?u :t ?i . ?u :v ?j }
            } LIMIT 2",
            &keys,
        );
        req.max_presentation_bytes = 1000;
        let mut shared = String::from(
            "<urn:a> <urn:p> <urn:a> .\n<urn:k> <urn:q> <urn:o> .\n<urn:d> <urn:r> <urn:o> .\n",
        );
        let side = 4;
        for i in 0..side {
            shared.push_str(&format!(
                "<urn:k> <urn:t> <urn:i{i}> .\n<urn:k> <urn:v> <urn:j{i}> .\n"
            ));
        }
        let versions = 12;
        let wallet: Vec<_> = (0..versions)
            .map(|i| {
                let mut body = format!("{shared}<urn:k> <urn:t> <urn:x{i}> .\n");
                if i == 0 {
                    body.push_str("<urn:k> <urn:walletMarker> <urn:m> .");
                }
                cover_document(&keys, 0, &body)
            })
            .collect();
        let budget = MaskBudget::default();
        budget.cache.borrow_mut().retained = super::super::MAX_ROWS;
        budget.orders.set(MAX_SELECTIONS);
        let holder = crate::Holder {
            choice: 0,
            pricing: crate::Pricing::Search(None),
            policy: Selection::SeparateMasks,
            budget: &|_| usize::MAX,
            orders: &budget,
        };
        LIVE_ROWS.set(Some((0, 0)));
        let outcome = crate::prove_with(&req, &wallet, holder);
        let (live, peak) = LIVE_ROWS.take().unwrap();
        assert!(
            matches!(outcome, Err(crate::Error::Capacity)),
            "{outcome:?}"
        );
        assert_eq!(budget.cache.borrow().selections, versions + 1);
        assert_eq!(live, 0);
        // Only the wallet and the current issuer choice may be live,
        // including every row of the trailing join past LIMIT.
        let wallet_rows = 6 + side * (side + versions);
        let choice_rows = 6 + side * (side + 1);
        assert!(
            peak >= wallet_rows && peak <= wallet_rows + choice_rows,
            "{peak}"
        );
    }
}
