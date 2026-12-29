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
use sparq_substrate::rows::{Row, NO_ID};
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

/// Datalog needs only the existence of a witness for each correlated binding.
/// Compiled N3 charges every intermediate row and keeps its original plan.
#[cfg(feature = "datalog")]
#[derive(Clone, Debug)]
pub(crate) struct NotGroup {
    outer: Vec<usize>,
    pats: Vec<NotPattern>,
}

#[cfg(feature = "datalog")]
#[derive(Clone, Debug)]
struct NotPattern {
    scan: PatternStep,
    equal: Vec<(usize, usize)>,
    keep: [bool; 3],
    retire: Vec<usize>,
}

#[cfg(feature = "datalog")]
impl NotGroup {
    pub(crate) fn new(mut atoms: Vec<[CTerm; 3]>, outer: &FxHashSet<u32>) -> Self {
        let mut bound = outer.clone();
        let mut pats = Vec::with_capacity(atoms.len());
        while !atoms.is_empty() {
            // Follow a bound variable before starting a disconnected component.
            let next = atoms
                .iter()
                .position(|a| {
                    a.iter()
                        .any(|t| matches!(t, CTerm::Var(v) if bound.contains(v)))
                })
                .unwrap_or(0);
            let terms = atoms.remove(next);
            let mut equal = Vec::new();
            for (i, t) in terms.iter().enumerate() {
                if let Some(j) = terms[..i].iter().position(|other| other == t) {
                    equal.push((i, j));
                }
            }
            pats.push(NotPattern {
                scan: PatternStep::new(terms, &mut bound),
                equal,
                keep: [false; 3],
                retire: Vec::new(),
            });
        }

        // Walk backwards. A local slot dies at its last read. At the
        // start only the outer slots read by this group are live.
        let mut live = FxHashSet::default();
        for p in pats.iter_mut().rev() {
            let layout = &mut p.scan.layout;
            layout.new_writes.retain(|&(v, i)| {
                p.keep[i] = live.remove(&v);
                p.keep[i]
            });
            for &(v, i) in &layout.keys.key_cols {
                p.keep[i] = true;
                if live.insert(v) && !outer.contains(&(v as u32)) {
                    p.retire.push(v);
                }
            }
        }
        Self {
            outer: live.into_iter().collect(),
            pats,
        }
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
    /// Resolve just this atom's variables in the N3 term model.
    #[cfg(feature = "rif-core")]
    Builtin(Box<TermStep>),
    #[cfg(feature = "datalog")]
    NotExists(NotGroup),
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

/// The id-level fact store: the closure set plus a predicate index (the analogue of the
/// text engine's `FactIndex`, over `u32` ids instead of `String` terms).
#[derive(Default)]
pub(crate) struct FactStore {
    all: FxHashSet<[Id; 3]>,
    by_pred: FxHashMap<Id, Vec<[Id; 3]>>,
    pub(crate) list: Vec<[Id; 3]>,
}

impl FactStore {
    pub(crate) fn insert(&mut self, t: [Id; 3]) -> bool {
        if !self.all.insert(t) {
            return false;
        }
        self.by_pred.entry(t[1]).or_default().push(t);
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

    pub(crate) fn run_stratum<'r>(
        &mut self,
        dict: &mut Dict,
        store: &mut FactStore,
        rules: impl Iterator<Item = &'r CompiledRule> + Clone,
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
            let produced = self.fire(dict, store, rules.clone(), delta, false);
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
            (None, Some(pid)) => (store.by_pred.get(&pid).map_or(&[][..], Vec::as_slice), None),
            (None, None) => (store.list.as_slice(), None),
        };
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
        let (run, work) = (self.run, &self.work);
        let empty: Row = std::iter::repeat_n(NO_ID, rule.n_slots).collect();
        let mut rows: Vec<Row> = vec![empty];
        for (si, step) in rule.steps.iter().enumerate() {
            match step {
                Step::Pattern(p) => {
                    let delta = delta_at.and_then(|(d, k)| (k == si).then_some(d));
                    let cands = self.candidates(p, store, delta);
                    #[cfg(feature = "datalog")]
                    if let Some(stats) = &mut self.datalog {
                        stats.tuples_considered += cands.len() as u64;
                    }
                    let joined = join_rows(&rows, &p.layout, &cands, rule.n_slots, (run, work));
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
                    rows = self.not_exists(rows, group, store, rule.n_slots);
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
                    rows = join_rows(&rows, layout, table, rule.n_slots, (run, work));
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
        if !work.charge(rows.len().saturating_mul(rule.conclusion.len()), run) {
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
    fn not_exists(
        &self,
        mut rows: Vec<Row>,
        group: &NotGroup,
        store: &FactStore,
        width: usize,
    ) -> Vec<Row> {
        let seed = |row: &Row| {
            let mut key: Row = std::iter::repeat_n(NO_ID, width).collect();
            for &v in &group.outer {
                key[v] = row[v];
            }
            key
        };
        let mut matched: FxHashSet<Row> = rows.iter().map(seed).collect();
        for p in &group.pats {
            let mut candidates = self.candidates(&p.scan, store, None);
            let mut seen = FxHashSet::default();
            candidates.retain_mut(|r| {
                // Check the original triple before discarding local columns.
                if p.equal.iter().any(|&(i, j)| r[i] != r[j]) {
                    return false;
                }
                for (id, keep) in r.iter_mut().zip(p.keep) {
                    if !keep {
                        *id = NO_ID;
                    }
                }
                seen.insert([r[0], r[1], r[2]])
            });
            let seeds: Vec<_> = matched.drain().collect();
            let joined = join_rows(
                &seeds,
                &p.scan.layout,
                &candidates,
                width,
                (self.run, &self.work),
            );
            if joined.is_empty() {
                return rows;
            }
            for mut row in joined {
                for &v in &p.retire {
                    row[v] = NO_ID;
                }
                matched.insert(row);
            }
        }
        rows.retain(|row| !matched.contains(&seed(row)));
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
    atom: [Term; 3],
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
        Box::new(Self { atom, slots })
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
        // Inline lists need no RDF cell index. The seeded single-atom matcher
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
                std::slice::from_ref(&call.atom),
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
