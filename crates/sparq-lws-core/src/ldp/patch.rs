// AUTHORED-BY Claude Opus 4.8
//! The Solid **N3 Patch** engine (`text/n3`).
//!
//! Implements the Solid Protocol N3 Patch document shape
//! (<https://solidproject.org/TR/protocol#n3-patch>): a single `solid:InsertDeletePatch` resource
//! with `solid:inserts`, `solid:deletes`, and `solid:where` formula objects (each a `{ … }` graph).
//! The patch is applied to the target resource's existing graph and the result re-serialised.
//!
//! ## What this implements
//!
//! - **`solid:inserts` + `solid:deletes`** (concrete triples, no variables): the delete-then-insert
//!   set operations over the target graph, with the spec's preconditions (every `deletes` triple
//!   must be present; an `InsertDeletePatch` must carry at least one of inserts/deletes).
//! - **`solid:where`** (the templated/conditional form): the variable solver. The `where` formula is
//!   a basic graph pattern (BGP) of triple *patterns* (terms may be SPARQL variables **or
//!   blank-node existentials** — see below). It is matched against the target's graph by conjunctive
//!   unification; the **single** resulting binding substitutes into the `inserts`/`deletes`
//!   templates, which are then applied. See the precise spec-faithful solution-count rule below.
//!
//! ## Spec-faithful solution-count semantics (the load-bearing call)
//!
//! The Solid Protocol §N3 Patch is explicit and unambiguous: *"If `?conditions` is non-empty, find
//! all (possibly empty) variable mappings such that all of the resulting triples occur in the
//! dataset. **If no such mapping exists, or if multiple mappings exist, the server MUST respond with
//! a `409` status code.**"* So a non-empty `where` requires **exactly one** solution — **zero** and
//! **more-than-one** are *both* a `409 Conflict`, NOT a no-op and NOT a per-solution fan-out. (This
//! differs from a SPARQL `DELETE/INSERT … WHERE`, which fans out over every solution; the Solid N3
//! Patch deliberately does not.) The where's templates therefore apply exactly once, with the unique
//! binding. An *empty* `where { }` constrains nothing and the patch must be fully concrete.
//!
//! Matching a graph pattern takes exponential time in the worst case, so the search has a budget in
//! proportion to the document and the patch. A patch that needs more is a `422`: whether it has
//! exactly one solution is then not known.
//!
//! ## Static (parse-time) constraints, per spec
//!
//! - The `inserts`/`deletes` formulae **MUST NOT contain variables that do not occur in the
//!   `where` formula** — a free (unbound) variable in a template is a structural error (`422`), never
//!   silently left as a variable in the output graph.
//! - The `inserts`/`deletes` formulae **MUST NOT contain blank nodes** (`422`). A blank node in the
//!   `where` pattern is fine, but it is an **existential variable** scoped to that formula — `_:x`
//!   means "there exists some term", matches like a variable, and two `_:x` occurrences in the same
//!   `where` must bind to the same term (a join). It does NOT match only its parser-generated id.
//!   (Concrete blank nodes in the *target* graph are matched as usual when a pattern names them via
//!   a variable/existential.)
//!
//! Per the house rule, the patch document is parsed with the vetted `oxttl` N3 parser (formulas →
//! blank-node-named graphs), never hand-parsed.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::ops::Range;

use oxrdf::{GraphName, NamedOrBlankNode, Term, TermRef, Triple, Variable};
use oxttl::n3::{N3Parser, N3Quad, N3Term};
use oxttl::TurtleParser;
use sparq_jsonld::rdf_text::{check_n3, check_turtle, TextBudget};

use crate::error::ServerError;

/// The Solid terms vocabulary IRIs used by an N3 Patch.
const SOLID_INSERTS: &str = "http://www.w3.org/ns/solid/terms#inserts";
const SOLID_DELETES: &str = "http://www.w3.org/ns/solid/terms#deletes";
const SOLID_WHERE: &str = "http://www.w3.org/ns/solid/terms#where";
const RDF_TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
const SOLID_INSERT_DELETE_PATCH: &str = "http://www.w3.org/ns/solid/terms#InsertDeletePatch";

/// A term in a triple pattern: a concrete RDF term, a (named) SPARQL variable, or a `where`-scoped
/// existential (a blank node in the `solid:where` formula).
///
/// Used uniformly for the `where`, `inserts`, and `deletes` formulae. A formula with no variables
/// collapses to all-`Term` patterns, which is exactly the concrete (un-templated) patch case.
///
/// ## Why blank nodes in `where` are existentials, not concrete terms
///
/// In N3-Patch (and SPARQL) a blank node in a graph PATTERN is an existential variable: `_:x`
/// means "there exists some term", scoped to that formula, and repeated occurrences of the same
/// label within the formula must bind to the **same** term (a join). It must NOT match only the
/// parser-generated concrete blank-node id. We therefore lift each `where`-clause blank node into a
/// dedicated [`PatTerm::WhereBlank`] existential, keyed by its (formula-local) label, so the BGP
/// solver treats it like a variable. Blank nodes in the `inserts`/`deletes` templates remain
/// forbidden (a parse-time `422`), so this variant only ever originates from a `where` formula.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PatTerm {
    /// A concrete RDF term (named node, blank node, or literal).
    Term(Term),
    /// A SPARQL variable (`?x`) — to be bound by the `where` solver.
    Var(Variable),
    /// A `where`-scoped existential, from a blank node in the `solid:where` formula. The held
    /// string is the blank node's label (e.g. `x` for `_:x`); two occurrences of the same label in
    /// one `where` formula are the same existential and must unify to the same term.
    WhereBlank(String),
}

/// A triple pattern (subject/predicate/object, each possibly a variable).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatTriple {
    pub subject: PatTerm,
    pub predicate: PatTerm,
    pub object: PatTerm,
}

/// A parsed N3 Patch: the `where` basic graph pattern plus the delete/insert templates.
///
/// When `where` is empty, `deletes`/`inserts` are guaranteed (by parse-time validation) to be
/// variable-free, i.e. concrete triples.
#[derive(Debug, Default, Clone)]
pub struct N3Patch {
    /// The `solid:where` basic graph pattern (empty ⇒ an unconditional, fully-concrete patch).
    pub conditions: Vec<PatTriple>,
    /// The `solid:deletes` template.
    pub deletes: Vec<PatTriple>,
    /// The `solid:inserts` template.
    pub inserts: Vec<PatTriple>,
}

/// Parse a `text/n3` Solid N3 Patch document, resolving relative IRIs against `base_iri`.
///
/// Returns the where/delete/insert templates. A document that is not a well-formed single
/// `InsertDeletePatch`, or that violates a static spec constraint (an unbound template variable, a
/// blank node in a template), is an error (4xx) — never silently dropped.
pub fn parse_n3_patch(body: &[u8], base_iri: &str) -> Result<N3Patch, ServerError> {
    let parser = N3Parser::new()
        .with_base_iri(base_iri)
        .map_err(|e| ServerError::BadRequest(format!("invalid base IRI: {e}")))?;

    let limit = |e| ServerError::UnprocessablePatch(format!("invalid N3: {e}"));
    check_n3(body, base_iri.len()).map_err(limit)?;
    let mut budget = TextBudget::for_document(body.len());
    let mut quads: Vec<N3Quad> = Vec::new();
    for q in parser.for_slice(body) {
        let q = q.map_err(|e| ServerError::UnprocessablePatch(format!("invalid N3: {e}")))?;
        budget.count(&q).map_err(limit)?;
        quads.push(q);
    }

    // Partition into the default graph (the patch description) and the formula graphs (the `{ … }`
    // blocks, each a distinct blank-node graph name).
    let mut description: Vec<&N3Quad> = Vec::new();
    for q in &quads {
        if q.graph_name == GraphName::DefaultGraph {
            description.push(q);
        }
    }

    // Find the patch resource's formula references: subject patch -> solid:inserts/deletes/where ->
    // a formula (blank-node graph name). Reject a patch that names an unknown predicate shape.
    let mut inserts_formula: Option<GraphName> = None;
    let mut deletes_formula: Option<GraphName> = None;
    let mut where_formula: Option<GraphName> = None;
    let mut declared_patch_type = false;

    for q in &description {
        let pred_iri = match &q.predicate {
            N3Term::NamedNode(n) => n.as_str(),
            // A variable/blank predicate in the patch description is not a valid patch shape.
            _ => {
                return Err(ServerError::UnprocessablePatch(
                    "patch description predicate must be an IRI".into(),
                ))
            }
        };
        match pred_iri {
            SOLID_INSERTS => inserts_formula = Some(formula_graph(&q.object)?),
            SOLID_DELETES => deletes_formula = Some(formula_graph(&q.object)?),
            SOLID_WHERE => where_formula = Some(formula_graph(&q.object)?),
            RDF_TYPE => {
                if matches!(&q.object, N3Term::NamedNode(n) if n.as_str() == SOLID_INSERT_DELETE_PATCH)
                {
                    declared_patch_type = true;
                }
            }
            // Any other predicate on the patch description is ignored (forward-compat), but we do not
            // accept a patch that declares NONE of inserts/deletes (checked below).
            _ => {}
        }
    }

    // The type triple is conventional; we do not hard-require it (some clients omit it), but if NO
    // patch operation is present at all the document is not an actionable patch.
    let _ = declared_patch_type;

    // The `where` BGP: triple patterns, variables allowed (blank nodes allowed here per spec).
    let conditions = match where_formula {
        Some(g) => pattern_triples(&quads, &g, FormulaKind::Where)?,
        None => Vec::new(),
    };
    // The deletes/inserts TEMPLATES: triple patterns, variables allowed but blank nodes forbidden.
    let deletes = match deletes_formula {
        Some(g) => pattern_triples(&quads, &g, FormulaKind::Template)?,
        None => Vec::new(),
    };
    let inserts = match inserts_formula {
        Some(g) => pattern_triples(&quads, &g, FormulaKind::Template)?,
        None => Vec::new(),
    };

    if deletes.is_empty() && inserts.is_empty() {
        return Err(ServerError::UnprocessablePatch(
            "an N3 patch must specify at least one of solid:inserts / solid:deletes".into(),
        ));
    }

    // Spec: the inserts/deletes formulae MUST NOT contain variables that do not occur in `where`.
    // A free template variable can never be bound ⇒ a 422 structural error, not a runtime surprise.
    let where_vars = collect_vars(&conditions);
    for t in deletes.iter().chain(inserts.iter()) {
        for v in pat_triple_vars(t) {
            if !where_vars.contains(v.as_str()) {
                return Err(ServerError::UnprocessablePatch(format!(
                    "variable ?{} appears in solid:inserts/deletes but not in solid:where",
                    v.as_str()
                )));
            }
        }
    }

    Ok(N3Patch {
        conditions,
        deletes,
        inserts,
    })
}

/// The N-Triples text an unconditional, insert-only `patch` appends to a Turtle document: one
/// statement a line. Appending it, on a line of its own, to a well-formed Turtle document gives a
/// well-formed document whose graph is the union, without parsing what is stored: every blank
/// node the patch inserts (a SPARQL `INSERT DATA` may hold them, triple terms included) is given
/// a fresh random label, so none can meet a label the document uses. `None` for any other patch.
pub fn appended_ntriples(patch: &N3Patch) -> Option<Result<String, ServerError>> {
    if !patch.conditions.is_empty() || !patch.deletes.is_empty() {
        return None;
    }
    Some(
        // Without conditions there are no variables to copy for.
        instantiate_all(&patch.inserts, &Binding::default(), &mut 0).map(|inserts| {
            let mut fresh = HashMap::new();
            let mut text = String::new();
            for t in inserts {
                text.push_str(&relabeled(&t, &mut fresh).to_string());
                text.push_str(" .\n");
            }
            text
        }),
    )
}

/// `t` with each blank node in it, triple terms included, replaced by the fresh one `fresh` holds
/// for its label (made on first use).
fn relabeled(t: &Triple, fresh: &mut HashMap<oxrdf::BlankNode, oxrdf::BlankNode>) -> Triple {
    let subject = match &t.subject {
        NamedOrBlankNode::BlankNode(b) => {
            NamedOrBlankNode::BlankNode(fresh.entry(b.clone()).or_default().clone())
        }
        other => other.clone(),
    };
    let object = match &t.object {
        Term::BlankNode(b) => Term::BlankNode(fresh.entry(b.clone()).or_default().clone()),
        Term::Triple(inner) => Term::Triple(Box::new(relabeled(inner, fresh))),
        other => other.clone(),
    };
    Triple::new(subject, t.predicate.clone(), object)
}

/// Apply a parsed patch to the target's existing triples, returning the new triple set.
///
/// Semantics (Solid-Protocol-aligned):
///
/// 1. If `where` (conditions) is non-empty, solve the BGP against `existing`. Per spec, there MUST be
///    **exactly one** solution: **zero** or **multiple** solutions ⇒ `409 Conflict`.
/// 2. Substitute the unique binding into the `deletes`/`inserts` templates. (An empty `where` ⇒ the
///    templates are already concrete, used as-is with the empty binding.)
/// 3. Every resulting `deletes` triple MUST be present in `existing` (else `409 Conflict` — a
///    precondition violation, not a silent no-op); they are removed, then `inserts` are added.
///
/// The result preserves the surviving triples' relative order and appends new inserts, de-duplicated;
/// the set semantics make a repeated apply idempotent.
///
/// Every step takes time and memory in proportion to the document and the patch: a `where` whose
/// search would take more, or a binding that would copy more, is refused (`422`).
pub fn apply_patch(existing: &[Triple], patch: &N3Patch) -> Result<Vec<Triple>, ServerError> {
    // 1+2: resolve the (single) binding and instantiate the templates into concrete triples.
    let binding = if patch.conditions.is_empty() {
        // No conditions: the templates are already concrete (validated at parse time). Use the empty
        // binding; instantiation is then a 1:1 conversion of every PatTerm::Term.
        Binding::default()
    } else {
        match solve_where(&patch.conditions, existing) {
            Solutions::One(binding) => binding,
            // Spec: zero OR multiple mappings ⇒ 409 (NOT a no-op, NOT a per-solution fan-out).
            Solutions::None => {
                return Err(ServerError::Conflict(
                    "the solid:where clause has no solution against the target graph".into(),
                ))
            }
            Solutions::Many => {
                return Err(ServerError::Conflict(
                    "the solid:where clause has multiple solutions; exactly one is required".into(),
                ))
            }
            Solutions::Unknown => {
                return Err(ServerError::UnprocessablePatch(
                    "the solid:where clause takes too much work to match against the target graph"
                        .into(),
                ))
            }
        }
    };

    let mut copies = copy_limit(existing);
    let deletes = instantiate_all(&patch.deletes, &binding, &mut copies)?;
    let inserts = instantiate_all(&patch.inserts, &binding, &mut copies)?;

    // 3: every delete must be present (a missing one is a 409, not a silent no-op).
    let deleted: HashSet<&Triple> = deletes.iter().collect();
    if !deleted.is_empty() {
        let present: HashSet<&Triple> = existing.iter().collect();
        if !deleted.is_subset(&present) {
            return Err(ServerError::Conflict(
                "a solid:deletes triple is not present in the resource".into(),
            ));
        }
    }

    // Keep the survivors (everything not in `deletes`) in order, then the inserts, each once.
    let mut seen = HashSet::with_capacity(existing.len() + inserts.len());
    Ok(existing
        .iter()
        .filter(|t| !deleted.contains(t))
        .chain(&inserts)
        .filter(|t| seen.insert(*t))
        .cloned()
        .collect())
}

// --- the BGP solver ----------------------------------------------------------------------------

/// A variable binding: variable-name → concrete RDF term, borrowed from the target's graph.
type Binding<'a> = HashMap<String, TermRef<'a>>;

/// The steps a search may take whatever the size of the document and the patch.
const SEARCH_FLOOR: usize = 4_000_000;
/// The steps a search may take more for each triple of the document and each pattern of the patch.
const SEARCH_PER_ITEM: usize = 8;

/// How many variable mappings a `solid:where` has, as far as a patch needs to know.
enum Solutions<'a> {
    None,
    One(Binding<'a>),
    Many,
    /// The search ran out of steps first.
    Unknown,
}

/// Find the mappings of the variables of `patterns` under which every pattern is in `graph`.
///
/// Matching a graph pattern takes exponential time in the worst case, so the search is bounded. What
/// keeps it short in practice: equal patterns count once, patterns that share no variable are
/// solved apart (their numbers of mappings multiply), each part starts from its rarest pattern and
/// goes on to the most bound one, triples are looked up in sorted indexes, and a part's second
/// mapping ends its search. Nothing here recurses.
fn solve_where<'a>(patterns: &[PatTriple], graph: &'a [Triple]) -> Solutions<'a> {
    let mut budget = graph
        .len()
        .saturating_add(patterns.len())
        .saturating_mul(SEARCH_PER_ITEM)
        .saturating_add(SEARCH_FLOOR);
    let (index, terms, ids) = Index::new(graph);

    // The patterns in numbers. A term the graph does not hold matches nothing.
    let mut variables: HashMap<String, usize> = HashMap::new();
    let mut slot = |term: &PatTerm| match term {
        PatTerm::Term(t) => ids.get(&t.as_ref()).copied().map(Slot::Term),
        PatTerm::Var(_) | PatTerm::WhereBlank(_) => {
            let next = variables.len();
            Some(Slot::Var(
                *variables.entry(binding_key(term)).or_insert(next),
            ))
        }
    };
    let mut distinct = HashSet::new();
    let mut slots: Vec<[Slot; 3]> = Vec::new();
    for p in patterns {
        let [Some(s), Some(p), Some(o)] = [&p.subject, &p.predicate, &p.object].map(&mut slot)
        else {
            return Solutions::None;
        };
        if distinct.insert([s, p, o]) {
            slots.push([s, p, o]);
        }
    }

    let mut values = vec![0; variables.len()];
    let plan = Plan::new(slots, variables.len(), &index);
    if plan.counts.contains(&0) {
        return Solutions::None;
    }
    let mut mapping = vec![0; variables.len()];
    let mut many = false;
    for steps in plan.parts() {
        match search(&steps, &index, &mut values, &mut mapping, &mut budget) {
            Some(0) => return Solutions::None,
            Some(1) => {}
            Some(_) => many = true,
            // None or several, whatever this part would have given: the patch is refused as both are.
            None if many => return Solutions::Many,
            None => return Solutions::Unknown,
        }
    }
    if many {
        return Solutions::Many;
    }
    Solutions::One(
        variables
            .into_iter()
            .map(|(name, v)| (name, terms[mapping[v]]))
            .collect(),
    )
}

/// A term of a pattern: a term of the graph by its number, or a variable by its number.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Slot {
    Term(usize),
    Var(usize),
}

/// The triples of a graph as numbers, sorted in three orders. Whichever positions of a pattern are
/// bound, they lead one of the orders, so its matches are one range of that order.
struct Index {
    rows: [Vec<[usize; 3]>; 3],
}

/// The position of a triple (subject, predicate, object) that each column of an order holds.
const ORDERS: [[usize; 3]; 3] = [[0, 1, 2], [1, 2, 0], [2, 0, 1]];

/// An index with the term of each number and the number of each term.
type Indexed<'a> = (Index, Vec<TermRef<'a>>, HashMap<TermRef<'a>, usize>);

impl Index {
    fn new(graph: &[Triple]) -> Indexed<'_> {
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
        (Self { rows }, terms, ids)
    }

    /// The rows of `order` that start with `bound`.
    fn starting(&self, order: usize, bound: &[usize]) -> Range<usize> {
        let rows = &self.rows[order];
        let start = rows.partition_point(|row| row[..bound.len()] < *bound);
        let len = rows[start..].partition_point(|row| row[..bound.len()] == *bound);
        start..start + len
    }
}

/// The matching of one pattern, once the patterns before it have bound their variables.
struct Step {
    /// The order of the index to read, and how many of its columns are bound by then.
    order: usize,
    bound: usize,
    /// The pattern, in that order.
    slots: [Slot; 3],
}

impl Step {
    fn new(pattern: [Slot; 3], is_bound: impl Fn(Slot) -> bool) -> Self {
        let leading = |order: &[usize; 3]| {
            order
                .iter()
                .take_while(|&&at| is_bound(pattern[at]))
                .count()
        };
        let mut best = (0, 0);
        for (order, columns) in ORDERS.iter().enumerate() {
            if leading(columns) > best.1 {
                best = (order, leading(columns));
            }
        }
        Self {
            order: best.0,
            bound: best.1,
            slots: ORDERS[best.0].map(|at| pattern[at]),
        }
    }

    fn matches(&self, index: &Index, values: &[usize]) -> Range<usize> {
        let mut bound = [0; 3];
        for (bound, slot) in bound.iter_mut().zip(self.slots).take(self.bound) {
            *bound = match slot {
                Slot::Term(id) => id,
                Slot::Var(v) => values[v],
            };
        }
        index.starting(self.order, &bound[..self.bound])
    }

    /// Bind the variables this step meets first to the terms of `row`. False if one of them is
    /// there twice and the terms differ.
    fn bind(&self, row: [usize; 3], values: &mut [usize]) -> bool {
        for (at, id) in row.into_iter().enumerate().skip(self.bound) {
            let Slot::Var(v) = self.slots[at] else {
                continue;
            };
            if !self.slots[self.bound..at].contains(&self.slots[at]) {
                values[v] = id;
            } else if values[v] != id {
                return false;
            }
        }
        true
    }
}

/// The patterns of a `solid:where`, to be put into an order of matching.
struct Plan {
    patterns: Vec<[Slot; 3]>,
    /// How many triples match each pattern on its own.
    counts: Vec<usize>,
    /// The patterns each variable is in.
    uses: Vec<Vec<usize>>,
}

impl Plan {
    fn new(patterns: Vec<[Slot; 3]>, variables: usize, index: &Index) -> Self {
        let mut uses = vec![Vec::new(); variables];
        let mut counts = Vec::with_capacity(patterns.len());
        for (i, &pattern) in patterns.iter().enumerate() {
            let alone = Step::new(pattern, |slot| matches!(slot, Slot::Term(_)));
            counts.push(alone.matches(index, &[]).len());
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

    /// The steps of each part, the parts with the fewest first. Patterns that share a variable,
    /// directly or through others, are in one part.
    fn parts(&self) -> Vec<Vec<Step>> {
        let mut rarest: Vec<usize> = (0..self.patterns.len()).collect();
        rarest.sort_by_key(|&i| self.counts[i]);
        let mut placed = vec![false; self.patterns.len()];
        let mut bound = vec![false; self.uses.len()];
        let mut parts = Vec::new();
        for start in rarest {
            // The next pattern is the one with the fewest free slots, and of those the rarest. One
            // is queued again whenever a variable of it is bound, so its first entry is its latest.
            let mut queue = BinaryHeap::from([Reverse((0, 0, start))]);
            let mut steps = Vec::new();
            while let Some(Reverse((_, _, next))) = queue.pop() {
                if std::mem::replace(&mut placed[next], true) {
                    continue;
                }
                let pattern = self.patterns[next];
                let is_bound = |bound: &[bool], slot| match slot {
                    Slot::Term(_) => true,
                    Slot::Var(v) => bound[v],
                };
                steps.push(Step::new(pattern, |slot| is_bound(&bound, slot)));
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

/// Count the mappings of one part, up to two, and put the first in `mapping`. `None` once `budget`
/// is spent, at one a step.
fn search(
    steps: &[Step],
    index: &Index,
    values: &mut [usize],
    mapping: &mut [usize],
    budget: &mut usize,
) -> Option<usize> {
    let mut found = 0;
    // The rows left to try for each of the steps taken.
    let mut open = vec![steps[0].matches(index, values)];
    while let Some(rows) = open.last_mut() {
        *budget = budget.checked_sub(1)?;
        let Some(row) = rows.next() else {
            open.pop();
            continue;
        };
        let step = &steps[open.len() - 1];
        if !step.bind(index.rows[step.order][row], values) {
            continue;
        }
        if let Some(next) = steps.get(open.len()) {
            open.push(next.matches(index, values));
            continue;
        }
        // The rows are distinct and so are the patterns, so each time here is another mapping.
        found += 1;
        if found == 2 {
            break;
        }
        for slot in steps.iter().flat_map(|step| step.slots) {
            if let Slot::Var(v) = slot {
                mapping[v] = values[v];
            }
        }
    }
    Some(found)
}

/// The binding-map key for a unifiable pattern term (a variable or a `where`-blank existential).
///
/// Real SPARQL variable names cannot contain a space (oxrdf's `Variable` validation excludes it), so
/// prefixing the blank-node existential key with `"_: "` (note the space) guarantees a `where`-blank
/// `_:x` and a SPARQL variable `?x` occupy DISJOINT key namespaces and can never collide. Returns an
/// empty string for a concrete term, which never reaches the binding map.
fn binding_key(pat: &PatTerm) -> String {
    match pat {
        PatTerm::Var(v) => v.as_str().to_string(),
        PatTerm::WhereBlank(label) => format!("_: {label}"),
        PatTerm::Term(_) => String::new(),
    }
}

// --- template instantiation --------------------------------------------------------------------

/// The text that the variables of a patch may put into its templates, all uses together. One
/// variable can stand for a long literal and be used any number of times.
fn copy_limit(existing: &[Triple]) -> usize {
    let text = |t: &Triple| triple_text(t);
    let document = existing.iter().map(text).fold(0, usize::saturating_add);
    document.saturating_mul(2).saturating_add(16 << 20)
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

/// Instantiate every template triple pattern under the binding into a concrete triple. `copies` is
/// what is left of [`copy_limit`].
fn instantiate_all(
    template: &[PatTriple],
    binding: &Binding<'_>,
    copies: &mut usize,
) -> Result<Vec<Triple>, ServerError> {
    template
        .iter()
        .map(|t| instantiate(t, binding, copies))
        .collect()
}

/// Instantiate a single template triple under the binding. Every variable in a template is
/// guaranteed (by parse-time validation) to occur in `where`; if the where matched it is therefore
/// bound. A missing binding here would be an internal invariant break, surfaced as a 422 rather than
/// a panic.
fn instantiate(
    pat: &PatTriple,
    binding: &Binding<'_>,
    copies: &mut usize,
) -> Result<Triple, ServerError> {
    let subject = match resolve(&pat.subject, binding, copies)? {
        Term::NamedNode(n) => NamedOrBlankNode::NamedNode(n),
        Term::BlankNode(b) => NamedOrBlankNode::BlankNode(b),
        Term::Literal(_) => {
            return Err(ServerError::UnprocessablePatch(
                "a patch triple subject cannot be a literal".into(),
            ))
        }
        // `oxrdf`'s `Term::Triple` (RDF 1.2 quoted triples). In the sparq workspace this crate
        // depends on oxrdf WITH `rdf-12` (the workspace-wide dep set), so the variant is always
        // present regardless of feature unification. Quoted triples are NOT part of N3 Patch, so a
        // subject that is a quoted triple is rejected as an unprocessable patch (422), fail-closed.
        Term::Triple(_) => {
            return Err(ServerError::UnprocessablePatch(
                "a patch triple subject cannot be a quoted triple".into(),
            ))
        }
    };
    let predicate = match resolve(&pat.predicate, binding, copies)? {
        Term::NamedNode(n) => n,
        _ => {
            return Err(ServerError::UnprocessablePatch(
                "a patch triple predicate must be an IRI".into(),
            ))
        }
    };
    let object = resolve(&pat.object, binding, copies)?;
    Ok(Triple::new(subject, predicate, object))
}

/// Resolve a pattern term to a concrete term under the binding.
fn resolve(pat: &PatTerm, binding: &Binding<'_>, copies: &mut usize) -> Result<Term, ServerError> {
    match pat {
        PatTerm::Term(t) => Ok(t.clone()),
        PatTerm::Var(v) => {
            // Should be unreachable given parse-time validation, but never silently drop a variable.
            let term = *binding.get(v.as_str()).ok_or_else(|| {
                ServerError::UnprocessablePatch(format!(
                    "variable ?{} in a template was not bound by solid:where",
                    v.as_str()
                ))
            })?;
            *copies = copies.checked_sub(term_text(term)).ok_or_else(|| {
                ServerError::UnprocessablePatch(
                    "the patch copies too much text from the target graph".into(),
                )
            })?;
            Ok(term.into_owned())
        }
        // A `where`-scoped existential can only originate from a `where` formula — blank nodes are
        // rejected in inserts/deletes templates at parse time — so it can never reach template
        // instantiation. Surface the invariant break as a 422 rather than panicking.
        PatTerm::WhereBlank(label) => Err(ServerError::UnprocessablePatch(format!(
            "blank node _:{label} unexpectedly reached a template (internal invariant)"
        ))),
    }
}

// --- formula parsing ---------------------------------------------------------------------------

/// Whether a formula is the `where` BGP (blank nodes allowed) or an inserts/deletes template
/// (blank nodes forbidden per spec).
#[derive(Clone, Copy, PartialEq, Eq)]
enum FormulaKind {
    Where,
    Template,
}

/// Extract the blank-node graph name a formula object refers to. In oxttl's N3 model a `{ … }`
/// formula is encoded as a blank node whose triples live in the graph of that name.
fn formula_graph(object: &N3Term) -> Result<GraphName, ServerError> {
    match object {
        N3Term::BlankNode(b) => Ok(GraphName::BlankNode(b.clone())),
        N3Term::NamedNode(n) => Ok(GraphName::NamedNode(n.clone())),
        _ => Err(ServerError::UnprocessablePatch(
            "solid:inserts/deletes/where object must be a formula".into(),
        )),
    }
}

/// Collect the triple PATTERNS in a formula graph (terms may be variables), converting each N3 term.
/// For a `Template` formula a blank node is a spec violation (422); for a `Where` formula it is fine.
fn pattern_triples(
    quads: &[N3Quad],
    graph: &GraphName,
    kind: FormulaKind,
) -> Result<Vec<PatTriple>, ServerError> {
    let mut out = Vec::new();
    for q in quads.iter().filter(|q| &q.graph_name == graph) {
        let subject = pat_term(&q.subject, kind, Position::Subject)?;
        let predicate = pat_term(&q.predicate, kind, Position::Predicate)?;
        let object = pat_term(&q.object, kind, Position::Object)?;
        out.push(PatTriple {
            subject,
            predicate,
            object,
        });
    }
    Ok(out)
}

/// Triple position, used to reject a literal/blank in an illegal slot.
#[derive(Clone, Copy)]
enum Position {
    Subject,
    Predicate,
    Object,
}

/// Convert an N3 term to a pattern term, enforcing position + formula-kind constraints.
///
/// NB: oxttl's `N3Term::Triple` (RDF 1.2 quoted triples) is present (this crate takes the sparq
/// workspace's `rdf-12` oxttl dep) and rejected below — quoted triples are not part of N3 Patch.
fn pat_term(t: &N3Term, kind: FormulaKind, pos: Position) -> Result<PatTerm, ServerError> {
    match t {
        N3Term::NamedNode(n) => Ok(PatTerm::Term(Term::NamedNode(n.clone()))),
        N3Term::Literal(l) => match pos {
            Position::Object => Ok(PatTerm::Term(Term::Literal(l.clone()))),
            Position::Subject => Err(ServerError::UnprocessablePatch(
                "a patch triple subject cannot be a literal".into(),
            )),
            Position::Predicate => Err(ServerError::UnprocessablePatch(
                "a patch triple predicate must be an IRI".into(),
            )),
        },
        N3Term::BlankNode(b) => {
            if kind == FormulaKind::Template {
                // Spec: the inserts/deletes formulae MUST NOT contain blank nodes.
                return Err(ServerError::UnprocessablePatch(
                    "blank nodes are not allowed in solid:inserts / solid:deletes".into(),
                ));
            }
            match pos {
                Position::Predicate => Err(ServerError::UnprocessablePatch(
                    "a patch triple predicate must be an IRI".into(),
                )),
                // A blank node in the `where` formula is an existential variable (scoped to this
                // formula), NOT a concrete term: it must match like a variable and repeated labels
                // must unify. Lift it into a `WhereBlank` keyed by its label so the BGP solver
                // binds it. (Forbidden in templates, handled above, so this is only ever a `where`.)
                _ => Ok(PatTerm::WhereBlank(b.as_str().to_string())),
            }
        }
        N3Term::Variable(v) => {
            // A variable predicate is permitted in a BGP pattern; on a real graph the predicate is
            // always an IRI, so a predicate variable simply binds to an IRI during the join.
            Ok(PatTerm::Var(v.clone()))
        }
        // `oxttl`'s `N3Term::Triple` (RDF 1.2 quoted triples). In the sparq workspace this crate
        // depends on oxttl WITH `rdf-12` (the workspace-wide dep set), so the variant is always
        // present regardless of feature unification. Quoted triples are NOT part of N3 Patch, so
        // any position is rejected, fail-closed.
        N3Term::Triple(_) => Err(ServerError::UnprocessablePatch(
            "quoted triples are not allowed in an N3 Patch".into(),
        )),
    }
}

// --- variable bookkeeping ----------------------------------------------------------------------

/// The set of variable names occurring anywhere in a set of triple patterns.
fn collect_vars(patterns: &[PatTriple]) -> std::collections::HashSet<String> {
    let mut s = std::collections::HashSet::new();
    for t in patterns {
        for v in pat_triple_vars(t) {
            s.insert(v.as_str().to_string());
        }
    }
    s
}

/// The named SPARQL variables (`?x`) occurring in a single triple pattern.
///
/// Deliberately excludes `where`-scoped blank-node existentials ([`PatTerm::WhereBlank`]): the only
/// caller is the parse-time "no free template variable" check, and a template can NEVER reference a
/// `where`-blank (blank nodes are forbidden in templates), so a `where`-blank is irrelevant to that
/// check and must not be conflated with a named variable name.
fn pat_triple_vars(t: &PatTriple) -> impl Iterator<Item = &Variable> {
    [&t.subject, &t.predicate, &t.object]
        .into_iter()
        .filter_map(|term| match term {
            PatTerm::Var(v) => Some(v),
            PatTerm::Term(_) | PatTerm::WhereBlank(_) => None,
        })
}

/// The PATCH document language, selected from the request `Content-Type`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PatchKind {
    /// `text/n3` — the Solid N3 Patch (insert/delete + `solid:where`).
    N3,
    /// `application/sparql-update` — the SPARQL 1.1 Update language. We support the **`INSERT DATA` /
    /// `DELETE DATA`** subset (concrete triples, no `WHERE` solver), which is what the Solid Protocol
    /// containment scenarios use; a templated `DELETE/INSERT … WHERE` is rejected (422) until the
    /// solver lands.
    SparqlUpdate,
}

/// Classify a PATCH `Content-Type` into a supported [`PatchKind`].
///
/// An ABSENT Content-Type is a 400 Bad Request (`content-type-reject` — a write MUST declare its
/// type); a PRESENT-but-unsupported type is a 415. The two Solid PATCH media types are `text/n3` and
/// `application/sparql-update`.
pub fn classify_patch_media_type(content_type: Option<&str>) -> Result<PatchKind, ServerError> {
    let raw =
        content_type.ok_or_else(|| ServerError::BadRequest("missing PATCH content-type".into()))?;
    let essence = raw
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    match essence.as_str() {
        "text/n3" => Ok(PatchKind::N3),
        "application/sparql-update" => Ok(PatchKind::SparqlUpdate),
        other => Err(ServerError::UnsupportedMediaType(other.to_string())),
    }
}

/// Parse the supported `application/sparql-update` subset (`INSERT DATA { … }` / `DELETE DATA { … }`)
/// into the same [`N3Patch`] shape the N3 engine applies.
///
/// Only the **concrete-data** forms are supported: `INSERT DATA { triples }` and
/// `DELETE DATA { triples }` (each optional, both may appear). The inner group is a set of ground
/// triples in Turtle syntax, so it is parsed with the vetted `oxttl` Turtle parser (the house rule —
/// never hand-parse RDF), resolving relative IRIs against `base_iri`. A templated
/// `DELETE/INSERT … WHERE`, a `WITH`/`USING`, or any graph-management verb is **rejected (422)** — the
/// `WHERE` solver is not wired for SPARQL-Update yet, and silently ignoring it would mis-apply the
/// patch. The braces are extracted by depth-tracked scanning (no nested groups in `… DATA`).
pub fn parse_sparql_update(body: &[u8], base_iri: &str) -> Result<N3Patch, ServerError> {
    let text = std::str::from_utf8(body)
        .map_err(|_| ServerError::UnprocessablePatch("SPARQL-Update must be UTF-8".into()))?;

    let mut inserts: Vec<PatTriple> = Vec::new();
    let mut deletes: Vec<PatTriple> = Vec::new();
    let mut fresh = HashMap::new();
    let mut budget = TextBudget::for_document(body.len());
    let mut saw_any = false;
    // Collected SPARQL prologue declarations, translated to Turtle so the `oxttl` parser of each DATA
    // group sees the prefixes. A SPARQL `PREFIX p: <iri>` becomes Turtle `@prefix p: <iri> .`; a
    // SPARQL `BASE <iri>` becomes `@base <iri> .`.
    // The prologue so far, the part of it `parser` has not read, and the parser for the groups,
    // which holds the prefixes and base of the part it has.
    let mut prologue = String::new();
    let mut unread = 0;
    let mut held = 0;
    let mut parser = TurtleParser::new()
        .with_base_iri(base_iri)
        .map_err(|e| ServerError::BadRequest(format!("invalid base IRI: {e}")))?;
    // Scan the body case-insensitively for `INSERT DATA` / `DELETE DATA`, parsing each `{ … }` block.
    // Anything that is not one of these two concrete-data verbs (e.g. a bare `DELETE`/`INSERT` with a
    // WHERE, `WITH`, `LOAD`, `CLEAR`, …) is unsupported and fails closed. `to_ascii_lowercase` only
    // remaps ASCII A–Z, so `lower` shares byte indices with `text` (slicing stays in sync).
    let lower = text.to_ascii_lowercase();
    let mut cursor = 0usize;
    while cursor < text.len() {
        // Skip whitespace, then an OPTIONAL `;` operation separator (SPARQL 1.1 Update separates
        // operations with `;`, e.g. `DELETE DATA { … } ; INSERT DATA { … }`, and permits a trailing
        // `;`). We accept and skip it between supported INSERT DATA / DELETE DATA operations — applied
        // in order via the shared engine — and re-skip whitespace after it. (Without this, a standard
        // semicolon-separated multi-op patch hit the unsupported-verb branch and 422'd.)
        let lo = &lower[cursor..];
        let ws = lo.len() - lo.trim_start().len();
        cursor += ws;
        let lo = &lower[cursor..];
        if let Some(rest) = lo.strip_prefix(';') {
            cursor += lo.len() - rest.len(); // advance past the ';'
            let lo = &lower[cursor..];
            let ws = lo.len() - lo.trim_start().len();
            cursor += ws;
        }
        let lo = &lower[cursor..];
        if lo.is_empty() {
            break;
        }
        // SPARQL `PREFIX p: <iri>` / `BASE <iri>` declarations: consume to end of line and translate
        // to a Turtle `@prefix`/`@base … .` for the DATA-group parser. A `@`-prefixed Turtle-style
        // prologue (`@prefix … .`) is also accepted and copied through verbatim.
        if lo.starts_with("prefix")
            || lo.starts_with("base")
            || lo.starts_with("@prefix")
            || lo.starts_with("@base")
        {
            let nl = text[cursor..].find('\n').unwrap_or(text.len() - cursor);
            let line = text[cursor..cursor + nl].trim();
            if line.starts_with('@') {
                // Already Turtle-shaped; keep as-is (ensure it terminates with a '.').
                let stmt = line.trim_end_matches('.').trim();
                prologue.push_str(stmt);
                prologue.push_str(" .\n");
            } else {
                // SPARQL prologue → Turtle directive (lower-cased keyword).
                let mut parts = line.splitn(2, char::is_whitespace);
                let kw = parts.next().unwrap_or("").to_ascii_lowercase();
                let body = parts
                    .next()
                    .unwrap_or("")
                    .trim()
                    .trim_end_matches('.')
                    .trim();
                prologue.push('@');
                prologue.push_str(&kw);
                prologue.push(' ');
                prologue.push_str(body);
                prologue.push_str(" .\n");
            }
            cursor += nl;
            continue;
        }
        let kind = if lo.starts_with("insert data") {
            cursor += "insert data".len();
            Some(false)
        } else if lo.starts_with("delete data") {
            cursor += "delete data".len();
            Some(true)
        } else {
            None
        };
        let Some(is_delete) = kind else {
            // An unsupported verb (templated INSERT/DELETE with WHERE, WITH, LOAD, CLEAR, …).
            return Err(ServerError::UnprocessablePatch(
                "only INSERT DATA / DELETE DATA SPARQL-Update is supported".into(),
            ));
        };
        // Find the `{ … }` group.
        let after = &text[cursor..];
        let open = after.find('{').ok_or_else(|| {
            ServerError::UnprocessablePatch("SPARQL-Update DATA block missing '{'".into())
        })?;
        let group_start = cursor + open + 1;
        // DATA blocks contain no nested groups; the matching close is the next '}'.
        let close_rel = text[group_start..].find('}').ok_or_else(|| {
            ServerError::UnprocessablePatch("SPARQL-Update DATA block missing '}'".into())
        })?;
        let group = &text[group_start..group_start + close_rel];
        // Parse the group as Turtle WITH the collected prologue (so prefixed names resolve).
        if unread < prologue.len() {
            check_turtle(prologue.as_bytes(), base_iri.len()).map_err(|e| invalid_data(&e))?;
            (parser, held) = declare(parser, &prologue[unread..])?;
            unread = prologue.len();
        }
        // Every operation counts the prologue again, and what it stands for, which it copies.
        budget
            .charge(prologue.len() + held + group.len())
            .map_err(|e| invalid_data(&e))?;
        let triples = parse_to_concrete_triples(
            &prologue,
            group,
            base_iri,
            &parser,
            &mut budget,
            (!is_delete).then_some(&mut fresh),
        )?;
        if is_delete {
            deletes.extend(triples);
        } else {
            inserts.extend(triples);
        }
        saw_any = true;
        cursor = group_start + close_rel + 1;
    }

    if !saw_any || (inserts.is_empty() && deletes.is_empty()) {
        return Err(ServerError::UnprocessablePatch(
            "SPARQL-Update must contain a non-empty INSERT DATA / DELETE DATA".into(),
        ));
    }

    Ok(N3Patch {
        conditions: Vec::new(),
        deletes,
        inserts,
    })
}

fn invalid_data(e: &dyn std::fmt::Display) -> ServerError {
    ServerError::UnprocessablePatch(format!("invalid SPARQL-Update DATA triple: {e}"))
}

/// `parser` with the prefixes and base that `declarations`, Turtle directives, add to its own, and
/// the length of all that it then holds.
fn declare(parser: TurtleParser, declarations: &str) -> Result<(TurtleParser, usize), ServerError> {
    let mut read = parser.clone().for_slice(declarations);
    if let Some(statement) = read.next() {
        statement.map_err(|e| invalid_data(&e))?;
        return Err(ServerError::UnprocessablePatch(
            "a SPARQL-Update PREFIX or BASE line may hold nothing else".into(),
        ));
    }
    let mut parser = parser;
    let mut held = read.base_iri().map_or(0, str::len);
    for (name, iri) in read.prefixes() {
        held += name.len() + iri.len();
        parser = parser
            .with_prefix(name, iri)
            .map_err(|e| invalid_data(&e))?;
    }
    if let Some(base) = read.base_iri() {
        parser = parser.with_base_iri(base).map_err(|e| invalid_data(&e))?;
    }
    Ok((parser, held))
}

/// Parse a Turtle triple block into concrete (variable-free) [`PatTriple`]s, resolving relative IRIs
/// against `base_iri`. Used by the SPARQL-Update `INSERT/DELETE DATA` path. `parser` has read
/// `prologue`, so that a request of many blocks does not parse it for each. With `fresh`, each
/// blank node (triple terms included) becomes a new one, one per label across the request, so an
/// inserted blank node never merges with one the target document holds. `budget` is the request's,
/// for the triples.
fn parse_to_concrete_triples(
    prologue: &str,
    group: &str,
    base_iri: &str,
    parser: &TurtleParser,
    budget: &mut TextBudget,
    mut fresh: Option<&mut HashMap<oxrdf::BlankNode, oxrdf::BlankNode>>,
) -> Result<Vec<PatTriple>, ServerError> {
    if group.trim().is_empty() {
        return Ok(Vec::new());
    }
    // How much the parser holds for a block depends on the prefixes too.
    let text = format!("{prologue}{group}");
    check_turtle(text.as_bytes(), base_iri.len()).map_err(|e| invalid_data(&e))?;
    let mut out = Vec::new();
    for t in parser.clone().for_slice(group.as_bytes()) {
        let t = t.map_err(|e| invalid_data(&e))?;
        budget.count(&t).map_err(|e| invalid_data(&e))?;
        let t = match fresh.as_deref_mut() {
            Some(fresh) => relabeled(&t, fresh),
            None => t,
        };
        // A DATA block holds GROUND triples; every term is carried through as a concrete
        // [`PatTerm::Term`] (the apply engine treats these as ground, with the empty binding). The
        // containment scenarios use only IRIs/literals.
        out.push(PatTriple {
            subject: PatTerm::Term(Term::from(t.subject)),
            predicate: PatTerm::Term(Term::NamedNode(t.predicate)),
            object: PatTerm::Term(t.object),
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &str = "https://pod.example/alice/data";

    const PREFIXES: &str = "@prefix solid: <http://www.w3.org/ns/solid/terms#> .\n\
        @prefix foaf: <http://xmlns.com/foaf/0.1/> .\n";

    fn triple(s: &str, p: &str, o_literal: &str) -> Triple {
        Triple::new(
            oxrdf::NamedNode::new(s).unwrap(),
            oxrdf::NamedNode::new(p).unwrap(),
            oxrdf::Literal::new_simple_literal(o_literal),
        )
    }

    /// A triple whose object is a named node (for where-binding tests where vars bind to IRIs).
    fn triple_obj_iri(s: &str, p: &str, o: &str) -> Triple {
        Triple::new(
            oxrdf::NamedNode::new(s).unwrap(),
            oxrdf::NamedNode::new(p).unwrap(),
            oxrdf::NamedNode::new(o).unwrap(),
        )
    }

    /// Build a concrete (variable-free) triple pattern with a literal object, for the programmatic
    /// `N3Patch` construction tests below.
    fn concrete_pat_triple(s: &str, p: &str, o_literal: &str) -> PatTriple {
        PatTriple {
            subject: PatTerm::Term(Term::NamedNode(oxrdf::NamedNode::new(s).unwrap())),
            predicate: PatTerm::Term(Term::NamedNode(oxrdf::NamedNode::new(p).unwrap())),
            object: PatTerm::Term(Term::Literal(oxrdf::Literal::new_simple_literal(o_literal))),
        }
    }

    #[test]
    fn media_type_selects_n3_or_sparql_update() {
        assert_eq!(
            classify_patch_media_type(Some("text/n3")).unwrap(),
            PatchKind::N3
        );
        assert_eq!(
            classify_patch_media_type(Some("text/n3; charset=utf-8")).unwrap(),
            PatchKind::N3
        );
        // SPARQL-Update (INSERT/DELETE DATA subset) is now supported.
        assert_eq!(
            classify_patch_media_type(Some("application/sparql-update")).unwrap(),
            PatchKind::SparqlUpdate
        );
        // An unsupported PATCH type ⇒ 415, never a silent accept.
        assert_eq!(
            classify_patch_media_type(Some("application/json"))
                .unwrap_err()
                .status()
                .as_u16(),
            415
        );
        // An ABSENT Content-Type ⇒ 400 (content-type-reject), distinct from unsupported-415.
        assert_eq!(
            classify_patch_media_type(None)
                .unwrap_err()
                .status()
                .as_u16(),
            400
        );
    }

    #[test]
    fn sparql_update_insert_delete_data_parses_to_concrete_triples() {
        let doc = "PREFIX foaf: <http://xmlns.com/foaf/0.1/>\n\
            DELETE DATA { <#me> foaf:name \"Old\" . }\n\
            INSERT DATA { <#me> foaf:name \"New\" . }\n";
        let patch = parse_sparql_update(doc.as_bytes(), BASE).unwrap();
        assert!(patch.conditions.is_empty());
        assert_eq!(patch.deletes.len(), 1);
        assert_eq!(patch.inserts.len(), 1);
    }

    #[test]
    fn sparql_update_accepts_semicolon_separated_multi_op() {
        // Regression (roborev Medium): a standard `;`-separated multi-op patch must parse — the parser
        // previously 422'd on the `;` between DELETE DATA and INSERT DATA. Both ops apply, in order.
        let doc = "PREFIX foaf: <http://xmlns.com/foaf/0.1/>\n\
            DELETE DATA { <#me> foaf:name \"Old\" . } ; INSERT DATA { <#me> foaf:name \"New\" . }\n";
        let patch = parse_sparql_update(doc.as_bytes(), BASE).unwrap();
        assert!(patch.conditions.is_empty());
        assert_eq!(patch.deletes.len(), 1);
        assert_eq!(patch.inserts.len(), 1);

        // And it applies end-to-end through the shared engine: Old → New.
        let existing = vec![triple(
            "https://pod.example/alice/data#me",
            "http://xmlns.com/foaf/0.1/name",
            "Old",
        )];
        let result = apply_patch(&existing, &patch).unwrap();
        assert_eq!(
            result,
            vec![triple(
                "https://pod.example/alice/data#me",
                "http://xmlns.com/foaf/0.1/name",
                "New"
            )]
        );
    }

    #[test]
    fn sparql_update_accepts_trailing_semicolon() {
        // A trailing `;` after the last operation is also tolerated (SPARQL 1.1 permits it).
        let doc = "PREFIX foaf: <http://xmlns.com/foaf/0.1/>\n\
            INSERT DATA { <#me> foaf:name \"New\" . } ;\n";
        let patch = parse_sparql_update(doc.as_bytes(), BASE).unwrap();
        assert_eq!(patch.inserts.len(), 1);
        assert!(patch.deletes.is_empty());
    }

    #[test]
    fn sparql_update_rejects_templated_where() {
        // A templated `DELETE … WHERE` is not the supported DATA subset ⇒ 422 (never silently ignored).
        let doc = "DELETE { ?s ?p ?o } WHERE { ?s ?p ?o }";
        let err = parse_sparql_update(doc.as_bytes(), BASE).unwrap_err();
        assert_eq!(err.status().as_u16(), 422);
    }

    #[test]
    fn parses_insert_and_delete() {
        let doc = format!(
            "{PREFIXES}\
            _:patch a solid:InsertDeletePatch;\n\
              solid:deletes {{ <#me> foaf:name \"Old\" . }};\n\
              solid:inserts {{ <#me> foaf:name \"New\" . }}.\n"
        );
        let patch = parse_n3_patch(doc.as_bytes(), BASE).unwrap();
        assert_eq!(patch.deletes.len(), 1);
        assert_eq!(patch.inserts.len(), 1);
        assert!(patch.conditions.is_empty());
        // Apply it and confirm the concrete instantiation resolved <#me> against the base.
        let existing = vec![triple(
            "https://pod.example/alice/data#me",
            "http://xmlns.com/foaf/0.1/name",
            "Old",
        )];
        let result = apply_patch(&existing, &patch).unwrap();
        assert_eq!(
            result,
            vec![triple(
                "https://pod.example/alice/data#me",
                "http://xmlns.com/foaf/0.1/name",
                "New"
            )]
        );
    }

    #[test]
    fn insert_only_patch_is_valid() {
        let doc = format!(
            "{PREFIXES}\
            _:patch solid:inserts {{ <#me> foaf:name \"Alice\" . }}.\n"
        );
        let patch = parse_n3_patch(doc.as_bytes(), BASE).unwrap();
        assert!(patch.deletes.is_empty());
        assert_eq!(patch.inserts.len(), 1);
    }

    #[test]
    fn empty_patch_is_rejected() {
        let doc = format!("{PREFIXES}_:patch a solid:InsertDeletePatch.\n");
        let err = parse_n3_patch(doc.as_bytes(), BASE).unwrap_err();
        assert_eq!(err.status().as_u16(), 422);
    }

    // --- where-clause solver tests -------------------------------------------------------------

    /// A `where` matching exactly one solution drives a templated delete+insert (the happy path).
    #[test]
    fn where_single_binding_drives_delete_insert() {
        // The classic "rename" patch: bind ?name to the current value, delete it, insert the new one.
        let doc = format!(
            "{PREFIXES}\
            _:patch solid:where   {{ <#me> foaf:name ?name . }};\n\
              solid:deletes {{ <#me> foaf:name ?name . }};\n\
              solid:inserts {{ <#me> foaf:name \"New\" . }}.\n"
        );
        let patch = parse_n3_patch(doc.as_bytes(), BASE).unwrap();
        assert_eq!(patch.conditions.len(), 1);

        let existing = vec![triple(
            "https://pod.example/alice/data#me",
            "http://xmlns.com/foaf/0.1/name",
            "Old",
        )];
        let result = apply_patch(&existing, &patch).unwrap();
        assert_eq!(result.len(), 1);
        assert!(result.contains(&triple(
            "https://pod.example/alice/data#me",
            "http://xmlns.com/foaf/0.1/name",
            "New"
        )));
        assert!(!result.contains(&triple(
            "https://pod.example/alice/data#me",
            "http://xmlns.com/foaf/0.1/name",
            "Old"
        )));
    }

    /// A multi-pattern `where` conjunctively joins on a shared variable and binds it once.
    #[test]
    fn where_conjunctive_join_on_shared_var() {
        // where { <#me> foaf:knows ?p . ?p foaf:name ?n } — join ?p across two patterns.
        let doc = format!(
            "{PREFIXES}\
            _:patch solid:where {{ <#me> foaf:knows ?p . ?p foaf:name ?n . }};\n\
              solid:inserts {{ <#me> foaf:name ?n . }}.\n"
        );
        let patch = parse_n3_patch(doc.as_bytes(), BASE).unwrap();
        let existing = vec![
            triple_obj_iri(
                "https://pod.example/alice/data#me",
                "http://xmlns.com/foaf/0.1/knows",
                "https://pod.example/bob#me",
            ),
            triple(
                "https://pod.example/bob#me",
                "http://xmlns.com/foaf/0.1/name",
                "Bob",
            ),
        ];
        let result = apply_patch(&existing, &patch).unwrap();
        // ?n bound to "Bob" via the join ⇒ inserts <#me> foaf:name "Bob".
        assert!(result.contains(&triple(
            "https://pod.example/alice/data#me",
            "http://xmlns.com/foaf/0.1/name",
            "Bob"
        )));
    }

    /// Spec: a `where` with ZERO solutions ⇒ 409 Conflict (NOT a silent no-op).
    #[test]
    fn where_zero_solutions_is_409() {
        let doc = format!(
            "{PREFIXES}\
            _:patch solid:where   {{ <#me> foaf:name ?name . }};\n\
              solid:deletes {{ <#me> foaf:name ?name . }};\n\
              solid:inserts {{ <#me> foaf:name \"New\" . }}.\n"
        );
        let patch = parse_n3_patch(doc.as_bytes(), BASE).unwrap();
        // Target has NO foaf:name triple ⇒ the where can't be satisfied.
        let existing = vec![triple(
            "https://pod.example/alice/data#me",
            "http://xmlns.com/foaf/0.1/age",
            "30",
        )];
        let err = apply_patch(&existing, &patch).unwrap_err();
        assert_eq!(err.status().as_u16(), 409);
    }

    /// Spec: a `where` with MULTIPLE solutions ⇒ 409 Conflict (Solid N3 Patch requires exactly one
    /// mapping — it does NOT fan out per solution the way a SPARQL DELETE/INSERT WHERE would).
    #[test]
    fn where_multiple_solutions_is_409() {
        let doc = format!(
            "{PREFIXES}\
            _:patch solid:where   {{ <#me> foaf:name ?name . }};\n\
              solid:deletes {{ <#me> foaf:name ?name . }}.\n"
        );
        let patch = parse_n3_patch(doc.as_bytes(), BASE).unwrap();
        // Two foaf:name values ⇒ two distinct bindings of ?name ⇒ multiple solutions ⇒ 409.
        let existing = vec![
            triple(
                "https://pod.example/alice/data#me",
                "http://xmlns.com/foaf/0.1/name",
                "Alice",
            ),
            triple(
                "https://pod.example/alice/data#me",
                "http://xmlns.com/foaf/0.1/name",
                "Alicia",
            ),
        ];
        let err = apply_patch(&existing, &patch).unwrap_err();
        assert_eq!(err.status().as_u16(), 409);
    }

    /// A `where` that binds a variable used to FILTER which delete applies: only the matched triple
    /// is removed, the other foaf:name-on-a-different-subject triple survives.
    #[test]
    fn where_filters_which_delete_applies() {
        // where { ?s foaf:age "30" . ?s foaf:name ?n } — pins ?s to the person aged 30, then deletes
        // only THAT person's name. A second person's name (different subject) is untouched.
        let doc = format!(
            "{PREFIXES}\
            _:patch solid:where   {{ ?s foaf:age \"30\" . ?s foaf:name ?n . }};\n\
              solid:deletes {{ ?s foaf:name ?n . }}.\n"
        );
        let patch = parse_n3_patch(doc.as_bytes(), BASE).unwrap();
        let alice_name = triple(
            "https://pod.example/alice/data#alice",
            "http://xmlns.com/foaf/0.1/name",
            "Alice",
        );
        let bob_name = triple(
            "https://pod.example/alice/data#bob",
            "http://xmlns.com/foaf/0.1/name",
            "Bob",
        );
        let existing = vec![
            triple(
                "https://pod.example/alice/data#alice",
                "http://xmlns.com/foaf/0.1/age",
                "30",
            ),
            alice_name.clone(),
            bob_name.clone(),
        ];
        let result = apply_patch(&existing, &patch).unwrap();
        // Alice (aged 30) loses her name; Bob keeps his; Alice's age survives.
        assert!(!result.contains(&alice_name));
        assert!(result.contains(&bob_name));
        assert!(result.contains(&triple(
            "https://pod.example/alice/data#alice",
            "http://xmlns.com/foaf/0.1/age",
            "30"
        )));
    }

    /// Spec: a variable in inserts/deletes that does NOT occur in `where` is a static 422.
    #[test]
    fn unbound_template_variable_is_422() {
        let doc = format!(
            "{PREFIXES}\
            _:patch solid:where   {{ <#me> foaf:name ?name . }};\n\
              solid:inserts {{ <#me> foaf:nick ?missing . }}.\n"
        );
        let err = parse_n3_patch(doc.as_bytes(), BASE).unwrap_err();
        assert_eq!(err.status().as_u16(), 422);
    }

    /// A variable in inserts/deletes WITHOUT any `where` clause is unbound ⇒ 422 (was the old
    /// "variables in inserts/deletes are deferred" rejection; now it's the spec's unbound-var rule).
    #[test]
    fn variable_in_template_without_where_is_422() {
        let doc = format!(
            "{PREFIXES}\
            _:patch solid:inserts {{ ?s foaf:name \"x\" . }}.\n"
        );
        let err = parse_n3_patch(doc.as_bytes(), BASE).unwrap_err();
        assert_eq!(err.status().as_u16(), 422);
    }

    /// Spec: blank nodes are forbidden in the inserts/deletes templates (422).
    #[test]
    fn blank_node_in_template_is_422() {
        let doc = format!(
            "{PREFIXES}\
            _:patch solid:inserts {{ <#me> foaf:knows _:someone . }}.\n"
        );
        let err = parse_n3_patch(doc.as_bytes(), BASE).unwrap_err();
        assert_eq!(err.status().as_u16(), 422);
    }

    /// An EMPTY where { } constrains nothing; the patch must then be fully concrete and applies as
    /// an unconditional insert/delete.
    #[test]
    fn empty_where_is_unconditional() {
        let doc = format!(
            "{PREFIXES}\
            _:patch solid:where {{ }};\n\
              solid:inserts {{ <#me> foaf:name \"Alice\" . }}.\n"
        );
        let patch = parse_n3_patch(doc.as_bytes(), BASE).unwrap();
        assert!(patch.conditions.is_empty());
        let result = apply_patch(&[], &patch).unwrap();
        assert_eq!(result.len(), 1);
    }

    // --- where-clause blank-node-as-existential-variable tests --------------------------------

    /// A blank node in `where` is an EXISTENTIAL VARIABLE, not a concrete term: `_:x foaf:name ?n`
    /// must match a subject by its predicate/object and bind, exactly as `?x foaf:name ?n` would.
    /// (Regression: blank nodes were previously parsed as concrete `Term::BlankNode`, which only
    /// matched the parser-generated id and so never matched a real named subject ⇒ a spurious 409.)
    #[test]
    fn where_blank_node_is_existential_variable() {
        // where { _:x foaf:age "30" . _:x foaf:name ?n } — _:x is an existential that binds to the
        // subject; ?n captures that subject's name; insert it onto <#me>.
        let doc = format!(
            "{PREFIXES}\
            _:patch solid:where {{ _:x foaf:age \"30\" . _:x foaf:name ?n . }};\n\
              solid:inserts {{ <#me> foaf:name ?n . }}.\n"
        );
        let patch = parse_n3_patch(doc.as_bytes(), BASE).unwrap();
        // Both where patterns share the existential _:x.
        assert_eq!(patch.conditions.len(), 2);
        let existing = vec![
            triple(
                "https://pod.example/alice/data#alice",
                "http://xmlns.com/foaf/0.1/age",
                "30",
            ),
            triple(
                "https://pod.example/alice/data#alice",
                "http://xmlns.com/foaf/0.1/name",
                "Alice",
            ),
        ];
        let result = apply_patch(&existing, &patch).unwrap();
        // _:x bound to <#alice> (aged 30), ?n bound to "Alice" ⇒ inserts <#me> foaf:name "Alice".
        assert!(result.contains(&triple(
            "https://pod.example/alice/data#me",
            "http://xmlns.com/foaf/0.1/name",
            "Alice"
        )));
    }

    /// A repeated blank-node LABEL within ONE `where` formula is the SAME existential and must
    /// unify consistently — i.e. it joins two patterns, exactly like a shared `?var` would. Here
    /// `_:x` must be the SAME subject across both patterns; only the subject satisfying both binds.
    #[test]
    fn where_repeated_blank_label_unifies_as_join() {
        // where { _:x foaf:knows <#bob> . _:x foaf:name ?n } — the join via _:x pins the person who
        // knows Bob; ?n is their name. Only Alice both knows Bob AND has a name here.
        let doc = format!(
            "{PREFIXES}\
            _:patch solid:where {{ _:x foaf:knows <#bob> . _:x foaf:name ?n . }};\n\
              solid:inserts {{ <#out> foaf:name ?n . }}.\n"
        );
        let patch = parse_n3_patch(doc.as_bytes(), BASE).unwrap();
        let existing = vec![
            // Alice knows Bob and has a name ⇒ satisfies the _:x join.
            triple_obj_iri(
                "https://pod.example/alice/data#alice",
                "http://xmlns.com/foaf/0.1/knows",
                "https://pod.example/alice/data#bob",
            ),
            triple(
                "https://pod.example/alice/data#alice",
                "http://xmlns.com/foaf/0.1/name",
                "Alice",
            ),
            // Carol has a name but does NOT know Bob ⇒ must NOT bind _:x (else this would be a 2nd
            // solution and a 409). The repeated-_:x join must exclude her.
            triple(
                "https://pod.example/alice/data#carol",
                "http://xmlns.com/foaf/0.1/name",
                "Carol",
            ),
        ];
        let result = apply_patch(&existing, &patch).unwrap();
        // Exactly one solution: _:x = <#alice>, ?n = "Alice".
        assert!(result.contains(&triple(
            "https://pod.example/alice/data#out",
            "http://xmlns.com/foaf/0.1/name",
            "Alice"
        )));
        // Carol's name must NOT have leaked through (the join excluded her).
        assert!(!result.contains(&triple(
            "https://pod.example/alice/data#out",
            "http://xmlns.com/foaf/0.1/name",
            "Carol"
        )));
    }

    /// The spec-faithful exactly-one-solution → otherwise-409 rule holds for the blank-node-as-var
    /// case too: TWO distinct subjects satisfying the existential ⇒ multiple solutions ⇒ 409.
    #[test]
    fn where_blank_var_multiple_solutions_is_409() {
        let doc = format!(
            "{PREFIXES}\
            _:patch solid:where {{ _:x foaf:name ?n . }};\n\
              solid:inserts {{ <#out> foaf:name ?n . }}.\n"
        );
        let patch = parse_n3_patch(doc.as_bytes(), BASE).unwrap();
        // Two subjects each have a name ⇒ two distinct (_:x, ?n) bindings ⇒ 409.
        let existing = vec![
            triple(
                "https://pod.example/alice/data#alice",
                "http://xmlns.com/foaf/0.1/name",
                "Alice",
            ),
            triple(
                "https://pod.example/alice/data#bob",
                "http://xmlns.com/foaf/0.1/name",
                "Bob",
            ),
        ];
        let err = apply_patch(&existing, &patch).unwrap_err();
        assert_eq!(err.status().as_u16(), 409);
    }

    /// And ZERO solutions for the blank-node-as-var case is also a 409 (not a no-op).
    #[test]
    fn where_blank_var_zero_solutions_is_409() {
        let doc = format!(
            "{PREFIXES}\
            _:patch solid:where {{ _:x foaf:name ?n . }};\n\
              solid:inserts {{ <#out> foaf:name ?n . }}.\n"
        );
        let patch = parse_n3_patch(doc.as_bytes(), BASE).unwrap();
        // No triple has a foaf:name ⇒ the existential can't bind ⇒ 409.
        let existing = vec![triple(
            "https://pod.example/alice/data#alice",
            "http://xmlns.com/foaf/0.1/age",
            "30",
        )];
        let err = apply_patch(&existing, &patch).unwrap_err();
        assert_eq!(err.status().as_u16(), 409);
    }

    /// A `where`-blank `_:x` and a SPARQL variable `?x` of the SAME spelling must NOT alias — they
    /// live in disjoint binding-key namespaces. Here `?x` and `_:x` bind to DIFFERENT subjects, so
    /// if they aliased the patch would spuriously 409 (clash) instead of yielding one solution.
    #[test]
    fn where_blank_and_named_var_same_spelling_do_not_alias() {
        // where { ?x foaf:knows _:x . _:x foaf:name ?n } — ?x is alice, _:x is bob; the spellings
        // collide but the namespaces don't, so this has exactly one solution.
        let doc = format!(
            "{PREFIXES}\
            _:patch solid:where {{ ?x foaf:knows _:x . _:x foaf:name ?n . }};\n\
              solid:inserts {{ <#out> foaf:name ?n . }}.\n"
        );
        let patch = parse_n3_patch(doc.as_bytes(), BASE).unwrap();
        let existing = vec![
            triple_obj_iri(
                "https://pod.example/alice/data#alice",
                "http://xmlns.com/foaf/0.1/knows",
                "https://pod.example/alice/data#bob",
            ),
            triple(
                "https://pod.example/alice/data#bob",
                "http://xmlns.com/foaf/0.1/name",
                "Bob",
            ),
        ];
        let result = apply_patch(&existing, &patch).unwrap();
        // ?x = <#alice>, _:x = <#bob>, ?n = "Bob" — one solution, no spurious clash.
        assert!(result.contains(&triple(
            "https://pod.example/alice/data#out",
            "http://xmlns.com/foaf/0.1/name",
            "Bob"
        )));
    }

    /// Blank nodes remain FORBIDDEN (422) in the inserts/deletes templates — the existential rule
    /// applies ONLY to `where`. (Guards against the fix accidentally relaxing the template rule.)
    #[test]
    fn blank_node_in_delete_template_is_422() {
        let doc = format!(
            "{PREFIXES}\
            _:patch solid:where   {{ <#me> foaf:name ?n . }};\n\
              solid:deletes {{ <#me> foaf:knows _:someone . }}.\n"
        );
        let err = parse_n3_patch(doc.as_bytes(), BASE).unwrap_err();
        assert_eq!(err.status().as_u16(), 422);
    }

    #[test]
    fn malformed_n3_is_rejected() {
        let err = parse_n3_patch(b"this is not n3 <<<", BASE).unwrap_err();
        // Either 422 (unprocessable patch parse) — never a silent accept.
        assert_eq!(err.status().as_u16(), 422);
    }

    #[test]
    fn apply_inserts_and_deletes() {
        let existing = vec![
            triple(
                "https://pod.example/alice/data#me",
                "http://xmlns.com/foaf/0.1/name",
                "Old",
            ),
            triple(
                "https://pod.example/alice/data#me",
                "http://xmlns.com/foaf/0.1/age",
                "30",
            ),
        ];
        let patch = N3Patch {
            conditions: vec![],
            deletes: vec![concrete_pat_triple(
                "https://pod.example/alice/data#me",
                "http://xmlns.com/foaf/0.1/name",
                "Old",
            )],
            inserts: vec![concrete_pat_triple(
                "https://pod.example/alice/data#me",
                "http://xmlns.com/foaf/0.1/name",
                "New",
            )],
        };
        let result = apply_patch(&existing, &patch).unwrap();
        assert_eq!(result.len(), 2);
        assert!(result.contains(&triple(
            "https://pod.example/alice/data#me",
            "http://xmlns.com/foaf/0.1/name",
            "New"
        )));
        assert!(!result.contains(&triple(
            "https://pod.example/alice/data#me",
            "http://xmlns.com/foaf/0.1/name",
            "Old"
        )));
    }

    #[test]
    fn deleting_an_absent_triple_is_a_conflict() {
        let existing = vec![triple(
            "https://pod.example/alice/data#me",
            "http://xmlns.com/foaf/0.1/name",
            "Alice",
        )];
        let patch = N3Patch {
            conditions: vec![],
            deletes: vec![concrete_pat_triple(
                "https://pod.example/alice/data#me",
                "http://xmlns.com/foaf/0.1/name",
                "NotThere",
            )],
            inserts: vec![],
        };
        let err = apply_patch(&existing, &patch).unwrap_err();
        assert_eq!(err.status().as_u16(), 409);
    }

    #[test]
    fn apply_is_idempotent_for_inserts() {
        let existing = vec![triple(
            "https://pod.example/alice/data#me",
            "http://xmlns.com/foaf/0.1/name",
            "Alice",
        )];
        let patch = N3Patch {
            conditions: vec![],
            deletes: vec![],
            inserts: vec![concrete_pat_triple(
                "https://pod.example/alice/data#me",
                "http://xmlns.com/foaf/0.1/name",
                "Alice",
            )],
        };
        // Inserting an existing triple is a no-op (set union), not a duplicate.
        let result = apply_patch(&existing, &patch).unwrap();
        assert_eq!(result.len(), 1);
    }

    // --- RDF 1.2 quoted triples (rdf-12) are rejected fail-closed sq-gg0qq.2 ----------
    // In the sparq workspace this crate takes oxrdf/oxttl WITH `rdf-12`, so `Term::Triple` /
    // `N3Term::Triple` are real inhabitants. N3 Patch has no quoted triples: both entry points
    // must refuse them with UnprocessablePatch (422), never accept or panic.

    /// `pat_term` refuses a quoted triple in every position and both formula kinds.
    #[test]
    fn pat_term_rejects_quoted_triple_in_every_position() {
        let qt = N3Term::Triple(Box::new(triple(
            "https://s.example/s",
            "https://p.example/p",
            "o",
        )));
        for kind in [FormulaKind::Where, FormulaKind::Template] {
            for pos in [Position::Subject, Position::Predicate, Position::Object] {
                match pat_term(&qt, kind, pos) {
                    Err(ServerError::UnprocessablePatch(msg)) => {
                        assert!(msg.contains("quoted triples"), "unexpected message: {msg}");
                    }
                    other => panic!("expected UnprocessablePatch, got {other:?}"),
                }
            }
        }
    }

    /// `instantiate` refuses a template subject variable that resolved to a quoted triple.
    #[test]
    fn instantiate_rejects_quoted_triple_subject_binding() {
        let pat = PatTriple {
            subject: PatTerm::Var(Variable::new("s").unwrap()),
            predicate: PatTerm::Term(Term::NamedNode(
                oxrdf::NamedNode::new("https://p.example/p").unwrap(),
            )),
            object: PatTerm::Term(Term::Literal(oxrdf::Literal::new_simple_literal("o"))),
        };
        let quoted = triple("https://s.example/s", "https://p.example/p", "o");
        let binding = Binding::from([("s".to_string(), TermRef::Triple(&quoted))]);
        match instantiate(&pat, &binding, &mut 1_000) {
            Err(ServerError::UnprocessablePatch(msg)) => {
                assert!(msg.contains("quoted triple"), "unexpected message: {msg}");
            }
            other => panic!("expected UnprocessablePatch, got {other:?}"),
        }
    }

    /// The appended text joins the stored document's graph: the union, whatever prefixes, base
    /// and final comment the document has.
    #[test]
    fn an_appended_insert_is_the_union() {
        use crate::ldp::content::{parse_to_triples, RdfFormat};
        let base = "https://pod.example/doc";
        let stored = "@prefix ex: <https://e.example/> .\n@base <https://other.example/> .\n\
<#a> ex:p \"x\"@en . # no newline after this comment";
        let patch = parse_n3_patch(
            b"@prefix solid: <http://www.w3.org/ns/solid/terms#> .\n\
_:p solid:inserts { <#b> <https://e.example/q> \"v\\n\" , 3 . }.",
            base,
        )
        .unwrap();
        let text = appended_ntriples(&patch).unwrap().unwrap();
        let mut body = stored.as_bytes().to_vec();
        body.push(b'\n');
        body.extend_from_slice(text.as_bytes());
        let mut got = parse_to_triples(RdfFormat::Turtle, &body, base).unwrap();
        let mut want = parse_to_triples(RdfFormat::Turtle, stored.as_bytes(), base).unwrap();
        want.extend(apply_patch(&[], &patch).unwrap());
        let key = |t: &Triple| t.to_string();
        got.sort_by_key(key);
        want.sort_by_key(key);
        assert_eq!(got, want);
        // A blank node an INSERT DATA holds stays apart from one the document labels alike.
        let stored = "_:b1 <https://e.example/p> \"old\" .";
        let patch_b = parse_sparql_update(
            b"INSERT DATA { _:b1 <https://e.example/p> \"new\" . }",
            base,
        )
        .unwrap();
        let text = appended_ntriples(&patch_b).unwrap().unwrap();
        assert!(!text.contains("_:b1 "), "{text}");
        let body = format!("{stored}\n{text}");
        let got = parse_to_triples(RdfFormat::Turtle, body.as_bytes(), base).unwrap();
        assert_eq!(got.len(), 2);
        assert_ne!(got[0].subject, got[1].subject);
        // N-Triples and N-Quads documents take the same lines, into the default graph.
        for stored in [
            "<https://e.example/a> <https://e.example/p> \"x\" .",
            "<https://e.example/a> <https://e.example/p> \"x\" <https://e.example/g> .",
        ] {
            let body = format!("{stored}\n{text}");
            let quads: Vec<_> = oxttl::NQuadsParser::new()
                .for_slice(body.as_bytes())
                .collect::<Result<_, _>>()
                .unwrap();
            assert_eq!(quads.len(), 2, "{body}");
            assert!(quads[1].graph_name.is_default_graph());
            if !stored.contains("/g>") {
                let triples: Vec<_> = oxttl::NTriplesParser::new()
                    .for_slice(body.as_bytes())
                    .collect::<Result<_, _>>()
                    .unwrap();
                assert_eq!(triples.len(), 2, "{body}");
            }
        }
        // A reader's patch inserts them fresh too, one node per label across the request.
        let two = parse_sparql_update(
            b"INSERT DATA { _:b1 <https://e.example/p> \"a\" . } ; \
              INSERT DATA { _:b1 <https://e.example/p> \"b\" . }",
            base,
        )
        .unwrap();
        let stored_b1 = Triple::new(
            oxrdf::BlankNode::new("b1").unwrap(),
            oxrdf::NamedNode::new("https://e.example/p").unwrap(),
            oxrdf::Literal::new_simple_literal("old"),
        );
        let got = apply_patch(std::slice::from_ref(&stored_b1), &two).unwrap();
        assert_eq!(got.len(), 3);
        assert_eq!(got[1].subject, got[2].subject);
        assert_ne!(got[0].subject, got[1].subject);
        // Inside a triple term too, one label stays one fresh node.
        let b1 = oxrdf::BlankNode::new("b1").unwrap();
        let p = oxrdf::NamedNode::new("https://e.example/p").unwrap();
        let inner = Triple::new(b1.clone(), p.clone(), Term::from(b1.clone()));
        let outer = Triple::new(b1.clone(), p, Term::Triple(Box::new(inner)));
        let got = relabeled(&outer, &mut HashMap::new());
        let Term::Triple(got_inner) = &got.object else {
            panic!("{got}")
        };
        assert!(!got.to_string().contains("_:b1 "), "{got}");
        assert_eq!(got.subject, got_inner.subject);
        assert_eq!(Term::from(got.subject.clone()), got_inner.object);
        let deleting = N3Patch {
            deletes: patch.inserts.clone(),
            ..patch
        };
        assert!(appended_ntriples(&deleting).is_none());
    }
    // --- limits on hostile patches ------------------------------------------------------------

    /// Run `f` on a stack of 2 MiB, tokio's default for a worker thread.
    fn on_a_small_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
        std::thread::Builder::new()
            .stack_size(2 << 20)
            .spawn(f)
            .unwrap()
            .join()
            .unwrap()
    }

    fn numbered(n: usize) -> Vec<Triple> {
        (0..n)
            .map(|i| triple(&format!("http://e.ex/s{i}"), "http://e.ex/p", "o"))
            .collect()
    }

    fn where_patch(patterns: &str) -> N3Patch {
        let doc = format!(
            "{PREFIXES}_:r solid:where {{ {patterns} }} ; solid:inserts {{ <#a> <#b> <#c> . }} ."
        );
        parse_n3_patch(doc.as_bytes(), BASE).unwrap()
    }

    #[test]
    fn a_pattern_repeated_many_times_counts_once() {
        on_a_small_stack(|| {
            let patch = where_patch(&"?s ?p ?o . ".repeat(20_000));
            assert_eq!(apply_patch(&numbered(1), &patch).unwrap().len(), 2);
            assert_eq!(
                apply_patch(&numbered(2), &patch).unwrap_err().status(),
                axum::http::StatusCode::CONFLICT
            );
        });
    }

    #[test]
    fn a_long_chain_of_patterns_is_solved_without_recursion() {
        on_a_small_stack(|| {
            let n = 20_000;
            // It starts at a term: which start fits is otherwise a search of every one.
            let chain = |node: &dyn Fn(usize) -> String| {
                (0..n)
                    .map(|i| format!("{} <#next> {} .\n", node(i), node(i + 1)))
                    .collect::<String>()
            };
            let document = chain(&|i| format!("<#n{i}>"));
            let existing: Vec<Triple> = oxttl::TurtleParser::new()
                .with_base_iri(BASE)
                .unwrap()
                .for_slice(document.as_bytes())
                .collect::<Result<_, _>>()
                .unwrap();
            let from_start = |node: &'static str| {
                move |i| match i {
                    0 => "<#n0>".to_owned(),
                    _ => format!("{node}{i}"),
                }
            };
            for node in ["?v", "_:v"] {
                let patch = where_patch(&chain(&from_start(node)));
                assert_eq!(apply_patch(&existing, &patch).unwrap().len(), n + 1);
            }
            let broken = where_patch(&(chain(&from_start("?v")) + "?v7 <#next> <#n9> ."));
            assert_eq!(
                apply_patch(&existing, &broken)
                    .unwrap_err()
                    .status()
                    .as_u16(),
                409
            );
        });
    }

    /// Patterns that share no variable are not multiplied out, wherever the failing one stands.
    #[test]
    fn unconnected_patterns_that_never_match_together_are_a_quick_409() {
        let existing = numbered(5_000);
        for patterns in [
            "?a ?b ?c . ?d ?e ?f . ?g <#never> ?h .",
            "?a ?b ?c . ?d ?e ?f . ?d ?e ?g . ?h ?h ?h .",
            "?a ?b ?c . ?d ?e ?f . ?g ?i ?j .",
        ] {
            let err = apply_patch(&existing, &where_patch(patterns)).unwrap_err();
            assert_eq!(err.status().as_u16(), 409, "{patterns}");
        }
    }

    /// A cycle of odd length does not occur in a graph with two sides, and finding that out takes
    /// a search of every path: past the budget the patch is refused, not answered.
    #[test]
    fn a_search_past_its_budget_is_refused() {
        let mut document = Vec::new();
        for a in 0..40 {
            for b in 0..40 {
                let (a, b) = (format!("http://e.ex/a{a}"), format!("http://e.ex/b{b}"));
                document.push(triple_obj_iri(&a, "http://e.ex/p", &b));
                document.push(triple_obj_iri(&b, "http://e.ex/p", &a));
            }
        }
        let cycle: String = (0..9)
            .map(|i| format!("?v{i} <http://e.ex/p> ?v{} . ", (i + 1) % 9))
            .collect();
        match apply_patch(&document, &where_patch(&cycle)).unwrap_err() {
            ServerError::UnprocessablePatch(why) => assert!(why.contains("too much work"), "{why}"),
            other => panic!("{other:?}"),
        }
        // With a part that settles the outcome whatever the cycle's is, there is an answer.
        for settled in ["?a <http://e.ex/p> ?b .", "?a <#never> ?b ."] {
            let patch = where_patch(&format!("{cycle} {settled}"));
            let err = apply_patch(&document, &patch).unwrap_err();
            assert_eq!(err.status().as_u16(), 409, "{settled}");
        }
    }

    #[test]
    fn many_deletes_and_inserts_do_not_scan_the_document_for_each() {
        let existing = numbered(100_000);
        let part = |from: usize, to: usize| -> Vec<PatTriple> {
            (from..to)
                .map(|i| concrete_pat_triple(&format!("http://e.ex/s{i}"), "http://e.ex/p", "o"))
                .collect()
        };
        let patch = N3Patch {
            conditions: vec![],
            deletes: part(50_000, 100_000),
            inserts: part(0, 200_000),
        };
        let result = apply_patch(&existing, &patch).unwrap();
        assert!(result == numbered(200_000));
    }

    /// One variable bound to a long literal cannot be written out any number of times.
    #[test]
    fn a_long_value_used_many_times_is_refused() {
        let long = "x".repeat(1 << 20);
        let existing = [triple("http://e.ex/s", "http://e.ex/p", &long)];
        let patch = |uses: usize| {
            let inserts: String = (0..uses).map(|i| format!("<#s{i}> <#p> ?o . ")).collect();
            let doc = format!(
                "{PREFIXES}_:r solid:where {{ ?s <http://e.ex/p> ?o . }} ;\n\
                 solid:inserts {{ {inserts} }} ."
            );
            parse_n3_patch(doc.as_bytes(), BASE).unwrap()
        };
        assert_eq!(apply_patch(&existing, &patch(10)).unwrap().len(), 11);
        assert!(matches!(
            apply_patch(&existing, &patch(20_000)),
            Err(ServerError::UnprocessablePatch(_))
        ));
        // Many variables bound to it take no copy each.
        let many: String = (0..20_000)
            .map(|i| format!("?s{i} ?p{i} ?o{i} . "))
            .collect();
        assert_eq!(
            apply_patch(&existing, &where_patch(&many)).unwrap().len(),
            2
        );
    }

    /// The prologue applies to every block after it, a later declaration over an earlier one, and a
    /// request of many blocks does not parse it for each.
    #[test]
    fn a_sparql_update_prologue_holds_for_the_blocks_after_it() {
        let objects = |doc: &str| -> Result<Vec<String>, u16> {
            let patch = parse_sparql_update(doc.as_bytes(), BASE);
            let inserts = patch.map_err(|e| e.status().as_u16())?.inserts;
            let object = |t: PatTriple| match t.object {
                PatTerm::Term(t) => t.to_string(),
                other => panic!("{other:?}"),
            };
            Ok(inserts.into_iter().map(object).collect())
        };
        let two = "PREFIX p: <http://a.ex/>\nBASE <http://b.ex/x/>\n\
            INSERT DATA { <s> p:p p:o , <o> . } ;\n\
            PREFIX p: <../y/>\n@base <z/> .\nINSERT DATA { <s> p:p p:o , <o> . }";
        let want = [
            "http://a.ex/o",
            "http://b.ex/x/o",
            "http://b.ex/y/o",
            "http://b.ex/x/z/o",
        ];
        assert_eq!(objects(two).unwrap(), want.map(|iri| format!("<{iri}>")));
        // A prefix a block declares is its own.
        let own = "INSERT DATA { @prefix q: <http://a.ex/> . q:s q:p q:o . }";
        assert_eq!(objects(own).unwrap(), ["<http://a.ex/o>"]);
        assert_eq!(
            objects(&format!("{own} ; INSERT DATA {{ q:s q:p q:o . }}")),
            Err(422)
        );
        for line in [
            "PREFIX p <a:b>",
            "PREFIX p: <a:b> . p:s p:p p:o",
            "BASE <a b>",
        ] {
            let doc = format!("{line}\nINSERT DATA {{ <a:s> <a:p> <a:o> . }}");
            assert_eq!(objects(&doc), Err(422), "{line}");
        }
        let prologue: String = (0..300)
            .map(|i| format!("PREFIX p{i}: <a:b>\n"))
            .collect();
        let blocks = "INSERT DATA { <a:s> <a:p> 1 . } ;".repeat(2_000);
        assert_eq!(objects(&(prologue + &blocks)).unwrap().len(), 2_000);
    }

    /// Prefixes and bases that take their text from the base before them are refused, in one block
    /// of declarations or in several, and so are long names that a parser holds.
    #[test]
    fn declarations_that_expand_too_far_are_refused() {
        let refused = |patch: Result<N3Patch, ServerError>| match patch {
            Err(ServerError::UnprocessablePatch(why)) => why.contains("too much text"),
            _ => false,
        };
        let long = format!("http://h/{}/", "a".repeat(300_000));
        let solid = "@prefix solid: <http://www.w3.org/ns/solid/terms#> .";
        let insert = "_:p solid:inserts { <a:s> <a:p> 1 } .";
        for declared in [
            format!("@base <{long}> .\n{}", "@prefix p: <x/:> .\n".repeat(30_000)),
            "@base <aaaaaaaa/:/> .\n".repeat(20_000),
            format!("@prefix p: <{long}> . {}", "p:.\n".repeat(100_000)),
        ] {
            let doc = format!("{solid}\n{declared}{insert}");
            assert!(refused(parse_n3_patch(doc.as_bytes(), BASE)), "{declared:.40}");
        }
        let block = "INSERT DATA { <a:s> <a:p> 1 . } ;\n";
        for (declared, empty) in [
            (format!("BASE <{long}>\n"), "INSERT DATA { } ;\n"),
            (format!("BASE <{long}>\n"), block),
            (format!("BASE <{long}>\n"), ""),
        ] {
            let prefixes = "PREFIX p: <x/:>\n".repeat(30_000);
            let doc = format!("{declared}{empty}{prefixes}{block}");
            assert!(refused(parse_sparql_update(doc.as_bytes(), BASE)), "{empty}");
        }
        let chained = format!("BASE <aaaaaaaa/:/>\n{}", "INSERT DATA { } ;\n").repeat(20_000);
        assert!(refused(parse_sparql_update((chained + block).as_bytes(), BASE)));
        // Each block copies the prefixes, so their text counts for each.
        let prefixes: String = (0..20).map(|i| format!("PREFIX p{i}: <x{i}/:>\n")).collect();
        let doc = format!("BASE <{}>\n{prefixes}{}", &long[..30_000], block.repeat(1_000));
        assert!(refused(parse_sparql_update(doc.as_bytes(), BASE)));
        let doc = format!("BASE <http://h/a/>\n{prefixes}{}", block.repeat(1_000));
        assert_eq!(parse_sparql_update(doc.as_bytes(), BASE).unwrap().inserts.len(), 1_000);
    }

    /// Triple terms at the deepest a parser takes are inserted, deleted, compared, printed and
    /// dropped within a small stack.
    #[test]
    fn the_deepest_triple_terms_fit_a_small_stack() {
        on_a_small_stack(|| {
            let deep = format!(
                "_:s <a:p> {}_:o{} .",
                "<<( _:b <a:p> ".repeat(128),
                " )>>".repeat(128)
            );
            let insert = parse_sparql_update(format!("INSERT DATA {{ {deep} }}").as_bytes(), BASE);
            let insert = insert.unwrap();
            assert!(appended_ntriples(&insert).unwrap().unwrap().contains(")>>"));
            let existing = apply_patch(&[], &insert).unwrap();
            assert_eq!(apply_patch(&existing, &insert).unwrap(), existing);
            let delete = N3Patch {
                conditions: where_patch("?s ?p ?o .").conditions,
                deletes: insert.inserts,
                inserts: vec![],
            };
            assert!(apply_patch(&existing, &delete).unwrap().is_empty());
            let doc = format!("DELETE DATA {{ {} }}", deep.replace("_:b", "<a:b>"));
            let absent = parse_sparql_update(doc.as_bytes(), BASE).unwrap();
            let err = apply_patch(&existing, &absent).unwrap_err();
            assert_eq!(err.status().as_u16(), 409);
        });
    }

    /// The patch engine in its plainest form: every pattern against every triple, in the order
    /// written, and every membership test a scan.
    mod naive {
        use super::*;

        type Mapping = HashMap<String, Term>;

        fn unify(pattern: &PatTerm, term: Term, mapping: &mut Mapping) -> bool {
            match pattern {
                PatTerm::Term(t) => *t == term,
                _ => *mapping.entry(binding_key(pattern)).or_insert(term.clone()) == term,
            }
        }

        fn solve(
            patterns: &[PatTriple],
            graph: &[Triple],
            so_far: Mapping,
            out: &mut Vec<Mapping>,
        ) {
            let Some((first, rest)) = patterns.split_first() else {
                if !out.contains(&so_far) {
                    out.push(so_far);
                }
                return;
            };
            for t in graph {
                let mut mapping = so_far.clone();
                if unify(&first.subject, t.subject.clone().into(), &mut mapping)
                    && unify(&first.predicate, t.predicate.clone().into(), &mut mapping)
                    && unify(&first.object, t.object.clone(), &mut mapping)
                {
                    solve(rest, graph, mapping, out);
                }
            }
        }

        fn fill(template: &[PatTriple], mapping: &Mapping) -> Result<Vec<Triple>, u16> {
            let value = |t: &PatTerm| match t {
                PatTerm::Term(t) => t.clone(),
                _ => mapping[&binding_key(t)].clone(),
            };
            template
                .iter()
                .map(|t| {
                    let subject: NamedOrBlankNode = match value(&t.subject) {
                        Term::NamedNode(n) => n.into(),
                        Term::BlankNode(b) => b.into(),
                        _ => return Err(422),
                    };
                    let Term::NamedNode(predicate) = value(&t.predicate) else {
                        return Err(422);
                    };
                    Ok(Triple::new(subject, predicate, value(&t.object)))
                })
                .collect()
        }

        /// The patched triples, or the number of mappings and the status of the refusal.
        pub fn apply(existing: &[Triple], patch: &N3Patch) -> (usize, Result<Vec<Triple>, u16>) {
            let mut found = Vec::new();
            solve(&patch.conditions, existing, Mapping::new(), &mut found);
            let [mapping] = found.as_slice() else {
                return (found.len(), Err(409));
            };
            let result = fill(&patch.deletes, mapping).and_then(|deletes| {
                let inserts = fill(&patch.inserts, mapping)?;
                if deletes.iter().any(|d| !existing.contains(d)) {
                    return Err(409);
                }
                let mut result = Vec::new();
                let kept = existing.iter().filter(|t| !deletes.contains(t));
                for t in kept.chain(&inserts) {
                    if !result.contains(t) {
                        result.push(t.clone());
                    }
                }
                Ok(result)
            });
            (1, result)
        }
    }

    #[test]
    fn random_patches_do_what_the_plain_engine_does() {
        let mut state = 0x9e37_79b9_7f4a_7c15_u64;
        let mut below = |n: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 32) as usize % n
        };
        let iri = |i: usize| oxrdf::NamedNode::new(format!("http://e.ex/{i}")).unwrap();
        let blank = |i: usize| oxrdf::BlankNode::new(format!("b{i}")).unwrap();
        let object = |i: usize| -> Term {
            match i {
                0..=2 => iri(i).into(),
                3..=4 => blank(i).into(),
                5 => oxrdf::Literal::new_simple_literal("l").into(),
                6 => oxrdf::Literal::from(1).into(),
                _ => Term::Triple(Box::new(Triple::new(iri(0), iri(1), iri(2)))),
            }
        };
        let var = |i: usize| match i {
            0..=3 => PatTerm::Var(Variable::new(format!("v{i}")).unwrap()),
            _ => PatTerm::WhereBlank(format!("v{}", i - 4)),
        };
        let mut outcomes = std::collections::BTreeMap::new();
        for round in 0..40_000 {
            let size = 1 + below(9);
            let existing: Vec<Triple> = (0..size)
                .map(|_| {
                    let subject: NamedOrBlankNode = match below(5) {
                        i @ 0..=2 => iri(i).into(),
                        i => blank(i).into(),
                    };
                    Triple::new(subject, iri(below(3)), object(below(8)))
                })
                .collect();
            // Start from the document's own triples, so that patterns match often.
            let mut pattern = |vars: usize| {
                let t = &existing[below(size)];
                let mut slot = |term: Term| match below(10) {
                    0..=5 => var(below(vars)),
                    6 => PatTerm::Term(object(below(5))),
                    _ => PatTerm::Term(term),
                };
                PatTriple {
                    subject: slot(t.subject.clone().into()),
                    predicate: slot(t.predicate.clone().into()),
                    object: slot(t.object.clone()),
                }
            };
            let conditions: Vec<PatTriple> = (0..1 + round % 5).map(|_| pattern(7)).collect();
            let used = collect_vars(&conditions);
            let mut template = |most: usize| -> Vec<PatTriple> {
                let mut filled: Vec<PatTriple> = (0..round % most).map(|_| pattern(4)).collect();
                filled.retain(|t| pat_triple_vars(t).all(|v| used.contains(v.as_str())));
                filled
            };
            let patch = N3Patch {
                deletes: template(3),
                inserts: template(4),
                conditions,
            };
            let (mappings, want) = naive::apply(&existing, &patch);
            let got = apply_patch(&existing, &patch);
            match (&got, mappings) {
                (Err(ServerError::Conflict(why)), 0) => assert!(why.contains("no solution")),
                (Err(ServerError::Conflict(why)), 2..) => assert!(why.contains("multiple")),
                _ => assert_eq!(mappings, 1, "{existing:?} {patch:?} {got:?}"),
            }
            *outcomes.entry((mappings.min(2), want.is_ok())).or_insert(0) += 1;
            let got = got.map_err(|e| e.status().as_u16());
            assert_eq!(got, want, "{existing:?} {patch:?}");
        }
        for outcome in [(0, false), (1, false), (1, true), (2, false)] {
            let seen = outcomes.get(&outcome).copied().unwrap_or(0);
            assert!(seen > 1_000, "{outcome:?}: {outcomes:?}");
        }
    }
}
