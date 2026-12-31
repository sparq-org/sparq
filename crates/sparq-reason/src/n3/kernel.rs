//! Shared id-level forward rules. Each front end supplies ordered steps, a
//! dictionary binding for the constants, and the rules of one stratum at a time.
//! A closure's work and round allowances span all its strata.

use super::bounded::{self, Truncation};
#[cfg(any(feature = "compiled-rules", feature = "rif-core"))]
use super::Term;
#[cfg(feature = "compiled-rules")]
use super::{refused_term, Derived, Func};
use rustc_hash::{FxHashMap, FxHashSet};
#[cfg(feature = "compiled-rules")]
use sparq_core::dict::{is_inline, TermParts};
use sparq_core::dict::{Dict, Id};
use sparq_substrate::join::{self as sjoin, JoinKeys};
#[cfg(any(feature = "datalog", feature = "rif-core"))]
use sparq_substrate::rows::Posting;
use sparq_substrate::rows::{Row, NO_ID};
#[cfg(any(feature = "datalog", feature = "rif-core"))]
use std::cell::{OnceCell, Ref, RefCell};
#[cfg(feature = "rif-core")]
use std::rc::Rc;

#[cfg(feature = "compiled-rules")]
const XSD_STRING: &str = "http://www.w3.org/2001/XMLSchema#string";

/// A term slot in a compiled atom: a pre-interned constant (index into the rule set's
/// symbol table) or a rule-local variable slot.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum CTerm {
    /// Index into the symbol table, resolved to an [`Id`] at binding.
    Const(u32),
    /// Rule-local variable slot (a column of the binding [`Row`]).
    Var(u32),
}

#[cfg(any(feature = "compiled-rules", feature = "rif-core"))]
/// Rule-local lowering state: variable-name → slot, plus which slots are bound so far.
#[derive(Clone, Default)]
pub(crate) struct RuleCtx {
    pub(crate) slots: FxHashMap<String, u32>,
    pub(crate) bound: FxHashSet<u32>,
    pub(crate) n_slots: usize,
}

#[cfg(any(feature = "compiled-rules", feature = "rif-core"))]
impl RuleCtx {
    pub(crate) fn slot(&mut self, name: &str) -> u32 {
        if let Some(&s) = self.slots.get(name) {
            return s;
        }
        let s = self.n_slots as u32;
        self.slots.insert(name.to_string(), s);
        self.n_slots += 1;
        s
    }
    #[cfg(feature = "compiled-rules")]
    pub(crate) fn fresh(&mut self) -> u32 {
        let s = self.n_slots as u32;
        self.n_slots += 1;
        s
    }
}

/// Slots bound before a step are join keys. Repeated new slots become
/// equality checks when writing the combined row back to its binding.
#[derive(Clone, Debug, Default)]
pub(crate) struct Layout {
    keys: JoinKeys,
    new_writes: Vec<(usize, usize)>,
}

impl Layout {
    pub(crate) fn new(terms: impl IntoIterator<Item = CTerm>, bound: &mut FxHashSet<u32>) -> Self {
        let mut layout = Self::default();
        for (i, t) in terms.into_iter().enumerate() {
            // Carry the probe columns through the join for the repeated-slot check.
            layout.keys.right_only.push(i);
            if let CTerm::Var(v) = t {
                if bound.contains(&v) {
                    layout.keys.key_cols.push((v as usize, i));
                } else {
                    layout.new_writes.push((v as usize, i));
                }
            }
        }
        bound.extend(layout.new_writes.iter().map(|&(v, _)| v as u32));
        layout
    }
}

#[derive(Clone, Debug)]
pub(crate) struct PatternStep {
    layout: Layout,
    consts: [Option<u32>; 3],
    /// A rigid formula binder has no dictionary id.
    #[cfg(feature = "compiled-rules")]
    pub(crate) impossible: bool,
    #[cfg(feature = "rif-core")]
    pub(crate) virtual_list: Option<Box<TermStep>>,
}

impl PatternStep {
    pub(crate) fn new(terms: [CTerm; 3], bound: &mut FxHashSet<u32>) -> Self {
        Self {
            layout: Layout::new(terms, bound),
            consts: terms.map(|t| match t {
                CTerm::Const(i) => Some(i),
                CTerm::Var(_) => None,
            }),
            #[cfg(feature = "compiled-rules")]
            impossible: false,
            #[cfg(feature = "rif-core")]
            virtual_list: None,
        }
    }
}

#[cfg(any(feature = "datalog", feature = "rif-core"))]
impl PatternStep {
    fn bound(&self, syms: &[Id], row: &Row) -> [Option<Id>; 3] {
        let mut bound = self.consts.map(|k| k.map(|i| syms[i as usize]));
        for &(slot, col) in &self.layout.keys.key_cols {
            bound[col] = Some(row[slot]);
        }
        bound
    }

    fn bind(&self, row: &mut Row, fact: &[Id; 3]) -> bool {
        // Overwrite the previous witness before checking repeated variables.
        for &(slot, col) in &self.layout.new_writes {
            row[slot] = fact[col];
        }
        self.layout
            .new_writes
            .iter()
            .all(|&(slot, col)| row[slot] == fact[col])
    }
}

/// Only the outer slots read by the group affect whether a witness exists.
#[cfg(feature = "datalog")]
#[derive(Clone, Debug)]
pub(crate) struct NotGroup {
    outer: Vec<usize>,
    pats: Vec<PatternStep>,
}

#[cfg(feature = "datalog")]
impl NotGroup {
    /// Atoms that share no local variable are independent, so each part is
    /// searched on its own, in the order of its first atom.
    pub(crate) fn split(atoms: Vec<[CTerm; 3]>, outer: &FxHashSet<u32>) -> Vec<Self> {
        type Atoms = Vec<(usize, [CTerm; 3])>;
        let mut parts: Vec<(FxHashSet<u32>, Atoms)> = Vec::new();
        for (i, a) in atoms.into_iter().enumerate() {
            let mut vars: FxHashSet<u32> = a
                .iter()
                .filter_map(|t| match t {
                    CTerm::Var(v) if !outer.contains(v) => Some(*v),
                    _ => None,
                })
                .collect();
            let mut merged = vec![(i, a)];
            let mut k = 0;
            while k < parts.len() {
                if parts[k].0.is_disjoint(&vars) {
                    k += 1;
                } else {
                    let (v, m) = parts.remove(k);
                    vars.extend(v);
                    merged.extend(m);
                }
            }
            merged.sort_by_key(|m| m.0);
            parts.push((vars, merged));
        }
        parts.sort_by_key(|p| p.1[0].0);
        parts
            .into_iter()
            .map(|p| Self::new(p.1.into_iter().map(|m| m.1).collect(), outer))
            .collect()
    }

    fn new(mut atoms: Vec<[CTerm; 3]>, outer: &FxHashSet<u32>) -> Self {
        let mut bound = outer.clone();
        let mut pats = Vec::with_capacity(atoms.len());
        let mut keys = FxHashSet::default();
        while !atoms.is_empty() {
            // Follow a bound variable where there is one.
            let next = atoms
                .iter()
                .position(|a| {
                    a.iter()
                        .any(|t| matches!(t, CTerm::Var(v) if bound.contains(v)))
                })
                .unwrap_or(0);
            let pat = PatternStep::new(atoms.remove(next), &mut bound);
            for &(v, _) in &pat.layout.keys.key_cols {
                if outer.contains(&(v as u32)) {
                    keys.insert(v);
                }
            }
            pats.push(pat);
        }
        Self {
            outer: keys.into_iter().collect(),
            pats,
        }
    }

    fn witness(&self, store: &FactStore, syms: &[Id], mut row: Row) -> bool {
        // One cursor per atom. No relation of partial witnesses, and no call
        // stack proportional to the depth.
        let mut path = Vec::with_capacity(self.pats.len());
        let mut depth = 0;
        while let Some(pat) = self.pats.get(depth) {
            if depth == path.len() {
                path.push(store.probe(pat.bound(syms, &row)));
            }
            if path[depth].any(|fact| pat.bind(&mut row, fact)) {
                depth += 1;
            } else {
                path.pop();
                if depth == 0 {
                    return false;
                }
                depth -= 1;
            }
        }
        true
    }
}

#[cfg(feature = "compiled-rules")]
/// Bind a fresh slot or check the id of an existing term.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Output {
    Bind(u32),
    Check(CTerm),
}

/// One ordered premise step of a compiled rule.
#[derive(Clone, Debug)]
pub(crate) enum Step {
    /// A join atom over the fact store (semi-naive delta restriction applies here).
    Pattern(PatternStep),
    /// Evaluate builtins in the N3 term model.
    #[cfg(feature = "rif-core")]
    Builtin(Box<TermStep>),
    #[cfg(feature = "datalog")]
    NotExists(Vec<NotGroup>),
    #[cfg(feature = "compiled-rules")]
    /// Store-scoped negation. Project the inner matches back onto their
    /// outer rows by discarding bindings local to this group.
    NotIncludes {
        pats: Vec<PatternStep>,
        wildcards: Vec<usize>,
    },
    /// A completed aggregate relation, fixed for this stratum.
    #[cfg(feature = "datalog")]
    Table { layout: Layout, rows: Vec<Row> },
    #[cfg(feature = "datalog")]
    Filter {
        a: CTerm,
        op: crate::datalog::CmpOp,
        b: CTerm,
    },
    /// Read a triple term's components from its id in left-to-right order.
    #[cfg(feature = "compiled-rules")]
    UnpackTriple { src: u32, comps: [Output; 3] },
    /// `log:equalTo` / `log:notEqualTo` — exact term (id) comparison.
    #[cfg(feature = "compiled-rules")]
    IdCompare { a: CTerm, b: CTerm, negate: bool },
    /// `string:notGreaterThan` — LEXICAL `a <= b` over two literals' lexical forms.
    #[cfg(feature = "compiled-rules")]
    StrNotGreaterThan { a: CTerm, b: CTerm },
    #[cfg(feature = "compiled-rules")]
    UriToText(CTerm, Output),
    #[cfg(feature = "compiled-rules")]
    TextToUri(CTerm, Output),
    #[cfg(feature = "compiled-rules")]
    EncodeForUri(CTerm, Output),
    #[cfg(feature = "compiled-rules")]
    Concat(Vec<CTerm>, Output),
    /// The regex is compiled once. Its literal still counts toward the
    /// substituted argument list's size at each use.
    #[cfg(feature = "compiled-rules")]
    Scrape {
        arg: CTerm,
        regex: usize,
        /// The [`bounded::term_bytes`] of the regex literal (sizes the argument list).
        pat_bytes: usize,
        out: Output,
    },
}

/// One compiled forward rule.
#[derive(Clone, Debug)]
pub(crate) struct CompiledRule {
    /// Premise in the order chosen by the front end.
    pub(crate) steps: Vec<Step>,
    /// Conclusion triples (every variable provably bound by the premise).
    pub(crate) conclusion: Vec<[CTerm; 3]>,
    /// Indices of the [`Step::Pattern`] steps — the semi-naive delta positions.
    pub(crate) join_steps: Vec<usize>,
    /// Re-evaluate against the full store each round (e.g. scoped negation).
    pub(crate) needs_full: bool,
    /// Binding-row width: variable slots incl. per-negation wildcard slots.
    pub(crate) n_slots: usize,
}

#[cfg(feature = "compiled-rules")]
/// The component ids of an RDF 1.2 triple term id, or `None` for any other term kind.
///
/// [`Dict`] stores a triple term STRUCTURALLY — as the ids of its three already-interned
/// components — so this is a record read, with no term reconstruction and no allocation:
/// exactly the id-level accessor a component-indexed triple term match needs. Inline
/// integer ids and [`NO_ID`] carry no record, so they answer `None` rather than probing.
pub(crate) fn triple_components(dict: &Dict, id: Id) -> Option<[Id; 3]> {
    if id == NO_ID || is_inline(id) {
        return None;
    }
    match dict.term_parts(id) {
        TermParts::Triple(ids) => Some(ids),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Id-level evaluation
// ---------------------------------------------------------------------------

#[cfg(any(feature = "datalog", feature = "rif-core"))]
#[derive(Default)]
struct Column {
    indexed: usize,
    positions: FxHashMap<Id, Posting>,
}

#[derive(Default)]
struct Bucket {
    rows: Vec<[Id; 3]>,
    #[cfg(any(feature = "datalog", feature = "rif-core"))]
    columns: [OnceCell<Box<RefCell<Column>>>; 2],
}

#[cfg(any(feature = "datalog", feature = "rif-core"))]
impl Bucket {
    fn positions(&self, col: usize, id: Id) -> Ref<'_, [usize]> {
        let column = self.columns[col / 2].get_or_init(Default::default);
        // A nested lookup can share this column. Only the first reader
        // after a round can encounter new rows and need a mutable borrow.
        if column.borrow().indexed < self.rows.len() {
            let mut index = column.borrow_mut();
            for i in index.indexed..self.rows.len() {
                index
                    .positions
                    .entry(self.rows[i][col])
                    .or_default()
                    .push(i);
            }
            index.indexed = self.rows.len();
        }
        Ref::map(column.borrow(), |index| {
            index.positions.get(&id).map_or(&[][..], Posting::as_slice)
        })
    }
}

/// The id-level fact store: the closure set plus a predicate index (the analogue of the
/// text engine's `FactIndex`, over `u32` ids instead of `String` terms).
#[derive(Default)]
pub(crate) struct FactStore {
    all: FxHashSet<[Id; 3]>,
    by_pred: FxHashMap<Id, Bucket>,
    pub(crate) list: Vec<[Id; 3]>,
}

impl FactStore {
    fn bucket(&self, pid: Id) -> &[[Id; 3]] {
        self.by_pred.get(&pid).map_or(&[], |b| b.rows.as_slice())
    }

    #[cfg(any(feature = "datalog", feature = "rif-core"))]
    fn probe(&self, [s, p, o]: [Option<Id>; 3]) -> impl Iterator<Item = &[Id; 3]> {
        let mut positions = None;
        let rows = match p {
            None => self.list.as_slice(),
            Some(pid) => match (self.by_pred.get(&pid), s, o) {
                (None, _, _) => &[],
                (_, Some(x), Some(y)) => self
                    .all
                    .get(&[x, pid, y])
                    .map_or(&[][..], std::slice::from_ref),
                (Some(bucket), _, _) => {
                    positions = s
                        .map(|id| bucket.positions(0, id))
                        .or_else(|| o.map(|id| bucket.positions(2, id)));
                    bucket.rows.as_slice()
                }
            },
        };
        let count = positions.as_ref().map_or(rows.len(), |ids| ids.len());
        (0..count)
            .map(move |i| {
                #[cfg(test)]
                CANDIDATES.set(CANDIDATES.get() + 1);
                &rows[positions.as_ref().map_or(i, |ids| ids[i])]
            })
            .filter(move |f| {
                p.is_some() || (s.is_none_or(|x| x == f[0]) && o.is_none_or(|y| y == f[2]))
            })
    }

    pub(crate) fn insert(&mut self, t: [Id; 3]) -> bool {
        if !self.all.insert(t) {
            return false;
        }
        self.by_pred.entry(t[1]).or_default().rows.push(t);
        self.list.push(t);
        true
    }
}

#[cfg(feature = "datalog")]
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct EvalStats {
    pub(crate) rounds: usize,
    /// Positive-atom candidates only. Excludes aggregate construction and negation.
    pub(crate) tuples_considered: u64,
}

pub(crate) enum StratumEnd {
    Closed,
    /// A computed list reached a fact. The caller must restart with structural matching.
    #[cfg(feature = "rif-core")]
    ListFact,
}

pub(crate) struct Kernel<'a> {
    syms: &'a [Id],
    #[cfg(feature = "compiled-rules")]
    pub(crate) regexes: &'a [regex::Regex],
    #[cfg(feature = "datalog")]
    datalog: Option<&'a mut EvalStats>,
    #[cfg(feature = "rif-core")]
    pub(crate) terms: Option<&'a mut TermTable>,
    run: &'a Truncation,
    pub(crate) work: bounded::JoinWork,
    allowance: bounded::ClosureRounds,
    rounds: usize,
}

impl<'a> Kernel<'a> {
    pub(crate) fn new(syms: &'a [Id], run: &'a Truncation) -> Self {
        Self {
            syms,
            #[cfg(feature = "compiled-rules")]
            regexes: &[],
            #[cfg(feature = "datalog")]
            datalog: None,
            #[cfg(feature = "rif-core")]
            terms: None,
            run,
            work: bounded::JoinWork::forward(run),
            allowance: bounded::ClosureRounds::forward(run),
            rounds: 0,
        }
    }

    #[cfg(feature = "datalog")]
    pub(crate) fn datalog(syms: &'a [Id], run: &'a Truncation, stats: &'a mut EvalStats) -> Self {
        Self {
            datalog: Some(stats),
            ..Self::new(syms, run)
        }
    }

    #[cfg(feature = "compiled-rules")]
    /// Stop reading at the first excess distinct fact, before copying more input.
    pub(crate) fn load(
        &self,
        facts: impl IntoIterator<Item = [Id; 3]>,
    ) -> Result<FactStore, String> {
        let mut store = FactStore::default();
        for f in facts {
            if store.insert(f) {
                self.allowance
                    .hold(store.all.len(), self.run)
                    .inspect_err(|e| {
                        self.run.classify(bounded::CutKind::Facts, e);
                    })?;
            }
        }
        Ok(store)
    }

    #[cfg(any(feature = "compiled-rules", feature = "datalog"))]
    pub(crate) fn run_stratum<'r>(
        &mut self,
        dict: &mut Dict,
        store: &mut FactStore,
        rules: impl Iterator<Item = &'r CompiledRule> + Clone,
    ) -> Result<StratumEnd, String> {
        self.run_rounds(dict, store, |_| rules.clone())
    }

    pub(crate) fn run_rounds<'r, I: Iterator<Item = &'r CompiledRule>>(
        &mut self,
        dict: &mut Dict,
        store: &mut FactStore,
        rules: impl Fn(bool) -> I,
    ) -> Result<StratumEnd, String> {
        // The first round reads the full store once. Later deltas are contiguous
        // suffixes, since we publish a round's conclusions only after all rules fire.
        let mut delta_start = None;
        loop {
            let round = self.allowance.round(store.all.len(), self.run);
            #[cfg(feature = "compiled-rules")]
            let round = round.inspect_err(|e| self.run.classify_round(self.rounds, e));
            round?;
            self.rounds = self.rounds.saturating_add(1);
            #[cfg(feature = "datalog")]
            if let Some(stats) = &mut self.datalog {
                stats.rounds += 1;
            }
            self.work.round();
            let delta = delta_start.map(|start| &store.list[start..]);
            let produced = self.fire(dict, store, rules(delta.is_some()), delta, false);
            if let Some(e) = self.run.refusal() {
                return Err(e);
            }
            #[cfg(feature = "rif-core")]
            if let Some(terms) = &self.terms {
                if produced
                    .iter()
                    .flatten()
                    .any(|&id| !super::is_atomic(terms.get(id)))
                {
                    return Ok(StratumEnd::ListFact);
                }
            }
            let before = store.list.len();
            for f in produced {
                store.insert(f);
            }
            if store.list.len() == before {
                return Ok(StratumEnd::Closed);
            }
            delta_start = Some(before);
        }
    }

    /// DRed overdeletion needs heads that are still in the old store.
    pub(crate) fn fire<'r>(
        &mut self,
        dict: &mut Dict,
        store: &FactStore,
        rules: impl Iterator<Item = &'r CompiledRule>,
        delta: Option<&[[Id; 3]]>,
        emit_known: bool,
    ) -> Vec<[Id; 3]> {
        let mut produced = Vec::new();
        for rule in rules {
            if let Some(d) = delta.filter(|_| !rule.needs_full) {
                for &k in &rule.join_steps {
                    self.run_rule(rule, store, Some((d, k)), dict, emit_known, &mut produced);
                }
            } else {
                self.run_rule(rule, store, None, dict, emit_known, &mut produced);
            }
        }
        produced
    }

    fn resolve(&self, t: CTerm, row: &Row) -> Id {
        match t {
            CTerm::Const(ix) => self.syms[ix as usize],
            CTerm::Var(v) => row[v as usize],
        }
    }

    #[cfg(feature = "compiled-rules")]
    fn unify_out(&self, row: &mut Row, out: Output, val: Id) -> bool {
        match out {
            Output::Check(t) => self.resolve(t, row) == val,
            Output::Bind(v) => {
                row[v as usize] = val;
                true
            }
        }
    }

    /// Candidate facts for one pattern step: the delta (when this is the restricted
    /// position) or the store, narrowed by the predicate index and the constant
    /// pre-filters. Returned as substrate probe rows `[s, p, o]`.
    fn candidates(
        &self,
        p: &PatternStep,
        store: &FactStore,
        delta: Option<&[[Id; 3]]>,
    ) -> Vec<Row> {
        #[cfg(feature = "compiled-rules")]
        if p.impossible {
            return Vec::new();
        }
        let [sc, pc, oc] = p.consts.map(|k| k.map(|i| self.syms[i as usize]));
        // The index has already checked the predicate. Only a delta can
        // still need that test. Keep the exact row count for whole buckets.
        let (source, pc) = match (delta, pc) {
            (Some(d), _) => (d, pc),
            (None, Some(pid)) => (store.bucket(pid), None),
            (None, None) => (store.list.as_slice(), None),
        };
        #[cfg(all(test, feature = "rif-core"))]
        if self.terms.is_some() {
            CANDIDATES.set(CANDIDATES.get() + source.len());
        }
        if sc.is_none() && pc.is_none() && oc.is_none() {
            return source.iter().map(|t| Row::from_slice(t)).collect();
        }
        source
            .iter()
            .filter(|t| {
                sc.is_none_or(|c| t[0] == c)
                    && pc.is_none_or(|c| t[1] == c)
                    && oc.is_none_or(|c| t[2] == c)
            })
            .map(|t| Row::from_slice(t))
            .collect()
    }

    fn run_rule(
        &mut self,
        rule: &CompiledRule,
        store: &FactStore,
        delta_at: Option<(&[[Id; 3]], usize)>,
        dict: &mut Dict,
        emit_known: bool,
        out: &mut Vec<[Id; 3]>,
    ) {
        #[cfg(not(any(feature = "compiled-rules", feature = "datalog")))]
        let _ = dict;
        // Only Datalog may skip a prefix whose delta position cannot match.
        // Compiled N3 charges the prefix even in this case.
        #[cfg(feature = "datalog")]
        if let (Some(_), Some((d, k))) = (&self.datalog, delta_at) {
            let Step::Pattern(p) = &rule.steps[k] else {
                unreachable!()
            };
            if !d.iter().any(|f| {
                p.consts
                    .iter()
                    .zip(f)
                    .all(|(c, id)| c.is_none_or(|i| self.syms[i as usize] == *id))
            }) {
                return;
            }
        }
        let run = self.run;
        let empty: Row = std::iter::repeat_n(NO_ID, rule.n_slots).collect();
        let mut rows: Vec<Row> = vec![empty];
        for (si, step) in rule.steps.iter().enumerate() {
            match step {
                Step::Pattern(p) => {
                    let delta = delta_at.and_then(|(d, k)| (k == si).then_some(d));
                    let joined = self.join_pattern(&rows, p, store, delta, rule.n_slots);
                    #[cfg(feature = "rif-core")]
                    let joined = if let Some(call) = &p.virtual_list {
                        // A list binding also exposes virtual rdf:first/rest cells.
                        let terms = self.terms.as_deref_mut().expect("term builtin context");
                        let mut cells = terms.match_builtin(call, rows);
                        cells.extend(joined);
                        cells
                    } else {
                        joined
                    };
                    rows = joined;
                }
                #[cfg(feature = "rif-core")]
                Step::Builtin(call) => {
                    let terms = self.terms.as_deref_mut().expect("term builtin context");
                    rows = terms.match_builtin(call, rows);
                }
                #[cfg(feature = "datalog")]
                Step::NotExists(group) => {
                    rows = self.not_exists(rows, group, store);
                }
                #[cfg(feature = "compiled-rules")]
                Step::NotIncludes { pats, wildcards } => {
                    rows = self.anti_join(rows, pats, wildcards, store, rule.n_slots);
                }
                #[cfg(feature = "datalog")]
                Step::Table {
                    layout,
                    rows: table,
                } => {
                    rows = join_rows(&rows, layout, table, rule.n_slots, (run, &self.work));
                }
                #[cfg(feature = "datalog")]
                Step::Filter { a, op, b } => rows.retain(|r| {
                    use crate::datalog::{numeric_value, CmpOp};
                    let val = |t| numeric_value(dict, self.resolve(t, r));
                    let (Some(a), Some(b)) = (val(*a), val(*b)) else {
                        return false;
                    };
                    let Some(ord) = a.cmp_relational(b) else {
                        return false;
                    };
                    match op {
                        CmpOp::Eq => ord.is_eq(),
                        CmpOp::Ne => ord.is_ne(),
                        CmpOp::Lt => ord.is_lt(),
                        CmpOp::Le => ord.is_le(),
                        CmpOp::Gt => ord.is_gt(),
                        CmpOp::Ge => ord.is_ge(),
                    }
                }),
                #[cfg(feature = "compiled-rules")]
                Step::UnpackTriple { src, comps } => rows.retain_mut(|row| {
                    let Some(ids) = triple_components(dict, row[*src as usize]) else {
                        return false;
                    };
                    comps
                        .iter()
                        .zip(ids)
                        .all(|(c, id)| self.unify_out(row, *c, id))
                }),
                #[cfg(feature = "compiled-rules")]
                Step::IdCompare { a, b, negate } => {
                    rows.retain(|r| (self.resolve(*a, r) == self.resolve(*b, r)) != *negate);
                }
                #[cfg(feature = "compiled-rules")]
                Step::StrNotGreaterThan { a, b } => {
                    rows.retain(|r| {
                        let (x, y) = (self.resolve(*a, r), self.resolve(*b, r));
                        match (dict.term(x), dict.term(y)) {
                            (oxrdf::Term::Literal(lx), oxrdf::Term::Literal(ly)) => {
                                lx.value() <= ly.value()
                            }
                            _ => false, // non-literal operand: the premise fails (engine `lex()` parity)
                        }
                    });
                }
                #[cfg(feature = "compiled-rules")]
                Step::UriToText(iri, o) => rows.retain_mut(|row| {
                    let id = self.resolve(*iri, row);
                    let oxrdf::Term::NamedNode(n) = dict.term(id) else {
                        return false;
                    };
                    if super::uri_refused(run, run, n.as_str(), true) {
                        return false;
                    }
                    let lit = dict.intern_lit(n.as_str(), XSD_STRING, None);
                    self.unify_out(row, *o, lit)
                }),
                #[cfg(feature = "compiled-rules")]
                Step::TextToUri(text, o) => rows.retain_mut(|row| {
                    let id = self.resolve(*text, row);
                    let oxrdf::Term::Literal(l) = dict.term(id) else {
                        return false;
                    };
                    if super::uri_refused(run, run, l.value(), false) {
                        return false;
                    }
                    let iri = dict.intern_iri(l.value());
                    self.unify_out(row, *o, iri)
                }),
                #[cfg(feature = "compiled-rules")]
                Step::EncodeForUri(arg, o) => rows.retain_mut(|row| {
                    let id = self.resolve(*arg, row);
                    let oxrdf::Term::Literal(l) = dict.term(id) else {
                        return false;
                    };
                    let v = l.value();
                    if refused_term(
                        run,
                        run,
                        Derived::Result(Func::EncodeForUri),
                        bounded::string_term_bytes(v.len().saturating_mul(3)),
                        || bounded::string_term_bytes(super::encode_for_uri_len(v)),
                    ) {
                        return false;
                    }
                    let enc = super::encode_for_uri(v);
                    let lit = dict.intern_lit(&enc, XSD_STRING, None);
                    self.unify_out(row, *o, lit)
                }),
                #[cfg(feature = "compiled-rules")]
                Step::Concat(args, o) => rows.retain_mut(|row| {
                    // Sized before it is built, as the text engine sizes it: the
                    // argument list, then the result.
                    if concat_refused(dict, args, |a| self.resolve(a, row), run) {
                        return false;
                    }
                    let mut s = String::new();
                    for a in args {
                        let id = self.resolve(*a, row);
                        if !concat_push(dict, id, &mut s) {
                            return false;
                        }
                    }
                    let lit = dict.intern_lit(&s, XSD_STRING, None);
                    self.unify_out(row, *o, lit)
                }),
                #[cfg(feature = "compiled-rules")]
                Step::Scrape {
                    arg,
                    regex,
                    pat_bytes,
                    out: o,
                } => rows.retain_mut(|row| {
                    let id = self.resolve(*arg, row);
                    // The `( str regex )` argument list, sized as the text engine
                    // builds it.
                    let list = bounded::TERM_NODE_BYTES
                        .saturating_add(bounded::dict_term_bytes(dict, id))
                        .saturating_add(*pat_bytes);
                    if bounded::substituted_refused(run, list) {
                        return false;
                    }
                    let oxrdf::Term::Literal(l) = dict.term(id) else {
                        return false;
                    };
                    let Some(cap) = self.regexes[*regex]
                        .captures(l.value())
                        .and_then(|c| c.get(1))
                    else {
                        return false;
                    };
                    if refused_term(
                        run,
                        run,
                        Derived::Result(Func::Scrape),
                        bounded::string_term_bytes(l.value().len()),
                        || bounded::string_term_bytes(cap.len()),
                    ) {
                        return false;
                    }
                    let lit = dict.intern_lit(cap.as_str(), XSD_STRING, None);
                    self.unify_out(row, *o, lit)
                }),
            }
            if rows.is_empty() {
                return;
            }
        }
        // The rule's firings, charged before any conclusion is instantiated.
        if !self
            .work
            .charge(rows.len().saturating_mul(rule.conclusion.len()), run)
        {
            return;
        }
        for r in &rows {
            for c in &rule.conclusion {
                let g = [
                    self.resolve(c[0], r),
                    self.resolve(c[1], r),
                    self.resolve(c[2], r),
                ];
                #[cfg(feature = "datalog")]
                if self.datalog.is_some()
                    && matches!(c[1], CTerm::Var(_))
                    && !matches!(dict.term(g[1]), oxrdf::Term::NamedNode(_))
                {
                    continue;
                }
                if emit_known || !store.all.contains(&g) {
                    out.push(g);
                }
            }
        }
    }

    fn join_pattern(
        &mut self,
        rows: &[Row],
        p: &PatternStep,
        store: &FactStore,
        delta: Option<&[[Id; 3]]>,
        width: usize,
    ) -> Vec<Row> {
        #[cfg(feature = "rif-core")]
        if self.terms.is_some()
            && delta.is_none()
            && (rows.len() == 1
                || p.consts[1]
                    .is_some_and(|i| rows.len() < store.bucket(self.syms[i as usize]).len()))
        {
            let left = self.work.kernel_view();
            let mut out = Vec::new();
            'rows: for row in rows {
                for fact in store.probe(p.bound(self.syms, row)) {
                    // Stop at the first excess row. The charge below refuses the run.
                    if <bounded::RowsLeft as sjoin::Budget>::exhausted(&left, out.len()) {
                        break 'rows;
                    }
                    let mut next = row.clone();
                    if p.bind(&mut next, fact) {
                        out.push(next);
                    }
                }
            }
            if !self.work.charge(out.len(), self.run) {
                return Vec::new();
            }
            return out;
        }
        let cands = self.candidates(p, store, delta);
        #[cfg(feature = "datalog")]
        if let Some(stats) = &mut self.datalog {
            stats.tuples_considered += cands.len() as u64;
        }
        join_rows(rows, &p.layout, &cands, width, (self.run, &self.work))
    }

    #[cfg(any(feature = "compiled-rules", feature = "datalog"))]
    /// Shared by compiled N3 negation and Datalog aggregate bodies. Both read the full store.
    pub(crate) fn matches(
        &self,
        mut rows: Vec<Row>,
        pats: &[PatternStep],
        store: &FactStore,
        width: usize,
    ) -> Vec<Row> {
        for p in pats {
            let cands = self.candidates(p, store, None);
            rows = join_rows(&rows, &p.layout, &cands, width, (self.run, &self.work));
            if rows.is_empty() {
                break;
            }
        }
        rows
    }

    #[cfg(feature = "datalog")]
    fn not_exists(&self, mut rows: Vec<Row>, parts: &[NotGroup], store: &FactStore) -> Vec<Row> {
        // An empty relation settles the group for every row.
        let empty = |pat: &PatternStep| {
            pat.consts[1].is_some_and(|p| store.bucket(self.syms[p as usize]).is_empty())
        };
        if parts.iter().flat_map(|part| &part.pats).any(empty) {
            return rows;
        }
        let mut seen: Vec<FxHashMap<Row, bool>> = vec![FxHashMap::default(); parts.len()];
        rows.retain(|row| {
            !parts.iter().zip(&mut seen).all(|(group, seen)| {
                let key: Row = group.outer.iter().map(|&v| row[v]).collect();
                *seen
                    .entry(key)
                    .or_insert_with(|| group.witness(store, self.syms, row.clone()))
            })
        });
        rows
    }

    #[cfg(feature = "compiled-rules")]
    fn anti_join(
        &self,
        rows: Vec<Row>,
        pats: &[PatternStep],
        wildcards: &[usize],
        store: &FactStore,
        width: usize,
    ) -> Vec<Row> {
        let sub = self.matches(rows.clone(), pats, store, width);
        if sub.is_empty() {
            return rows;
        }
        let mut matched: FxHashSet<Row> = FxHashSet::default();
        for mut r in sub {
            for &w in wildcards {
                r[w] = NO_ID;
            }
            matched.insert(r);
        }
        rows.into_iter().filter(|r| !matched.contains(r)).collect()
    }
}

#[cfg(all(test, feature = "datalog"))]
thread_local! {
    pub(crate) static JOINED_ROWS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(all(test, any(feature = "datalog", feature = "rif-core")))]
thread_local! {
    // RIF patterns and Datalog negation, before checking the candidate.
    pub(crate) static CANDIDATES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The substrate probes candidates against the bindings. Charge every combined
/// row before checking repeated variables, then restore the binding layout.
fn join_rows(
    rows: &[Row],
    p: &Layout,
    cands: &[Row],
    width: usize,
    (run, work): (&Truncation, &bounded::JoinWork),
) -> Vec<Row> {
    if rows.is_empty() || cands.is_empty() {
        return Vec::new();
    }
    let tables = [sjoin::build_table(rows, &p.keys)];
    let mut combined: Vec<Row> = Vec::new();
    sjoin::hash_probe_serial(
        cands,
        &p.keys,
        rows,
        &tables,
        &p.keys.right_only,
        &work.kernel_view(),
        &mut combined,
    );
    #[cfg(all(test, feature = "datalog"))]
    JOINED_ROWS.set(JOINED_ROWS.get() + combined.len());
    if !work.charge(combined.len(), run) {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(combined.len());
    'row: for c in &combined {
        let (b, f) = c.split_at(width);
        let mut row = Row::from_slice(b);
        for &(v, i) in &p.new_writes {
            if row[v] != NO_ID && row[v] != f[i] {
                continue 'row; // repeated new variable in one atom must agree
            }
            row[v] = f[i];
        }
        out.push(row);
    }
    out
}

#[cfg(feature = "compiled-rules")]
/// Whether `string:concatenation` over `args` (resolved to ids by `resolve`) is
/// refused for its size, sized from the dictionary's borrowed records before anything is
/// built and in the text engine's order: the `( … )` argument list it would substitute,
/// then the result ([`super::concat_piece_bound`], and only past the limit the exact
/// [`super::concat_piece_len`]). The refusal is recorded on `run`.
fn concat_refused(
    dict: &Dict,
    args: &[CTerm],
    resolve: impl Fn(CTerm) -> Id,
    run: &Truncation,
) -> bool {
    let ids = || args.iter().map(|a| resolve(*a));
    let list = ids()
        .map(|id| bounded::dict_term_bytes(dict, id))
        .fold(bounded::TERM_NODE_BYTES, usize::saturating_add);
    if bounded::substituted_refused(run, list) {
        return true;
    }
    let bound = ids()
        .map(|id| {
            if is_inline(id) {
                return super::concat_piece_bound("", Some(super::parser::XSD_INTEGER));
            }
            match dict.term_parts(id) {
                TermParts::Iri { prefix, suffix } => prefix
                    .len()
                    .saturating_add(super::concat_piece_bound(suffix, None)),
                TermParts::Lit {
                    value, datatype, ..
                } => super::concat_piece_bound(value, Some(datatype)),
                TermParts::Blank(_) | TermParts::Triple(_) => 0,
            }
        })
        .fold(0usize, usize::saturating_add);
    let exact = || {
        ids()
            .map(|id| {
                model_term(dict, id)
                    .and_then(|t| super::concat_piece_len(&t))
                    .unwrap_or(0)
            })
            .fold(0usize, usize::saturating_add)
    };
    refused_term(
        run,
        run,
        Derived::Result(Func::Concat),
        bounded::string_term_bytes(bound),
        || bounded::string_term_bytes(exact()),
    )
}

#[cfg(feature = "compiled-rules")]
/// The text engine's term for an IRI or literal `id` (`None` for any other term).
fn model_term(dict: &Dict, id: Id) -> Option<Term> {
    match dict.term(id) {
        oxrdf::Term::NamedNode(n) => Some(Term::Iri(n.into_string())),
        oxrdf::Term::Literal(l) => Some(Term::Lit(
            l.value().to_owned(),
            l.datatype().as_str().to_owned(),
            l.language().map(str::to_owned),
        )),
        _ => None,
    }
}

#[cfg(feature = "compiled-rules")]
/// `string:concatenation` argument coercion: IRIs coerce to their text, typed literals
/// to their canonical VALUE string (`"0"^^xsd:boolean` → `"false"`, `"07"^^xsd:integer`
/// → `"7"`) through the text engine's own [`super::concat_piece`], everything else to its
/// lexical form; a blank-node argument fails the premise.
fn concat_push(dict: &Dict, id: Id, s: &mut String) -> bool {
    match dict.term(id) {
        oxrdf::Term::NamedNode(n) => {
            s.push_str(n.as_str());
            true
        }
        oxrdf::Term::Literal(l) => {
            let dt = l.datatype().as_str();
            match dt.strip_prefix("http://www.w3.org/2001/XMLSchema#") {
                Some("boolean" | "integer" | "decimal" | "float" | "double") => {
                    let t = Term::Lit(l.value().to_string(), dt.to_string(), None);
                    match super::concat_piece(&t) {
                        Some(piece) => s.push_str(&piece),
                        None => return false,
                    }
                }
                _ => s.push_str(l.value()),
            }
            true
        }
        _ => false, // blank node / triple term argument: the premise fails (engine parity)
    }
}

#[cfg(feature = "rif-core")]
#[derive(Clone, Debug)]
pub(crate) struct TermStep {
    atoms: Vec<[Term; 3]>,
    slots: Vec<(usize, String)>,
}

#[cfg(feature = "rif-core")]
impl TermStep {
    pub(crate) fn new(atom: [Term; 3], ctx: &mut RuleCtx) -> Box<Self> {
        let slots = super::variables(&atom)
            .into_iter()
            .map(|v| {
                let slot = ctx.slot(&v);
                ctx.bound.insert(slot);
                (slot as usize, v)
            })
            .collect();
        Box::new(Self {
            atoms: vec![atom],
            slots,
        })
    }

    /// Keep temporary strings and lists inside the matcher. Only the
    /// preceding steps and the conclusion need ids for their variables.
    pub(crate) fn tail(atoms: &[[Term; 3]], ctx: &RuleCtx) -> Box<Self> {
        let names: FxHashSet<_> = atoms.iter().flat_map(super::variables).collect();
        let slots = names
            .into_iter()
            .filter_map(|v| ctx.slots.get(&v).map(|&slot| (slot as usize, v)))
            .collect();
        Box::new(Self {
            atoms: atoms.to_vec(),
            slots,
        })
    }
}

/// One id space for atomic terms and lists. Keep it local until the closure
/// succeeds, so internal lists neither collide with nor consume dictionary ids.
#[cfg(feature = "rif-core")]
pub(crate) struct TermTable {
    ids: FxHashMap<Rc<Term>, Id>,
    values: Vec<Rc<Term>>,
    bw: super::BwCtx<'static>,
}

#[cfg(feature = "rif-core")]
impl TermTable {
    pub(crate) fn new(run: &Truncation) -> Self {
        Self {
            ids: FxHashMap::default(),
            values: Vec::new(),
            bw: super::BwCtx::new(
                &[],
                run.clone(),
                super::run_shared::RunShared::for_sources(&[]),
            ),
        }
    }

    pub(crate) fn intern(&mut self, t: &Term) -> Id {
        if let Some(&id) = self.ids.get(t) {
            return id;
        }
        let t = Rc::new(t.clone());
        self.values.push(t.clone());
        let id = self.values.len() as Id;
        self.ids.insert(t, id);
        id
    }

    fn get(&self, id: Id) -> &Term {
        &self.values[id as usize - 1]
    }

    fn match_builtin(&mut self, call: &TermStep, rows: Vec<Row>) -> Vec<Row> {
        // Inline lists need no RDF cell index. The seeded matcher
        // dispatches to eval_builtin, eval_functional and the list generators,
        // including their substitution, output unification and size checks.
        let facts = super::FactIndex::default();
        let mut out = Vec::new();
        for row in rows {
            let mut seed = super::Binding::new();
            for (i, v) in &call.slots {
                if row[*i] != NO_ID {
                    seed.insert(v.as_str(), self.get(row[*i]).clone());
                }
            }
            for b in super::match_premise_seeded(
                &call.atoms,
                None,
                &facts,
                &seed,
                &self.bw,
                bounded::backward_depth(),
                super::BwPath::at(0),
            ) {
                let mut next = row.clone();
                for (i, v) in &call.slots {
                    if next[*i] == NO_ID {
                        next[*i] = self.intern(b.get(v).expect("validated builtin output"));
                    }
                }
                out.push(next);
            }
        }
        out
    }

    pub(crate) fn finish(
        &self,
        dict: &mut Dict,
        store: &FactStore,
    ) -> Result<Vec<[Id; 3]>, String> {
        let rows = store.list.iter().map(|r| r.map(|id| self.get(id)));
        super::intern_atomic(dict, rows).map(|run| run.closure)
    }
}

#[cfg(test)]
mod tests {
    #[cfg(any(feature = "datalog", feature = "rif-core"))]
    #[test]
    fn postings_are_lazy_and_follow_appends_in_bucket_order() {
        let mut store = super::FactStore::default();
        store.insert([1, 2, 3]);
        store.insert([1, 4, 3]);
        let subject = [Some(1), Some(2), None];
        let object = [None, Some(2), Some(3)];
        assert_eq!(store.probe(subject).count(), 1);
        store.insert([1, 2, 5]);
        store.insert([6, 2, 3]);
        let bucket = &store.by_pred[&2];
        assert_eq!(bucket.columns[0].get().unwrap().borrow().indexed, 1);
        assert!(bucket.columns[1].get().is_none());
        let mut outer = store.probe(subject);
        assert_eq!(outer.next(), Some(&[1, 2, 3]));
        assert_eq!(store.probe(subject).count(), 2);
        assert!(store.probe(object).copied().eq([[1, 2, 3], [6, 2, 3]]));
        assert_eq!(outer.next(), Some(&[1, 2, 5]));
        assert_eq!(outer.next(), None);
    }

    #[cfg(any(feature = "datalog", feature = "rif-core"))]
    #[test]
    fn a_probe_without_a_predicate_checks_subject_and_object() {
        let mut store = super::FactStore::default();
        let rows = [[1, 2, 3], [1, 4, 5], [6, 4, 3], [1, 4, 3]];
        for row in rows {
            assert!(store.insert(row));
        }
        let found = |s, o| store.probe([s, None, o]).copied().collect::<Vec<_>>();
        assert_eq!(found(None, None), rows);
        assert_eq!(found(Some(1), None), [rows[0], rows[1], rows[3]]);
        assert_eq!(found(None, Some(3)), [rows[0], rows[2], rows[3]]);
        assert_eq!(found(Some(1), Some(3)), [rows[0], rows[3]]);
        assert!(found(Some(6), Some(5)).is_empty());
    }

    #[cfg(feature = "datalog")]
    #[test]
    fn atoms_that_share_only_an_outer_variable_are_searched_apart() {
        use super::{CTerm, NotGroup};
        let atom = |s, o| [CTerm::Var(s), CTerm::Const(0), CTerm::Var(o)];
        let outer = [0].into_iter().collect();
        let sizes = |atoms: &[[CTerm; 3]]| -> Vec<usize> {
            let parts = NotGroup::split(atoms.to_vec(), &outer);
            parts.iter().map(|part| part.pats.len()).collect()
        };
        assert_eq!(sizes(&[atom(0, 1), atom(0, 2)]), [1, 1]);
        assert_eq!(sizes(&[atom(0, 1), atom(1, 2)]), [2]);
        assert_eq!(sizes(&[atom(0, 1), atom(0, 2), atom(2, 1)]), [3]);
    }

    #[cfg(feature = "compiled-rules")]
    #[test]
    fn ids_without_a_record_have_no_components_and_only_names_and_literals_a_term() {
        use super::{model_term, triple_components};
        use crate::n3::Term;
        use sparq_core::dict::{is_inline, Dict, NO_ID};
        const XSD: &str = "http://www.w3.org/2001/XMLSchema#";

        let mut dict = Dict::new();
        let name = oxrdf::NamedNode::new_unchecked("http://ex/a");
        let a = dict.intern_iri("http://ex/a");
        let five = dict.intern_lit("5", &format!("{XSD}integer"), None);
        let text = dict.intern_lit("five", &format!("{XSD}string"), None);
        let tagged = oxrdf::Literal::new_language_tagged_literal_unchecked("five", "en");
        let tagged = dict.intern(&oxrdf::Term::Literal(tagged));
        let quoted = oxrdf::Triple::new(name.clone(), name.clone(), name);
        let quoted = dict.intern(&oxrdf::Term::Triple(Box::new(quoted)));
        let blank = oxrdf::BlankNode::new_unchecked("b");
        let blank = dict.intern(&oxrdf::Term::BlankNode(blank));

        assert!(is_inline(five));
        for id in [NO_ID, a, five, text, blank] {
            assert_eq!(triple_components(&dict, id), None);
        }
        assert_eq!(triple_components(&dict, quoted), Some([a; 3]));

        let lit = |value: &str, datatype: String, language: Option<&str>| {
            Some(Term::Lit(
                value.into(),
                datatype,
                language.map(str::to_owned),
            ))
        };
        let lang = "http://www.w3.org/1999/02/22-rdf-syntax-ns#langString";
        assert_eq!(model_term(&dict, a), Some(Term::Iri("http://ex/a".into())));
        assert_eq!(
            model_term(&dict, five),
            lit("5", format!("{XSD}integer"), None)
        );
        assert_eq!(
            model_term(&dict, text),
            lit("five", format!("{XSD}string"), None)
        );
        assert_eq!(
            model_term(&dict, tagged),
            lit("five", lang.into(), Some("en"))
        );
        for id in [blank, quoted] {
            assert_eq!(model_term(&dict, id), None);
        }
    }

    #[cfg(feature = "rif-core")]
    #[test]
    fn rif_recursion_visits_linear_candidates() {
        use super::CANDIDATES;
        use crate::n3::tests::INDEX_BUILDS;
        use crate::rif::{Atom, Builtin, Document, Rule, Term};
        use sparq_core::dict::Dict;
        use std::collections::HashSet;

        let iri = |s: &str| Term::Iri(format!("urn:{s}"));
        let var = |v: &str| Term::Var(v.into());
        let frame = |obj, p, val| Atom::Frame {
            obj,
            pred: iri(p),
            val,
        };
        let node = |i| iri(&format!("n{i}"));
        let pat = |s, p, o| frame(var(s), p, var(o));
        let n = 48;
        let check = |shape: &str, doc: Document| {
            let mut dict = Dict::new();
            let before = INDEX_BUILDS.get();
            CANDIDATES.set(0);
            let rows = doc.closure(&mut dict).unwrap();
            let visits = CANDIDATES.get();
            if shape == "transitive" {
                // The chainer's borrowed path plan needs neither general index.
                assert_eq!(visits, 0);
                assert_eq!(INDEX_BUILDS.get(), before);
                assert_eq!(rows.len(), n * (n + 1) / 2);
            } else {
                assert!((n..=10 * n).contains(&visits), "{shape}: {visits}");
            }
            let reference = crate::reason_n3(&mut dict, &doc.to_n3_source().unwrap()).unwrap();
            assert_eq!(
                HashSet::<_>::from_iter(rows),
                HashSet::from_iter(reference),
                "{shape}"
            );
        };
        for (shape, left, right) in [
            ("left", "r", "e"),
            ("right", "e", "r"),
            ("mutual", "s", "e"),
            ("constant", "r", "e"),
            ("transitive", "e", "e"),
        ] {
            let mut doc = Document::new();
            for i in 0..n {
                doc.push(Rule::fact(frame(node(i), "e", node(i + 1))));
                if shape == "constant" {
                    doc.push(Rule::fact(frame(node(i), "tag", node(i))));
                }
            }
            let mut body = vec![pat("x", left, "y"), pat("y", right, "z")];
            if shape == "mutual" {
                doc.push(Rule::implies(
                    vec![pat("x", "s", "y")],
                    vec![pat("x", "r", "y")],
                ));
            }
            if shape == "constant" {
                body.insert(1, frame(var("a"), "tag", node(0)));
            }
            let output = if shape == "transitive" {
                "e"
            } else {
                let start = if shape == "right" { n } else { 0 };
                doc.push(Rule::fact(frame(node(start), "r", node(start))));
                "r"
            };
            doc.push(Rule::implies(vec![pat("x", output, "z")], body));
            check(shape, doc);
        }
        let mut doc = Document::new();
        doc.push(Rule::fact(frame(node(0), "r", Term::int(0))));
        doc.push(Rule::fact(frame(node(0), "step", Term::int(1))));
        doc.push(Rule::implies(
            vec![pat("x", "r", "m")],
            vec![
                pat("x", "r", "n"),
                pat("x", "step", "k"),
                Atom::Builtin {
                    op: Builtin::NumericLessThan,
                    args: vec![var("n"), Term::int(n as i64)],
                },
                Atom::Builtin {
                    op: Builtin::NumericAdd,
                    args: vec![var("n"), var("k"), var("m")],
                },
            ],
        ));
        check("counter", doc);
    }

    #[cfg(feature = "rif-core")]
    #[test]
    fn rif_intermediate_lists_do_not_build_the_term_chainer_index() {
        use crate::n3::tests::INDEX_BUILDS;
        use crate::rif::{Atom, Builtin, Document, Rule, Term};
        use sparq_core::dict::Dict;

        let mut doc = Document::new();
        doc.push(Rule::implies(
            vec![Atom::Member {
                obj: Term::Var("n".into()),
                class: Term::Iri("urn:Size".into()),
            }],
            vec![
                Atom::Builtin {
                    op: Builtin::ListConcatenate,
                    args: vec![Term::List(vec![Term::int(1)]), Term::Var("xs".into())],
                },
                Atom::Builtin {
                    op: Builtin::ListLength,
                    args: vec![Term::Var("xs".into()), Term::Var("n".into())],
                },
            ],
        ));
        let mut dict = Dict::new();
        let before = INDEX_BUILDS.get();
        let got = doc.closure(&mut dict).unwrap();
        assert_eq!(INDEX_BUILDS.get(), before);
        let reference = crate::reason_n3(&mut dict, &doc.to_n3_source().unwrap()).unwrap();
        assert!(INDEX_BUILDS.get() > before);
        assert_eq!(got, reference);
        assert_eq!(got.len(), 1);
    }
}
