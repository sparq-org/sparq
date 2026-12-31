//! The order in which the joins of a premise are matched.
//!
//! A premise is matched atom by atom, as written. That is slow when an atom shares no
//! variable with what is bound already (every row then meets every fact of its predicate),
//! or matches many facts per row, and a later atom would have left few rows. A semi-naive
//! round meets the first case in rules that look harmless: in
//! `{ ?x :next ?y . ?y :next ?z . ?z :mark ?w } => { ?x :mark ?w }` a new `:mark` fact binds
//! `?z`, and the first atom shares nothing with it.
//!
//! [`rest_of_run`] looks at the joins from one atom up to the next atom that is not a plain
//! join. When the first of them would try many facts, it matches the others first as long as
//! they try fewer, by exact counts from the posting lists. All of this together must try
//! fewer facts than the first atom alone would have. If it does not, the attempt is dropped
//! and the atom is matched as written, so a premise costs at most twice what it did.
//!
//! The rows are the same in either order: a plain join compares terms for equality only
//! ([`is_plain_join`]). They are returned in the order of the written premise, which is that of
//! the matched facts' positions, because the order of derived facts is visible (in the list
//! that `log:collectAllIn` binds, for one).

use super::equal_variables::{self, EqualVariable};
use super::unread::Unread;
use super::{
    atom_keys, is_atomic, is_join_atom, quantified_implication, relation, unbindable_var, unify,
    AtomProbes, Binding, BoundTerm, BwCtx, FactIndex, PredicateFacts, Premise, SharedFact,
    StoreRead, Term, MANY_FACTS,
};
use std::cell::OnceCell;

/// The least number of facts an atom must try before another order is looked for.
const MANY: usize = 64;

/// The run was refused by one of its limits, which is recorded there.
pub(super) struct Refused;

/// Rows with the place of each in the order of the written premise: the number of the row it
/// extends, then the position of the fact that each atom matched among its predicate's rows, or
/// 0 for an atom that matches at most one fact there ([`Joins::settled`]).
struct Rows {
    bindings: Vec<Binding>,
    places: Vec<usize>,
    /// Places per row.
    width: usize,
    /// All rows made on the way to these, and these.
    made: usize,
}

impl Rows {
    fn start(bindings: &[Binding], width: usize) -> Self {
        let mut places = vec![0; bindings.len() * width];
        for (row, place) in places.chunks_exact_mut(width).enumerate() {
            place[0] = row;
        }
        Rows {
            bindings: bindings.to_vec(),
            places,
            width,
            made: 0,
        }
    }

    fn in_written_order(self) -> Vec<Binding> {
        let place = |row: usize| &self.places[row * self.width..][..self.width];
        let mut order: Vec<usize> = (0..self.bindings.len()).collect();
        if order.is_sorted_by_key(|&row| place(row)) {
            return self.bindings;
        }
        order.sort_unstable_by_key(|&row| place(row));
        let mut bindings: Vec<_> = self.bindings.into_iter().map(Some).collect();
        order
            .into_iter()
            .filter_map(|row| bindings[row].take())
            .collect()
    }
}

/// Whether `atom` only compares terms for equality: a stored predicate with a variable or an
/// atomic term on both sides, that no backward rule can prove.
pub(super) fn is_plain_join(atom: &[Term; 3], bw: &BwCtx) -> bool {
    let end = |t: &Term| match t {
        Term::Var(v) => !unbindable_var(v),
        t => is_atomic(t),
    };
    matches!(atom[1], Term::Iri(_))
        && end(&atom[0])
        && end(&atom[2])
        && is_join_atom(atom)
        && !quantified_implication(atom)
        && relation(&atom[1]).store_read() == StoreRead::Joins
        && !bw
            .rules
            .iter()
            .flat_map(|r| &r.conclusion)
            .any(|c| match &c[1] {
                Term::Iri(p) => matches!(&atom[1], Term::Iri(q) if p == q),
                _ => true,
            })
}

/// For each atom of `premise`, the end of the run of plain joins that it belongs to.
fn runs(premise: &[[Term; 3]], bw: &BwCtx) -> Vec<usize> {
    let mut ends = vec![0; premise.len()];
    let mut end = premise.len();
    for (at, atom) in premise.iter().enumerate().rev() {
        if !is_plain_join(atom, bw) {
            end = at;
        }
        ends[at] = end;
    }
    ends
}

/// The end of the run of plain joins that atom `at` belongs to.
pub(super) fn end_of_run(plan: &Premise<'_>, at: usize, bw: &BwCtx) -> usize {
    plan.runs.get_or_init(|| runs(plan.atoms, bw))[at]
}

/// The positions of the fewest facts to search for the one with the known ends `s` and `o`.
/// `None` when that takes an index over more than `indexed` facts that is not built yet.
fn searched<'f>(
    pred: &'f PredicateFacts,
    s: &BoundTerm,
    o: &BoundTerm,
    indexed: usize,
) -> Option<&'f [usize]> {
    let mut least = pred.subjects.places_within(&pred.rows, s, indexed)?;
    if least.len() > MANY_FACTS {
        if let Some(places) = pred.objects.places_within(&pred.rows, o, indexed) {
            if places.len() < least.len() {
                least = places;
            }
        }
    }
    Some(least)
}

/// The joins of one premise over the current facts.
struct Joins<'a, 'r> {
    premise: &'a [[Term; 3]],
    /// The rows that the run extends.
    start: &'a [Binding],
    probes: &'a [AtomProbes],
    equal: &'a [EqualVariable],
    unread: Option<&'a Unread>,
    facts: &'a FactIndex,
    bw: &'a BwCtx<'r>,
    /// The first atom of the run. The atom `at` has place `at - first + 1` in a row.
    first: usize,
    /// For each atom of the run whether it is [`Self::settled`].
    settled: OnceCell<Vec<bool>>,
    /// The rows that the run may still make, if it counts them.
    rows_left: Option<usize>,
    counted: bool,
    /// The facts that an atom must try before another order is looked for.
    least: usize,
}

impl Joins<'_, '_> {
    /// Whether both ends of atom `at` are known when it is its turn in the written order. It
    /// matches at most one fact then, which has no place among others. Elsewhere the place of
    /// the matched fact counts, also when the other order matches the atom later.
    fn settled(&self, at: usize) -> bool {
        let run = &self.premise[self.first..];
        let known = |i: usize, t: &Term| match t {
            Term::Var(v) => {
                run[..i].iter().any(|atom| atom[0] == *t || atom[2] == *t)
                    || self.start.iter().all(|b| b.get(v).is_some())
            }
            _ => true,
        };
        self.settled.get_or_init(|| {
            let atoms = run.iter().enumerate();
            atoms
                .map(|(i, atom)| known(i, &atom[0]) && known(i, &atom[2]))
                .collect()
        })[at - self.first]
    }

    /// Whether the first atom makes as many rows from [`Self::start`] as it tries facts.
    fn first_matches_all(&self) -> bool {
        let atom = &self.premise[self.first];
        let known = |b: &Binding, t: &Term| match t {
            Term::Var(v) => b.get(v).is_some(),
            _ => true,
        };
        let pred = self.facts.p.get(&atom[1]);
        atom[0] != atom[2]
            && pred.is_some_and(|pred| !pred.has_non_atomic_terms)
            && !self
                .start
                .iter()
                .any(|b| known(b, &atom[0]) && known(b, &atom[2]))
    }

    /// Whether one match of atom `at` is enough for `row`.
    fn once(&self, at: usize, row: &Binding) -> bool {
        let atom = &self.premise[at];
        self.unread.is_some_and(|unread| unread.once(at, atom, row))
    }

    /// The facts that atom `at` tries for `rows`. `None` when there are `below` or more, or
    /// when finding out takes an index over more than `indexed` facts that is not built yet.
    fn cost(&self, at: usize, rows: &[Binding], below: usize, indexed: usize) -> Option<usize> {
        let pat = &self.premise[at];
        let Some(pred) = self.facts.p.get(&pat[1]) else {
            return Some(0);
        };
        let mut cost = 0usize;
        for b in rows {
            if !self.bw.truncated.tick(1) {
                return None;
            }
            let end = |i: usize| {
                let key = BoundTerm::operand(
                    &pat[i],
                    &self.probes[at].constants[i],
                    b,
                    &self.bw.truncated,
                )?;
                let known = key.term().is_ground();
                // A long term takes long to hash and counts against the limits.
                (!known || BoundTerm::fits_inline(key.term())).then_some((key, known))
            };
            let ((s, s_known), (o, o_known)) = (end(0)?, end(2)?);
            let places = |postings: Option<&[usize]>| postings.map(<[usize]>::len);
            let facts = match (s_known, o_known) {
                (true, true) if self.settled(at) => 1,
                (true, true) => places(searched(pred, &s, &o, indexed))?,
                (true, false) => places(pred.subjects.places_within(&pred.rows, &s, indexed))?,
                (false, true) => places(pred.objects.places_within(&pred.rows, &o, indexed))?,
                (false, false) => pred.rows.len(),
            };
            cost += if self.once(at, b) { facts.min(1) } else { facts };
            if cost >= below {
                return None;
            }
        }
        Some(cost)
    }

    /// Extend `rows` by the facts that match atom `at`. `None` when that makes more rows than
    /// the run may still produce.
    fn extend(&self, at: usize, rows: &Rows) -> Result<Option<Rows>, Refused> {
        let (pat, run) = (&self.premise[at], &self.bw.truncated);
        if !run.atom(pat, &rows.bindings, self.counted) {
            return Err(Refused);
        }
        let keys = atom_keys(pat);
        let mut next = Rows {
            bindings: Vec::new(),
            places: Vec::new(),
            ..*rows
        };
        for (b, places) in rows
            .bindings
            .iter()
            .zip(rows.places.chunks_exact(rows.width))
        {
            let operand =
                |i: usize| BoundTerm::operand(&pat[i], &self.probes[at].constants[i], b, run);
            let (Some(s), Some(o)) = (operand(0), operand(2)) else {
                continue;
            };
            let once = self.once(at, b);
            let mut found = false;
            let mut visit = |place: usize, fact: &SharedFact| {
                let units = 1 + b.len() / 4;
                if !(if self.counted {
                    run.search(units)
                } else {
                    run.tick(units)
                }) {
                    return false;
                }
                #[cfg(test)]
                super::tests::JOIN_CANDIDATES.with(|count| count.set(count.get() + 1));
                if let Some(row) = unify(pat, &keys, fact, b, run) {
                    found = once;
                    next.made += 1;
                    next.bindings.push(row);
                    next.places.extend_from_slice(places);
                    let slot = next.places.len() - next.width + 1 + at - self.first;
                    next.places[slot] = place;
                }
                !found && self.rows_left.is_none_or(|left| next.made <= left)
            };
            let known = s.term().is_ground() && o.term().is_ground();
            let all = if known && !self.settled(at) {
                let Some(pred) = self.facts.p.get(&pat[1]) else {
                    continue;
                };
                let places = searched(pred, &s, &o, 0)
                    .unwrap_or_else(|| pred.subjects.places(&pred.rows, &s));
                places.iter().all(|&i| visit(i, &pred.rows[i]))
            } else {
                self.facts.visit_places(&s, &pat[1], &o, |_, _| {}, visit)
            };
            if !all && !found {
                return if run.refusal().is_some() {
                    Err(Refused)
                } else {
                    Ok(None)
                };
            }
        }
        let run = self.first..self.first + rows.width - 1;
        equal_variables::bind(
            self.equal,
            run,
            self.premise,
            self.facts,
            &mut next.bindings,
        );
        Ok(Some(next))
    }

    /// The facts that `left[0]` tries for `rows`, when they are many enough to look for
    /// another order.
    fn many(&self, left: &[usize], rows: &[Binding]) -> Option<usize> {
        let cost = self.cost(left[0], rows, usize::MAX, usize::MAX)?;
        (left.len() > 1 && cost >= self.least.max(4 * left.len() * rows.len())).then_some(cost)
    }

    /// Match `left[0]`, which would try `written` facts now, after those of the others that try
    /// fewer. Returns the rows and the atoms still to match, or `None` when all of it is not
    /// less work than that.
    fn others_first(
        &self,
        left: &[usize],
        rows: &Rows,
        written: usize,
    ) -> Result<Option<(Rows, Vec<usize>)>, Refused> {
        let first = left[0];
        let (mut left, mut now, mut spent) = (left.to_vec(), None, 0);
        while left.contains(&first) {
            let rows = now.as_ref().unwrap_or(rows);
            spent += left.len() * rows.bindings.len();
            let mut best = None;
            let mut least = written.saturating_sub(spent);
            for (i, &at) in left.iter().enumerate() {
                if let Some(cost) = self.cost(at, &rows.bindings, least, written) {
                    (best, least) = (Some(i), cost);
                }
            }
            let Some(i) = best else { return Ok(None) };
            spent += least;
            let Some(next) = self.extend(left.remove(i), rows)? else {
                return Ok(None);
            };
            now = Some(next);
        }
        Ok(now.map(|rows| (rows, left)))
    }

    /// Match all of `left`, or return `None` when `left[0]` is to be matched as written.
    fn all(&self, mut left: Vec<usize>, width: usize) -> Result<Option<Rows>, Refused> {
        if self.rows_left.is_some() && !self.first_matches_all() {
            return Ok(None);
        }
        let Some(written) = self.many(&left, self.start) else {
            return Ok(None);
        };
        let start = Rows::start(self.start, width);
        let Some((mut rows, rest)) = self.others_first(&left, &start, written)? else {
            return Ok(None);
        };
        left = rest;
        loop {
            // A run that counts its rows makes no more of them than in the written order. That
            // makes `written` rows for the first atom, and the last rows are the same.
            let last = if left.is_empty() {
                rows.bindings.len()
            } else {
                0
            };
            if self.rows_left.is_some() && rows.made - last > written {
                return Ok(None);
            }
            if left.is_empty() || rows.bindings.is_empty() {
                return Ok(Some(rows));
            }
            if let Some(written) = self.many(&left, &rows.bindings) {
                if let Some(better) = self.others_first(&left, &rows, written)? {
                    (rows, left) = better;
                    continue;
                }
            }
            let Some(next) = self.extend(left.remove(0), &rows)? else {
                return Ok(None);
            };
            rows = next;
        }
    }
}

/// Match the joins of `plan` from atom `at` to the end of its run in a better order than the
/// written one. Returns their rows in the written order, and the atom to go on with; or `None`
/// when atom `at` is to be matched as written. The atom `skip` is matched already.
pub(super) fn rest_of_run(
    plan: &mut Premise<'_>,
    at: usize,
    skip: Option<usize>,
    rows: &[Binding],
    facts: &FactIndex,
    bw: &BwCtx,
    counted: bool,
) -> Result<Option<(Vec<Binding>, usize)>, Refused> {
    #[cfg(not(test))]
    let many = MANY;
    #[cfg(test)]
    let many = tests::LEAST.get();
    let premise = plan.atoms;
    let rows_left = bw.work.rows_left();
    // The rows of a premise with universals are pruned after each atom, and a nested search
    // under a limit counts the facts it tries.
    if plan.quantified.is_some()
        || (counted && rows_left.is_some())
        || at + 1 + usize::from(skip == Some(at + 1)) >= premise.len()
        || !facts.may_try(&premise[at], &rows[0], rows.len(), many)
    {
        return Ok(None);
    }
    let end = end_of_run(plan, at, bw);
    let left: Vec<usize> = (at..end).filter(|&i| Some(i) != skip).collect();
    if left.len() < 2 {
        return Ok(None);
    }
    if plan.probes.len() < end {
        plan.probes.resize_with(end, AtomProbes::default);
    }
    let joins = Joins {
        premise,
        start: rows,
        settled: OnceCell::new(),
        probes: &plan.probes,
        equal: plan.equal.get().filter(|_| !counted).map_or(&[], |equal| equal),
        unread: plan.unread(bw).filter(|_| !counted),
        facts,
        bw,
        first: at,
        rows_left,
        counted,
        least: many,
    };
    let Some(rows) = joins.all(left, 1 + end - at)? else {
        return Ok(None);
    };
    if !bw.work.charge(rows.made, &bw.truncated) {
        return Err(Refused);
    }
    Ok(Some((rows.in_written_order(), end)))
}

#[cfg(test)]
mod tests {
    use super::super::{
        reason_n3_terms, reason_n3_terms_with_limits, tests::JOIN_CANDIDATES, ClosureLimits,
        N3Closure, NegationCycles,
    };
    use super::MANY;
    use std::cell::Cell;
    use std::fmt::Write;

    thread_local! {
        /// [`MANY`], or `usize::MAX` for the written order.
        pub(super) static LEAST: Cell<usize> = const { Cell::new(MANY) };
    }

    const WRITTEN: usize = usize::MAX;

    const PREFIXES: &str = "@prefix : <urn:> . @prefix log: <http://www.w3.org/2000/10/swap/log#> .
        @prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> . ";

    /// Runs `run` with the least number of facts set to `least`. Also returns the facts that
    /// joins tried.
    fn with<T>(least: usize, run: impl FnOnce() -> T) -> (T, usize) {
        let before = (LEAST.replace(least), JOIN_CANDIDATES.get());
        let result = run();
        LEAST.set(before.0);
        (result, JOIN_CANDIDATES.get() - before.1)
    }

    fn close(least: usize, src: &str) -> (N3Closure, usize) {
        let src = format!("{PREFIXES}{src}");
        let (closure, tried) = with(least, || reason_n3_terms(&src, None));
        (closure.expect("closes"), tried)
    }

    /// The facts tried in the written order and now. Both orders derive the same facts in the
    /// same order.
    #[track_caller]
    fn tried(src: &str) -> (usize, usize) {
        let (old, written) = close(WRITTEN, src);
        let (new, now) = close(MANY, src);
        assert_eq!(new.derived, old.derived);
        assert_eq!(new.facts, old.facts);
        (written, now)
    }

    fn each(n: usize, fact: impl Fn(usize) -> String) -> String {
        (0..n).map(|i| fact(i) + " .\n").collect()
    }

    #[test]
    fn an_atom_that_shares_nothing_with_the_new_fact_waits_for_one_that_does() {
        let n = 200;
        let chain = each(n, |i| format!(":n{i} :next :n{}", i + 1));
        let rule = "{ ?x :next ?y . ?y :next ?z . ?z :mark ?w } => { ?x :mark ?w } .";
        let (written, now) = tried(&format!("{chain} :n{n} :mark :end . {rule}"));
        assert!(written > n * n / 4 && now < 10 * n, "{written} {now}");
    }

    #[test]
    fn a_product_waits_for_the_atoms_that_restrict_it() {
        let n = 100;
        let data = each(n, |i| format!(":s{i} a :T ; :r :s{}", (i * 7 + 1) % n))
            + &each(n / 10, |i| format!(":s{} :rare :yes", i * 10));
        let rule = "{ ?x a :T . ?y a :T . ?x :rare :yes . ?x :r ?y } => { ?x :new ?y } .";
        let (written, now) = tried(&format!("{data} {rule}"));
        assert!(written > n * n && now < 10 * n, "{written} {now}");
        // Every node has the same type, so the type alone leaves all of them.
        let rule = "{ ?x a ?t . ?y a ?t . ?x :r ?y } => { ?y :from ?x } .";
        let (written, now) = tried(&format!("{data} {rule}"));
        assert!(written > n * n && now < 10 * n, "{written} {now}");
    }

    #[test]
    fn a_known_fact_of_a_large_subject_is_looked_up() {
        let n = 100;
        let data = each(n, |i| format!(":hub :has :s{i} . :s{i} :in :hub"));
        // One fact is tried for each `:in`, and none where there is no such fact.
        for (object, rounds) in [("?x", 2), ("?h", 1)] {
            let rule = format!("{{ ?x :in ?h . ?h :has {object} }} => {{ ?x :ok ?h }} .");
            let (_, now) = tried(&format!("{data} {rule}"));
            // Debug builds match every rule once more at the end.
            assert!((rounds * n..=2 * rounds * n).contains(&now), "{now}");
        }
    }

    #[test]
    fn a_useless_attempt_at_most_doubles_the_work() {
        // Every order tries all pairs.
        let n = 100;
        let data = each(n, |i| format!(":s{i} :a :x . :t{i} :b :x"));
        let rule = "{ ?s :a ?x . ?t :b ?x . ?t :c ?u } => { ?s :ok ?u } .";
        let data = data + &each(n, |i| format!(":t{} :c :v{i}", i % 50));
        let (written, now) = tried(&format!("{data} {rule}"));
        assert!(written > n * n && now <= 2 * written, "{written} {now}");
    }

    /// Premises whose first atom must stay first.
    #[test]
    fn only_plain_joins_change_places() {
        let n = 100;
        let data =
            each(n, |i| format!(":s{i} a :T ; :r :s{}", (i * 7 + 1) % n)) + ":s0 :rare :yes .";
        for rules in [
            // A backward rule proves the predicate of the last atom.
            "{ ?x a :T . ?y a :T . ?x :back ?y } => { ?x :new ?y } . { ?x :back ?y } <= { ?x :rare :yes ; :r ?y } .",
            // The predicate of the last atom is a variable, or it has a list.
            "{ :s0 :rare ?q . ?x a :T . ?y a :T . ?x ?p ?y } => { ?x :new ?y } .",
            "{ ?x a :T . ?y a :T . ( ?x ) :r ( ?y ) } => { ?x :new ?y } .",
            // The parts of a list are not stored.
            ":q :list ( :s1 :s2 ) . { :q :list ?l . ?x a :T . ?y a :T . ?l rdf:first ?x } => { ?x :new ?y } .",
            // Every `:u` has to match.
            "{ @forAll :u . ?x a :T . ?y a :T . ?x :rare :yes . :u :rare :yes } => { ?x :new ?y } .",
            // A builtin ends the run.
            "{ ?x a :T . ?y a :T . ?x log:notEqualTo ?y . ?x :rare :yes } => { ?x :new ?y } .",
        ] {
            let (written, now) = tried(&format!("{data} {rules}"));
            assert!(written >= n * n);
            assert_eq!(written, now, "{rules}");
        }
    }

    #[test]
    fn long_terms_are_matched_as_written() {
        let n = 100;
        let long = "long ".repeat(200);
        let data =
            each(n, |i| format!(":s{i} a :T ; :text \"{long}{}\"", i % 10)) + ":s0 :rare :yes .";
        let rule = "{ :s0 :text ?t . ?x a :T . ?x :text ?t } => { ?x :new 1 } .";
        let (written, now) = tried(&format!("{data} {rule}"));
        assert!(written >= 2 * n);
        assert_eq!(written, now);
    }

    /// The first atom is matched last, when both of its ends are known. The rows are still
    /// in the order of its facts, which the names of the new nodes show.
    #[test]
    fn a_fact_that_is_looked_up_keeps_its_place() {
        let data = each(100, |i| format!(":hub :has :s{i}"))
            + &each(5, |i| format!(":s{} :rare :mark", 90 - 9 * i))
            + ":mark :of :hub .";
        let rule = "{ ?x :has ?y . ?y :rare ?z . ?z :of ?x } => { ?y :new [ :is ?x ] } .";
        let (written, now) = tried(&format!("{data} {rule}"));
        assert!(written >= 200 && now < written, "{written} {now}");
    }

    /// Small random numbers from a seed.
    struct Random(u64);

    impl Random {
        fn below(&mut self, n: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 20) as usize % n
        }

        fn end(&mut self, nodes: usize) -> String {
            match self.below(8) {
                0 => format!(":n{}", self.below(nodes)),
                _ => format!("?{}", ["x", "y", "z", "w"][self.below(4)]),
            }
        }

        /// Facts over a few predicates of very different sizes, and rules that join them.
        fn document(&mut self) -> String {
            let nodes = 4 + self.below(20);
            let mut src = String::new();
            // The last predicate has few subjects with many facts each.
            for (p, facts, subjects) in [(0, 3, nodes), (1, 12, nodes), (2, 40, nodes), (3, 60, 3)]
            {
                for _ in 0..facts {
                    let (s, o) = (self.below(subjects), self.below(nodes));
                    writeln!(src, ":n{s} :p{p} :n{o} .").expect("written");
                }
            }
            for _ in 0..1 + self.below(3) {
                let mut atoms: Vec<String> = (0..2 + self.below(3))
                    .map(|_| {
                        let (s, o) = (self.end(nodes), self.end(nodes));
                        format!("{s} :p{} {o}", self.below(5))
                    })
                    .collect();
                let vars: Vec<&str> = ["?x", "?y", "?z", "?w"]
                    .into_iter()
                    .filter(|v| atoms.iter().any(|a| a.contains(v)))
                    .chain([":n1"])
                    .collect();
                let (s, o) = (vars[self.below(vars.len())], vars[self.below(vars.len())]);
                let head = format!("{s} :p{} {o}", 2 + self.below(3));
                match self.below(6) {
                    0 => atoms.insert(self.below(3), format!("{s} log:notEqualTo {o}")),
                    1 => atoms.push(format!(
                        "( {s} {{ {} }} ?l ) log:collectAllIn ?scope",
                        atoms[0]
                    )),
                    _ => {}
                }
                let head = if atoms.last().is_some_and(|a| a.contains("?l")) {
                    format!("{o} :list ?l")
                } else if self.below(2) == 0 {
                    // The names of new nodes follow the order of the rows.
                    format!("{s} :new [ :of {o} ]")
                } else {
                    head
                };
                writeln!(src, "{{ {} }} => {{ {head} }} .", atoms.join(" . ")).expect("written");
            }
            src
        }
    }

    #[test]
    fn both_orders_derive_the_same_facts_in_the_same_order() {
        let mut other = 0;
        for seed in 1..=400 {
            let src = Random(seed * 0x9E37_79B9).document();
            let (old, written) = close(WRITTEN, &src);
            let (new, now) = close(1, &src);
            assert_eq!(new.derived, old.derived, "{src}");
            assert_eq!(new.facts, old.facts, "{src}");
            other += usize::from(now != written);
        }
        assert!(other > 100, "{other}");
    }

    /// Closes `src` when each round may make `rows` rows.
    fn close_within(least: usize, src: &str, rows: usize) -> (Result<N3Closure, String>, usize) {
        let limits = ClosureLimits {
            max_join_rows: rows,
            ..Default::default()
        };
        let src = format!("{PREFIXES}{src}");
        with(least, || {
            reason_n3_terms_with_limits(&src, None, None, NegationCycles::Reject, limits)
        })
    }

    /// The least number of rows per round that `src` needs.
    fn rows_needed(least: usize, src: &str) -> usize {
        let (mut refused, mut allowed) = (0, 1 << 20);
        while allowed - refused > 1 {
            let rows = (allowed + refused) / 2;
            match close_within(least, src, rows).0 {
                Ok(_) => allowed = rows,
                Err(error) => {
                    assert!(error.contains("max_join_rows"), "{error}");
                    refused = rows;
                }
            }
        }
        allowed
    }

    #[test]
    fn rows_are_counted_in_either_order() {
        let n = 100;
        let data = each(n, |i| format!(":s{i} a :T ; :r :s{}", (i * 7 + 1) % n))
            + &each(n / 10, |i| format!(":s{} :rare :yes", i * 10));
        let rule = "{ ?x a :T . ?y a :T . ?x :rare :yes . ?x :r ?y } => { ?x :new ?y } .";
        let src = format!("{data} {rule}");
        assert!(rows_needed(WRITTEN, &src) > n * n);
        // Ten rows for each atom, and ten firings.
        assert_eq!(rows_needed(MANY, &src), 50);
    }

    #[test]
    fn an_attempt_makes_no_more_rows_than_the_run_may() {
        let data = each(2000, |i| format!(":x{i} :first :y{i}"))
            + &each(500, |i| format!(":z{i} :second :y{i}"));
        let rule = "{ ?x :first ?y . ?z :second ?y } => { ?x :new ?z } .";
        let (closure, now) = close_within(MANY, &format!("{data} {rule}"), 20);
        assert!(closure.is_err());
        assert!(now < 100, "{now}");
    }

    /// Runs that need fewer rows in the written order than in the other.
    #[test]
    fn the_written_order_is_kept_where_a_limit_needs_it() {
        // The atom that tries the fewest facts multiplies the rows of the next one, and an
        // atom that nothing matches comes before it.
        let many = each(100, |i| format!(":x{} :one :y{i}", i.min(92)))
            + &each(100, |i| format!(":y{} :two :q{i}", 92 + i % 8))
            + &each(300, |i| format!(":other{i} :three :end"))
            + &each(5, |i| format!(":x92 :four :k{i}"));
        let rule = "{ ?x :one ?y . ?y :two ?q . ?q :three ?r . ?x :four ?k } => { ?x :new ?k } .";
        let many = format!("{many} {rule}");
        // Few facts of the first atom match it.
        let loops = each(200, |i| format!(":x{i} :loop :x{}", i + i / 5))
            + &each(40, |i| format!(":x{} :r :y{i}", 100 + i));
        let loops = format!("{loops} {{ ?x :loop ?x . ?x :r ?y }} => {{ ?x :new ?y }} .");
        for src in [many, loops] {
            // A second rule in the same round takes what the first one leaves.
            let copied = each(1000, |i| format!(":x{i} :copied :y{i}"));
            let src = format!("{src} {copied} {{ ?x :copied ?y }} => {{ ?x :copy ?y }} .");
            let rows = rows_needed(WRITTEN, &src);
            let (closure, _) = close_within(MANY, &src, rows);
            let expected = close(WRITTEN, &src).0;
            assert_eq!(closure.expect("allowed").derived, expected.derived);
        }
    }

    /// The body of a backward rule and that of a scoped builtin. Under a limit the first
    /// counts the facts it tries, which keeps the written order.
    #[test]
    fn bodies_inside_a_premise_change_too() {
        let n = 100;
        let data = each(n, |i| format!(":s{i} a :T ; :r :s{}", (i * 7 + 1) % n));
        let body = "{ ?x a :T . ?y a :T . ?x :rare :yes . ?x :r ?y }";
        let scoped = format!("{{ ( ?x {body} ?l ) log:collectAllIn ?s }} => {{ :all :are ?l }} .");
        let backward = format!(
            "{{ ?x :back ?y }} <= {body} . {{ :s0 :rare ?z . ?x :back ?y }} => {{ ?x :new ?y }} ."
        );
        for (rule, counted) in [(scoped, false), (backward, true)] {
            let src = format!("{data} :s0 :rare :yes . {rule}");
            let (written, now) = tried(&src);
            assert!(written > n * n && now < 10 * n, "{written} {now}");
            let within = |least| close_within(least, &src, 1 << 20).1;
            assert_eq!(within(MANY) == within(WRITTEN), counted);
        }
    }

    /// A run that ends within its limits in the written order does so in the other.
    #[test]
    fn no_limit_refuses_a_run_that_it_allowed() {
        let mut other = 0;
        for seed in 1..=150 {
            let src = Random(seed * 0x51_7CC1).document();
            let rows = rows_needed(WRITTEN, &src);
            let (old, written) = close_within(WRITTEN, &src, rows);
            let (new, now) = close_within(1, &src, rows);
            assert_eq!(new.expect("allowed").facts, old.expect("allowed").facts);
            other += usize::from(now != written);
        }
        assert!(other > 20, "{other}");
    }
}
