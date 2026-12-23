//! A private cut needs evidence that its ORDER BY can distinguish rows.
//! Keep complete cells through expression evaluation. Only the final sort
//! key collapses numeric peers. The examples contain no wallet data.
use super::*;
use crate::plan::{Comparison, Expr, OrderExamples, Scope};
use ark_relations::gr1cs::SynthesisError::AssignmentMissing;
use oxrdf::{BlankNode, Literal, Term};
use sparq_merkle_suite::columns::{WIDE_IRI_BYTES, WIDE_TEXT_BYTES};
use std::collections::BTreeSet;

struct Proposal {
    page: usize,
    atoms: [Atom; 3],
    required: bool,
}

impl Proposal {
    fn endpoints(&self) -> impl Iterator<Item = usize> + Clone + '_ {
        [0, 2].into_iter().filter_map(|j| match self.atoms[j] {
            Atom::Param(i) => Some(i),
            Atom::Var(_) => None,
        })
    }
}

#[derive(Default)]
struct Inputs<'a> {
    terms: &'a [Term],
    vars: Scope,
    // An EBV required by a filter can reach a lookup through a BIND.
    // Keep conflicting requirements unprioritized.
    outcomes: BTreeMap<Var, Option<bool>>,
    params: BTreeSet<usize>,
    lookup_params: BTreeSet<usize>,
    deferred: BTreeSet<usize>,
    excluded: BTreeSet<usize>,
    forbidden: Vec<(usize, usize, usize)>,
    deferred_vars: Scope,
    pages: BTreeSet<usize>,
    scans: Vec<Proposal>,
}

impl Inputs<'_> {
    fn atom(&mut self, a: &Atom) {
        match a {
            Atom::Var(v) => {
                self.vars.insert(*v);
            }
            Atom::Param(i) => {
                self.params.insert(*i);
            }
        }
    }

    // Equality and a singleton IN have the same Boolean truth table.
    // A non-Boolean constant gives no priority to either outcome.
    fn equality(&mut self, a: &Expr, b: &Expr, bound: Option<&Node>, required: Option<bool>) {
        for (operand, other) in [(a, b), (b, a)] {
            let outcome = required.and_then(|expected| {
                let Expr::Term(Atom::Param(i)) = other else {
                    return None;
                };
                let Term::Literal(l) = self.terms.get(*i)? else {
                    return None;
                };
                Some(crate::plan::boolean_value(l)? == expected)
            });
            self.outcome(operand, bound, outcome);
        }
    }

    // Only a necessary negative conjunct rules out seeding its pattern.
    // In alternatives and computed expressions try the ordinary proposals.
    fn test(&mut self, t: &Test, required: Option<bool>, bound: Option<&Node>) {
        match t {
            Test::Exists(n) => {
                if let Some((page, atoms)) = lookup(n) {
                    self.pages.insert(page);
                    for atom in atoms {
                        if let Atom::Param(i) = atom {
                            self.lookup_params.insert(*i);
                        } else {
                            self.atom(atom);
                        }
                    }
                    if let Op::Filter(t, _) = &n.op {
                        self.test(t, None, bound);
                    }
                    if page != 0 {
                        let proposal = Proposal {
                            page,
                            atoms: atoms.clone(),
                            required: required == Some(true),
                        };
                        if required == Some(false) {
                            // The pattern must be absent. Its endpoints can
                            // still occur in other triples on this page.
                            self.excluded.extend(proposal.endpoints());
                            // A guarded lookup can fail even when its triple
                            // exists. Only an unconditional ground exclusion
                            // rules out that exact source triple.
                            if let (Op::Scan(..), [Atom::Param(s), _, Atom::Param(o)]) =
                                (&n.op, atoms)
                            {
                                self.forbidden.push((page, *s, *o));
                            }
                        } else {
                            self.scans.push(proposal);
                        }
                    }
                }
            }
            Test::Not(a) => self.test(a, required.map(|v| !v), bound),
            Test::And(a, b) | Test::Or(a, b) => {
                let needed = required.filter(|v| *v == matches!(t, Test::And(..)));
                self.test(a, needed, bound);
                self.test(b, needed, bound);
            }
            Test::Compare(Comparison::Eq, a, b) => self.equality(a, b, bound, required),
            Test::Compare(_, a, b) => {
                self.expr(a, bound);
                self.expr(b, bound);
            }
            Test::Ebv(x) => self.outcome(x, bound, required),
            Test::Bound(v) => {
                self.vars.insert(*v);
            }
            Test::In(a, xs) if xs.len() == 1 => self.equality(a, &xs[0], bound, required),
            Test::In(a, xs) => {
                self.expr(a, bound);
                for x in xs {
                    self.expr(x, bound);
                }
            }
        }
    }

    // Keep the skipped arm's parameters for validation. Its bindings
    // supply fallback terms only, even through a chain of copies.
    fn defer(&mut self, e: &Expr) {
        let mut tail = Self::default();
        tail.expr(e, None);
        self.deferred_vars.extend(tail.vars);
        self.deferred.extend(tail.params);
        self.deferred
            .extend(tail.scans.iter().flat_map(Proposal::endpoints));
        self.lookup_params.extend(tail.lookup_params);
    }

    fn consumes(&mut self, v: &Var, e: &Expr) -> bool {
        let fallback = self.deferred_vars.remove(v);
        if self.vars.remove(v) {
            return true;
        }
        if fallback {
            self.defer(e);
        }
        false
    }

    fn project(&mut self, schema: &Scope) {
        self.vars.retain(|v| schema.contains(v));
        self.outcomes.retain(|v, _| schema.contains(v));
        self.deferred_vars.retain(|v| schema.contains(v));
    }

    fn expr(&mut self, e: &Expr, bound: Option<&Node>) {
        self.outcome(e, bound, None);
    }

    // Only a Boolean result or a known IF arm carries the required
    // truth value. Neither arm of an uncertain choice is mandatory.
    fn outcome(&mut self, e: &Expr, bound: Option<&Node>, required: Option<bool>) {
        match e {
            Expr::Term(a) => {
                self.atom(a);
                if let (Atom::Var(v), Some(value)) = (a, required) {
                    self.outcomes
                        .entry(*v)
                        .and_modify(|old| {
                            if *old != Some(value) {
                                *old = None;
                            }
                        })
                        .or_insert(Some(value));
                }
            }
            Expr::Plus(a) => self.expr(a, bound),
            Expr::Math(_, a, b, _) => {
                self.expr(a, bound);
                self.expr(b, bound);
            }
            Expr::Truth(t) => self.test(t, required, bound),
            Expr::If(t, a, b) => {
                self.test(t, None, bound);
                let guaranteed = |v: &Var| bound.is_some_and(|node| node.guaranteed().contains(v));
                let arms = match t.as_ref() {
                    Test::Bound(v) if guaranteed(v) => Some((a, b)),
                    Test::Not(t) if matches!(t.as_ref(), Test::Bound(v) if guaranteed(v)) => {
                        Some((b, a))
                    }
                    _ => None,
                };
                if let Some((live, skipped)) = arms {
                    self.outcome(live, bound, required);
                    self.defer(skipped);
                } else {
                    self.expr(a, bound);
                    self.expr(b, bound);
                }
            }
            Expr::Coalesce(xs) if xs.len() == 1 => self.outcome(&xs[0], bound, required),
            Expr::Coalesce(xs) | Expr::Call(_, xs) => {
                for x in xs {
                    self.expr(x, bound);
                }
            }
        }
    }
}

// Keep the lookup fragment finite. A BOUND guard can refer to the
// substituted outer row as well as the scanned triple.
pub(super) fn lookup(node: &Node) -> Option<(usize, &[Atom; 3])> {
    let scan = match &node.op {
        Op::Filter(Test::Bound(_), scan) => scan.as_ref(),
        _ => node,
    };
    let Op::Scan(page, atoms @ [_, Atom::Param(_), _]) = &scan.op else {
        return None;
    };
    (node.graph.is_none() && scan.graph.is_none() && *page < PAGES.len()).then_some((*page, atoms))
}

fn cell(term: &Term) -> Option<Cell> {
    let [id, kind, value] = promotion::encode(term).ok()?.map(Wire::Constant);
    Some(Cell { id, kind, value })
}

// Deduplicate by RDF term before charging a place. The comparison
// value would collapse distinct lexical peers.
fn add_examples(cells: &mut Vec<Example>, candidates: impl Iterator<Item = Example>) {
    let limit = cells.len() + 4;
    for candidate in candidates {
        if cells.iter().any(|x| x.term == candidate.term) {
            continue;
        }
        cells.push(candidate);
        if cells.len() == limit {
            break;
        }
    }
}

// IRIs and plain text share their existing per-column allowance across
// both passes. Save the boundary so fallback rows can be visited last.
fn add_terms(
    cells: &mut Vec<Example>,
    live: impl Iterator<Item = Example>,
    fallback: impl Iterator<Item = Example>,
) -> usize {
    let limit = cells.len() + 4;
    add_examples(cells, live);
    let split = cells.len();
    if split < limit {
        add_examples(cells, fallback);
        cells.truncate(limit);
    }
    split
}

// Try the nearest representable quantities on either side of a
// written numeric bound. The normal object and row checks still apply.
fn neighbors(term: &Term) -> Option<[Term; 4]> {
    use ark_ff::{BigInteger, PrimeField};
    let [_, kind, value] = encode(term).ok()?;
    if ![INT, DEC, DEC_ZERO].iter().any(|&k| kind == Fr::from(k)) {
        return None;
    }
    // Table quantities are strictly inside ±2^125 at the fixed scale.
    let bytes = (value + Fr::from(OFFSET)).into_bigint().to_bytes_le();
    let n = i128::from_le_bytes(bytes[..16].try_into().unwrap()) - OFFSET as i128;
    // Zero is already in the base set. When only three slots remain
    // after the bound, prefer two neighbors on the far side of it.
    let step = if n < 0 { -1 } else { 1 };
    Some([step, -step, 2 * step, -2 * step].map(|delta| number(n + delta, DEC)))
}

// Within each group try written bounds before their numeric neighbors.
fn quantities<'a>(
    terms: impl Iterator<Item = &'a Term> + Clone + 'a,
    object: impl Fn(&Term) -> Option<Example> + Copy + 'a,
) -> impl Iterator<Item = Example> + 'a {
    terms
        .clone()
        .filter(|t| matches!(t, Term::Literal(l) if quantity_key(l).is_some()))
        .filter_map(object)
        .chain(
            terms
                .filter_map(neighbors)
                .flatten()
                .filter_map(move |t| object(&t)),
        )
}

mod examples;
mod identity;
use examples::{Example, Page};
mod pins;

// No comparison may cross example databases. A same-page EXISTS can
// observe the other member, so retry the whole pair with a known row.
enum Variation {
    Different,
    KeepFirst,
    KeepSecond,
    Tied,
    Neither,
}

// The limit covers all attempted keys together, including VALUES.
const EXAMPLE_ROWS: usize = 512;
const DISTINCT_KEYS: usize = 32;

#[derive(Default)]
struct Trials {
    rows: usize,
    policy_sensitive: bool,
    examples: OrderExamples,
}

impl Trials {
    fn charge(&mut self, rows: usize) -> bool {
        self.rows = self.rows.saturating_add(rows);
        self.rows <= EXAMPLE_ROWS
    }
}

// Trace each key from consumer to source. A projection can hide an earlier
// binding of the same name. Row masks can still select only tied rows.
struct Key<'a> {
    expr: &'a Expr,
    key_steps: Vec<&'a Node>,
    filters: Vec<&'a Node>,
    masks: Inputs<'a>,
    signed: bool,
    direct: bool,
    source: &'a Node,
    inputs: Inputs<'a>,
    pins: &'a BTreeMap<Var, pins::Pin>,
}

impl<'a> Key<'a> {
    fn new(
        expr: &'a Expr,
        trace: &'a pins::Trace<'a>,
        signed: bool,
        input: &Node,
        terms: &'a [Term],
    ) -> Option<Self> {
        let mut inputs = Inputs::default();
        inputs.expr(expr, Some(input));
        let mut masks = Inputs {
            terms,
            ..Inputs::default()
        };
        let mut key_steps = Vec::new();
        let mut filters = Vec::new();
        let mut direct = matches!(expr, Expr::Term(Atom::Var(_)));
        for &node in &trace.steps {
            match &node.op {
                Op::Extend(v, e, child) => {
                    if inputs.consumes(v, e) {
                        inputs.expr(e, Some(child));
                        key_steps.push(node);
                        direct &= matches!(e, Expr::Term(Atom::Var(_)));
                    }
                    if masks.consumes(v, e) {
                        // Propose a correlated triple using the source of a
                        // direct copy. Evaluation still uses the bound name.
                        if let Expr::Term(origin) = e {
                            for proposal in &mut masks.scans {
                                for atom in &mut proposal.atoms {
                                    if atom.variable() == Some(*v) {
                                        *atom = origin.clone();
                                    }
                                }
                            }
                        }
                        let required = masks.outcomes.remove(v).flatten();
                        masks.outcome(e, Some(child), required);
                        filters.push(node);
                    }
                }
                Op::Project(_) => {
                    inputs.project(&node.schema);
                    masks.project(&node.schema);
                    key_steps.push(node);
                    filters.push(node);
                }
                Op::Filter(test, child) => {
                    masks.test(test, Some(true), Some(child));
                    filters.push(node);
                }
                _ => return None,
            }
        }
        // Repeated references to the same pattern can have different
        // parameter slots. Seed that pattern once, even across IF arms.
        // A speculative occurrence must not hide a required one.
        masks.scans.sort_by_key(|scan| !scan.required);
        let mut patterns = BTreeSet::new();
        masks.scans.retain(|Proposal { page, atoms, .. }| {
            let pattern = atoms.each_ref().map(|atom| match atom {
                Atom::Var(v) => (false, *v),
                Atom::Param(i) => (true, trace.ids[*i]),
            });
            patterns.insert((*page, pattern))
        });
        Some(Self {
            expr,
            key_steps,
            filters,
            masks,
            direct,
            signed,
            source: trace.source,
            inputs,
            pins: &trace.pins,
        })
    }

    // Evaluate the source, its row masks and the selected key together.
    // Keep source parameters separate from the examples drawn from the key.
    fn database(&self, params: &[Term], examples: OrderExamples) -> Option<Database> {
        let mut source = Inputs::default();
        match &self.source.op {
            Op::Values(rows) => {
                for (_, atom) in rows.iter().flatten() {
                    source.atom(atom);
                }
            }
            Op::Scan(_, atoms) => {
                for atom in atoms {
                    source.atom(atom);
                }
            }
            _ => return None,
        }
        for pin in self.pins.values() {
            source.params.extend(pin.indices());
        }
        source.params.extend(&self.masks.params);
        source.params.extend(&self.inputs.deferred);
        source.params.extend(&self.masks.deferred);
        source.params.extend(&self.inputs.lookup_params);
        source.params.extend(&self.masks.lookup_params);
        let mut required_predicates = BTreeMap::new();
        let mut cells = vec![Cell::empty(); params.len()];
        for &i in self.inputs.params.union(&source.params) {
            cells[i] = cell(params.get(i)?)?;
            if let Term::NamedNode(p) = &params[i] {
                if let Some((name, _)) = examples.facts().find(|(name, _)| *name == p.as_str()) {
                    required_predicates.insert(i, name);
                }
            }
        }
        Some(Database {
            params: cells,
            examples,
            required_predicates,
            ..Default::default()
        })
    }

    // Before adding auxiliary pages, a missing lookup is unknown.
    // A false conjunct can still disqualify a row independently. Never
    // split an alternative, a negation or an expression inside a test.
    fn possible(db: &Database, test: &Test, row: &Row) -> Result<bool> {
        if let Test::And(left, right) = test {
            return Ok(Self::possible(db, left, row)? && Self::possible(db, right, row)?);
        }
        match db.test(test, row, None) {
            Ok(truth) => truth.yes().value(),
            Err(AssignmentMissing) => Ok(true),
            Err(e) => Err(e),
        }
    }

    // Walk just the dependencies of one consumer. Unsupported lookups
    // propagate through bindings, including copies and BOUND. They can
    // never pass a filter by themselves or expose a fallback.
    fn apply(
        db: &mut Database,
        source: &Row,
        steps: &[&Node],
        partial: bool,
    ) -> Result<Option<Row>> {
        let mut row = source.clone();
        db.unknown = Some(Scope::new());
        for node in steps.iter().rev() {
            match &node.op {
                Op::Project(_) => {
                    row.cells.retain(|v, _| node.schema.contains(v));
                    db.unknown
                        .as_mut()
                        .unwrap()
                        .retain(|v| node.schema.contains(v));
                }
                Op::Filter(test, _) => {
                    let passes = if partial {
                        Self::possible(db, test, &row)?
                    } else {
                        db.test(test, &row, None)?.yes().value()?
                    };
                    if !passes {
                        return Ok(None);
                    }
                }
                Op::Extend(v, e, _) => match db.expr(e, &row, None) {
                    Ok(x) => {
                        row.cells.insert(*v, x);
                    }
                    Err(AssignmentMissing) => {
                        db.unknown.as_mut().unwrap().insert(*v);
                    }
                    Err(e) => return Err(e),
                },
                _ => unreachable!(),
            }
        }
        Ok(Some(row))
    }

    fn value(&self, db: &mut Database, row: &Row, subject: Option<&Example>) -> Option<Vec<Fr>> {
        if row.live != Bit::TRUE {
            return None;
        }
        for (&v, pin) in self.pins {
            if !pin.accepts(&row.get(v), db).ok()? {
                return None;
            }
        }
        let row = Self::apply(db, row, &self.key_steps, false).ok()??;
        let x = db.expr(self.expr, &row, None).ok()?;
        if self.signed {
            let subject = subject?;
            let Term::NamedNode(iri) = &subject.term else {
                return None;
            };
            if x.id.value().ok()? != subject.cell.id.value().ok()? {
                return None;
            }
            return Some(subject_key(iri)?.to_vec());
        }
        Some(vec![order::key(&x, &row.live).ok()?.value().ok()?])
    }

    fn passes(&self, db: &mut Database, row: &Row) -> bool {
        matches!(Self::apply(db, row, &self.filters, false), Ok(Some(_)))
    }

    fn varies(
        &self,
        db: &mut Database,
        params: &[Term],
        profile: u64,
        trials: &mut Trials,
        source: &[(&Example, &Example)],
        required_pair: bool,
    ) -> Result<Variation> {
        // Drop all auxiliary pages before reading keys. Even when a
        // filter uses a lookup, that lookup cannot supply an order key.
        let primary = match self.source.op {
            Op::Scan(page, _) => Some(page),
            _ => None,
        };
        db.pages.retain(|&page, _| Some(page) == primary);
        let rows = db.eval(self.source, &Row::unit(), None)?;
        if !trials.charge(rows.len()) {
            return Err(AssignmentMissing);
        }
        // Both rows must survive in a two-subject search. Source
        // comparisons are already charged. Avoid auxiliary trials on
        // impossible pairs, but rerun all filters on every real trial.
        if required_pair
            && self
                .masks
                .scans
                .iter()
                .any(|scan| Some(scan.page) != primary)
            && rows
                .iter()
                .any(|row| matches!(Self::apply(db, row, &self.filters, true), Ok(None)))
        {
            return Ok(Variation::Neither);
        }
        let keys: Vec<_> = rows
            .iter()
            .enumerate()
            .map(|(i, row)| self.value(db, row, source.get(i).map(|p| p.0)))
            .collect();
        // A fixed predicate assigned to page zero cannot occur on any
        // listed page. The filter checks required facts separately.
        for &page in &self.masks.pages {
            db.pages.entry(page).or_default();
        }
        let scans: Vec<_> = self
            .masks
            .scans
            .iter()
            .filter(|scan| Some(scan.page) != primary)
            .collect();

        // First try empty auxiliary pages. Each eligible row must pass
        // every original FILTER, including its computed dependencies.
        let mut first = None;
        let mut tied = false;
        for (i, key) in keys.iter().enumerate() {
            let Some(key) = key else { continue };
            if self.passes(db, &rows[i]) {
                tied = first.is_some();
                if first.get_or_insert((i, key)).1 != key {
                    return Ok(Variation::Different);
                }
            }
        }
        if !scans.is_empty() {
            // A speculative branch can propose a triple forbidden by a
            // negative conjunct. Try required facts alone first when the
            // two sets differ. Retain the combined and individual trials.
            let required = scans.partition_point(|scan| scan.required);
            let mixed = required > 0 && required < scans.len();
            // A single proposal leaves another required page empty.
            // On the same page, one triple can satisfy several patterns.
            let separate = scans[..required]
                .iter()
                .any(|scan| scan.page != scans[0].page);
            let attempts = usize::from(!mixed)..if separate { 2 } else { 4 };
            for (i, a) in keys.iter().enumerate() {
                let Some(a) = a else { continue };
                for (j, b) in keys.iter().enumerate().skip(i + 1) {
                    let Some(b) = b else { continue };
                    // A tie cannot authorize a cut. On a scan we still
                    // need to know which row can anchor the next pair.
                    if a == b && (primary.is_none() || tied) {
                        continue;
                    }
                    // Distinct patterns can propose the same facts after
                    // substitution, deduplication and capacity checks.
                    // Reuse a trial only for this pair of source rows.
                    let mut tried = BTreeSet::new();
                    for attempt in attempts.clone() {
                        for scan in &scans {
                            db.pages.get_mut(&scan.page).unwrap().clear();
                        }
                        for (k, scan) in scans.iter().enumerate() {
                            for (r, index) in [i, j].into_iter().enumerate() {
                                let seed = if scans.len() == 1 { r } else { k };
                                if (attempt == 0 && scan.required)
                                    || attempt == 1
                                    || attempt == seed + 2
                                {
                                    examples::propose(
                                        db,
                                        profile,
                                        params,
                                        source,
                                        &rows[index],
                                        scan,
                                    );
                                }
                            }
                        }
                        // Empty auxiliary pages were already checked above.
                        let facts = examples::auxiliary(db, primary)?;
                        if facts.is_empty() || !tried.insert(facts) {
                            continue;
                        }
                        if !trials.charge(2) {
                            return Err(AssignmentMissing);
                        }
                        let left = self.passes(db, &rows[i]);
                        let right = self.passes(db, &rows[j]);
                        if left && right {
                            return Ok(if a == b {
                                Variation::Tied
                            } else {
                                Variation::Different
                            });
                        }
                        // A lone survivor is only a hint for a later retry.
                        if left {
                            first.get_or_insert((i, a));
                        }
                        if right {
                            first.get_or_insert((j, b));
                        }
                    }
                }
            }
        }
        Ok(match first {
            None => Variation::Neither,
            Some(_) if tied => Variation::Tied,
            Some((1, _)) => Variation::KeepSecond,
            Some(_) => Variation::KeepFirst,
        })
    }

    fn prove(
        &self,
        db: &mut Database,
        params: &[Term],
        profile: u64,
        trials: &mut Trials,
        later: &[Self],
    ) -> bool {
        match &self.source.op {
            // Preserve the actual joint rows and UNDEF cells.
            Op::Values(_) => matches!(
                self.varies(db, params, profile, trials, &[], false),
                Ok(Variation::Different)
            ),
            Op::Scan(page, [s, Atom::Param(p), o]) if *page != 0 && *page < PAGES.len() => {
                let predicate = PAGES[*page].0;
                // Key lookups and required same-page matches can constrain
                // a source term as strongly as a direct expression. Keep
                // their endpoints ahead of unrelated filter constants.
                let primary = |scan: &&Proposal| scan.page == *page;
                let key = self.inputs.scans.iter().filter(primary);
                let required = self
                    .masks
                    .scans
                    .iter()
                    .filter(primary)
                    .filter(|s| s.required);
                let others = self.inputs.scans.iter().chain(&self.masks.scans);
                let live = self
                    .inputs
                    .params
                    .iter()
                    .copied()
                    .chain(key.chain(required.clone()).flat_map(Proposal::endpoints))
                    .chain(self.masks.params.iter().copied())
                    .chain(others.flat_map(Proposal::endpoints))
                    .map(|i| &params[i]);
                // IRIs and strings have a shared fallback allowance.
                // Merge their parameter positions before taking that prefix.
                let mut fallback = self.masks.excluded.clone();
                fallback.extend(&self.inputs.deferred);
                fallback.extend(&self.masks.deferred);
                let fallback = fallback.iter().map(|&i| &params[i]);
                let sample = Page {
                    index: *page,
                    profile,
                    predicate: db.params[*p].clone(),
                };
                let pin = |a: &Atom| a.variable().and_then(|v| self.pins.get(&v));
                let allowed = |a: &Atom, x: &Example| {
                    pin(a).is_none_or(|p| p.accepts(&x.cell, db).unwrap_or(false))
                };
                let forbidden = |subject: &Term, object: &Term| {
                    self.masks.forbidden.iter().any(|&(p, i, j)| {
                        p == *page && params[i] == *subject && params[j] == *object
                    })
                };
                let object = |t: &Term| {
                    sample.object(t).filter(|x| {
                        allowed(o, x) && !matches!(s, Atom::Param(i) if forbidden(&params[*i], t))
                    })
                };
                let fixed = |a: &Atom| match a {
                    Atom::Param(i) => Some(*i),
                    Atom::Var(v) => self.pins.get(v).and_then(pins::Pin::fixed),
                };
                // Bound public work even when a key contains a long IN list.
                // An incomplete search cannot authorize a private cut.
                let iris = |subject: bool| {
                    let iri = |t: &Term| {
                        sample.subject(t).filter(|x| {
                            if subject {
                                allowed(s, x)
                                    && !matches!(o, Atom::Param(i) if forbidden(t, &params[*i]))
                            } else {
                                allowed(o, x)
                                    && !matches!(s, Atom::Param(i) if forbidden(&params[*i], t))
                            }
                        })
                    };
                    let mut examples = ["urn:a", "urn:b"]
                        .into_iter()
                        .filter_map(|s| iri(&NamedNode::new_unchecked(s).into()))
                        .collect();
                    let split = add_terms(
                        &mut examples,
                        live.clone().filter_map(iri),
                        fallback.clone().filter_map(iri),
                    );
                    (examples, split)
                };
                let (subjects, live_subjects) = match fixed(s) {
                    Some(i) => {
                        let subjects = sample.subject(&params[i]).into_iter().collect::<Vec<_>>();
                        let count = subjects.len();
                        (subjects, count)
                    }
                    None => {
                        let (mut subjects, mut count) = iris(true);
                        if !ground(predicate) && !ordered_subject(*page, profile) {
                            let blank = BlankNode::new("example").unwrap();
                            subjects.insert(count, Example::new(&blank.into()).unwrap());
                            count += 1;
                        }
                        (subjects, count)
                    }
                };
                let (objects, live_objects) = if let Some(pin) =
                    pin(o).filter(|p| p.fixed().is_some())
                {
                    let objects =
                        pin.examples(params, db, live.clone().chain(fallback.clone()), |t| {
                            sample.object(t)
                        });
                    let count = objects.len();
                    (objects, count)
                } else if let Atom::Param(i) = o {
                    let objects = object(&params[*i]).into_iter().collect::<Vec<_>>();
                    let count = objects.len();
                    (objects, count)
                } else if account_iri(predicate, profile) {
                    iris(false)
                } else {
                    let mut objects = if predicate == NAME {
                        ["", "a"]
                            .into_iter()
                            .filter_map(|s| object(&Literal::new_simple_literal(s).into()))
                            .collect()
                    } else {
                        let decimal = |s| Literal::new_typed_literal(s, oxrdf::vocab::xsd::DECIMAL);
                        let mut examples = vec![
                            Literal::from(0),
                            Literal::from(1),
                            Literal::from(-1),
                            decimal("1.0"),
                            decimal("1.5"),
                        ];
                        if !quantity(predicate, profile) {
                            examples.push(Literal::new_simple_literal(""));
                        }
                        let mut objects = examples
                            .into_iter()
                            .filter_map(|l| object(&l.into()))
                            .collect::<Vec<_>>();
                        add_examples(&mut objects, quantities(live.clone(), object));
                        objects
                    };
                    let split = if quantity(predicate, profile) {
                        objects.len()
                    } else {
                        let text = |t: &Term| {
                            let fits = match t {
                                Term::NamedNode(i) => {
                                    predicate != NAME && i.as_str().len() <= WIDE_IRI_BYTES
                                }
                                Term::Literal(l) => {
                                    l.datatype() == oxrdf::vocab::xsd::STRING
                                        && l.value().len() <= WIDE_TEXT_BYTES
                                }
                                _ => false,
                            };
                            if fits {
                                object(t)
                            } else {
                                None
                            }
                        };
                        add_terms(
                            &mut objects,
                            live.filter_map(text),
                            fallback.filter_map(text),
                        )
                    };
                    if predicate != NAME {
                        // Neighbors of a live bound must not displace skipped
                        // literals. Exclusions get the final allowance.
                        let deferred = self
                            .inputs
                            .deferred
                            .union(&self.masks.deferred)
                            .map(|&i| &params[i]);
                        let excluded = self.masks.excluded.iter().map(|&i| &params[i]);
                        add_examples(&mut objects, quantities(deferred, object));
                        add_examples(&mut objects, quantities(excluded, object));
                    }
                    (objects, split)
                };
                let full_pair = trials.examples.slots == 1 && page_capacity(*page, profile) == 2;
                let mut retried = false;
                let mut compare = |pair: [(&Example, &Example); 2],
                                   required_pair: bool|
                 -> Result<Variation> {
                    let rows = pair.map(|row| sample.triple(row));
                    db.pages.insert(*page, rows.into());
                    let outcome = self.varies(db, params, profile, trials, &pair, required_pair)?;
                    // Give later eligible keys the first surviving tied
                    // pair before expanding the object search. Each key
                    // uses its own parameters, filters and charged trials.
                    if required_pair && !retried && matches!(outcome, Variation::Tied) {
                        retried = true;
                        for key in later {
                            if let Some(mut next) = key.database(params, trials.examples) {
                                next.pages
                                    .insert(*page, pair.map(|row| sample.triple(row)).into());
                                let result =
                                    key.varies(&mut next, params, profile, trials, &pair, true);
                                trials.policy_sensitive |= next.policy_read.get();
                                if matches!(result?, Variation::Different) {
                                    return Ok(Variation::Different);
                                }
                            }
                        }
                    }
                    Ok(outcome)
                };
                // A required pair can be far apart in subject order. Test
                // it together before either row can fall out of the window.
                // The trace already deduplicated these patterns by RDF term.
                let mut ground = required.clone().filter_map(|scan| {
                    let [Atom::Param(s), _, Atom::Param(o)] = scan.atoms else {
                        return None;
                    };
                    let subject = sample.subject(&params[s])?;
                    let object = sample.object(&params[o])?;
                    sample
                        .valid(&subject.cell, &object.cell)
                        .then_some((subject, object))
                });
                if let (Some((s1, o1)), Some((s2, o2))) = (ground.next(), ground.next()) {
                    match compare([(&s1, &o1), (&s2, &o2)], false) {
                        Ok(Variation::Different) => return true,
                        // No other page can contain both facts. On a tie
                        // leave the remaining budget for the next key.
                        Err(_) => return false,
                        _ if full_pair => return false,
                        _ => {}
                    }
                }
                if full_pair {
                    // If both subjects must appear, each has just one row.
                    // Include pairs across the live and fallback lists. A
                    // ground lookup also fixes that subject's object.
                    let mut needed = subjects.iter().filter(|subject| {
                        required.clone().any(|scan| {
                            matches!(scan.atoms[0], Atom::Param(i) if params[i] == subject.term)
                        })
                    });
                    if let (Some(left), Some(right)) = (needed.next(), needed.next()) {
                        // A correlated fixed object must be on the one
                        // row available to that subject. Do not infer
                        // correlation through a hidden or rebound name.
                        let correlated = s.variable().filter(|v| {
                            self.filters.iter().all(|node| match &node.op {
                                Op::Project(_) => node.schema.contains(v),
                                Op::Extend(bound, _, _) => bound != v,
                                _ => true,
                            })
                        });
                        let possible = |subject: &Example, object: &Example| {
                            required.clone().all(|scan| match scan.atoms {
                                [Atom::Param(i), _, Atom::Param(j)]
                                    if params[i] == subject.term =>
                                {
                                    params[j] == object.term
                                }
                                [Atom::Var(v), _, Atom::Param(j)] if Some(v) == correlated => {
                                    params[j] == object.term
                                }
                                _ => true,
                            }) && sample.valid(&subject.cell, &object.cell)
                        };
                        let candidates = |s: &Example| {
                            objects
                                .iter()
                                .filter(|o| possible(s, o))
                                .collect::<Vec<_>>()
                        };
                        let right_objects = candidates(right);
                        for a in candidates(left) {
                            for b in &right_objects {
                                match compare([(left, a), (right, b)], true) {
                                    Ok(Variation::Different) => return true,
                                    Err(_) => return false,
                                    _ => {}
                                }
                            }
                        }
                        return false;
                    }
                }
                // Both subjects may need the same written object. Try that
                // pair before a tie can discard one of its members.
                if let [left, right, ..] = subjects.as_slice() {
                    for object in &objects {
                        let requested = self.masks.scans.iter().any(|scan| {
                            scan.page == *page
                                && matches!(scan.atoms[2], Atom::Param(j) if params[j] == object.term)
                        });
                        if requested
                            && sample.valid(&left.cell, &object.cell)
                            && sample.valid(&right.cell, &object.cell)
                        {
                            match compare([(left, object), (right, object)], false) {
                                Ok(Variation::Different) => return true,
                                Err(_) => return false,
                                _ => {}
                            }
                        }
                    }
                }
                let mut anchors = Vec::with_capacity(2);
                // Visit the complete live sequence before adding any
                // fallback row. Otherwise a skipped object for the first
                // subject can evict both anchors for the next subject.
                let pairs = subjects.iter().enumerate().flat_map(|(i, s)| {
                    objects
                        .iter()
                        .enumerate()
                        .map(move |(j, o)| (i < live_subjects && j < live_objects, s, o))
                });
                for (_, subject, object) in
                    pairs.clone().filter(|p| p.0).chain(pairs.filter(|p| !p.0))
                {
                    if !sample.valid(&subject.cell, &object.cell) {
                        continue;
                    }
                    let cells = (subject, object);
                    // If neither key is known, retry *both* rows with
                    // the next legal candidate. Never reuse an evaluated
                    // key across pages, even when a row is unchanged.
                    let mut keep = None;
                    let mut known = false;
                    let mut incomplete = false;
                    for anchor in &anchors {
                        let Ok(outcome) = compare([*anchor, cells], false) else {
                            return false;
                        };
                        incomplete |= !matches!(outcome, Variation::Tied);
                        known |= matches!(outcome, Variation::Tied | Variation::KeepSecond);
                        match outcome {
                            Variation::Different => return true,
                            Variation::Tied | Variation::KeepFirst => keep = Some(*anchor),
                            Variation::KeepSecond | Variation::Neither => {}
                        }
                    }
                    // A tie on one page and an inconclusive retry on
                    // another give two candidates for the next page.
                    if let Some(row) = keep {
                        anchors.clear();
                        anchors.push(row);
                        if incomplete && known {
                            anchors.push(cells);
                        }
                    } else {
                        if known {
                            anchors.clear();
                        } else if anchors.len() == 2 {
                            anchors.remove(0);
                        }
                        anchors.push(cells);
                    }
                }
                false
            }
            _ => false,
        }
    }
}

impl Node {
    pub(in crate::plan) fn row_order(
        &self,
        params: &[Term],
        profile: u64,
        examples: OrderExamples,
    ) -> std::result::Result<(), &'static str> {
        let mut trials = Trials {
            examples,
            ..Default::default()
        };
        self.check_order(params, profile, &mut trials)?;
        let schema = OrderExamples::new(examples.slots, None);
        if examples != schema && trials.policy_sensitive {
            // Setup decoding only knows the schema and slot bound. Never
            // admit a request whose query could not be reconstructed there.
            // Both checks share the same per-cut row budget.
            trials.examples = schema;
            self.check_order(params, profile, &mut trials)?;
        }
        Ok(())
    }

    fn check_order(
        &self,
        params: &[Term],
        profile: u64,
        trials: &mut Trials,
    ) -> std::result::Result<(), &'static str> {
        let mut a = self;
        if let Op::Distinct(_, inner) = &a.op {
            a = inner;
        }
        if let Op::Project(inner) = &a.op {
            a = inner;
        }
        let Op::Order(keys, input) = &a.op else {
            return Err("unordered slice may distinguish private members");
        };
        let reason = "private slice ORDER BY key variation not established";
        // This order is for public examples only. The execution comparator
        // still evaluates every original key, direction and tie in order.
        let trace = pins::Trace::new(input, params).ok_or(reason)?;
        let mut seen = Vec::new();
        let mut checks = Vec::new();
        for (expr, _) in keys {
            let identity = identity::of(expr, &trace.ids);
            if seen.contains(&identity) {
                continue;
            }
            if seen.len() == DISTINCT_KEYS {
                return Err("private slice ORDER BY distinct key budget exceeded");
            }
            seen.push(identity);
            let signed = input
                .subject_page(expr)
                .is_some_and(|p| ordered_subject(p, profile));
            if let Some(key) = Key::new(expr, &trace, signed, input, params) {
                checks.push(key);
            }
        }
        checks.sort_by_key(|key| !key.direct);
        for (i, key) in checks.iter().enumerate() {
            // Track every attempted key, including earlier failures. The
            // decoder must also be able to afford the same sequence.
            trials.policy_sensitive |= trials
                .examples
                .capacity_sensitive(profile, key.masks.scans.len());
            if let Some(mut db) = key.database(params, trials.examples) {
                let different = key.prove(&mut db, params, profile, trials, &checks[i + 1..]);
                trials.policy_sensitive |= db.policy_read.get();
                if different {
                    return Ok(());
                }
            }
            if trials.rows > EXAMPLE_ROWS {
                return Err("private slice ORDER BY example budget exceeded");
            }
        }
        Err(reason)
    }
}

#[test]
fn order_checks_only_referenced_parameters() {
    use crate::plan::ResourceReport;
    let schema = sparq_merkle_suite::columns::NUMERIC_SCHEMA;
    let mut plan = Program::compile(
        "SELECT ?x { ?s <urn:payments:p> ?x } ORDER BY (?x + 1) LIMIT 1",
        1,
        64,
        schema,
        &mut ResourceReport::default(),
    )
    .unwrap();
    let Op::Slice(_, _, _, input) = &plan.root.op else {
        panic!("expected a page");
    };
    // Inject an unencodable term after compilation to isolate this helper.
    let iri = NamedNode::new("urn:t").unwrap();
    let invalid = Term::Triple(Box::new(oxrdf::Triple::new(iri.clone(), iri.clone(), iri)));
    assert!(cell(&invalid).is_none());
    assert_eq!(plan.params.len(), 2);
    plan.params.push(invalid.clone());
    assert!(input
        .row_order(&plan.params, schema, OrderExamples::default())
        .is_ok());
    for i in 0..2 {
        let mut params = plan.params.clone();
        params[i] = invalid.clone();
        assert!(input
            .row_order(&params, schema, OrderExamples::default())
            .is_err());
    }
}

#[test]
fn repeated_aliases_share_example_work() {
    use crate::plan::ResourceReport;
    let schema = sparq_merkle_suite::columns::NUMERIC_SCHEMA;
    let measure = |n, suffix: &str| {
        let q = format!(
            "PREFIX : <urn:payments:> SELECT ?x {{ ?s :p ?x
            BIND(IF(?s IN (<urn:a>,<urn:b>,<urn:c>,<urn:d>),ROUND(?x)*0,?x-?x) AS ?k)
            }} ORDER BY {}{suffix} LIMIT 1",
            "?k ".repeat(n)
        );
        let p = Program::compile(&q, 4, 64, schema, &mut ResourceReport::default()).unwrap();
        let Op::Slice(_, _, _, a) = &p.root.op else {
            panic!("expected a page")
        };
        let mut trials = Trials::default();
        a.check_order(&p.params, schema, &mut trials).unwrap();
        trials.rows
    };
    // A direct key is cheap, an arithmetic key requires trying the alias.
    // Neither path can charge the repeated alias more than once.
    let cost = measure(1, "(?x + 1)");
    assert!(cost > 2);
    for n in [1, 8, 20] {
        assert_eq!(measure(n, "?x"), 2);
        assert_eq!(measure(n, "(?x + 1)"), cost);
    }
    let mut trials = Trials::default();
    assert!(trials.charge(512));
    assert!(!trials.charge(1));
}

#[test]
fn filter_only_bindings_preserve_direct_trial_cost() {
    use crate::plan::ResourceReport;
    let schema = sparq_merkle_suite::columns::NUMERIC_SCHEMA;
    let constants = (0..16).map(|n| format!("({n}) ")).collect::<String>();
    let cost = |filter: &str, keys: &str| {
        let q =
            format!("SELECT ?s {{ ?s <urn:payments:p> ?x {filter} }} ORDER BY {keys}?s LIMIT 1");
        let program = Program::compile(&q, 1, 64, schema, &mut ResourceReport::default()).unwrap();
        let Op::Slice(_, _, _, input) = &program.root.op else {
            panic!("expected a page")
        };
        let mut trials = Trials::default();
        input
            .check_order(&program.params, schema, &mut trials)
            .unwrap();
        trials.rows
    };
    let inline = "FILTER(?x+0!=0)";
    let expected = cost(inline, "");
    assert!(expected > 0);
    assert_eq!(cost(inline, &constants), expected);
    assert_eq!(cost("BIND(?x+0 AS ?y) FILTER(?y!=0)", &constants), expected);
}

#[test]
fn a_nullable_guard_keeps_the_lookup_optional() {
    let schema = sparq_merkle_suite::columns::NUMERIC_SCHEMA;
    for (first, required) in [("UNDEF", false), ("<urn:a>", true)] {
        let q = format!(
            "SELECT ?x {{ VALUES (?s ?x) {{ ({first} 1) (<urn:b> 2) }}
              FILTER(IF(BOUND(?s), EXISTS {{ <urn:b> <urn:payments:p> 7 }}, ?x=1)) }}"
        );
        let p = Program::compile(&q, 1, 64, schema, &mut Default::default()).unwrap();
        let Op::Project(inner) = &p.root.op else {
            panic!("expected projection")
        };
        let Op::Filter(test, values) = &inner.op else {
            panic!("expected filter")
        };
        let mut inputs = Inputs::default();
        inputs.test(test, Some(true), Some(values));
        assert_eq!(inputs.scans.len(), 1);
        assert_eq!(inputs.scans[0].required, required);
        assert_eq!(inputs.deferred.is_empty(), !required);
    }
}

#[test]
fn ordered_lookups_charge_distinct_trials() {
    let schema = sparq_merkle_suite::columns::NUMERIC_SCHEMA;
    let cost = |q: &str| {
        let p = Program::compile(q, 1, 64, schema, &mut Default::default()).unwrap();
        let Op::Slice(_, _, _, input) = &p.root.op else {
            panic!("expected slice")
        };
        let mut trials = Trials {
            examples: OrderExamples::new(1, None),
            ..Default::default()
        };
        input.check_order(&p.params, schema, &mut trials).unwrap();
        trials.rows
    };
    // The last of the 66 pairs is the first to survive. Each trial
    // charges both rows, in addition to the original VALUES table.
    for cut in ["LIMIT 1", "OFFSET 1"] {
        for (guard, failed, last) in [
            (
                "FILTER(IF(BOUND(?x), EXISTS { <urn:a> :q ?x }, false) && ?x >= 11 &&
              (EXISTS { <urn:a> :p ?x } || ?x = 11))",
                3,
                2,
            ),
            (
                "BIND(EXISTS { <urn:a> :q ?x } AS ?b)
              FILTER(?b && ?x>=11 && (EXISTS { <urn:a> :category ?x } || ?x>0))",
                3,
                1,
            ),
            (
                "BIND(EXISTS { <urn:a> :q ?x } AS ?b) BIND(EXISTS { <urn:a> :amount ?x } AS ?c)
              FILTER(?b && ?c && ?x>=11 && (EXISTS { <urn:a> :category ?x } || ?x>0))",
                2,
                1,
            ),
            // An unbound subject and the explicit default give the
            // same page. The optional category still adds new facts.
            (
                "BIND(EXISTS { <urn:a> :q ?x } AS ?b) BIND(EXISTS { ?s :q ?x } AS ?c)
              FILTER(?b=true && ?c=true && ?x>=11 && (EXISTS { <urn:a> :category ?x } || ?x>0))",
                2,
                1,
            ),
            // The required facts fill q. Trying b alone still gives
            // a different page, even though adding b to a does not.
            (
                "FILTER(?x>=11 && EXISTS { <urn:a> :q ?x } &&
                    (EXISTS { <urn:b> :q ?x } || ?x>0))",
                2,
                1,
            ),
        ] {
            let q = format!(
                "PREFIX : <urn:payments:> SELECT ?x {{
                VALUES ?x {{ 1 2 3 4 5 6 7 8 9 10 11 12 }} {guard} }} ORDER BY ?x {cut}"
            );
            assert_eq!(cost(&q), 12 + 2 * (65 * failed + last), "{q}");
        }
        let one = format!(
            "PREFIX : <urn:payments:> SELECT ?x {{
             VALUES ?x {{ 1 2 3 4 5 6 7 8 9 10 11 12 13 14 }}
             FILTER(?x>=13 && EXISTS {{ <urn:a> :q 1 }}) }} ORDER BY ?x {cut}"
        );
        assert_eq!(cost(&one), 14 + 2 * 91);
        let empty = format!(
            "PREFIX : <urn:payments:> SELECT ?x {{
             VALUES ?x {{ 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 }}
             FILTER(?x>=16 && EXISTS {{ <urn:a> :q 1 }} &&
                    (EXISTS {{ ?x :q 1 }} || ?x>0)) }} ORDER BY ?x {cut}"
        );
        assert_eq!(cost(&empty), 17 + 2 * 136);
        for values in ["0,2,3,4,5", "0,5,4,3,2"] {
            let restricted = format!(
                "PREFIX : <urn:payments:> SELECT ?s {{ ?s :p ?x
                 FILTER(EXISTS {{ <urn:a> :p ?v }} && EXISTS {{ <urn:b> :p ?w }} &&
                        ?x IN ({values}) && IF(?s=<urn:a>,?x=5,?x=0) &&
                        EXISTS {{ ?s :q ?x }}) }} ORDER BY ?x {cut}"
            );
            // At most nine objects per subject. Only one candidate pair
            // can require auxiliary facts, regardless of list order.
            assert!(cost(&restricted) <= 2 * (9 * 9 + 1), "{restricted}");
        }
        for (keys, expected) in [("?x ?s", 8), ("?s ?x", 4)] {
            let tied = format!(
                "PREFIX : <urn:payments:> SELECT ?s {{ ?s :p ?x
                 FILTER(EXISTS {{ <urn:a> :p 0 }} && EXISTS {{ <urn:b> :p 0 }} &&
                        NOT EXISTS {{ <urn:b> :p 3 }} &&
                        IF(BOUND(?s), EXISTS {{ ?s :q ?x }}, ?x=2))
                 }} ORDER BY {keys} {cut}"
            );
            assert_eq!(cost(&tied), expected, "{tied}");
            for guard in ["EXISTS { ?s :p 0 }", "?x IN (0,2,3,4,5) && ?x<=0"] {
                let correlated = format!(
                    "PREFIX : <urn:payments:> SELECT ?s {{ ?s :p ?x
                     FILTER(EXISTS {{ <urn:a> :p ?v }} && EXISTS {{ <urn:b> :p ?w }}
                     && {guard} && EXISTS {{ ?s :q ?x }}) }} ORDER BY {keys} {cut}"
                );
                assert_eq!(cost(&correlated), expected, "{correlated}");
            }
        }
    }
}

#[test]
fn conflicting_filter_requirements_remove_priority() {
    let variable = Expr::Term(Atom::Var(0));
    for first in [false, true] {
        let mut inputs = Inputs::default();
        inputs.outcome(&variable, None, Some(first));
        assert_eq!(inputs.outcomes.get(&0), Some(&Some(first)));
        for next in [!first, first, !first] {
            inputs.outcome(&variable, None, Some(next));
            assert_eq!(inputs.outcomes.get(&0), Some(&None));
        }
    }
}
