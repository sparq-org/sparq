//! Finds the one variable mapping of a patch and makes its triples concrete.

use std::cell::OnceCell;
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::convert::Infallible;
use std::fmt;
use std::hash::Hash;
use std::ops::Range;

use oxrdf::{Term, TermRef, Triple};

use crate::{triple, N3Patch, PatTerm, PatTriple};

/// The target graph, as [`N3Patch::resolve`] reads it. It must not change meanwhile.
///
/// The search works on the graph's own numbers for its terms, so it copies no text.
pub trait GraphView {
    /// The graph's name for a term. Two are equal exactly when their terms are.
    type Id: Copy + Eq + Hash;
    /// Why a read failed.
    type Error;

    /// The id of `term`; `None` only when no triple of the graph has the term.
    fn id(&self, term: &Term) -> Option<Self::Id>;

    /// The term of an id this view gave out.
    ///
    /// # Panics
    ///
    /// [`Triples`] panics if `id` is outside its term table.
    fn term(&self, id: Self::Id) -> Term;

    /// The triples (subject, predicate, object) that fit `pattern`, each once. `None` fits any
    /// term.
    fn matches(
        &self,
        pattern: [Option<Self::Id>; 3],
    ) -> impl Iterator<Item = Result<[Self::Id; 3], Self::Error>> + '_;

    /// Estimate how many triples fit `pattern`. Return zero only if none fit.
    /// The search starts each connected group with its lowest estimate and
    /// then prefers fewer free positions. Estimates can affect the step budget.
    fn estimate(&self, pattern: [Option<Self::Id>; 3]) -> usize;

    /// Whether the graph has `triple`.
    fn contains(&self, triple: &Triple) -> Result<bool, Self::Error> {
        let ids = [
            self.id(&triple.subject.clone().into()),
            self.id(&triple.predicate.clone().into()),
            self.id(&triple.object),
        ];
        if ids.contains(&None) {
            return Ok(false);
        }
        let found = self.matches(ids).next().transpose()?;
        Ok(found.is_some())
    }
}

/// A [`GraphView`] over in-memory triples. Conditions build a search index on demand.
/// Checking deletes builds a membership set even without conditions.
pub struct Triples<'a> {
    triples: &'a [Triple],
    index: OnceCell<Index<'a>>,
    set: OnceCell<HashSet<&'a Triple>>,
}

impl<'a> Triples<'a> {
    /// A view of `triples`. One that is there twice counts once.
    pub fn new(triples: &'a [Triple]) -> Self {
        Self {
            triples,
            index: OnceCell::new(),
            set: OnceCell::new(),
        }
    }

    fn index(&self) -> &Index<'a> {
        self.index.get_or_init(|| Index::new(self.triples))
    }
}

/// The triples of a graph as numbers, sorted in three orders. Whichever positions of a pattern are
/// bound, they lead one of the orders, so its matches are one range of that order.
struct Index<'a> {
    rows: [Vec<[usize; 3]>; 3],
    terms: Vec<TermRef<'a>>,
    ids: HashMap<TermRef<'a>, usize>,
}

/// The position of a triple (subject, predicate, object) that each column of an order holds.
const ORDERS: [[usize; 3]; 3] = [[0, 1, 2], [1, 2, 0], [2, 0, 1]];

impl<'a> Index<'a> {
    fn new(graph: &'a [Triple]) -> Self {
        let mut terms = Vec::new();
        let mut ids = HashMap::new();
        let mut number = |term| {
            *ids.entry(term).or_insert_with(|| {
                terms.push(term);
                terms.len() - 1
            })
        };
        let triples: Vec<[usize; 3]> = graph
            .iter()
            .map(|t| {
                [
                    number(t.subject.as_ref().into()),
                    number(t.predicate.as_ref().into()),
                    number(t.object.as_ref()),
                ]
            })
            .collect();
        let rows = ORDERS.map(|order| {
            let mut rows: Vec<[usize; 3]> = triples.iter().map(|t| order.map(|at| t[at])).collect();
            rows.sort_unstable();
            rows.dedup();
            rows
        });
        Self { rows, terms, ids }
    }

    /// The order that `pattern`'s bound positions lead, and its rows that fit.
    fn fitting(&self, pattern: [Option<usize>; 3]) -> (usize, Range<usize>) {
        let bound = pattern.iter().flatten().count();
        let order = ORDERS
            .iter()
            .position(|order| order[..bound].iter().all(|&at| pattern[at].is_some()))
            .expect("some order leads with any set of positions");
        let key = ORDERS[order].map(|at| pattern[at].unwrap_or_default());
        let rows = &self.rows[order];
        let start = rows.partition_point(|row| row[..bound] < key[..bound]);
        let len = rows[start..].partition_point(|row| row[..bound] == key[..bound]);
        (order, start..start + len)
    }
}

impl GraphView for Triples<'_> {
    type Id = usize;
    type Error = Infallible;

    fn id(&self, term: &Term) -> Option<usize> {
        self.index().ids.get(&term.as_ref()).copied()
    }

    fn term(&self, id: usize) -> Term {
        self.index().terms[id].into_owned()
    }

    fn matches(
        &self,
        pattern: [Option<usize>; 3],
    ) -> impl Iterator<Item = Result<[usize; 3], Infallible>> + '_ {
        let index = self.index();
        let (order, rows) = index.fitting(pattern);
        rows.map(move |row| {
            let mut triple = [0; 3];
            for (at, id) in ORDERS[order].into_iter().zip(index.rows[order][row]) {
                triple[at] = id;
            }
            Ok(triple)
        })
    }

    fn estimate(&self, pattern: [Option<usize>; 3]) -> usize {
        self.index().fitting(pattern).1.len()
    }

    fn contains(&self, triple: &Triple) -> Result<bool, Infallible> {
        let set = self.set.get_or_init(|| self.triples.iter().collect());
        Ok(set.contains(triple))
    }
}

/// How much [`N3Patch::resolve`] may do. Matching a graph pattern takes exponential time in the
/// worst case, and one variable can put a long literal into any number of triples, so a server that
/// takes patches from others needs both limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// The steps the search may take. Each looks at one triple, or ends the matches of one
    /// condition.
    pub steps: usize,
    /// The bytes of text that variables may put into the deletes and inserts, all uses together.
    /// What the document spells out in full is not counted.
    pub copied_text: usize,
}

/// The concrete triples of a patch. Delete first, then insert.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Changes {
    /// Triples to remove. The graph has every one.
    pub deletes: Vec<Triple>,
    /// Triples to add.
    pub inserts: Vec<Triple>,
}

/// Why a valid patch does not fit the graph: the protocol's `409`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Conflict {
    /// No variable mapping meets the conditions.
    NoSolution,
    /// A connected group has multiple mappings and no group was shown to have none.
    /// The step limit may have interrupted a later group.
    MultipleSolutions,
    /// A triple to delete is not in the graph.
    MissingDelete,
}

impl fmt::Display for Conflict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NoSolution => "the solid:where clause has no solution against the target graph",
            Self::MultipleSolutions => {
                "the solid:where clause has multiple solutions; exactly one is required"
            }
            Self::MissingDelete => "a solid:deletes triple is not present in the resource",
        })
    }
}

impl std::error::Error for Conflict {}

/// Why [`N3Patch::resolve`] gave no changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolveError<E> {
    /// The patch does not fit the graph.
    Conflict(Conflict),
    /// A template variable is unbound or a substitution makes an invalid triple.
    Invalid(&'static str),
    /// One of the caller's [`Limits`] was reached first. The text says which.
    Limit(&'static str),
    /// The graph could not be read.
    Graph(E),
}

const TOO_MUCH_WORK: &str =
    "the solid:where clause takes too much work to match against the target graph";
const TOO_MUCH_TEXT: &str = "the patch copies too much text from the target graph";

impl N3Patch {
    /// The concrete deletes and inserts of this patch for `graph`: the conditions must have
    /// exactly one variable mapping, and the graph must have every triple to delete.
    ///
    /// Template order and duplicates are preserved.
    ///
    /// # Errors
    ///
    /// Returns a conflict for a missing delete or a failed uniqueness check, and
    /// propagates graph errors and invalid substitutions. Exceeding either limit
    /// returns [`ResolveError::Limit`] unless a previous group already had multiple
    /// mappings when the search ran out of steps (see [`Conflict::MultipleSolutions`]).
    pub fn resolve<G: GraphView + ?Sized>(
        &self,
        graph: &G,
        limits: Limits,
    ) -> Result<Changes, ResolveError<G::Error>> {
        let mapping = solve(&self.conditions, graph, limits.steps)?;
        let mut text = limits.copied_text;
        let changes = Changes {
            deletes: fill(&self.deletes, graph, &mapping, &mut text)?,
            inserts: fill(&self.inserts, graph, &mapping, &mut text)?,
        };
        for delete in &changes.deletes {
            if !graph.contains(delete).map_err(ResolveError::Graph)? {
                return Err(ResolveError::Conflict(Conflict::MissingDelete));
            }
        }
        Ok(changes)
    }
}

/// The term each variable of the conditions stands for, by its id: a term is only written out where
/// a template uses it.
type Mapping<'p, I> = HashMap<&'p PatTerm, I>;

/// The triples of a template. `text` is what is left of [`Limits::copied_text`].
fn fill<G: GraphView + ?Sized>(
    template: &[PatTriple],
    graph: &G,
    mapping: &Mapping<'_, G::Id>,
    text: &mut usize,
) -> Result<Vec<Triple>, ResolveError<G::Error>> {
    let mut value = |term: &PatTerm| match term {
        PatTerm::Term(t) => Ok(t.clone()),
        variable => {
            let id = mapping.get(variable).ok_or(ResolveError::Invalid(
                "a variable in a template was not bound by solid:where",
            ))?;
            let t = graph.term(*id);
            *text = text
                .checked_sub(term_text(t.as_ref()))
                .ok_or(ResolveError::Limit(TOO_MUCH_TEXT))?;
            Ok(t)
        }
    };
    template
        .iter()
        .map(|t| {
            let (s, p, o) = (value(&t.subject)?, value(&t.predicate)?, value(&t.object)?);
            triple(s, p, o).map_err(ResolveError::Invalid)
        })
        .collect()
}

/// The length of the text in `t`.
fn triple_text(t: &Triple) -> usize {
    term_text(t.subject.as_ref().into()) + t.predicate.as_str().len() + term_text(t.object.as_ref())
}

fn term_text(t: TermRef<'_>) -> usize {
    match t {
        TermRef::NamedNode(n) => n.as_str().len(),
        TermRef::BlankNode(b) => b.as_str().len(),
        TermRef::Literal(l) => {
            l.value().len() + l.datatype().as_str().len() + l.language().map_or(0, str::len)
        }
        TermRef::Triple(t) => triple_text(t),
    }
}

// --- the search --------------------------------------------------------------------------------

/// The only mapping of the variables of `conditions` under which every one of them is in `graph`.
///
/// What keeps the search short in practice: equal conditions count once, conditions that share no
/// variable are solved apart (their numbers of mappings multiply), each part starts from its
/// rarest condition and goes on to the most bound one, and a part's second mapping ends its search.
/// Nothing here recurses.
fn solve<'p, G: GraphView + ?Sized>(
    conditions: &'p [PatTriple],
    graph: &G,
    mut steps: usize,
) -> Result<Mapping<'p, G::Id>, ResolveError<G::Error>> {
    let none = || ResolveError::Conflict(Conflict::NoSolution);
    // The conditions in ids. A term the graph does not have fits nothing.
    let mut variables: HashMap<&PatTerm, usize> = HashMap::new();
    let mut slot = |term: &'p PatTerm| match term {
        PatTerm::Term(t) => graph.id(t).map(Slot::Term),
        variable => {
            let next = variables.len();
            Some(Slot::Var(*variables.entry(variable).or_insert(next)))
        }
    };
    let mut distinct = HashSet::new();
    let mut patterns = Vec::new();
    for condition in conditions {
        let [Some(s), Some(p), Some(o)] = condition.terms().map(&mut slot) else {
            return Err(none());
        };
        if distinct.insert([s, p, o]) {
            patterns.push([s, p, o]);
        }
    }

    let plan = Plan::new(patterns, variables.len(), graph);
    if plan.counts.contains(&0) {
        return Err(none());
    }
    let mut values = vec![None; variables.len()];
    let mut mapping = vec![None; variables.len()];
    let mut several = false;
    for part in plan.parts() {
        match search(&part, graph, &mut values, &mut mapping, &mut steps) {
            Ok(0) => return Err(none()),
            Ok(1) => {}
            Ok(_) => several = true,
            // None or several, whatever this part would have given: the patch is refused as both
            // are.
            Err(ResolveError::Limit(_)) if several => break,
            Err(e) => return Err(e),
        }
    }
    if several {
        return Err(ResolveError::Conflict(Conflict::MultipleSolutions));
    }
    Ok(variables
        .into_iter()
        .filter_map(|(name, v)| Some((name, mapping[v]?)))
        .collect())
}

/// A term of a condition: a term of the graph by its id, or a variable by its number.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Slot<I> {
    Term(I),
    Var(usize),
}

/// The matching of one condition, once the steps before it have bound their variables.
struct Step<I> {
    pattern: [Slot<I>; 3],
    /// Whether each position is bound by then.
    bound: [bool; 3],
}

impl<I: Copy + Eq> Step<I> {
    /// What to look for, given the variables bound before.
    fn lookup(&self, values: &[Option<I>]) -> [Option<I>; 3] {
        std::array::from_fn(|at| match self.pattern[at] {
            _ if !self.bound[at] => None,
            Slot::Term(id) => Some(id),
            Slot::Var(v) => values[v],
        })
    }

    /// Bind the variables this step meets first to the terms of `row`. False if one of them is
    /// there twice and the terms differ.
    fn bind(&self, row: [I; 3], values: &mut [Option<I>]) -> bool {
        for (at, id) in row
            .into_iter()
            .enumerate()
            .filter(|&(at, _)| !self.bound[at])
        {
            let Slot::Var(v) = self.pattern[at] else {
                continue;
            };
            let met = (0..at).any(|b| !self.bound[b] && self.pattern[b] == self.pattern[at]);
            if !met {
                values[v] = Some(id);
            } else if values[v] != Some(id) {
                return false;
            }
        }
        true
    }
}

/// The conditions, to be put into an order of matching.
struct Plan<I> {
    patterns: Vec<[Slot<I>; 3]>,
    /// About how many triples fit each condition on its own.
    counts: Vec<usize>,
    /// The conditions each variable is in.
    uses: Vec<Vec<usize>>,
}

impl<I: Copy + Eq + Hash> Plan<I> {
    fn new<G>(patterns: Vec<[Slot<I>; 3]>, variables: usize, graph: &G) -> Self
    where
        G: GraphView<Id = I> + ?Sized,
    {
        let mut uses = vec![Vec::new(); variables];
        let mut counts = Vec::with_capacity(patterns.len());
        for (i, pattern) in patterns.iter().enumerate() {
            counts.push(graph.estimate(pattern.map(|slot| match slot {
                Slot::Term(id) => Some(id),
                Slot::Var(_) => None,
            })));
            for (at, slot) in pattern.iter().enumerate() {
                if let Slot::Var(v) = *slot {
                    if !pattern[..at].contains(slot) {
                        uses[v].push(i);
                    }
                }
            }
        }
        Self {
            patterns,
            counts,
            uses,
        }
    }

    /// The steps of each part, the parts with the fewest first. Conditions that share a variable,
    /// directly or through others, are in one part.
    fn parts(&self) -> Vec<Vec<Step<I>>> {
        let mut rarest: Vec<usize> = (0..self.patterns.len()).collect();
        rarest.sort_by_key(|&i| self.counts[i]);
        let mut placed = vec![false; self.patterns.len()];
        let mut bound = vec![false; self.uses.len()];
        let is_bound = |bound: &[bool], slot| match slot {
            Slot::Term(_) => true,
            Slot::Var(v) => bound[v],
        };
        let mut parts = Vec::new();
        for start in rarest {
            // The next condition is the one with the fewest free slots, and of those the rarest.
            // One is queued again whenever a variable of it is bound, so its first entry is its
            // latest.
            let mut queue = BinaryHeap::from([Reverse((0, 0, start))]);
            let mut steps = Vec::new();
            while let Some(Reverse((_, _, next))) = queue.pop() {
                if std::mem::replace(&mut placed[next], true) {
                    continue;
                }
                let pattern = self.patterns[next];
                steps.push(Step {
                    pattern,
                    bound: pattern.map(|slot| is_bound(&bound, slot)),
                });
                for slot in pattern {
                    let Slot::Var(v) = slot else { continue };
                    if std::mem::replace(&mut bound[v], true) {
                        continue;
                    }
                    for &i in self.uses[v].iter().filter(|&&i| !placed[i]) {
                        let slots = self.patterns[i].iter();
                        let free = slots.filter(|&&slot| !is_bound(&bound, slot)).count();
                        queue.push(Reverse((free, self.counts[i], i)));
                    }
                }
            }
            if !steps.is_empty() {
                parts.push(steps);
            }
        }
        parts.sort_by_key(Vec::len);
        parts
    }
}

/// Count the mappings of one part, up to two, and put the first in `mapping`. `left` is what is
/// left of [`Limits::steps`].
fn search<G: GraphView + ?Sized>(
    steps: &[Step<G::Id>],
    graph: &G,
    values: &mut [Option<G::Id>],
    mapping: &mut [Option<G::Id>],
    left: &mut usize,
) -> Result<usize, ResolveError<G::Error>> {
    let mut found = 0;
    // The matches left to try for each of the steps taken.
    let mut open = vec![graph.matches(steps[0].lookup(values))];
    while let Some(rows) = open.last_mut() {
        *left = left
            .checked_sub(1)
            .ok_or(ResolveError::Limit(TOO_MUCH_WORK))?;
        let Some(row) = rows.next() else {
            open.pop();
            continue;
        };
        let row = row.map_err(ResolveError::Graph)?;
        if !steps[open.len() - 1].bind(row, values) {
            continue;
        }
        if let Some(next) = steps.get(open.len()) {
            open.push(graph.matches(next.lookup(values)));
            continue;
        }
        // The rows are distinct and so are the conditions, so each time here is another mapping.
        found += 1;
        if found == 2 {
            break;
        }
        for slot in steps.iter().flat_map(|step| step.pattern) {
            if let Slot::Var(v) = slot {
                mapping[v] = values[v];
            }
        }
    }
    Ok(found)
}
