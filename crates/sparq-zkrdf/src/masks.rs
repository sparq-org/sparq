//! Holder search that gives each signed position one visibility.
//!
//! A row shows a term publicly or keeps it hidden. Two rows can use the same
//! signed statement only if they agree on every position of it. The search has
//! three layers:
//!
//! 1. [`Search::select`] fixes the answer. It admits tuples in projection order
//!    as often as some choice of masks can add them to the earlier ones.
//! 2. [`Search::cover`] fixes the documents. It tries sets of one document per
//!    issuer IRI in increasing size and stops at the first size that works.
//! 3. [`Solver`] fixes a witness for each tuple by branch and bound on the
//!    encoded size. Choices that share no signed position are solved apart.
//!
//! The verifier evaluates the query over the whole view, which can also match
//! statements shown for different rows. [`Search::check`] therefore runs the
//! verifier's evaluation. When it fails, the positions behind the unwanted row
//! are excluded together and the witnesses are solved again.
//!
//! Each layer is exhaustive until the work allowance runs out. After that the
//! holder keeps the best candidate found so far.
use super::*;

/// Option visits in one call of the solver, and in one proof.
const CALL_WORK: usize = 1 << 21;
const PROOF_WORK: usize = 1 << 27;
/// Masked views evaluated with the original query in one proof.
const MAX_CHECKS: usize = 512;
/// Document sets considered for one answer and one number of views.
const MAX_SETS: usize = 4096;

/// Encoded bytes scaled by `BYTE`, plus one for each statement shown. A view
/// holds at most 256 statements, so statements only break ties on bytes.
type Cost = i64;
const BYTE: Cost = 2048;
const UNBOUNDED: Cost = Cost::MAX / 4;

/// A signed position group with the bits of its visible terms.
type Need = (usize, usize);

struct Interval {
    range: usize,
    positions: Vec<usize>,
    cost: Cost,
}

struct Match {
    row: Row,
    facts: Vec<usize>,
    needs: Vec<Need>,
    intervals: Vec<Interval>,
}

/// Matches that can fill one place in the answer.
struct Unit {
    tuple: usize,
    matches: Vec<usize>,
}

struct Document<'a> {
    credential: &'a Credential,
    issuer: &'a str,
    holds: Vec<bool>,
    /// Bytes of this view with only its mandatory statements.
    frame: Cost,
    /// Added cost of a public root subject.
    root: Option<(usize, Cost)>,
}

struct Model<'a> {
    plan: &'a Plan,
    matches: Vec<Match>,
    tuples: Vec<Vec<Term>>,
    facts: HashMap<Fact, usize>,
    /// Slot of each fact. The mandatory statements share their root subject.
    slots: Vec<usize>,
    prices: Vec<[Option<Cost>; 8]>,
    documents: Vec<Document<'a>>,
}

fn statement_cost(fact: &Fact, mask: usize) -> Cost {
    let shown = std::array::from_fn(|i| {
        if mask & (1 << i) == 0 {
            Term::BlankNode(placeholder(0))
        } else {
            fact[i].clone()
        }
    });
    rdf::statement_delta(&shown) as Cost * BYTE + 1
}

fn encoded_len(value: &impl Serialize) -> usize {
    encode_presentation(value)
        .expect("serializable presentation part")
        .len()
}

fn shuffle<T>(items: &mut [T]) {
    for i in (1..items.len()).rev() {
        items.swap(i, query::draw_index(i + 1));
    }
}

impl<'a> Model<'a> {
    fn new(
        request: &'a QueryRequest,
        plan: &'a Plan,
        wallet: &[&'a Credential],
        mut rows: Vec<Row>,
    ) -> Result<(Self, Vec<Unit>)> {
        plan.sort_rows(&mut rows, |row| row);
        let mut model = Self {
            plan,
            matches: Vec::with_capacity(rows.len()),
            tuples: Vec::new(),
            facts: HashMap::new(),
            slots: Vec::new(),
            prices: Vec::new(),
            documents: Vec::new(),
        };
        let mut roots = HashMap::new();
        let mut ranges = HashMap::new();
        let mut keys = HashMap::new();
        let mut units: Vec<Unit> = Vec::new();
        for row in rows {
            let tuple = plan.tuple(&row);
            if model.tuples.last() != Some(&tuple) {
                model.tuples.push(tuple);
            }
            let (facts, local) = plan.row_disclosure(&row)?;
            let mut ids = Vec::with_capacity(facts.len());
            let mut needs = Vec::with_capacity(facts.len());
            for (i, fact) in facts.iter().enumerate() {
                let required = rdf::required(fact);
                let id = *model.facts.entry(fact.clone()).or_insert_with(|| {
                    let slot = if required {
                        *roots.entry(fact[0].clone()).or_insert(model.prices.len())
                    } else {
                        model.prices.len()
                    };
                    if slot == model.prices.len() {
                        model.prices.push([None; 8]);
                    }
                    model.slots.push(slot);
                    model.slots.len() - 1
                });
                let slot = model.slots[id];
                let width = if required { 1 } else { 3 };
                let mask = (0..width)
                    .filter(|&j| local.classes[3 * i + j].is_none())
                    .fold(0, |bits, j| bits | (1 << j));
                if !required {
                    model.prices[slot][mask].get_or_insert_with(|| statement_cost(fact, mask));
                }
                ids.push(id);
                needs.push((slot, mask));
            }
            let intervals = local
                .ranges
                .iter()
                .map(|(class, var, scope)| {
                    let next = ranges.len();
                    let (range, cost) = *ranges
                        .entry((*scope, var.clone()))
                        .or_insert_with(|| (next, plan.range_bytes(*scope, var) as Cost * BYTE));
                    let positions = (0..local.classes.len())
                        .filter(|&p| local.classes[p] == Some(*class))
                        .map(|p| 3 * model.slots[ids[p / 3]] + p % 3)
                        .collect();
                    Interval {
                        range,
                        positions,
                        cost,
                    }
                })
                .collect();
            needs.sort_unstable();
            needs.dedup();
            let next = units.len();
            let unit = match plan.witness_keys() {
                Some(vars) => {
                    let key: Vec<_> = vars.iter().map(|v| row[v].clone()).collect();
                    *keys.entry(key).or_insert(next)
                }
                None => next,
            };
            if unit == next {
                units.push(Unit {
                    tuple: model.tuples.len() - 1,
                    matches: Vec::new(),
                });
            }
            units[unit].matches.push(model.matches.len());
            model.matches.push(Match {
                row,
                facts: ids,
                needs,
                intervals,
            });
        }
        for unit in &mut units {
            model.prune(&mut unit.matches);
        }
        for &credential in wallet {
            model.add_document(request, credential, &roots)?;
        }
        Ok((model, units))
    }

    fn add_document(
        &mut self,
        request: &'a QueryRequest,
        credential: &'a Credential,
        roots: &HashMap<Term, usize>,
    ) -> Result<()> {
        let issuer = request
            .trusted_issuers
            .iter()
            .position(|entry| entry.key == credential.issuer)
            .ok_or(Error::UntrustedIssuer)?;
        let mut holds = vec![false; self.slots.len()];
        let mut root = None;
        let mut visible = 0;
        let statements = credential
            .facts
            .iter()
            .map(|fact| {
                if let Some(&id) = self.facts.get(fact) {
                    holds[id] = true;
                }
                rdf::required(fact).then(|| {
                    root = roots.get(&fact[0]).copied();
                    let [_, predicate, object] = fact.clone();
                    let hidden = [placeholder(0).into(), predicate, object];
                    visible += rdf::statement_delta(fact) - rdf::statement_delta(&hidden);
                    hidden
                })
            })
            .collect();
        let view = View { issuer, statements };
        let proof = Proof::size_sample(view.hidden_responses());
        self.documents.push(Document {
            credential,
            issuer: &request.trusted_issuers[issuer].issuer,
            holds,
            // One separator in each of the two arrays.
            frame: (encoded_len(&view) + encoded_len(&proof) + 2) as Cost * BYTE,
            root: root.map(|slot| (slot, visible as Cost * BYTE)),
        });
        Ok(())
    }

    // A match that needs more than another one for the same place can only
    // cost more and conflict more. Keep it if an extra statement could shrink
    // the frame. Put the rest in a random order, which decides exact ties.
    fn prune(&self, matches: &mut Vec<usize>) {
        if matches.len() < 2 {
            return;
        }
        matches.sort_by_key(|&m| self.matches[m].needs.len());
        let mut seen = HashSet::new();
        matches.retain(|&m| {
            let Match {
                facts,
                needs,
                intervals,
                ..
            } = &self.matches[m];
            let mut facts = facts.clone();
            facts.sort_unstable();
            let ranges: Vec<_> = intervals.iter().map(|i| (i.range, &i.positions)).collect();
            seen.insert((facts, needs, ranges))
        });
        if matches.len() <= 1024 {
            let mut kept: Vec<usize> = Vec::new();
            for &m in matches.iter() {
                if !kept.iter().any(|&k| self.dominates(k, m)) {
                    kept.push(m);
                }
            }
            *matches = kept;
        }
        shuffle(matches);
    }

    fn dominates(&self, a: usize, b: usize) -> bool {
        let (a, b) = (&self.matches[a], &self.matches[b]);
        a.needs.iter().all(|n| b.needs.binary_search(n).is_ok())
            && a.facts.iter().all(|f| b.facts.contains(f))
            && b.needs
                .iter()
                .filter(|n| a.needs.binary_search(n).is_err())
                .all(|&(slot, mask)| self.prices[slot][mask].is_some_and(|cost| cost >= 0))
            && a.intervals.iter().all(|x| {
                b.intervals.iter().any(|y| {
                    x.range == y.range && x.positions.iter().all(|p| y.positions.contains(p))
                })
            })
    }

    // The two roots of one document have a price that depends on its issuer.
    fn estimate(&self, m: usize) -> Cost {
        let m = &self.matches[m];
        let statements = m.needs.iter();
        statements
            .map(|&(slot, mask)| self.prices[slot][mask].unwrap_or(0))
            .chain(m.intervals.iter().map(|i| i.cost))
            .sum()
    }
}

/// A match with its rank among the units of its tuple.
type Pick = (usize, usize);

/// One place to fill. Interchangeable places take units of increasing rank.
struct Seat {
    options: Vec<Pick>,
    group: Option<(usize, usize)>,
}

#[derive(Clone, Copy, PartialEq)]
enum Goal {
    /// Any compatible witnesses.
    Compatible,
    /// Any witnesses within the limit, counting the best case for every
    /// statement that a longer answer could still show.
    Within,
    /// The smallest frame.
    Smallest,
}

type Open = (usize, Vec<Pick>);
type Solution = (Cost, Vec<(usize, Pick)>);

struct Solver<'m> {
    model: &'m Model<'m>,
    seats: &'m [Seat],
    goal: Goal,
    roots: HashMap<usize, Cost>,
    excluded: Vec<Vec<Need>>,
    shown: Vec<Option<usize>>,
    covered: HashSet<(usize, usize)>,
    ranks: HashMap<usize, Vec<(usize, usize)>>,
    trail: Vec<Step>,
    work: usize,
}

enum Step {
    Slot(usize),
    Range((usize, usize)),
    Rank(usize),
}

#[derive(PartialEq, Eq, Hash)]
enum Shared {
    Slot(usize),
    Range(usize, usize),
    Group(usize),
}

struct Use {
    first: usize,
    last: usize,
    seats: Cost,
    low: Cost,
}

impl<'m> Solver<'m> {
    fn new(model: &'m Model<'m>, seats: &'m [Seat], documents: &[usize], goal: Goal) -> Self {
        let mut roots = HashMap::new();
        for (slot, cost) in documents.iter().filter_map(|&d| model.documents[d].root) {
            let entry = roots.entry(slot).or_insert(cost);
            *entry = cost.min(*entry);
        }
        Self {
            model,
            seats,
            goal,
            roots,
            excluded: Vec::new(),
            shown: vec![None; model.prices.len()],
            covered: HashSet::new(),
            ranks: HashMap::new(),
            trail: Vec::new(),
            work: 0,
        }
    }

    // The least that showing this slot can cost, if that is a saving.
    fn credit(&self, slot: usize) -> Cost {
        let low = match self.roots.get(&slot) {
            Some(&cost) => cost,
            None => *self.model.prices[slot].iter().flatten().min().unwrap_or(&0),
        };
        low.min(0)
    }

    fn price(&self, (slot, mask): Need) -> Cost {
        let cost = match self.model.prices[slot][mask] {
            Some(cost) => cost,
            None if mask == 0 => 0,
            None => self.roots.get(&slot).copied().unwrap_or(0),
        };
        match self.goal {
            Goal::Compatible => 0,
            Goal::Within => cost - self.credit(slot),
            Goal::Smallest => cost,
        }
    }

    fn fresh<'s>(&'s self, m: usize) -> impl Iterator<Item = Need> + 's {
        let needs = self.model.matches[m].needs.iter().copied();
        needs.filter(|&(slot, _)| self.shown[slot].is_none())
    }

    // A range proof covers every position linked to one already proved.
    fn unproved<'s>(&'s self, m: usize) -> impl Iterator<Item = &'s Interval> + 's {
        let intervals = self.model.matches[m].intervals.iter();
        intervals.filter(|i| {
            self.goal != Goal::Compatible
                && !i
                    .positions
                    .iter()
                    .any(|&p| self.covered.contains(&(i.range, p)))
        })
    }

    fn marginal(&self, m: usize) -> Cost {
        self.fresh(m).map(|need| self.price(need)).sum::<Cost>()
            + self.unproved(m).map(|i| i.cost).sum::<Cost>()
    }

    fn fits(&self, seat: usize, (m, rank): Pick) -> bool {
        let needs = &self.model.matches[m].needs;
        needs
            .iter()
            .all(|&(slot, mask)| self.shown[slot].is_none_or(|old| old == mask))
            && self.seats[seat].group.is_none_or(|(group, place)| {
                self.ranks.get(&group).is_none_or(|taken| {
                    taken.iter().all(|&(other, used)| {
                        if other < place {
                            rank >= used + (place - other)
                        } else {
                            rank + (other - place) <= used
                        }
                    })
                })
            })
    }

    fn assign(&mut self, seat: usize, (m, rank): Pick) -> Cost {
        let cost = self.marginal(m);
        let model = self.model;
        for &(slot, mask) in &model.matches[m].needs {
            if self.shown[slot].replace(mask).is_none() {
                self.trail.push(Step::Slot(slot));
            }
        }
        for interval in &model.matches[m].intervals {
            for &p in &interval.positions {
                if self.covered.insert((interval.range, p)) {
                    self.trail.push(Step::Range((interval.range, p)));
                }
            }
        }
        if let Some((group, place)) = self.seats[seat].group {
            self.ranks.entry(group).or_default().push((place, rank));
            self.trail.push(Step::Rank(group));
        }
        cost
    }

    fn undo(&mut self, mark: usize) {
        for step in self.trail.drain(mark..).rev() {
            match step {
                Step::Slot(slot) => self.shown[slot] = None,
                Step::Range(key) => {
                    self.covered.remove(&key);
                }
                Step::Rank(group) => {
                    self.ranks.get_mut(&group).and_then(Vec::pop);
                }
            }
        }
    }

    fn is_excluded(&self) -> bool {
        self.excluded.iter().any(|needs| {
            needs
                .iter()
                .all(|&(slot, mask)| self.shown[slot] == Some(mask))
        })
    }

    // Leave the options as they are. The caller restores the state.
    fn solve(&mut self, open: Vec<Open>, limit: Cost) -> Option<Solution> {
        let mark = self.trail.len();
        let found = self.solve_from(open, limit);
        self.undo(mark);
        found
    }

    // Nothing left to pay for one option, and no option that saves bytes.
    fn free(&self, seat: usize, options: &[Pick]) -> Option<Pick> {
        if self.seats[seat].group.is_some()
            || (self.goal == Goal::Smallest
                && options
                    .iter()
                    .any(|&(m, _)| self.fresh(m).any(|need| self.price(need) < 0)))
        {
            return None;
        }
        options
            .iter()
            .copied()
            .find(|&(m, _)| self.fresh(m).next().is_none() && self.unproved(m).next().is_none())
    }

    fn solve_from(&mut self, mut open: Vec<Open>, limit: Cost) -> Option<Solution> {
        let mut cost = 0;
        let mut picks = Vec::new();
        let mut settled = false;
        while !settled {
            settled = true;
            for (seat, mut options) in std::mem::take(&mut open) {
                self.work += options.len();
                if self.work > 2 * CALL_WORK {
                    return None;
                }
                options.retain(|&pick| self.fits(seat, pick));
                let forced = match options.as_slice() {
                    [] => return None,
                    &[only] => Some(only),
                    _ => self.free(seat, &options),
                };
                if let Some(pick) = forced {
                    cost += self.assign(seat, pick);
                    if self.is_excluded() {
                        return None;
                    }
                    picks.push((seat, pick));
                    settled = false;
                } else {
                    open.push((seat, options));
                }
            }
        }
        let parts = self.split(open);
        let mut rest: Cost = parts.iter().map(|part| part.low).sum();
        if cost + rest >= limit {
            return None;
        }
        for part in parts {
            rest -= part.low;
            let (paid, chosen) = self.branch(part.open, limit - cost - rest)?;
            cost += paid;
            picks.extend(chosen);
        }
        Some((cost, picks))
    }

    // Places interact only through positions that both could show, through
    // the order of a group or through an excluded combination.
    fn split(&self, open: Vec<Open>) -> Vec<Part> {
        let mut uses = HashMap::<Shared, Use>::new();
        let mut parent: Vec<_> = (0..open.len()).collect();
        fn root(parent: &mut [usize], mut i: usize) -> usize {
            while parent[i] != i {
                parent[i] = parent[parent[i]];
                i = parent[i];
            }
            i
        }
        let mut join = |a: usize, b: usize| {
            let (a, b) = (root(&mut parent, a), root(&mut parent, b));
            parent[a.max(b)] = a.min(b);
        };
        for (i, (seat, options)) in open.iter().enumerate() {
            let mut add = |key: Shared, low: Cost| {
                let entry = uses.entry(key).or_insert(Use {
                    first: i,
                    last: usize::MAX,
                    seats: 0,
                    low: 0,
                });
                entry.low = entry.low.min(low);
                if entry.last != i {
                    entry.last = i;
                    entry.seats += 1;
                    join(entry.first, i);
                }
            };
            if let Some((group, _)) = self.seats[*seat].group {
                add(Shared::Group(group), 0);
            }
            for &(m, _) in options {
                for need in self.fresh(m) {
                    add(Shared::Slot(need.0), self.price(need));
                }
                for interval in self.unproved(m) {
                    for &p in &interval.positions {
                        add(Shared::Range(interval.range, p), 0);
                    }
                }
            }
        }
        for needs in &self.excluded {
            let open = |&&(slot, mask): &&Need| match self.shown[slot] {
                Some(old) => old != mask,
                None => false,
            };
            if needs.iter().any(|need| open(&need)) {
                continue;
            }
            let mut seats = needs
                .iter()
                .filter_map(|&(slot, _)| uses.get(&Shared::Slot(slot)))
                .map(|u| u.first);
            if let Some(first) = seats.next() {
                seats.for_each(|other| join(first, other));
            }
        }
        // Split each cost evenly between the places that might need it. The
        // sum of the cheapest shares never exceeds the cost of an assignment.
        let share = |m: usize| {
            self.fresh(m)
                .map(|need| self.price(need).max(0) / uses[&Shared::Slot(need.0)].seats)
                .sum::<Cost>()
                + self
                    .unproved(m)
                    .map(|i| {
                        let users = i.positions.iter();
                        i.cost
                            / users
                                .map(|&p| uses[&Shared::Range(i.range, p)].seats)
                                .sum::<Cost>()
                    })
                    .sum::<Cost>()
        };
        let mut parts = BTreeMap::<usize, Part>::new();
        let mut sorted = Vec::with_capacity(open.len());
        for (seat, options) in open {
            let mut ranked: Vec<_> = options.into_iter().map(|p| (share(p.0), p)).collect();
            ranked.sort_by_key(|&(cost, _)| cost);
            let low = ranked[0].0;
            let options = ranked.into_iter().map(|(_, pick)| pick).collect();
            sorted.push((low, (seat, options)));
        }
        for u in uses.values() {
            parts.entry(root(&mut parent, u.first)).or_default().low += u.low;
        }
        for (i, (low, open)) in sorted.into_iter().enumerate() {
            let part = parts.entry(root(&mut parent, i)).or_default();
            part.low += low;
            part.open.push(open);
        }
        parts.into_values().collect()
    }

    fn branch(&mut self, mut open: Vec<Open>, mut limit: Cost) -> Option<Solution> {
        let at = (0..open.len()).min_by_key(|&i| open[i].1.len())?;
        let (seat, mut options) = open.swap_remove(at);
        if open.is_empty() {
            options.sort_by_cached_key(|&(m, _)| self.marginal(m));
        }
        let mut best = None;
        for pick in options {
            let mark = self.trail.len();
            let paid = self.assign(seat, pick);
            let found = if self.is_excluded() {
                None
            } else if open.is_empty() {
                (paid < limit).then_some((0, Vec::new()))
            } else {
                self.solve(open.clone(), limit - paid)
            };
            self.undo(mark);
            if let Some((rest, mut picks)) = found {
                limit = paid + rest;
                picks.push((seat, pick));
                best = Some((limit, picks));
                if open.is_empty() || self.goal != Goal::Smallest || self.work > CALL_WORK {
                    break;
                }
            }
            if self.work > 2 * CALL_WORK {
                break;
            }
        }
        best
    }
}

#[derive(Default)]
struct Part {
    low: Cost,
    open: Vec<Open>,
}

/// Number of places for each tuple, in projection order.
type Target = Vec<(usize, usize)>;

struct Search<'a, 'h> {
    request: &'a QueryRequest,
    holder: Holder<'h>,
    model: Model<'a>,
    /// Documents that can contribute, by the size of their frames.
    relevant: Vec<usize>,
    work: usize,
    checks: usize,
    /// The documents that most recently supported a partial answer.
    recent: Vec<usize>,
}

/// Choose the answer, the documents and the witnesses for separate masks.
pub(super) fn select<'a>(
    request: &'a QueryRequest,
    plan: &'a Plan,
    wallet: &[&'a Credential],
    holder: Holder<'_>,
    no_match: Error,
) -> Result<Feasible<'a>> {
    let rows = plan.wallet_rows(facts(wallet), holder.policy)?;
    if rows.is_empty() {
        return Err(no_match);
    }
    let used = plan.origins(&rows);
    let (model, units) = Model::new(request, plan, wallet, rows)?;
    // Documents of one issuer with the same usable statements are equal
    // except for their frames. Draw the order of equal frames.
    let mut relevant: Vec<_> = (0..wallet.len())
        .filter(|&d| model.documents[d].holds.contains(&true))
        .collect();
    shuffle(&mut relevant);
    relevant.sort_by_key(|&d| model.documents[d].frame);
    let mut seen = HashSet::new();
    relevant.retain(|&d| seen.insert((model.documents[d].issuer, &model.documents[d].holds)));
    drop(seen);
    let search = Search {
        request,
        holder,
        model,
        relevant,
        work: 0,
        checks: 0,
        recent: Vec::new(),
    };
    if let Some(limit) = plan.limit {
        return search.slice(&units, limit, wallet, &used);
    }
    search.select(units, wallet, &used)
}

impl<'a> Search<'a, '_> {
    fn exhausted(&self) -> bool {
        self.work >= PROOF_WORK || self.checks >= MAX_CHECKS
    }

    fn choices(
        &self,
        wallet: &[&'a Credential],
        used: &HashSet<Fact>,
    ) -> (Vec<Vec<&'a Credential>>, Result<usize>) {
        let candidates = supplying(wallet, used);
        let groups = provider_choices(self.request, &candidates, used, None);
        let count = selection_count(groups.iter().map(Vec::len));
        if groups.is_empty() {
            return (Vec::new(), count);
        }
        let documents = (0..count.unwrap_or(MAX_SELECTIONS))
            .map(|choice| choose_documents(wallet, &groups, choice))
            .collect();
        (documents, count)
    }

    // Without LIMIT, take the wallet's answer if one document per issuer can
    // prove it. Otherwise take the answer of the first choice of documents
    // that works. Only then leave out duplicates of a bag.
    fn select(
        mut self,
        units: Vec<Unit>,
        wallet: &[&'a Credential],
        used: &HashSet<Fact>,
    ) -> Result<Feasible<'a>> {
        let (choices, count) = self.choices(wallet, used);
        let mut forms = vec![units];
        if self.model.plan.is_reducible() {
            let mut single: Vec<Unit> = Vec::new();
            for unit in &forms[0] {
                match single.last_mut().filter(|last| last.tuple == unit.tuple) {
                    Some(last) => last.matches.extend(&unit.matches),
                    None => single.push(Unit {
                        tuple: unit.tuple,
                        matches: unit.matches.clone(),
                    }),
                }
            }
            if single.len() < forms[0].len() {
                for unit in &mut single {
                    self.model.prune(&mut unit.matches);
                }
                forms.push(single);
            }
        }
        let mut error = None;
        for units in forms {
            let mut first = None;
            let mut tried = HashSet::new();
            let whole = [wallet.to_vec()];
            for (i, documents) in whole.iter().chain(&choices).enumerate() {
                let target = self.admit(&units, documents, usize::MAX);
                if target.is_empty() || !tried.insert(target.clone()) {
                    continue;
                }
                match self.cover(&units, &target) {
                    Ok(candidate) => return Ok(candidate),
                    // The wallet has no error of its own if its documents
                    // cannot be combined.
                    Err(e) if i > 0 || choices.is_empty() => {
                        first.get_or_insert(e);
                    }
                    Err(_) => (),
                }
            }
            error = first.or(error);
        }
        count?;
        Err(error.unwrap_or(Error::ResultNotProvable))
    }

    // Admit as many units of each tuple as possible, in projection order.
    // Revise the earlier witnesses before leaving a unit out, so a tuple
    // that is short of units conflicts with every choice for the earlier ones.
    fn admit(&mut self, units: &[Unit], documents: &[&Credential], limit: usize) -> Target {
        let mut held = vec![false; self.model.slots.len()];
        for document in &self.model.documents {
            if documents
                .iter()
                .any(|&d| std::ptr::eq(d, document.credential))
            {
                for (held, &holds) in held.iter_mut().zip(&document.holds) {
                    *held |= holds;
                }
            }
        }
        let mut shown: HashMap<usize, usize> = HashMap::new();
        let mut target = Target::new();
        let mut left = limit;
        for units_of_tuple in units.chunk_by(|a, b| a.tuple == b.tuple) {
            let tuple = units_of_tuple[0].tuple;
            let mut open: Vec<Vec<usize>> = Vec::new();
            for unit in units_of_tuple {
                self.work += unit.matches.len();
                let matches = unit.matches.iter().copied();
                let matches: Vec<_> = matches
                    .filter(|&m| self.model.matches[m].facts.iter().all(|&f| held[f]))
                    .collect();
                if !matches.is_empty() {
                    open.push(matches);
                }
            }
            let most = open.len().min(left);
            let mut count = 0;
            while count < most {
                // Take every unit that agrees with the statements shown.
                open.retain(|matches| {
                    if count == most {
                        return true;
                    }
                    self.work += matches.len();
                    let ready = matches.iter().find(|&&m| {
                        let mut needs = self.model.matches[m].needs.iter();
                        needs.all(|(slot, mask)| shown.get(slot).is_none_or(|old| old == mask))
                    });
                    if let Some(&m) = ready {
                        shown.extend(self.model.matches[m].needs.iter().copied());
                        count += 1;
                    }
                    ready.is_none()
                });
                if count == most || self.exhausted() {
                    break;
                }
                // Look for other witnesses with room for one more unit.
                target.push((tuple, count + 1));
                let seats = self.row_seats(units, &target);
                target.pop();
                let Some(options) = self.available(&seats, &held) else {
                    break;
                };
                let mut solver = Solver::new(&self.model, &seats, &[], Goal::Compatible);
                let found = solver.solve(options, UNBOUNDED);
                self.work += solver.work;
                let Some((_, picks)) = found else {
                    break;
                };
                count += 1;
                let chosen: HashSet<_> = picks.iter().map(|&(_, (m, _))| m).collect();
                let matches = chosen.iter().map(|&m| &self.model.matches[m]);
                shown = matches.flat_map(|m| m.needs.iter().copied()).collect();
                open.clear();
                for unit in units_of_tuple {
                    let matches = unit.matches.iter().copied();
                    let matches: Vec<_> = matches
                        .filter(|&m| self.model.matches[m].facts.iter().all(|&f| held[f]))
                        .collect();
                    if !matches.is_empty() && !matches.iter().any(|m| chosen.contains(m)) {
                        open.push(matches);
                    }
                }
            }
            if count > 0 {
                target.push((tuple, count));
                left -= count;
            }
            if left == 0 {
                break;
            }
        }
        target
    }

    // Each triple of the graph needs one solution that adds it. A solution can
    // only take part if it adds nothing else.
    fn graph_seats(&self, units: &[Unit], target: &Target) -> Option<Vec<Seat>> {
        let model = &self.model;
        let lines = |tuple: usize| model.plan.output(&model.tuples[tuple]);
        let mut graph = HashSet::new();
        for &(tuple, _) in target {
            graph.extend(lines(tuple)?);
        }
        let mut suppliers = BTreeMap::<String, Vec<Pick>>::new();
        for unit in units {
            let lines = lines(unit.tuple)?;
            if lines.iter().all(|line| graph.contains(line)) {
                for line in lines {
                    let options = suppliers.entry(line).or_default();
                    options.extend(unit.matches.iter().map(|&m| (m, 0)));
                }
            }
        }
        let distinct: HashSet<_> = suppliers.into_values().collect();
        let seats = distinct.into_iter().map(|options| Seat {
            options,
            group: None,
        });
        Some(seats.collect())
    }

    fn row_seats(&self, units: &[Unit], target: &Target) -> Vec<Seat> {
        let chosen: HashMap<_, _> = target.iter().copied().collect();
        let mut by_tuple = BTreeMap::<usize, Vec<&Unit>>::new();
        for unit in units {
            by_tuple.entry(unit.tuple).or_default().push(unit);
        }
        let mut seats = Vec::new();
        for (tuple, units) in by_tuple {
            let Some(&count) = chosen.get(&tuple) else {
                continue;
            };
            if count == units.len() {
                seats.extend(units.iter().map(|unit| Seat {
                    options: unit.matches.iter().map(|&m| (m, 0)).collect(),
                    group: None,
                }));
                continue;
            }
            // Rank the cheap units first so that each place starts there.
            let mut ranked = units.clone();
            ranked.sort_by_cached_key(|unit| {
                let prices = unit.matches.iter().map(|&m| self.model.estimate(m));
                prices.min()
            });
            for place in 0..count {
                let last = ranked.len() - count + place;
                let options = (place..=last)
                    .flat_map(|rank| ranked[rank].matches.iter().map(move |&m| (m, rank)))
                    .collect();
                seats.push(Seat {
                    options,
                    group: Some((tuple, place)),
                });
            }
        }
        seats
    }

    fn answer(&self, units: &[Unit], target: &Target) -> Result<Answer> {
        let mut left: HashMap<_, _> = target.iter().copied().collect();
        let mut rows = Vec::new();
        for unit in units {
            if let Some(count) = left.get_mut(&unit.tuple).filter(|n| **n > 0) {
                *count -= 1;
                rows.push(self.model.matches[unit.matches[0]].row.clone());
            }
        }
        let size = self.request.max_result_size;
        let answer = self.model.plan.answer(&rows, None, size)?;
        self.model.plan.check_result(&answer, size)?;
        Ok(answer)
    }

    // Prove the target with one solution for each triple of a graph. Public
    // statements can take fewer bytes than hidden ones, so if that does not
    // fit, show a solution for each row as well.
    fn cover(&mut self, units: &[Unit], target: &Target) -> Result<Feasible<'a>> {
        let answer = self.answer(units, target)?;
        let Some(seats) = self.graph_seats(units, target) else {
            return self.fewest_views(&self.row_seats(units, target), target, &answer);
        };
        match self.fewest_views(&seats, target, &answer) {
            Err(Error::Capacity) => {
                self.fewest_views(&self.row_seats(units, target), target, &answer)
            }
            outcome => outcome,
        }
    }

    // Find the fewest views that fill the seats, then the smallest frame.
    fn fewest_views(
        &mut self,
        seats: &[Seat],
        target: &Target,
        answer: &Answer,
    ) -> Result<Feasible<'a>> {
        let mut error = None;
        for size in 1..=MAX_CREDENTIALS {
            let mut best: Option<(Cost, Feasible<'a>)> = None;
            for documents in self.document_sets(seats, size) {
                if self.exhausted() {
                    break;
                }
                let frame = self.frame(&documents);
                let limit = best.as_ref().map_or(UNBOUNDED, |(cost, _)| *cost) - frame;
                match self.witnesses(seats, target, answer, &documents, limit) {
                    Ok(Some((cost, candidate))) => best = Some((cost + frame, candidate)),
                    Ok(None) => (),
                    Err(e) => {
                        error = error.max_by_capacity(e);
                    }
                }
            }
            if let Some((_, candidate)) = best {
                return Ok(candidate);
            }
        }
        // More issuers than a presentation can hold is a matter of size.
        if error.is_none() && self.any_documents(seats) {
            error = Some(Error::Capacity);
        }
        Err(error.unwrap_or(Error::ResultNotProvable))
    }

    fn frame(&self, documents: &[usize]) -> Cost {
        let frames = documents.iter().map(|&d| self.model.documents[d].frame);
        frames.sum()
    }

    fn held(&self, documents: &[usize]) -> Vec<bool> {
        (0..self.model.slots.len())
            .map(|f| documents.iter().any(|&d| self.model.documents[d].holds[f]))
            .collect()
    }

    fn available(&mut self, seats: &[Seat], held: &[bool]) -> Option<Vec<Open>> {
        let mut open = Vec::with_capacity(seats.len());
        for (i, seat) in seats.iter().enumerate() {
            self.work += seat.options.len();
            let options: Vec<_> = seat
                .options
                .iter()
                .copied()
                .filter(|&(m, _)| self.model.matches[m].facts.iter().all(|&f| held[f]))
                .collect();
            if options.is_empty() {
                return None;
            }
            open.push((i, options));
        }
        Some(open)
    }

    // Sets of one document per issuer, of exactly this size, with a match for
    // each place. Branch on the documents that supply the first missing
    // statement of each option of the first unfilled place. A smaller set
    // that fills every place has already failed, so extend it as well.
    fn document_sets(&mut self, seats: &[Seat], size: usize) -> Vec<Vec<usize>> {
        let mut sets = Vec::new();
        self.extend_set(
            seats,
            &mut Vec::new(),
            &mut HashSet::new(),
            &mut |set| {
                if set.len() == size {
                    sets.push(set.to_vec());
                    return (false, sets.len() >= MAX_SETS);
                }
                (true, false)
            },
            size,
        );
        sets.sort_by_cached_key(|set| self.frame(set));
        sets
    }

    fn any_documents(&mut self, seats: &[Seat]) -> bool {
        let mut found = false;
        self.extend_set(
            seats,
            &mut Vec::new(),
            &mut HashSet::new(),
            &mut |_| {
                found = true;
                (false, true)
            },
            usize::MAX,
        );
        found
    }

    // Return true to stop. The visitor sees every set that fills the seats
    // and says whether to extend it and whether to stop.
    fn extend_set(
        &mut self,
        seats: &[Seat],
        set: &mut Vec<usize>,
        seen: &mut HashSet<Vec<usize>>,
        visit: &mut dyn FnMut(&[usize]) -> (bool, bool),
        size: usize,
    ) -> bool {
        let mut key = set.clone();
        key.sort_unstable();
        if self.exhausted() || seen.len() > 4 * MAX_SETS {
            return true;
        }
        if !seen.insert(key) {
            return false;
        }
        let held = self.held(set);
        let mut unfilled = None;
        for (i, seat) in seats.iter().enumerate() {
            let mut options = seat.options.iter();
            let filled =
                options.position(|&(m, _)| self.model.matches[m].facts.iter().all(|&f| held[f]));
            self.work += filled.unwrap_or(seat.options.len()) + 1;
            if filled.is_none() {
                unfilled = Some(i);
                break;
            }
        }
        let mut wanted = HashSet::new();
        match unfilled {
            Some(i) => {
                for &(m, _) in &seats[i].options {
                    let facts = &self.model.matches[m].facts;
                    wanted.extend(facts.iter().copied().find(|&f| !held[f]));
                }
            }
            None => {
                let (extend, stop) = visit(set);
                if !extend || stop {
                    return stop;
                }
                for &(m, _) in seats.iter().flat_map(|s| &s.options) {
                    let facts = &self.model.matches[m].facts;
                    wanted.extend(facts.iter().copied().filter(|&f| !held[f]));
                }
            }
        }
        if set.len() >= size {
            return false;
        }
        let documents = &self.model.documents;
        let next: Vec<_> = self
            .relevant
            .iter()
            .copied()
            .filter(|&d| {
                set.iter()
                    .all(|&s| documents[s].issuer != documents[d].issuer)
                    && wanted.iter().any(|&f| documents[d].holds[f])
            })
            .collect();
        for d in next {
            set.push(d);
            let stop = self.extend_set(seats, set, seen, visit, size);
            set.pop();
            if stop {
                return true;
            }
        }
        false
    }

    // The cheapest witnesses in these documents whose view reproduces the
    // answer. `None` means that nothing beats the limit.
    fn witnesses(
        &mut self,
        seats: &[Seat],
        target: &Target,
        answer: &Answer,
        documents: &[usize],
        limit: Cost,
    ) -> Result<Option<(Cost, Feasible<'a>)>> {
        let held = self.held(documents);
        let open = self
            .available(seats, &held)
            .ok_or(Error::ResultNotProvable)?;
        let mut excluded = Vec::new();
        while !self.exhausted() {
            let mut solver = Solver::new(&self.model, seats, documents, Goal::Smallest);
            solver.excluded = std::mem::take(&mut excluded);
            let found = solver.solve(open.clone(), limit);
            excluded = std::mem::take(&mut solver.excluded);
            self.work += solver.work;
            let Some((cost, picks)) = found else {
                return if limit < UNBOUNDED / 2 {
                    Ok(None)
                } else {
                    Err(Error::ResultNotProvable)
                };
            };
            let mut matches: Vec<_> = picks.into_iter().map(|(_, (m, _))| m).collect();
            matches.sort_unstable();
            matches.dedup();
            match self.check(&matches, target, answer, documents)? {
                Ok(candidate) => return Ok(Some((cost, candidate))),
                Err(more) => excluded.extend(more),
            }
        }
        Err(Error::ResultNotProvable)
    }

    // Build the view and evaluate the query as the verifier does. A failure
    // returns the combinations of positions that caused it.
    fn check(
        &mut self,
        matches: &[usize],
        target: &Target,
        answer: &Answer,
        documents: &[usize],
    ) -> Result<std::result::Result<Feasible<'a>, Vec<Vec<Need>>>> {
        let plan = self.model.plan;
        let rows: Vec<_> = matches
            .iter()
            .map(|&m| self.model.matches[m].row.clone())
            .collect();
        let mut ordered = documents.to_vec();
        ordered.sort_unstable();
        let credentials: Vec<_> = ordered
            .iter()
            .map(|&d| self.model.documents[d].credential)
            .collect();
        let assignments = providers(plan, &rows, &credentials);
        let counts: Vec<_> = assignments.iter().map(|(_, v)| v.len()).collect();
        let mut options = vec![0; assignments.len()];
        let mut remaining = MAX_SELECTIONS - 1;
        let mut failed = None;
        loop {
            self.checks += 1;
            let selected = assignments
                .iter()
                .zip(&options)
                .map(|((fact, available), &i)| (*fact, available[i]))
                .collect();
            let policy = self.holder.policy;
            let draft = Draft::new(self.request, plan, &credentials, &rows, selected, policy)?;
            if draft.check(self.request, plan, answer).is_ok() {
                let candidate = draft.measure(self.request, answer.clone(), self.holder)?;
                return Ok(Ok(candidate));
            }
            failed.get_or_insert(draft);
            if self.exhausted() || !advance(&mut options, &counts, &mut remaining) {
                break;
            }
        }
        let draft = failed.expect("at least one assignment");
        Ok(Err(self.obstacles(&draft, matches, target, answer)))
    }

    fn obstacles(
        &self,
        draft: &Draft<'_>,
        matches: &[usize],
        target: &Target,
        answer: &Answer,
    ) -> Vec<Vec<Need>> {
        let model = &self.model;
        let mut shown = HashMap::new();
        let mut chosen = HashMap::<Vec<Term>, Vec<&Match>>::new();
        for &m in matches {
            let m = &model.matches[m];
            shown.extend(m.needs.iter().copied());
            chosen.entry(model.plan.tuple(&m.row)).or_default().push(m);
        }
        let mut signed = HashMap::new();
        for (credential, graph) in draft.contributors.iter().zip(&draft.view) {
            for (fact, entry) in credential.facts.iter().zip(&graph.statements) {
                if let (Some(entry), Some(&id)) = (entry, model.facts.get(fact)) {
                    signed.insert(entry, id);
                }
            }
        }
        let graph: HashSet<_> = match answer {
            Answer::Construct { nquads } => nquads.lines().collect(),
            _ => HashSet::new(),
        };
        let counts: HashMap<_, _> = target
            .iter()
            .map(|&(t, count)| (&model.tuples[t], count))
            .collect();
        // Every need of a set of facts, as this view shows them. A root that
        // no row uses stays hidden in every view and excludes nothing.
        let needs = |facts: &HashSet<usize>| {
            let mut needs: Vec<Need> = facts
                .iter()
                .filter_map(|&f| shown.get_key_value(&model.slots[f]))
                .map(|(&slot, &mask)| (slot, mask))
                .collect();
            needs.sort_unstable();
            needs.dedup();
            needs
        };
        let mut found = Vec::new();
        let mut occurrences = HashMap::<Vec<Term>, Vec<HashSet<usize>>>::new();
        for row in model
            .plan
            .signed_rows(&draft.view, &draft.claims)
            .unwrap_or_default()
        {
            let facts: HashSet<_> = model
                .plan
                .origins(std::slice::from_ref(&row))
                .iter()
                .filter_map(|fact| signed.get(fact).copied())
                .collect();
            let tuple = model.plan.tuple(&row);
            let foreign = match model.plan.output(&tuple) {
                Some(lines) => lines.iter().any(|line| !graph.contains(line.as_str())),
                None => !counts.contains_key(&tuple),
            };
            if foreign || tuple.iter().any(Term::is_blank_node) {
                found.push(needs(&facts));
            } else {
                occurrences.entry(tuple).or_default().push(facts);
            }
        }
        for (tuple, rows) in &occurrences {
            let Some(own) = chosen.get(tuple).filter(|_| graph.is_empty()) else {
                continue;
            };
            if counts.get(tuple).is_some_and(|&count| rows.len() > count) {
                let own: Vec<HashSet<_>> = own
                    .iter()
                    .map(|m| m.facts.iter().copied().collect())
                    .collect();
                let all: HashSet<_> = own.iter().flatten().copied().collect();
                for row in rows.iter().filter(|row| !own.contains(row)) {
                    found.push(needs(&all.union(row).copied().collect()));
                }
            }
        }
        if found.is_empty() {
            // Equal tuples that the view cannot tell apart.
            let repeated = chosen.values().filter(|own| own.len() > 1).flatten();
            let facts = repeated.flat_map(|m| m.facts.iter().copied()).collect();
            found.push(needs(&facts));
        }
        found.retain(|needs| !needs.is_empty());
        if found.is_empty() {
            let mut all: Vec<_> = shown.into_iter().collect();
            all.sort_unstable();
            found.push(all);
        }
        found.sort_unstable();
        found.dedup();
        found
    }

    // With LIMIT, prove the first slice in projection order that fits.
    fn slice(
        mut self,
        units: &[Unit],
        limit: usize,
        wallet: &[&'a Credential],
        used: &HashSet<Fact>,
    ) -> Result<Feasible<'a>> {
        let first = self.admit(units, wallet, limit);
        let mut error = None;
        let mut tried = HashSet::new();
        if first.iter().map(|&(_, count)| count).sum::<usize>() == limit {
            match self.cover(units, &first) {
                Ok(candidate) => return Ok(candidate),
                Err(e) => error = Some(e),
            }
            tried.insert(first);
        }
        let mut available = Target::new();
        for unit in units {
            match available.last_mut() {
                Some((tuple, count)) if *tuple == unit.tuple => *count += 1,
                _ => available.push((unit.tuple, 1)),
            }
        }
        let found = self.fill(units, limit, Vec::new(), &available, &mut tried, &mut error);
        if let Some(candidate) = found {
            return Ok(candidate);
        }
        if self.exhausted() || tried.len() >= MAX_SELECTIONS {
            self.choices(wallet, used).1?;
        }
        Err(error.unwrap_or(Error::ResultNotProvable))
    }

    // Extend a partial slice with the remaining tuples in order. A tuple that
    // no documents can add now cannot be added to a longer slice either.
    fn fill(
        &mut self,
        units: &[Unit],
        left: usize,
        chosen: Target,
        available: &[(usize, usize)],
        tried: &mut HashSet<Target>,
        error: &mut Option<Error>,
    ) -> Option<Feasible<'a>> {
        if left == 0 {
            if !tried.insert(chosen.clone()) {
                return None;
            }
            return match self.cover(units, &chosen) {
                Ok(candidate) => Some(candidate),
                Err(e) => {
                    *error = error.max_by_capacity(e);
                    None
                }
            };
        }
        let with = |tuple: usize| {
            let mut next = chosen.clone();
            match next.last_mut() {
                Some((last, count)) if *last == tuple => *count += 1,
                _ => next.push((tuple, 1)),
            }
            next
        };
        let mut open = Vec::new();
        for &(tuple, count) in available {
            if self.supports(units, &with(tuple)) {
                open.push((tuple, count));
            }
        }
        let mut room: usize = open.iter().map(|&(_, count)| count).sum();
        for i in 0..open.len() {
            if room < left || self.exhausted() || tried.len() >= MAX_SELECTIONS {
                return None;
            }
            let (tuple, count) = open[i];
            let mut rest = open[i..].to_vec();
            rest[0].1 -= 1;
            let rest = &rest[usize::from(count == 1)..];
            let found = self.fill(units, left - 1, with(tuple), rest, tried, error);
            if found.is_some() {
                return found;
            }
            room -= count;
        }
        None
    }

    // Whether some documents hold compatible witnesses for these tuples and
    // leave room for them. The bound holds for every longer slice.
    fn supports(&mut self, units: &[Unit], target: &Target) -> bool {
        let seats = self.row_seats(units, target);
        let rows = target
            .iter()
            .flat_map(|&(t, count)| std::iter::repeat_n(self.model.tuples[t].clone(), count))
            .collect();
        let result = self.model.plan.partial(rows);
        let room = self
            .request
            .max_presentation_bytes
            .min((self.holder.budget)(&result));
        let Some(room) = room.checked_sub(empty_frame(self.request, result)) else {
            return false;
        };
        let room = Cost::try_from(room).map_or(UNBOUNDED, |room| {
            room.saturating_mul(BYTE).min(UNBOUNDED / 2)
        });
        let recent = std::mem::take(&mut self.recent);
        if !recent.is_empty() && self.supported_by(&seats, &recent, room) {
            self.recent = recent;
            return true;
        }
        for size in 1..=MAX_CREDENTIALS {
            for documents in self.document_sets(&seats, size) {
                if self.supported_by(&seats, &documents, room) {
                    self.recent = documents;
                    return true;
                }
            }
        }
        self.recent = recent;
        false
    }

    fn supported_by(&mut self, seats: &[Seat], documents: &[usize], room: Cost) -> bool {
        let held = self.held(documents);
        let Some(open) = self.available(seats, &held) else {
            return false;
        };
        let mut solver = Solver::new(&self.model, seats, documents, Goal::Within);
        let slots: HashSet<_> = (0..held.len())
            .filter(|&f| held[f])
            .map(|f| self.model.slots[f])
            .collect();
        let credit: Cost = slots.into_iter().map(|slot| solver.credit(slot)).sum();
        let limit = room - self.frame(documents) - credit;
        let found = solver.solve(open, limit).is_some();
        self.work += solver.work;
        found
    }
}

trait Prefer {
    fn max_by_capacity(&self, next: Error) -> Self;
}

impl Prefer for Option<Error> {
    // A result that exists but does not fit is a more useful refusal.
    fn max_by_capacity(&self, next: Error) -> Self {
        match (*self, next) {
            (Some(Error::Capacity), _) | (_, Error::Capacity) => Some(Error::Capacity),
            (old, next) => old.or(Some(next)),
        }
    }
}

// Everything in the frame except the views, signatures and range proofs. The
// separators of the last entries can only be missing from the real frame, so
// allow for them to keep this a lower bound.
fn empty_frame(request: &QueryRequest, result: Answer) -> usize {
    let empty = Presentation {
        profile: request.profile,
        request_digest: [0; 32],
        input_commitment: [0; 32],
        view: Vec::new(),
        result_kind: request.profile.declaration().result_kind,
        result,
        signatures: Vec::new(),
        ranges: Vec::new(),
        challenge: Scalar::ZERO,
    };
    encoded_len(&empty) - MAX_CREDENTIALS - 3
}

#[cfg(test)]
mod tests;
