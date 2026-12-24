//! Finds the one variable mapping of a patch and makes its triples concrete.

use std::collections::{HashMap, HashSet};
use std::convert::Infallible;
use std::fmt;
use std::hash::BuildHasher;

use oxrdf::{NamedOrBlankNode, Term, Triple};

use crate::{triple, N3Patch, PatTerm, PatTriple};

/// What to look for in a graph: `None` fits any term.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TriplePattern {
    /// The subject.
    pub subject: Option<Term>,
    /// The predicate.
    pub predicate: Option<Term>,
    /// The object.
    pub object: Option<Term>,
}

/// The target graph, as [`N3Patch::resolve`] reads it. It must not change meanwhile.
pub trait GraphView {
    /// Why a read failed.
    type Error;

    /// The triples that fit `pattern`, each once, with a `None` for every other triple the view
    /// looks at on the way, so that [`N3Patch::resolve`] can count the work. A term in a
    /// position RDF does not allow it in fits nothing.
    fn matches(
        &self,
        pattern: TriplePattern,
    ) -> impl Iterator<Item = Result<Option<Triple>, Self::Error>> + '_;

    /// About how many triples fit `pattern`. Conditions with fewer are tried first, so a wrong
    /// answer costs time, never a wrong result.
    fn estimate(&self, pattern: &TriplePattern) -> usize;
}

/// A set of triples in memory. Every pattern with an open position reads the whole set.
impl<S: BuildHasher> GraphView for HashSet<&Triple, S> {
    type Error = Infallible;

    fn matches(
        &self,
        pattern: TriplePattern,
    ) -> impl Iterator<Item = Result<Option<Triple>, Infallible>> + '_ {
        let (one, scan) = match pattern {
            TriplePattern {
                subject: Some(s),
                predicate: Some(p),
                object: Some(o),
            } => {
                let one = triple(s, p, o).ok().and_then(|t| self.get(&t).copied());
                (one, None)
            }
            open => (None, Some(open)),
        };
        let scan = scan.into_iter().flat_map(|p| {
            self.iter().map(move |&t| {
                let fits = p.object.as_ref().is_none_or(|o| *o == t.object)
                    && p.predicate
                        .as_ref()
                        .is_none_or(|p| matches!(p, Term::NamedNode(n) if *n == t.predicate))
                    && p.subject.as_ref().is_none_or(|s| match (s, &t.subject) {
                        (Term::NamedNode(s), NamedOrBlankNode::NamedNode(n)) => s == n,
                        (Term::BlankNode(s), NamedOrBlankNode::BlankNode(b)) => s == b,
                        _ => false,
                    });
                fits.then_some(t)
            })
        });
        one.map(Some)
            .into_iter()
            .chain(scan)
            .map(|t| Ok(t.cloned()))
    }

    fn estimate(&self, pattern: &TriplePattern) -> usize {
        // Nothing is indexed: more open positions, more matches.
        [&pattern.subject, &pattern.predicate, &pattern.object]
            .iter()
            .filter(|t| t.is_none())
            .count()
    }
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
    /// More than one does.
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
    /// The mapping makes something that is not a triple, such as a literal subject.
    Invalid(&'static str),
    /// The caller's limit on the work was reached first.
    TooMuchWork,
    /// The graph could not be read.
    Graph(E),
}

type Bindings = Vec<Option<Term>>;

/// A pattern position with its variable, if it is one, numbered.
enum Slot<'p> {
    Fixed(&'p Term),
    Variable(usize),
}

impl Slot<'_> {
    fn get(&self, bindings: &Bindings) -> Option<Term> {
        match self {
            Slot::Fixed(t) => Some((*t).clone()),
            Slot::Variable(i) => bindings[*i].clone(),
        }
    }
}

struct Slots<'p>(HashMap<&'p PatTerm, usize>);

impl<'p> Slots<'p> {
    /// The positions of a condition, numbering each new variable.
    fn number(&mut self, pattern: &'p PatTriple) -> [Slot<'p>; 3] {
        pattern.terms().map(|term| match term {
            PatTerm::Term(t) => Slot::Fixed(t),
            variable => {
                let next = self.0.len();
                Slot::Variable(*self.0.entry(variable).or_insert(next))
            }
        })
    }

    fn instantiate(
        &self,
        template: &PatTriple,
        bindings: &Bindings,
    ) -> Result<Triple, &'static str> {
        let value = |term: &PatTerm| match term {
            PatTerm::Term(t) => Ok(t.clone()),
            variable => self
                .0
                .get(variable)
                .and_then(|i| bindings[*i].clone())
                .ok_or("a variable in a template was not bound by solid:where"),
        };
        let [subject, predicate, object] = template.terms().map(value);
        triple(subject?, predicate?, object?)
    }
}

fn pattern<E>(
    slots: &[Slot<'_>; 3],
    bindings: &Bindings,
    steps: &mut Steps,
) -> Result<TriplePattern, ResolveError<E>> {
    let terms = slots.each_ref().map(|s| s.get(bindings));
    steps.take(terms.iter().flatten().map(term_len).sum())?;
    let [subject, predicate, object] = terms;
    Ok(TriplePattern {
        subject,
        predicate,
        object,
    })
}

impl N3Patch {
    /// The concrete deletes and inserts of this patch for `graph`: the conditions must have
    /// exactly one variable mapping, and the graph must have every triple to delete.
    ///
    /// Joining the conditions can take time exponential in their number, and filling many templates
    /// from one long literal can take much memory, so a server that takes patches from others needs
    /// a limit. Both together may take `max_steps` steps: one for each triple or condition looked
    /// at and each triple filled in, and more for long terms. What the document spells out in full
    /// is not counted.
    pub fn resolve<G: GraphView + ?Sized>(
        &self,
        graph: &G,
        max_steps: usize,
    ) -> Result<Changes, ResolveError<G::Error>> {
        let mut steps = Steps(max_steps);
        let mut slots = Slots(HashMap::new());
        let conditions: Vec<_> = self.conditions.iter().map(|c| slots.number(c)).collect();
        let bindings = solve(&conditions, slots.0.len(), graph, &mut steps)?;
        let mut concrete = |template: &[PatTriple]| -> Result<Vec<_>, _> {
            let fill = |pattern: &PatTriple| {
                let t = slots
                    .instantiate(pattern, &bindings)
                    .map_err(ResolveError::Invalid)?;
                if !pattern
                    .terms()
                    .iter()
                    .all(|t| matches!(t, PatTerm::Term(_)))
                {
                    steps.take(triple_len(&t))?;
                }
                Ok(t)
            };
            template.iter().map(fill).collect()
        };
        let changes = Changes {
            deletes: concrete(&self.deletes)?,
            inserts: concrete(&self.inserts)?,
        };
        for delete in &changes.deletes {
            let whole = TriplePattern {
                subject: Some(delete.subject.clone().into()),
                predicate: Some(delete.predicate.clone().into()),
                object: Some(delete.object.clone()),
            };
            let found = graph.matches(whole).find_map(Result::transpose);
            if found.transpose().map_err(ResolveError::Graph)?.is_none() {
                return Err(ResolveError::Conflict(Conflict::MissingDelete));
            }
        }
        Ok(changes)
    }
}

/// How much more work may be done.
struct Steps(usize);

/// This much text to copy is one more step.
const BYTES_PER_STEP: usize = 64;

impl Steps {
    fn take<E>(&mut self, copied: usize) -> Result<(), ResolveError<E>> {
        let cost = 1 + copied / BYTES_PER_STEP;
        self.0 = self.0.checked_sub(cost).ok_or(ResolveError::TooMuchWork)?;
        Ok(())
    }

    /// The next triple that fits.
    fn next<E>(
        &mut self,
        matches: &mut impl Iterator<Item = Result<Option<Triple>, E>>,
    ) -> Result<Option<Triple>, ResolveError<E>> {
        for looked_at in matches {
            let fits = looked_at.map_err(ResolveError::Graph)?;
            self.take(fits.as_ref().map_or(0, triple_len))?;
            if fits.is_some() {
                return Ok(fits);
            }
        }
        Ok(None)
    }
}

fn triple_len(t: &Triple) -> usize {
    let subject = match &t.subject {
        NamedOrBlankNode::NamedNode(n) => n.as_str().len(),
        NamedOrBlankNode::BlankNode(b) => b.as_str().len(),
    };
    subject + t.predicate.as_str().len() + term_len(&t.object)
}

fn term_len(term: &Term) -> usize {
    match term {
        Term::NamedNode(n) => n.as_str().len(),
        Term::BlankNode(b) => b.as_str().len(),
        Term::Literal(l) => l.value().len(),
        Term::Triple(t) => triple_len(t),
    }
}

/// How many of the conditions still open are compared to pick the next one. It bounds that choice
/// for a patch with very many conditions; ordinary patches have a handful.
const LOOKAHEAD: usize = 16;

/// The bindings of the only solution of `conditions`: a backtracking join that takes the condition
/// with the fewest matches next and stops at a second solution. The search state is on the heap,
/// one entry a condition.
fn solve<G: GraphView + ?Sized>(
    conditions: &[[Slot<'_>; 3]],
    variables: usize,
    graph: &G,
    steps: &mut Steps,
) -> Result<Bindings, ResolveError<G::Error>> {
    let mut bindings: Bindings = vec![None; variables];
    if conditions.is_empty() {
        return Ok(bindings);
    }
    // `order[..stack.len()]` are the conditions the stack holds matches of; the rest are open.
    let mut order: Vec<usize> = (0..conditions.len()).collect();
    // The variables in the order they were bound, to undo.
    let mut bound: Vec<usize> = Vec::new();
    let mut found: Option<Bindings> = None;

    let open = |order: &mut [usize], depth: usize, bindings: &Bindings, steps: &mut Steps| {
        let mut best = (depth, pattern(&conditions[order[depth]], bindings, steps)?);
        if order.len() - depth > 1 {
            let mut fewest = graph.estimate(&best.1);
            let window = order.len().min(depth + LOOKAHEAD);
            for (i, &condition) in order[..window].iter().enumerate().skip(depth + 1) {
                if fewest == 0 {
                    break;
                }
                let candidate = pattern(&conditions[condition], bindings, steps)?;
                let matches = graph.estimate(&candidate);
                if matches < fewest {
                    fewest = matches;
                    best = (i, candidate);
                }
            }
        }
        order.swap(depth, best.0);
        Ok(graph.matches(best.1))
    };

    let mut stack = vec![(0, open(&mut order, 0, &bindings, steps)?)];
    while let Some((before, matches)) = stack.last_mut() {
        for variable in bound.drain(*before..) {
            bindings[variable] = None;
        }
        let Some(t) = steps.next(matches)? else {
            stack.pop();
            continue;
        };
        let condition = &conditions[order[stack.len() - 1]];
        if !bind(condition, t, &mut bindings, &mut bound) {
            continue;
        }
        if stack.len() < conditions.len() {
            let matches = open(&mut order, stack.len(), &bindings, steps)?;
            stack.push((bound.len(), matches));
        } else if found.is_none() {
            found = Some(bindings.clone());
        } else if found.as_ref() != Some(&bindings) {
            return Err(ResolveError::Conflict(Conflict::MultipleSolutions));
        }
    }
    found.ok_or(ResolveError::Conflict(Conflict::NoSolution))
}

/// Binds the open variables of `condition` to the terms of a triple that fits it. False when one
/// variable would need two terms.
fn bind(
    condition: &[Slot<'_>; 3],
    t: Triple,
    bindings: &mut Bindings,
    bound: &mut Vec<usize>,
) -> bool {
    let terms: [Term; 3] = [t.subject.into(), t.predicate.into(), t.object];
    condition.iter().zip(terms).all(|(slot, term)| match slot {
        Slot::Fixed(_) => true,
        Slot::Variable(i) => match &bindings[*i] {
            Some(already) => *already == term,
            None => {
                bindings[*i] = Some(term);
                bound.push(*i);
                true
            }
        },
    })
}
