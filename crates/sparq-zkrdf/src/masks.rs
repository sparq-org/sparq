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
use std::collections::hash_map::Entry;

/// Steps of the solver in one call, and of the whole search in one proof.
const CALL_WORK: usize = 1 << 21;
const PROOF_WORK: usize = 1 << 25;
/// Options listed for the interchangeable places of one tuple.
const MAX_OPTIONS: usize = 1 << 20;
/// Masked views evaluated with the original query in one proof.
const MAX_CHECKS: usize = 512;
/// Equal rows compared pairwise after a failed check.
const MAX_PAIRED: usize = 128;
/// Document sets considered for one answer and one number of views.
const MAX_SETS: usize = 4096;

/// Encoded bytes scaled by `BYTE`, plus one for each statement shown. A view
/// holds at most 256 statements, so statements only break ties on bytes.
type Cost = i64;
const BYTE: Cost = 2048;
const UNBOUNDED: Cost = Cost::MAX / 4;

/// A signed position group with the bits of its visible terms.
type Need = (usize, usize);

/// Hidden positions that a match requires to be equal, with the range proofs
/// that it needs for their value. A position is three times its slot plus the
/// index of the term.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
struct Class {
    positions: Vec<usize>,
    ranges: Vec<usize>,
}

struct Match {
    row: Row,
    facts: Vec<usize>,
    needs: Vec<Need>,
    /// Only classes that link two positions or need a range proof.
    classes: Vec<Class>,
}

/// Part of a view that reproduces a wrong answer: visible and hidden terms,
/// equal placeholders, and range proofs for a position.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Barrier {
    needs: Vec<Need>,
    links: Vec<(usize, usize)>,
    claims: Vec<(usize, usize)>,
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
    /// Cost of one proof of each range.
    ranges: Vec<Cost>,
    /// Positions of each range in the bit vector of an aggregate.
    widths: Vec<usize>,
    /// Whether all range proofs share one aggregate, whose size grows with
    /// their total width.
    compact: bool,
    /// Representative of each position under the links of all matches. Two
    /// positions with different ones never share a placeholder.
    linkable: Vec<usize>,
    /// Whether a match needs a range proof in the set of this representative.
    ranged: Vec<bool>,
    documents: Vec<Document<'a>>,
}

fn root(parent: &[usize], mut i: usize) -> usize {
    while parent[i] != i {
        i = parent[i];
    }
    i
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
            ranges: Vec::new(),
            widths: Vec::new(),
            compact: request.profile == Profile::CompactMatches,
            linkable: Vec::new(),
            ranged: Vec::new(),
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
            let mut classes = BTreeMap::<usize, Class>::new();
            for (p, class) in local.classes.iter().enumerate() {
                if let Some(class) = class {
                    let class = classes.entry(*class).or_insert(Class {
                        positions: Vec::new(),
                        ranges: Vec::new(),
                    });
                    class.positions.push(3 * model.slots[ids[p / 3]] + p % 3);
                }
            }
            for (class, var, scope) in &local.ranges {
                let range = *ranges.entry((*scope, var.clone())).or_insert_with(|| {
                    let cost = plan.range_bytes(*scope, var) as Cost * BYTE;
                    model.ranges.push(cost);
                    let bounds = plan.bounds(*scope, var).expect("a range of the plan");
                    model.widths.push(crate::aggregate::width(bounds));
                    model.ranges.len() - 1
                });
                let class = classes.get_mut(class).expect("a hidden operand");
                class.ranges.push(range);
            }
            let mut classes: Vec<_> = classes.into_values().collect();
            for class in &mut classes {
                class.positions.sort_unstable();
                class.positions.dedup();
                class.ranges.sort_unstable();
            }
            classes.retain(|c| c.positions.len() > 1 || !c.ranges.is_empty());
            classes.sort_unstable();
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
                classes,
            });
        }
        model.link();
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

    fn link(&mut self) {
        let mut parent: Vec<_> = (0..3 * self.prices.len()).collect();
        for class in self.matches.iter().flat_map(|m| &m.classes) {
            for &p in &class.positions {
                let (a, b) = (root(&parent, class.positions[0]), root(&parent, p));
                parent[a.max(b)] = a.min(b);
            }
        }
        // The smaller index is the parent, so one pass flattens the trees.
        for i in 0..parent.len() {
            parent[i] = parent[parent[i]];
        }
        self.ranged = vec![false; parent.len()];
        for class in self.matches.iter().flat_map(|m| &m.classes) {
            self.ranged[parent[class.positions[0]]] |= !class.ranges.is_empty();
        }
        self.linkable = parent;
    }

    // A match that needs more than another one for the same place can only
    // cost more and conflict more. Keep it if an extra statement could shrink
    // the frame, or an extra link could join two range proofs. Put the rest in
    // a random order, which decides exact ties.
    fn prune(&self, matches: &mut Vec<usize>) {
        if matches.len() < 2 {
            return;
        }
        matches.sort_by_key(|&m| {
            let m = &self.matches[m];
            let links: usize = m.classes.iter().map(|c| c.positions.len()).sum();
            (m.needs.len(), links)
        });
        let mut seen = HashSet::new();
        matches.retain(|&m| {
            let m = &self.matches[m];
            let mut facts = m.facts.clone();
            facts.sort_unstable();
            seen.insert((facts, &m.needs, &m.classes))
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
        let within = |x: &Class, y: &Class| {
            x.positions
                .iter()
                .all(|p| y.positions.binary_search(p).is_ok())
        };
        a.needs.iter().all(|n| b.needs.binary_search(n).is_ok())
            && a.facts.iter().all(|f| b.facts.contains(f))
            && b.needs
                .iter()
                .filter(|n| a.needs.binary_search(n).is_err())
                .all(|&(slot, mask)| self.prices[slot][mask].is_some_and(|cost| cost >= 0))
            && a.classes.iter().all(|x| {
                b.classes
                    .iter()
                    .any(|y| within(x, y) && x.ranges.iter().all(|r| y.ranges.contains(r)))
            })
            && b.classes.iter().all(|y| {
                y.positions.len() == 1
                    || !self.ranged[self.linkable[y.positions[0]]]
                    || a.classes.iter().any(|x| within(y, x))
            })
    }

    // The part of an aggregate that does not belong to a single range. It
    // never decreases with the total width of the ranges.
    fn tail(&self, width: usize) -> Cost {
        match self.compact {
            true => crate::aggregate::tail_bytes(width) as Cost * BYTE,
            false => 0,
        }
    }

    // The cost of one more proof of a range after others of a total width.
    fn proof(&self, range: usize, width: usize) -> Cost {
        self.ranges[range] + self.tail(width + self.widths[range]) - self.tail(width)
    }

    // The two roots of one document have a price that depends on its issuer.
    fn estimate(&self, m: usize) -> Cost {
        let m = &self.matches[m];
        let statements = m.needs.iter();
        statements
            .map(|&(slot, mask)| self.prices[slot][mask].unwrap_or(0))
            .chain(
                m.classes
                    .iter()
                    .flat_map(|c| &c.ranges)
                    .map(|&r| self.ranges[r]),
            )
            .sum()
    }
}

/// A match with the rank of its unit.
type Pick = (usize, usize);

/// Places that need matches of different units. The options are sorted by the
/// rank of their unit, and cheap units come first.
struct Demand {
    options: Vec<Pick>,
    count: usize,
}

/// A place to fill. Interchangeable places take units of increasing rank. They
/// share the number of a group and count their places in it.
type Seat = Option<(usize, usize)>;

#[derive(Clone, Copy, PartialEq)]
enum Goal {
    /// Any compatible witnesses.
    Compatible,
    /// Any witnesses within the limit, counting the best case for every
    /// statement or link that a longer answer could still show.
    Within,
    /// The smallest frame.
    Smallest,
}

type Open = (usize, Vec<Pick>);
type Solution = (Cost, Vec<(usize, Pick)>);

struct Solver<'m> {
    model: &'m Model<'m>,
    seats: Vec<Seat>,
    goal: Goal,
    roots: HashMap<usize, Cost>,
    excluded: Vec<Barrier>,
    /// Sets of linkable positions in which links or ranges matter.
    relevant: Vec<bool>,
    shown: Vec<Option<usize>>,
    /// Links between hidden positions, as a forest.
    parent: Vec<usize>,
    size: Vec<usize>,
    /// Ranges proved for the value of each root.
    claims: Vec<Vec<usize>>,
    /// Proofs of a range in each set of linkable positions.
    proofs: HashMap<(usize, usize), Cost>,
    /// The total width of all proofs.
    proved: usize,
    ranks: HashMap<usize, Vec<(usize, usize)>>,
    /// The most different matches to choose, with those chosen so far.
    most: Option<usize>,
    taken: HashSet<usize>,
    trail: Vec<Step>,
    work: usize,
    /// Whether the search ended before it had tried every choice.
    stopped: bool,
}

enum Step {
    Slot(usize),
    Link { child: usize, added: usize },
    Claim(usize),
    Rank(usize),
    Take(usize),
}

#[derive(PartialEq, Eq, Hash)]
enum Shared {
    Slot(usize),
    Range(usize, usize),
    Links(usize),
    Group(usize),
    Matches,
    Proofs,
}

struct Use {
    first: usize,
    last: usize,
    seats: Cost,
    low: Cost,
}

impl<'m> Solver<'m> {
    fn new(model: &'m Model<'m>, seats: Vec<Seat>, documents: &[usize], goal: Goal) -> Self {
        let mut roots = HashMap::new();
        for (slot, cost) in documents.iter().filter_map(|&d| model.documents[d].root) {
            let entry = roots.entry(slot).or_insert(cost);
            *entry = cost.min(*entry);
        }
        let positions = model.linkable.len();
        Self {
            model,
            seats,
            goal,
            roots,
            excluded: Vec::new(),
            relevant: match goal {
                Goal::Compatible => vec![false; positions],
                _ => model.ranged.clone(),
            },
            shown: vec![None; model.prices.len()],
            // A longer answer could join any two linkable positions.
            parent: match goal {
                Goal::Within => model.linkable.clone(),
                _ => (0..positions).collect(),
            },
            size: vec![1; positions],
            claims: vec![Vec::new(); positions],
            proofs: HashMap::new(),
            proved: 0,
            ranks: HashMap::new(),
            most: None,
            taken: HashSet::new(),
            trail: Vec::new(),
            work: 0,
            stopped: false,
        }
    }

    fn exclude(&mut self, excluded: Vec<Barrier>) {
        for barrier in &excluded {
            let links = barrier.links.iter().chain(&barrier.claims);
            for &(position, _) in links {
                self.relevant[self.model.linkable[position]] = true;
            }
        }
        self.excluded = excluded;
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

    fn set_of(&self, class: &Class) -> usize {
        self.model.linkable[class.positions[0]]
    }

    // Classes that would add a relevant link or range proof.
    fn pending<'s>(&'s self, m: usize) -> impl Iterator<Item = &'m Class> + 's {
        let model = self.model;
        model.matches[m].classes.iter().filter(|class| {
            self.relevant[self.set_of(class)] && {
                let first = root(&self.parent, class.positions[0]);
                class.ranges.iter().any(|r| !self.claims[first].contains(r))
                    || class.positions[1..]
                        .iter()
                        .any(|&p| root(&self.parent, p) != first)
            }
        })
    }

    // Ranges without a proof in any position linkable to their operand.
    fn unproved(&self, m: usize) -> Vec<(usize, usize)> {
        let mut found = Vec::new();
        for class in self.pending(m) {
            let set = self.set_of(class);
            let ranges = class.ranges.iter().map(|&r| (r, set));
            found.extend(ranges.filter(|key| self.proofs.get(key).is_none_or(|&n| n == 0)));
        }
        found.sort_unstable();
        found.dedup();
        found
    }

    fn marginal(&mut self, m: usize) -> Cost {
        if self.pending(m).next().is_none() {
            return self.fresh(m).map(|need| self.price(need)).sum();
        }
        let mark = self.trail.len();
        let cost = self.show(m);
        self.undo(mark);
        cost
    }

    fn agrees(&self, m: usize) -> bool {
        let needs = &self.model.matches[m].needs;
        needs
            .iter()
            .all(|&(slot, mask)| self.shown[slot].is_none_or(|old| old == mask))
    }

    // Whether there is room for this match among those chosen.
    fn has_room(&self, m: usize) -> bool {
        self.most
            .is_none_or(|most| self.taken.len() < most || self.taken.contains(&m))
    }

    fn take(&mut self, m: usize) {
        if self.most.is_some() && self.taken.insert(m) {
            self.trail.push(Step::Take(m));
        }
    }

    fn fits(&self, seat: usize, (m, rank): Pick) -> bool {
        self.agrees(m)
            && self.has_room(m)
            && self.seats[seat].is_none_or(|(group, place)| {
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

    // Show the statements of a match with its links and range proofs. Linking
    // two operands of the same range leaves one of their proofs.
    fn show(&mut self, m: usize) -> Cost {
        let mut cost = 0;
        let model = self.model;
        for &need in &model.matches[m].needs {
            if self.shown[need.0].is_none() {
                cost += self.price(need);
                self.shown[need.0] = Some(need.1);
                self.trail.push(Step::Slot(need.0));
            }
        }
        for class in &model.matches[m].classes {
            let set = self.set_of(class);
            if !self.relevant[set] {
                continue;
            }
            let mut top = root(&self.parent, class.positions[0]);
            for &p in &class.positions[1..] {
                let other = root(&self.parent, p);
                if other == top {
                    continue;
                }
                let (child, next) = if self.size[other] > self.size[top] {
                    (top, other)
                } else {
                    (other, top)
                };
                top = next;
                self.parent[child] = top;
                self.size[top] += self.size[child];
                let mut added = 0;
                for i in 0..self.claims[child].len() {
                    let range = self.claims[child][i];
                    if self.claims[top].contains(&range) {
                        self.proved -= model.widths[range];
                        cost -= model.proof(range, self.proved);
                        *self.proofs.get_mut(&(range, set)).expect("two proofs") -= 1;
                    } else {
                        self.claims[top].push(range);
                        added += 1;
                    }
                }
                self.trail.push(Step::Link { child, added });
            }
            for &range in &class.ranges {
                if !self.claims[top].contains(&range) {
                    self.claims[top].push(range);
                    *self.proofs.entry((range, set)).or_default() += 1;
                    cost += model.proof(range, self.proved);
                    self.proved += model.widths[range];
                    self.trail.push(Step::Claim(top));
                }
            }
        }
        cost
    }

    fn assign(&mut self, seat: usize, (m, rank): Pick) -> Cost {
        let cost = self.show(m);
        self.take(m);
        if let Some((group, place)) = self.seats[seat] {
            self.ranks.entry(group).or_default().push((place, rank));
            self.trail.push(Step::Rank(group));
        }
        cost
    }

    fn undo(&mut self, mark: usize) {
        while self.trail.len() > mark {
            match self.trail.pop().expect("a step") {
                Step::Slot(slot) => self.shown[slot] = None,
                Step::Link { child, added } => {
                    let top = std::mem::replace(&mut self.parent[child], child);
                    self.size[top] -= self.size[child];
                    let kept = self.claims[top].len() - added;
                    self.claims[top].truncate(kept);
                    let set = self.model.linkable[child];
                    for range in &self.claims[child] {
                        if self.claims[top].contains(range) {
                            *self.proofs.get_mut(&(*range, set)).expect("a proof") += 1;
                            self.proved += self.model.widths[*range];
                        }
                    }
                }
                Step::Claim(top) => {
                    let range = self.claims[top].pop().expect("a range");
                    let set = self.model.linkable[top];
                    *self.proofs.get_mut(&(range, set)).expect("a proof") -= 1;
                    self.proved -= self.model.widths[range];
                }
                Step::Rank(group) => {
                    self.ranks.get_mut(&group).and_then(Vec::pop);
                }
                Step::Take(m) => {
                    self.taken.remove(&m);
                }
            }
        }
    }

    fn is_excluded(&mut self) -> bool {
        self.work += self.excluded.len();
        self.excluded.iter().any(|barrier| {
            let top = |p: usize| root(&self.parent, p);
            barrier
                .needs
                .iter()
                .all(|&(slot, mask)| self.shown[slot] == Some(mask))
                && barrier.links.iter().all(|&(a, b)| top(a) == top(b))
                && barrier
                    .claims
                    .iter()
                    .all(|&(p, range)| self.claims[top(p)].contains(&range))
        })
    }

    // Leave the options as they are. The caller restores the state.
    fn solve(&mut self, open: Vec<Open>, limit: Cost) -> Option<Solution> {
        let mark = self.trail.len();
        let found = self.solve_from(open, limit);
        self.undo(mark);
        found
    }

    // Whether this match could make some later choice cheaper.
    fn saves(&self, m: usize) -> bool {
        self.fresh(m).any(|need| self.price(need) < 0)
            || self
                .pending(m)
                .any(|c| c.positions.len() > 1 && self.model.ranged[self.set_of(c)])
    }

    // Nothing left to pay for one option, and no option that saves bytes. If
    // the number of matches is bounded, a new one could take needed room.
    fn free(&self, seat: usize, options: &[Pick]) -> Option<Pick> {
        if self.seats[seat].is_some()
            || (self.goal == Goal::Smallest && options.iter().any(|&(m, _)| self.saves(m)))
        {
            return None;
        }
        options.iter().copied().find(|&(m, _)| {
            self.fresh(m).next().is_none()
                && self.pending(m).next().is_none()
                && (self.most.is_none() || self.taken.contains(&m))
        })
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
                    self.stopped = true;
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

    // Places interact only through positions that both could show or link,
    // through the order of a group or through an excluded combination.
    fn split(&mut self, open: Vec<Open>) -> Vec<Part> {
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
        // At most one proof of each range can remain in a linkable set.
        let mut refunds = HashMap::<usize, Cost>::new();
        for (&(range, set), &proofs) in &self.proofs {
            if proofs > 1 {
                *refunds.entry(set).or_default() -= (proofs - 1) * self.model.ranges[range];
            }
        }
        let mut work = 0;
        for (i, (seat, options)) in open.iter().enumerate() {
            let mut add = |key: Shared, low: Cost| {
                work += 1;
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
            if let Some((group, _)) = self.seats[*seat] {
                add(Shared::Group(group), 0);
            }
            if self.most.is_some() {
                add(Shared::Matches, 0);
            }
            for &(m, _) in options {
                for need in self.fresh(m) {
                    add(Shared::Slot(need.0), self.price(need));
                }
                if self.goal == Goal::Smallest {
                    for class in self.pending(m) {
                        let set = self.set_of(class);
                        add(
                            Shared::Links(set),
                            refunds.get(&set).copied().unwrap_or_default(),
                        );
                    }
                }
                for (range, set) in self.unproved(m) {
                    add(Shared::Range(range, set), 0);
                }
                // Any place that adds or links proofs changes the tail of
                // the aggregate for all others.
                if self.model.compact && self.pending(m).next().is_some() {
                    add(Shared::Proofs, 0);
                }
            }
        }
        for barrier in &self.excluded {
            if barrier
                .needs
                .iter()
                .any(|&(slot, mask)| self.shown[slot].is_some_and(|old| old != mask))
            {
                continue;
            }
            let slots = barrier.needs.iter().map(|&(slot, _)| Shared::Slot(slot));
            let links = barrier.links.iter().chain(&barrier.claims);
            let links = links.map(|&(p, _)| Shared::Links(self.model.linkable[p]));
            let mut seats = slots.chain(links).filter_map(|key| uses.get(&key));
            if let Some(first) = seats.next() {
                seats.for_each(|other| join(first.first, other.first));
            }
        }
        // Split each cost evenly between the places that might need it. The
        // sum of the cheapest shares never exceeds the cost of an assignment.
        let share = |m: usize| {
            let statements = self
                .fresh(m)
                .map(|need| self.price(need).max(0) / uses[&Shared::Slot(need.0)].seats);
            let ranges = self.unproved(m).into_iter();
            let ranges = ranges.map(|(range, set)| {
                self.model.ranges[range] / uses[&Shared::Range(range, set)].seats
            });
            statements.chain(ranges).sum::<Cost>()
        };
        // The width of new proofs in units of one, shared the same way.
        const ONE: Cost = 1 << 32;
        let new = |m: usize| -> Cost {
            let ranges = self.unproved(m).into_iter();
            let widths = ranges.map(|(range, set)| {
                let seats = uses[&Shared::Range(range, set)].seats;
                ONE * self.model.widths[range] as Cost / seats
            });
            widths.sum()
        };
        let mut needed = 0;
        let mut parts = BTreeMap::<usize, Part>::new();
        let mut sorted = Vec::with_capacity(open.len());
        for (seat, options) in open {
            if self.model.compact {
                needed += options.iter().map(|p| new(p.0)).min().unwrap_or(0);
            }
            let mut ranked: Vec<_> = options.into_iter().map(|p| (share(p.0), p)).collect();
            ranked.sort_by_key(|&(cost, _)| cost);
            let low = ranked[0].0;
            let options = ranked.into_iter().map(|(_, pick)| pick).collect();
            sorted.push((low, (seat, options)));
        }
        // Links never join two ranges of different linkable sets, so every
        // range with a proof keeps one, and each new range adds one. The
        // tail grows with their total width, so it pays at least this.
        if let Some(proofs) = uses.get_mut(&Shared::Proofs) {
            let kept = self.proofs.iter().filter(|(_, &n)| n > 0);
            let kept: usize = kept.map(|(&(range, _), _)| self.model.widths[range]).sum();
            let least = kept + (needed / ONE) as usize;
            proofs.low = self.model.tail(least) - self.model.tail(self.proved);
        }
        for u in uses.values() {
            parts.entry(root(&mut parent, u.first)).or_default().low += u.low;
        }
        for (i, (low, open)) in sorted.into_iter().enumerate() {
            let part = parts.entry(root(&mut parent, i)).or_default();
            part.low += low;
            part.open.push(open);
        }
        self.work += work;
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
                self.stopped = true;
                break;
            }
        }
        best
    }

    // Fill the places one by one with the cheapest match left. This takes
    // little work, but it can miss a cheaper assignment or the only one.
    fn greedy(&mut self, open: &[Open], limit: Cost) -> Option<Solution> {
        // The places of a group have the same options but for the ranks at
        // both ends, so list each option once.
        let mut items = Vec::new();
        let mut left = HashMap::<usize, usize>::new();
        let mut ends = HashMap::<usize, usize>::new();
        for &(seat, ref options) in open {
            // Seats and groups have separate numbers.
            let key = self.seats[seat].map_or(2 * seat, |(group, _)| 2 * group + 1);
            *left.entry(key).or_default() += 1;
            let end = ends.entry(key).or_insert(usize::MAX);
            let new = options.iter().rev();
            items.extend(
                new.take_while(|&&(_, rank)| *end == usize::MAX || rank > *end)
                    .map(|&pick| (key, pick)),
            );
            *end = options.iter().map(|&(_, rank)| rank).max()?;
        }
        shuffle(&mut items);
        let mut touching = HashMap::<usize, Vec<usize>>::new();
        for (i, &(_, (m, _))) in items.iter().enumerate() {
            for &(slot, _) in &self.model.matches[m].needs {
                touching.entry(slot).or_default().push(i);
            }
        }
        // With a bounded number of matches, fill the single places first and
        // let a group reuse their matches.
        let bounded = self.most.is_some();
        let last = |key: usize| bounded && key % 2 == 1;
        let mark = self.trail.len();
        let mut heap = std::collections::BinaryHeap::new();
        for (i, &(_, (m, _))) in items.iter().enumerate() {
            let price = self.marginal(m);
            heap.push(std::cmp::Reverse((last(items[i].0), price, i)));
        }
        self.work += 2 * items.len();
        let mut chosen: HashMap<usize, Vec<Pick>> = HashMap::new();
        let mut taken = HashSet::new();
        let mut total = 0;
        let mut missing = open.len();
        while missing > 0 {
            let Some(std::cmp::Reverse((_, price, i))) = heap.pop() else {
                break;
            };
            let (key, (m, rank)) = items[i];
            self.work += 1;
            if left[&key] == 0
                || (key % 2 == 1 && taken.contains(&(key, rank)))
                || !self.agrees(m)
                || !self.has_room(m)
            {
                continue;
            }
            let step = self.trail.len();
            let cost = self.show(m);
            if cost > price {
                self.undo(step);
                heap.push(std::cmp::Reverse((last(key), cost, i)));
                continue;
            }
            if self.is_excluded() {
                self.undo(step);
                continue;
            }
            self.take(m);
            total += cost;
            missing -= 1;
            *left.get_mut(&key).expect("a counted place") -= 1;
            taken.insert((key, rank));
            chosen.entry(key).or_default().push((m, rank));
            // Statements shown now are free for the other matches.
            let shown: Vec<_> = self.trail[step..]
                .iter()
                .filter_map(|step| match step {
                    Step::Slot(slot) => touching.get(slot),
                    _ => None,
                })
                .flatten()
                .copied()
                .collect();
            for i in shown {
                let (key, (m, _)) = items[i];
                self.work += 1;
                if left[&key] > 0 && self.agrees(m) {
                    let price = self.marginal(m);
                    heap.push(std::cmp::Reverse((last(key), price, i)));
                }
            }
        }
        self.undo(mark);
        if missing > 0 || total >= limit {
            return None;
        }
        for picks in chosen.values_mut() {
            picks.sort_unstable_by_key(|&(_, rank)| std::cmp::Reverse(rank));
        }
        let picks = open.iter().map(|&(seat, _)| {
            let key = self.seats[seat].map_or(2 * seat, |(group, _)| 2 * group + 1);
            let picks = chosen.get_mut(&key).expect("a filled place");
            (seat, picks.pop().expect("a match for each place"))
        });
        Some((total, picks.collect()))
    }
}

#[derive(Default)]
struct Part {
    low: Cost,
    open: Vec<Open>,
}

/// Number of places for each tuple, in projection order.
type Target = Vec<(usize, usize)>;

/// The parts of a view that shows some matches.
struct Parts<'m> {
    model: &'m Model<'m>,
    shown: BTreeMap<usize, usize>,
    parent: Vec<usize>,
    /// Range proofs with one position of each operand.
    claims: Vec<(usize, usize)>,
}

impl<'m> Parts<'m> {
    fn new(model: &'m Model<'m>, matches: &[usize]) -> Self {
        let mut shown = BTreeMap::new();
        let mut parent: Vec<_> = (0..model.linkable.len()).collect();
        let mut claims = Vec::new();
        for m in matches.iter().map(|&m| &model.matches[m]) {
            shown.extend(m.needs.iter().copied());
            for class in &m.classes {
                for &p in &class.positions {
                    let (a, b) = (root(&parent, class.positions[0]), root(&parent, p));
                    parent[a.max(b)] = a.min(b);
                }
                claims.extend(class.ranges.iter().map(|&r| (class.positions[0], r)));
            }
        }
        Self {
            model,
            shown,
            parent,
            claims,
        }
    }

    // What the view shows of these facts, or of all. A root that no row uses
    // stays hidden in every view and excludes nothing.
    fn barrier(&self, facts: Option<&HashSet<usize>>) -> Barrier {
        let slots: Option<HashSet<_>> =
            facts.map(|facts| facts.iter().map(|&f| self.model.slots[f]).collect());
        let shown = self.shown.iter().map(|(&slot, &mask)| (slot, mask));
        let needs: Vec<_> = shown
            .filter(|(slot, _)| slots.as_ref().is_none_or(|slots| slots.contains(slot)))
            .collect();
        let mut first = HashMap::new();
        let mut links = Vec::new();
        for p in needs.iter().flat_map(|&(slot, _)| 3 * slot..3 * slot + 3) {
            match first.entry(root(&self.parent, p)) {
                Entry::Occupied(entry) => links.push((*entry.get(), p)),
                Entry::Vacant(entry) => {
                    entry.insert(p);
                }
            }
        }
        let claims = self.claims.iter();
        let mut claims: Vec<_> = claims
            .filter_map(|&(p, range)| Some((*first.get(&root(&self.parent, p))?, range)))
            .collect();
        claims.sort_unstable();
        claims.dedup();
        Barrier {
            needs,
            links,
            claims,
        }
    }
}

struct Search<'a, 'h> {
    request: &'a QueryRequest,
    holder: Holder<'h>,
    model: Model<'a>,
    /// Documents that can contribute, by the size of their frames.
    relevant: Vec<usize>,
    work: usize,
    checks: usize,
    /// Whether some alternatives were left out for their number.
    cut: bool,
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
    let mut search = Search {
        request,
        holder,
        model,
        relevant,
        work: 0,
        checks: 0,
        cut: false,
        recent: Vec::new(),
    };
    let found = match plan.limit {
        Some(limit) => search.slice(&units, limit, wallet, &used),
        None => search.select(units, wallet, &used),
    };
    found.map_err(|error| match error {
        // An incomplete search says nothing about the answer.
        Error::ResultNotProvable if search.cut || search.spent() => Error::Capacity,
        other => other,
    })
}

impl<'a> Search<'a, '_> {
    fn spent(&self) -> bool {
        self.work >= PROOF_WORK || self.checks >= MAX_CHECKS
    }

    // The last part of the allowance is for the quick choice of witnesses, so
    // that a long search for the best answer can still end with one.
    fn exhausted(&self) -> bool {
        self.work >= PROOF_WORK / 4 * 5 || self.checks >= MAX_CHECKS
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
        &mut self,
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
                if count == most || self.spent() {
                    break;
                }
                // Look for other witnesses with room for one more unit.
                target.push((tuple, count + 1));
                let demands = self.row_demands(units, &target);
                target.pop();
                let Some((seats, open_seats)) = self.available(&demands, &held) else {
                    break;
                };
                let mut solver = Solver::new(&self.model, seats, &[], Goal::Compatible);
                let found = solver.solve(open_seats, UNBOUNDED);
                self.work += solver.work;
                self.cut |= solver.stopped;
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
    fn graph_demands(&self, units: &[Unit], target: &Target) -> Option<Vec<Demand>> {
        let model = &self.model;
        let lines = |tuple: usize| model.plan.output(&model.tuples[tuple]);
        let mut graph = HashSet::new();
        for &(tuple, _) in target {
            graph.extend(lines(tuple)?);
        }
        let mut chosen = Vec::new();
        for unit in units {
            let lines = lines(unit.tuple)?;
            if lines.iter().all(|line| graph.contains(line)) {
                chosen.push((unit, lines));
            }
        }
        Some(Self::suppliers(&chosen))
    }

    // One place for each triple, without places that have the same options.
    fn suppliers(units: &[(&Unit, Vec<String>)]) -> Vec<Demand> {
        let mut suppliers = BTreeMap::<&String, Vec<Pick>>::new();
        for (unit, lines) in units {
            for line in lines {
                let options = suppliers.entry(line).or_default();
                options.extend(unit.matches.iter().map(|&m| (m, 0)));
            }
        }
        let distinct: HashSet<_> = suppliers.into_values().collect();
        let demand = |options| Demand { options, count: 1 };
        distinct.into_iter().map(demand).collect()
    }

    // The solutions of another slice can add up to the same graph. Take any
    // of them that add nothing else. Every solution adds its own fresh nodes,
    // so keep as many solutions with the same triples of such nodes.
    fn slice_demands(&self, units: &[Unit], target: &Target) -> Option<Vec<Demand>> {
        let plan = self.model.plan;
        plan.limit?;
        let parts = |tuple: usize| {
            let lines = plan.lines(&self.model.tuples[tuple])?;
            Some(lines.into_iter().partition(|line| has_blank_node(line)))
        };
        let mut wanted = BTreeMap::<Vec<String>, usize>::new();
        let mut graph = HashSet::new();
        for &(tuple, count) in target {
            let (fresh, shared): (_, Vec<_>) = parts(tuple)?;
            *wanted.entry(fresh).or_default() += count;
            graph.extend(shared);
        }
        let mut groups: BTreeMap<_, _> = wanted.keys().map(|fresh| (fresh, Vec::new())).collect();
        let mut chosen = Vec::new();
        for unit in units {
            let (fresh, shared): (_, Vec<_>) = parts(unit.tuple)?;
            if let Some(group) = groups.get_mut(&fresh) {
                if shared.iter().all(|line| graph.contains(line)) {
                    group.push(unit);
                    chosen.push((unit, shared));
                }
            }
        }
        // The slice always adds a triple that every solution adds.
        let mut rare = graph;
        rare.retain(|line| chosen.iter().any(|(_, lines)| !lines.contains(line)));
        for (_, lines) in &mut chosen {
            lines.retain(|line| rare.contains(line));
        }
        let mut demands = Self::suppliers(&chosen);
        demands.extend(groups.into_iter().map(|(fresh, units)| Demand {
            options: self.ranked(units.into_iter()),
            count: wanted[fresh],
        }));
        Some(demands)
    }

    // Rank the cheap units first so that each place starts there.
    fn ranked<'u>(&self, units: impl Iterator<Item = &'u Unit>) -> Vec<Pick> {
        let mut ranked: Vec<_> = units.collect();
        ranked.sort_by_cached_key(|unit| {
            let prices = unit.matches.iter().map(|&m| self.model.estimate(m));
            prices.min()
        });
        let ranked = ranked.into_iter().enumerate();
        ranked
            .flat_map(|(rank, unit)| unit.matches.iter().map(move |&m| (m, rank)))
            .collect()
    }

    fn row_demands(&self, units: &[Unit], target: &Target) -> Vec<Demand> {
        let chosen: HashMap<_, _> = target.iter().copied().collect();
        let mut demands = Vec::new();
        for units in units.chunk_by(|a, b| a.tuple == b.tuple) {
            let Some(&count) = chosen.get(&units[0].tuple) else {
                continue;
            };
            if count < units.len() {
                let options = self.ranked(units.iter());
                demands.push(Demand { options, count });
                continue;
            }
            demands.extend(units.iter().map(|unit| Demand {
                options: unit.matches.iter().map(|&m| (m, 0)).collect(),
                count: 1,
            }));
        }
        demands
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
        if let Some(demands) = self.graph_demands(units, target) {
            match self.fewest_views(&demands, Some(target), &answer, MAX_CREDENTIALS) {
                Err(Error::Capacity) => (),
                outcome => return outcome,
            }
        }
        let demands = self.row_demands(units, target);
        let own = self.fewest_views(&demands, Some(target), &answer, MAX_CREDENTIALS);
        let Some(demands) = self.slice_demands(units, target) else {
            return own;
        };
        let most = own.as_ref().map_or(MAX_CREDENTIALS, |own| own.view.len());
        match (own, self.fewest_views(&demands, None, &answer, most)) {
            (Ok(own), Ok(other)) if own.cost() <= other.cost() => Ok(own),
            (_, Ok(other)) => Ok(other),
            (own, Err(_)) => own,
        }
    }

    // Find the fewest views that fill the places, then the smallest frame. The
    // target is unknown if other solutions can take the place of its rows.
    fn fewest_views(
        &mut self,
        demands: &[Demand],
        target: Option<&Target>,
        answer: &Answer,
        most: usize,
    ) -> Result<Feasible<'a>> {
        let mut error = None;
        for size in 1..=most {
            let mut best: Option<(Cost, Feasible<'a>)> = None;
            for documents in self.document_sets(demands, size) {
                if self.exhausted() {
                    break;
                }
                let frame = self.frame(&documents);
                let limit = best.as_ref().map_or(UNBOUNDED, |(cost, _)| *cost) - frame;
                match self.witnesses(demands, target, answer, &documents, limit) {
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
        if error.is_none() && self.any_documents(demands) {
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

    fn is_held(&self, m: usize, held: &[bool]) -> bool {
        self.model.matches[m].facts.iter().all(|&f| held[f])
    }

    // The places to fill with their matches in the documents. Rank only the
    // units that have one.
    fn available(&mut self, demands: &[Demand], held: &[bool]) -> Option<(Vec<Seat>, Vec<Open>)> {
        let mut seats = Vec::new();
        let mut open: Vec<Open> = Vec::new();
        for (group, demand) in demands.iter().enumerate() {
            self.work += demand.options.len();
            let usable = demand.options.iter();
            let usable: Vec<_> = usable.filter(|&&(m, _)| self.is_held(m, held)).collect();
            let units: Vec<Vec<Pick>> = usable
                .chunk_by(|a, b| a.1 == b.1)
                .enumerate()
                .map(|(rank, unit)| unit.iter().map(|&&(m, _)| (m, rank)).collect())
                .collect();
            let spare = units.len().checked_sub(demand.count)?;
            if spare == 0 {
                for options in units {
                    open.push((seats.len(), options));
                    seats.push(None);
                }
                continue;
            }
            // Keep the cheapest units if there are too many combinations.
            let average = usable.len() / units.len();
            let most = MAX_OPTIONS / (demand.count * average);
            self.cut |= most < spare;
            for place in 0..demand.count {
                let options = &units[place..=place + spare.min(most)];
                self.work += options.len();
                open.push((seats.len(), options.concat()));
                seats.push((demand.count > 1).then_some((group, place)));
            }
        }
        Some((seats, open))
    }

    // Sets of one document per issuer, of exactly this size, with a match for
    // each place. Branch on the documents that supply the first missing
    // statement of each option of the first unfilled place. A smaller set
    // that fills every place has already failed, so extend it as well.
    fn document_sets(&mut self, demands: &[Demand], size: usize) -> Vec<Vec<usize>> {
        let mut sets = Vec::new();
        self.extend_set(
            demands,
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
        self.cut |= sets.len() >= MAX_SETS;
        sets.sort_by_cached_key(|set| self.frame(set));
        sets
    }

    fn any_documents(&mut self, demands: &[Demand]) -> bool {
        let mut found = false;
        self.extend_set(
            demands,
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

    // Return true to stop. The visitor sees every set that fills the places
    // and says whether to extend it and whether to stop.
    fn extend_set(
        &mut self,
        demands: &[Demand],
        set: &mut Vec<usize>,
        seen: &mut HashSet<Vec<usize>>,
        visit: &mut dyn FnMut(&[usize]) -> (bool, bool),
        size: usize,
    ) -> bool {
        let mut key = set.clone();
        key.sort_unstable();
        if self.exhausted() || seen.len() > 4 * MAX_SETS {
            self.cut = true;
            return true;
        }
        if !seen.insert(key) {
            return false;
        }
        let held = self.held(set);
        let mut unfilled = None;
        for (i, demand) in demands.iter().enumerate() {
            let mut units = 0;
            let mut last = None;
            for &(m, rank) in &demand.options {
                self.work += 1;
                if last != Some(rank) && self.is_held(m, &held) {
                    units += 1;
                    last = Some(rank);
                }
                if units == demand.count {
                    break;
                }
            }
            if units < demand.count {
                unfilled = Some(i);
                break;
            }
        }
        let mut wanted = HashSet::new();
        match unfilled {
            Some(i) => {
                for &(m, _) in &demands[i].options {
                    let facts = &self.model.matches[m].facts;
                    wanted.extend(facts.iter().copied().find(|&f| !held[f]));
                }
            }
            None => {
                let (extend, stop) = visit(set);
                if !extend || stop {
                    return stop;
                }
                for &(m, _) in demands.iter().flat_map(|d| &d.options) {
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
            let stop = self.extend_set(demands, set, seen, visit, size);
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
        demands: &[Demand],
        target: Option<&Target>,
        answer: &Answer,
        documents: &[usize],
        limit: Cost,
    ) -> Result<Option<(Cost, Feasible<'a>)>> {
        let held = self.held(documents);
        let (seats, open) = self
            .available(demands, &held)
            .ok_or(Error::ResultNotProvable)?;
        let mut excluded = Vec::new();
        while !self.exhausted() {
            let mut solver = Solver::new(&self.model, seats.clone(), documents, Goal::Smallest);
            solver.exclude(std::mem::take(&mut excluded));
            // The places of a graph and of its slice share their solutions.
            // Each match is one solution under a LIMIT.
            solver.most = self.model.plan.limit.filter(|_| target.is_none());
            let quick = solver.greedy(&open, limit);
            let found = if self.work < PROOF_WORK {
                let bound = quick.as_ref().map_or(limit, |(cost, _)| *cost);
                solver.solve(open.clone(), bound).or(quick)
            } else {
                quick
            };
            excluded = std::mem::take(&mut solver.excluded);
            self.work += solver.work;
            self.cut |= solver.stopped;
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
    // returns the parts of the view that caused it.
    fn check(
        &mut self,
        matches: &[usize],
        target: Option<&Target>,
        answer: &Answer,
        documents: &[usize],
    ) -> Result<std::result::Result<Feasible<'a>, Vec<Barrier>>> {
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
        let single = counts.iter().all(|&count| count == 1);
        Ok(Err(self.obstacles(&draft, matches, target, answer, single)))
    }

    // The slice of the view can change with every further solution if the
    // target is unknown. Exclude only views that contain this one then. If
    // another document could supply a statement, two rows that look the same
    // here might not do so there.
    fn obstacles(
        &self,
        draft: &Draft<'_>,
        matches: &[usize],
        target: Option<&Target>,
        answer: &Answer,
        single: bool,
    ) -> Vec<Barrier> {
        let model = &self.model;
        let parts = Parts::new(model, matches);
        let Some(target) = target else {
            return vec![parts.barrier(None)];
        };
        let mut chosen = HashMap::<Vec<Term>, Vec<&Match>>::new();
        for m in matches.iter().map(|&m| &model.matches[m]) {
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
        let mut found = Vec::new();
        let mut occurrences = HashMap::<Vec<Term>, Vec<(Row, HashSet<usize>)>>::new();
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
                found.push(parts.barrier(Some(&facts)));
            } else {
                occurrences.entry(tuple).or_default().push((row, facts));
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
                for (_, facts) in rows.iter().filter(|(_, facts)| !own.contains(facts)) {
                    found.push(parts.barrier(Some(&all.union(facts).copied().collect())));
                }
            }
        }
        if found.is_empty() && single {
            // Two equal tuples that the view cannot tell apart.
            for rows in occurrences.values().filter(|rows| rows.len() <= MAX_PAIRED) {
                for (i, (a, facts)) in rows.iter().enumerate() {
                    for (b, more) in &rows[..i] {
                        if !model.plan.can_distinguish([a, b], &draft.view) {
                            let pair = facts.union(more).copied().collect();
                            found.push(parts.barrier(Some(&pair)));
                        }
                    }
                }
            }
        }
        if found.is_empty() {
            // Equal tuples in general.
            let repeated = chosen.values().filter(|own| own.len() > 1).flatten();
            let facts = repeated.flat_map(|m| m.facts.iter().copied()).collect();
            found.push(parts.barrier(Some(&facts)));
        }
        found.retain(|barrier| !barrier.needs.is_empty());
        if found.is_empty() {
            found.push(parts.barrier(None));
        }
        found.sort_unstable();
        found.dedup();
        found
    }

    // With LIMIT, prove the first slice in projection order that fits.
    fn slice(
        &mut self,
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
        if self.spent() || tried.len() >= MAX_SELECTIONS {
            self.choices(wallet, used).1?;
            self.cut = true;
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
            if room < left || self.spent() || tried.len() >= MAX_SELECTIONS {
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
        let demands = self.row_demands(units, target);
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
        if !recent.is_empty() && self.supported_by(&demands, &recent, room) {
            self.recent = recent;
            return true;
        }
        for size in 1..=MAX_CREDENTIALS {
            for documents in self.document_sets(&demands, size) {
                if self.spent() {
                    break;
                }
                if self.supported_by(&demands, &documents, room) {
                    self.recent = documents;
                    return true;
                }
            }
        }
        self.recent = recent;
        false
    }

    fn supported_by(&mut self, demands: &[Demand], documents: &[usize], room: Cost) -> bool {
        let held = self.held(documents);
        let Some((seats, open)) = self.available(demands, &held) else {
            return false;
        };
        let mut solver = Solver::new(&self.model, seats, documents, Goal::Within);
        let slots: HashSet<_> = (0..held.len())
            .filter(|&f| held[f])
            .map(|f| self.model.slots[f])
            .collect();
        let credit: Cost = slots.into_iter().map(|slot| solver.credit(slot)).sum();
        let limit = room - self.frame(documents) - credit;
        let found = solver.greedy(&open, limit).is_some() || solver.solve(open, limit).is_some();
        self.work += solver.work;
        self.cut |= solver.stopped;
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

// Whether a node of an N-Triples line is blank.
fn has_blank_node(line: &str) -> bool {
    let mut terms = line.splitn(3, ' ');
    terms.any(|term| term.starts_with("_:"))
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
        range_proof: None,
        challenge: curve::ZERO,
    };
    encoded_len(&empty) - MAX_CREDENTIALS - 3
}

#[cfg(test)]
pub(crate) mod tests;
