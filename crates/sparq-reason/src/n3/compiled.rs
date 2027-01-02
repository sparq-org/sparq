//! Compile the N3 subset used by Solid access control (`compiled-rules`).
//!
//! The compiler and binder let callers evaluate directly over dictionary ids.
//!
//! 1. **Compile once** ([`compile`]): parse rule text with the existing [`super::parser`]
//!    (the same parse, premise ordering and atom classification the text engine uses)
//!    and lower each rule to an IR whose constants live in a **symbol table** of ground
//!    terms.
//! 2. **Bind per dictionary** ([`CompiledRuleSet::bind`]): intern the symbol table into
//!    the caller's [`Dict`], so every rule constant is a `u32` id in the SAME id space as
//!    the caller's facts.
//! 3. **Evaluate at the id level** ([`BoundRuleSet::eval`] / the [`eval`] convenience):
//!    the shared rules kernel runs one semi-naive fixpoint per stratum over `[Id; 3]`
//!    facts using [`sparq_substrate::join`]. Builtins convert ids to
//!    terms only at the builtin boundary and interning any minted term back into the
//!    caller's `Dict` — facts never pass through text.
//!
//! # Honest scope — a SUBSET of N3, not the full engine
//!
//! This subset covers the sparq-solid access-control corpus
//! (`rules/{common,wac,acp-a,acp-b,acp-c}.n3` + the sq-zgbso.1 ODRL spike rules).
//!
//! * plain triple-pattern join atoms (variables allowed in any position, including
//!   predicate). A premise-local universal cannot match a ground id. A single
//!   quantified implication with a ground head can match the fixed rule set
//!   at compile time.
//! * **RDF 1.2 triple terms** (`<< s p o >>` / `<<( s p o )>>`) in premises
//!   and as ground constants anywhere. Ground terms use their dictionary ids.
//!   An `UnpackTriple` step matches components of a triple term containing
//!   variables after the enclosing join has bound its id. Nested triple terms
//!   are supported in object position. A nested subject is a compile error.
//! * **store-scoped `log:includes` and `log:notIncludes`** over plain patterns.
//!   The former binds variables and the latter checks for absence. A pattern's own
//!   universal is rigid and cannot match a ground id. [`compile`] stratifies the rule
//!   set exactly as [`crate::reason_n3`] does (a rule negating a predicate the set
//!   derives runs after the deriving rules' fixpoint, see [`CompiledRuleSet::n_strata`];
//!   a rule set that negates through a dependency cycle is a [`compile`] error). The
//!   subject must denote the store on every evaluation, as the text engine reads it: an
//!   IRI, a literal other than `true`, or a variable / blank node the rule uses only as a
//!   containment subject. `{}` (the empty formula, which parses as `true`), a
//!   formula, and a subject a premise atom can bind are [`compile`] errors;
//! * `log:uri` (both directions), `log:equalTo` / `log:notEqualTo`;
//! * `string:concatenation` (with the engine's typed-literal value coercion),
//!   `string:encodeForUri`, `string:scrape` (constant regex), `string:notGreaterThan`
//!   (LEXICAL comparison, exactly like the text engine).
//!
//! Everything else is a **loud [`compile`] error**, never a silent divergence: backward
//! (`<=`) rules, inference fuses, conclusion existentials (blank nodes), `log:supports`,
//! list builtins/generators, `math:`/`time:` builtins, the remaining `string:` builtins,
//! formula- or list-valued facts, and rules whose builtin inputs no premise can bind.
//! Triple terms containing variables are rejected in `log:notIncludes` bodies,
//! which match plain patterns, and in conclusions, where substitutions may
//! violate the subject or predicate constraints on dictionary triple terms.
//!
//! Full-N3 conformance stays with the text engine.
//!
//! # Limits
//!
//! Evaluation runs under the text engine's [`ClosureLimits`] (GH #6855):
//! [`BoundRuleSet::eval_with_limits`] / [`eval_with_limits`] take them, [`eval`] uses
//! [`ClosureLimits::default`]. A round is one semi-naive iteration of a stratum, and the
//! fact allowance is checked against the facts held at the start of each round. Each
//! term a builtin builds (its result, and the argument list a `( … )` subject would be
//! in the text engine) is sized with the text engine's helpers BEFORE it is built.
//! Conclusions copy ids the premise bound, so they build no new term. Each round's join
//! work is charged against `max_join_rows` (GH #6938): every row a pattern join emits (the
//! anti-join of a `log:notIncludes` included), before its repeated-variable check, and
//! each conclusion a rule fires, as one batch before any is instantiated. The first round
//! of a stratum is naive, as the text engine's is. Past any allowance evaluation stops
//! with the text engine's `"forward closure limit exceeded"` error, never a truncated
//! closure.
//!
//! It is bounded by the same limits as the text engine and refuses with the same error,
//! but it does not run the same fixpoint schedule: the text engine's closing naive check
//! round and its transitivity fast path, and its substitution checkpoints for quoted
//! triples (which have no compiled counterpart), mean that under equal limits the two
//! engines can accept or refuse differently near a boundary.
//!
//! The result-equivalence oracle is `tests/compiled_equivalence.rs`: on the WAC/ACP/
//! ODRL-spike corpus the compiled closure equals the [`crate::reason_n3`] closure **as a
//! set** over the same rules + facts.

use super::bounded::{self, ClosureLimits, Truncation};
use super::kernel::{CTerm, CompiledRule, Kernel, Output, PatternStep, RuleCtx, Step};
use super::model::Term;
use rustc_hash::FxHashMap;
use sparq_core::dict::{Dict, Id};
use sparq_core::meter::{Dim, Exceeded, Ledger};

/// A compiled, dictionary-independent N3 rule set: the [`compile`] output.
///
/// Constants (IRIs, literals, blank labels) live in a symbol table of ground terms;
/// [`CompiledRuleSet::bind`] interns that table into a concrete [`Dict`] so evaluation
/// runs entirely on `u32` ids. The set also carries the rule document's own ground
/// facts (e.g. the `acp-c.n3` mode-mapping triples), which [`BoundRuleSet::eval`] adds
/// to the closure exactly as [`crate::reason_n3`] does.
#[derive(Debug)]
pub struct CompiledRuleSet {
    symbols: Vec<Term>,
    regexes: Vec<regex::Regex>,
    facts: Vec<[u32; 3]>,
    rules: Vec<CompiledRule>,
    /// The engine's automatic stratification (GH #6201).
    strata: super::strata::Strata,
}

impl CompiledRuleSet {
    /// Number of compiled forward rules.
    pub fn n_rules(&self) -> usize {
        self.rules.len()
    }

    /// Number of ground facts carried by the rule document itself.
    pub fn n_facts(&self) -> usize {
        self.facts.len()
    }

    /// Number of strata [`BoundRuleSet::eval`] runs: 1 unless a rule's store-scoped
    /// `log:notIncludes` negates a predicate another rule of the set derives, in which
    /// case the negating rule runs after the deriving rules reach their fixpoint — the
    /// same automatic stratification [`crate::reason_n3`] applies.
    pub fn n_strata(&self) -> usize {
        self.strata.n_strata
    }

    /// Intern the rule vocabulary (the symbol table) into `dict`, producing a rule set
    /// whose constants are ids in `dict`'s id space.
    ///
    /// The returned [`BoundRuleSet`] is only meaningful against the SAME `dict` (ids are
    /// dictionary-specific); pass that dictionary — and facts interned in it — to
    /// [`BoundRuleSet::eval`].
    pub fn bind(&self, dict: &mut Dict) -> BoundRuleSet<'_> {
        let syms = self
            .symbols
            .iter()
            .map(|t| intern_ground(dict, t))
            .collect();
        BoundRuleSet {
            compiled: self,
            syms,
        }
    }
}

/// A [`CompiledRuleSet`] bound to one dictionary: every rule constant resolved to its
/// [`Id`]. Produced by [`CompiledRuleSet::bind`].
pub struct BoundRuleSet<'a> {
    compiled: &'a CompiledRuleSet,
    syms: Vec<Id>,
}

/// Parse N3 rule text and lower it to an id-level [`CompiledRuleSet`].
///
/// Uses the existing [`super::parser`] front end and the engine's own premise ordering,
/// so a compiled rule evaluates its builtins at exactly the positions the text engine
/// would. Any construct outside the module's documented subset is a loud `Err` naming
/// the offending construct — see the module docs for the honest envelope.
///
/// # Errors
///
/// Returns `Err` on a parse failure or on any unsupported construct (backward rules,
/// inference fuses, unsupported builtins, conclusion existentials, unresolvable builtin inputs,
/// formula-/list-valued facts, unbound conclusion variables, or an `@forAll` in a rule
/// premise or scoped body pattern that no engine matches soundly). Ground ids cannot
/// prove a premise's own `@forAll`. A single quantified implication with a ground
/// conclusion can be proved by an asserted rule at compile time.
///
/// # Examples
///
/// ```
/// use sparq_reason::n3::compiled::compile;
/// let rules = compile("@prefix : <http://ex/> . { ?x a :Man } => { ?x a :Mortal } .")?;
/// assert_eq!(rules.n_rules(), 1);
/// # Ok::<(), String>(())
/// ```
pub fn compile(src: &str) -> Result<CompiledRuleSet, String> {
    compile_with_cycles(src, super::NegationCycles::Reject)
}

/// As [`compile`], choosing what happens to rules that negate through a dependency cycle
/// ([`super::NegationCycles`]) instead of refusing the rule set — the compiled
/// counterpart of [`crate::reason_n3_with_cycles`], with the same semantics.
///
/// # Errors
///
/// As [`compile`], except that a negation cycle is an error only under
/// [`super::NegationCycles::Reject`].
pub fn compile_with_cycles(
    src: &str,
    cycles: super::NegationCycles,
) -> Result<CompiledRuleSet, String> {
    let run = Truncation::top_level();
    let parsed = super::bounded::parse_n3(src, "", &run)?;
    super::validate_rule_quantifiers(&parsed)?;
    if !parsed.backward_rules.is_empty() {
        return Err("compiled-rules: backward (`<=`) rules are not in the compiled subset (goal-directed resolution stays with the text engine)".into());
    }
    reject_boolean_implications(&parsed.facts)?;
    let mut c = Compiler::default();
    for f in &parsed.facts {
        c.lower_fact(f)?;
    }
    let implications = super::implication_evidence(&parsed.rules, &parsed.rules);
    for r in &parsed.rules {
        c.lower_rule(r, &implications, &run)?;
    }
    // A rule set that negates through a dependency cycle is refused, as the text engine
    // refuses the document.
    let strata = super::strata::stratify(&parsed.rules, &[], cycles)
        .map_err(|e| format!("compiled-rules: {e}"))?;
    Ok(CompiledRuleSet {
        symbols: c.symbols,
        regexes: c.regexes,
        facts: c.facts,
        rules: c.rules,
        strata,
    })
}

/// Whether a containment subject denotes the current store on every evaluation:
/// an IRI, a literal other than `true` (which is how `{}` parses),
/// or a variable / blank node that `rule` uses only as a containment
/// subject, so no premise atom can bind it to a formula or to `true`.
fn store_scope_subject(subject: &Term, rule: &super::model::Rule) -> bool {
    fn count(t: &Term, target: &Term) -> usize {
        if t == target {
            return 1;
        }
        match t {
            Term::Formula(ts) => ts.iter().flatten().map(|x| count(x, target)).sum(),
            Term::List(ms) => ms.iter().map(|x| count(x, target)).sum(),
            Term::Triple(tr) => tr.iter().map(|x| count(x, target)).sum(),
            _ => 0,
        }
    }
    match subject {
        Term::Iri(_) => true,
        Term::Lit(v, _, _) => v != "true",
        Term::Var(_) | Term::Blank(_) => {
            // Containment never binds its subject, even when several tests share it.
            let as_scope = rule
                .premise
                .iter()
                .filter(|a| &a[0] == subject && super::scope_op(&a[1]).is_some())
                .count();
            let uses: usize = rule
                .premise
                .iter()
                .chain(&rule.conclusion)
                .flatten()
                .map(|t| count(t, subject))
                .sum();
            uses == as_scope
        }
        _ => false,
    }
}

// The parser has already lowered unconditional forward rules such as true => { … }.
// Only the text engine handles the boolean implications left among the facts.
fn reject_boolean_implications(facts: &[[Term; 3]]) -> Result<(), String> {
    if facts.iter().any(|f| super::parser::boolean_rule(f).is_some()) {
        return Err("compiled-rules: use the text engine for a boolean implication".into());
    }
    Ok(())
}

/// Parse an N3 **fact** document (no rules) and intern its ground triples into `dict` —
/// the text-side loader for tests/harnesses. Production callers of the compiled path
/// should feed `[Id; 3]` facts straight from their own store instead; this helper exists
/// so a differential against [`crate::reason_n3`] can start both paths from one text.
/// Returns facts in parser order, including duplicates.
///
/// # Errors
///
/// Returns `Err` on a parse failure, if the document contains rules, or if a fact term
/// has no dictionary representation (quoted formulae, first-class lists, variables).
///
/// # Examples
///
/// ```
/// use sparq_reason::n3::compiled::intern_facts;
/// let mut dict = sparq_core::dict::Dict::new();
/// let facts = intern_facts(&mut dict, "<http://ex/s> <http://ex/p> <http://ex/o> .")?;
/// assert_eq!(facts.len(), 1);
/// # Ok::<(), String>(())
/// ```
pub fn intern_facts(dict: &mut Dict, src: &str) -> Result<Vec<[Id; 3]>, String> {
    let parsed = super::bounded::parse_n3(src, "", &super::bounded::Truncation::top_level())?;
    reject_boolean_implications(&parsed.facts)?;
    if !parsed.rules.is_empty() || !parsed.backward_rules.is_empty() {
        return Err("intern_facts: the document contains rules — compile() them instead".into());
    }
    let mut out = Vec::with_capacity(parsed.facts.len());
    for t in &parsed.facts {
        out.push([
            intern_ground_checked(dict, &t[0])?,
            intern_ground_checked(dict, &t[1])?,
            intern_ground_checked(dict, &t[2])?,
        ]);
    }
    Ok(out)
}

/// Bind `rules` to `dict` and evaluate the forward fixpoint over `facts` — the one-call
/// entry shape (`eval(dict, facts, compiled rules) -> Result<Vec<[Id; 3]>, String>`, no
/// text round-trip) — under the default [`ClosureLimits`].
///
/// Returns the full ground closure (input facts + the rule document's own facts + every
/// derivation) as a de-duplicated list; treat it as a SET (order is unspecified).
///
/// # Errors
///
/// As [`BoundRuleSet::eval_with_limits`]: a closure past its round, fact or term-size
/// allowance is an `Err` (`"forward closure limit exceeded"`), never a truncated closure.
///
/// # Examples
///
/// ```
/// use sparq_reason::n3::compiled::{compile, eval, intern_facts};
/// let rules = compile("@prefix : <http://ex/> . { ?x a :Man } => { ?x a :Mortal } .")?;
/// let mut dict = sparq_core::dict::Dict::new();
/// let facts = intern_facts(&mut dict, "@prefix : <http://ex/> . :Socrates a :Man .")?;
/// let closure = eval(&mut dict, &facts, &rules)?;
/// assert_eq!(closure.len(), 2); // the fact + the derivation
/// # Ok::<(), String>(())
/// ```
pub fn eval(
    dict: &mut Dict,
    facts: &[[Id; 3]],
    rules: &CompiledRuleSet,
) -> Result<Vec<[Id; 3]>, String> {
    rules.bind(dict).eval(dict, facts)
}

/// [`eval`] under `limits` instead of the default [`ClosureLimits`] — the compiled
/// counterpart of [`crate::reason_n3_with_limits`].
///
/// # Errors
///
/// As [`BoundRuleSet::eval_with_limits`].
pub fn eval_with_limits(
    dict: &mut Dict,
    facts: &[[Id; 3]],
    rules: &CompiledRuleSet,
    limits: ClosureLimits,
) -> Result<Vec<[Id; 3]>, String> {
    rules.bind(dict).eval_with_limits(dict, facts, limits)
}

/// What one closure charged against its [`ClosureLimits`], reported by
/// [`eval_charged`] (and [`BoundRuleSet::eval_charged`]) for a caller that runs several
/// closures and caps their TOTAL itself.
///
/// Each closure gets its [`ClosureLimits`] afresh — its rounds, its per-round join-row
/// allowance and its `max_total_join_rows` — so a pipeline of n closures may spend n times
/// each of them. A caller that needs the pipeline bounded has to add the charges up, which
/// is what this type is for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ClosureCharge {
    /// Binding rows and rule firings the closure charged over ALL its rounds (what
    /// [`ClosureLimits::max_total_join_rows`] bounds), or `None` when that field was left
    /// at its unbounded default — nothing is counted then.
    pub join_rows: Option<usize>,
    /// Distinct facts the closure's fixpoint held: the input, the rule document's own
    /// facts and every derivation (what [`ClosureLimits::max_facts`] bounds).
    pub facts: usize,
}

// Private diagnostics shared by the charged and metered closure adapters.
struct ClosureRefusal {
    message: String,
    kind: Option<bounded::CutKind>,
}

/// [`eval_with_limits`], also reporting what the closure charged ([`ClosureCharge`]).
///
/// # Errors
///
/// As [`BoundRuleSet::eval_with_limits`].
///
/// # Examples
///
/// ```
/// use sparq_reason::n3::compiled::{compile, eval_charged, intern_facts};
/// let mut limits = sparq_reason::ClosureLimits::default();
/// limits.max_total_join_rows = 1_000;
/// let rules = compile("@prefix : <http://ex/> . { ?x a :Man } => { ?x a :Mortal } .")?;
/// let mut dict = sparq_core::dict::Dict::new();
/// let facts = intern_facts(&mut dict, "@prefix : <http://ex/> . :Socrates a :Man .")?;
/// let (closure, charge) = eval_charged(&mut dict, &facts, &rules, limits)?;
/// assert_eq!(closure.len(), 2);
/// assert_eq!(charge.facts, 2);
/// assert!(charge.join_rows.is_some_and(|rows| rows > 0));
/// # Ok::<(), String>(())
/// ```
pub fn eval_charged(
    dict: &mut Dict,
    facts: &[[Id; 3]],
    rules: &CompiledRuleSet,
    limits: ClosureLimits,
) -> Result<(Vec<[Id; 3]>, ClosureCharge), String> {
    rules.bind(dict).eval_charged(dict, facts, limits)
}

/// A ledger cap or an unchanged compiled-closure error.
#[derive(Debug)]
#[non_exhaustive]
pub enum MeteredError {
    /// The running ledger was the binding cap.
    Ledger(Exceeded),
    /// A caller's per-closure cap or another closure failure.
    Closure(String),
}

impl std::fmt::Display for MeteredError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Ledger(e) => e.fmt(f),
            Self::Closure(e) => f.write_str(e),
        }
    }
}

impl std::error::Error for MeteredError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Ledger(e) => Some(e),
            Self::Closure(_) => None,
        }
    }
}

/// Evaluates a closure capped by both per-closure limits and a running ledger.
///
/// See [`BoundRuleSet::eval_metered`] for accounting and nested-closure semantics.
/// # Errors
/// Returns a typed ledger refusal or the exact error from [`eval_charged`].
pub fn eval_metered(
    dict: &mut Dict,
    facts: &[[Id; 3]],
    rules: &CompiledRuleSet,
    limits: ClosureLimits,
    ledger: &mut Ledger,
) -> Result<(Vec<[Id; 3]>, ClosureCharge), MeteredError> {
    rules.bind(dict).eval_metered(dict, facts, limits, ledger)
}

// ---------------------------------------------------------------------------
// Compile front end
// ---------------------------------------------------------------------------

#[derive(Default)]
struct Compiler {
    sym_map: FxHashMap<Term, u32>,
    symbols: Vec<Term>,
    regexes: Vec<regex::Regex>,
    facts: Vec<[u32; 3]>,
    rules: Vec<CompiledRule>,
}

impl Compiler {
    fn sym(&mut self, t: &Term) -> Result<u32, String> {
        match t {
            Term::Iri(_) | Term::Lit(..) | Term::Blank(_) => {}
            // A GROUND quoted triple is an ordinary constant: `Dict` content-addresses
            // an RDF 1.2 triple term by its component ids, so `bind` resolves it to the
            // same id a store-loaded `<<( s p o )>>` carries. Validate RDF 1.2's
            // structural constraints HERE, at compile time, so `intern_ground` can never
            // fail at bind time.
            Term::Triple(_) if t.is_ground() => {
                super::n3_term_to_oxrdf(t).map_err(|e| format!("compiled-rules: {e}"))?;
            }
            other => {
                return Err(format!(
                    "compiled-rules: term {} is not a compilable constant (quoted formulae / lists / variables — and a quoted triple that still contains variables — are outside the compiled subset here; the text engine handles them)",
                    super::serialize::display_lossy(other)
                ))
            }
        }
        if let Some(&ix) = self.sym_map.get(t) {
            return Ok(ix);
        }
        let ix = self.symbols.len() as u32;
        self.sym_map.insert(t.clone(), ix);
        self.symbols.push(t.clone());
        Ok(ix)
    }

    fn lower_fact(&mut self, t: &[Term; 3]) -> Result<(), String> {
        let f = [self.sym(&t[0])?, self.sym(&t[1])?, self.sym(&t[2])?];
        self.facts.push(f);
        Ok(())
    }

    /// A builtin argument: a constant symbol or an ALREADY-BOUND variable. Unbound
    /// inputs are a loud error — after the engine's own premise ordering, an input no
    /// preceding atom can bind means that the rule could never fire through this builtin.
    /// `log:equalTo` can give a variable the value of its other side in the text engine; here
    /// it only compares.
    fn input(&mut self, t: &Term, ctx: &RuleCtx, what: &str) -> Result<CTerm, String> {
        match t {
            Term::Var(v) => match ctx.slots.get(v) {
                Some(&s) if ctx.bound.contains(&s) => Ok(CTerm::Var(s)),
                _ => Err(format!(
                    "compiled-rules: {what} input {} is not bound by any preceding pattern",
                    super::serialize::display_lossy(&Term::Var(v.clone()))
                )),
            },
            other => Ok(CTerm::Const(self.sym(other)?)),
        }
    }

    /// Builtin results and triple components both bind or check a slot.
    fn output(&mut self, t: &Term, ctx: &mut RuleCtx) -> Result<Output, String> {
        if let Term::Var(v) = t {
            let s = ctx.slot(v);
            return Ok(if ctx.bound.insert(s) {
                Output::Bind(s)
            } else {
                Output::Check(CTerm::Var(s))
            });
        }
        Ok(Output::Check(CTerm::Const(self.sym(t)?)))
    }

    /// Defer component matching until the join binds the triple term's id.
    /// Negated groups admit only plain patterns and have no deferred steps.
    fn lower_pattern(
        &mut self,
        atom: &[Term; 3],
        ctx: &mut RuleCtx,
        pending: Option<&mut Vec<Step>>,
    ) -> Result<PatternStep, String> {
        let mut terms = [CTerm::Const(0); 3];
        let mut impossible = false;
        let mut quoted: Vec<(u32, &[Term; 3])> = Vec::new();
        for (i, t) in atom.iter().enumerate() {
            // A rigid binder has no id. Still lower positive triple terms so
            // their other components bind variables and undergo shape checks.
            if super::mentions_var(t, &super::quoted_universal) {
                impossible = true;
                if pending.is_none() || !matches!(t, Term::Triple(_)) {
                    continue;
                }
            }
            match t {
                Term::Var(v) => terms[i] = CTerm::Var(ctx.slot(v)),
                Term::Iri(_) | Term::Lit(..) | Term::Blank(_) => terms[i] = CTerm::Const(self.sym(t)?),
                Term::Triple(_) if t.is_ground() => terms[i] = CTerm::Const(self.sym(t)?),
                Term::Triple(tr) => {
                    if pending.is_none() {
                        return Err(format!(
                            "compiled-rules: quoted triple {} with variables inside a log:notIncludes body is not in the compiled subset (the anti-join runs a flat list of plain patterns, with no place for a component-unpack step)",
                            super::serialize::display_lossy(t)
                        ));
                    }
                    // Bind the candidate's TERM id into a fresh anonymous slot; the
                    // deferred unpack step decomposes it after the join.
                    let dst = ctx.fresh();
                    terms[i] = CTerm::Var(dst);
                    quoted.push((dst, tr.as_ref()));
                }
                other => {
                    return Err(format!(
                        "compiled-rules: {} in a triple pattern is not in the compiled subset (quoted formulae / lists are matched by the text engine only)",
                        super::serialize::display_lossy(other)
                    ))
                }
            }
        }
        // Bind plain positions first, so the unpack checks any shared variable.
        let mut pattern = PatternStep::new(terms, &mut ctx.bound);
        pattern.impossible = impossible;
        if let Some(pending) = pending {
            for (dst, tr) in quoted {
                self.lower_quoted(tr, dst, ctx, pending)?;
            }
        }
        Ok(pattern)
    }

    /// Match components left to right, deferring nested triple terms.
    fn lower_quoted(
        &mut self,
        tr: &[Term; 3],
        src: u32,
        ctx: &mut RuleCtx,
        pending: &mut Vec<Step>,
    ) -> Result<(), String> {
        let mut comps = [Output::Bind(0); 3];
        let mut nested: Vec<(u32, &[Term; 3])> = Vec::new();
        for (i, t) in tr.iter().enumerate() {
            // A dictionary triple term can nest only in object position.
            match (i, t) {
                (0, Term::Lit(..) | Term::Triple(_)) => {
                    return Err(format!(
                        "compiled-rules: quoted-triple subject {} is not an IRI, a blank node or a variable (RDF 1.2 triple terms admit no other subject kind, so no dictionary triple term can match)",
                        super::serialize::display_lossy(t)
                    ))
                }
                (1, Term::Lit(..) | Term::Blank(_) | Term::Triple(_)) => {
                    return Err(format!(
                        "compiled-rules: quoted-triple predicate {} is not an IRI or a variable (RDF 1.2 triple terms admit no other predicate kind, so no dictionary triple term can match)",
                        super::serialize::display_lossy(t)
                    ))
                }
                _ => {}
            }
            comps[i] = match t {
                // The enclosing pattern is impossible. No unpack will run.
                Term::Var(v) if super::quoted_universal(v) => continue,
                Term::Triple(inner) if !t.is_ground() => {
                    let s = ctx.fresh();
                    ctx.bound.insert(s);
                    nested.push((s, inner.as_ref()));
                    Output::Bind(s)
                }
                other => self.output(other, ctx)?,
            };
        }
        pending.push(Step::UnpackTriple { src, comps });
        for (s, inner) in nested {
            self.lower_quoted(inner, s, ctx, pending)?;
        }
        Ok(())
    }

    /// Unpack triple terms immediately after the join that binds their ids.
    fn lower_join(
        &mut self,
        atom: &[Term; 3],
        ctx: &mut RuleCtx,
        steps: &mut Vec<Step>,
        join_steps: &mut Vec<usize>,
    ) -> Result<(), String> {
        join_steps.push(steps.len());
        let mut pending = Vec::new();
        steps.push(Step::Pattern(self.lower_pattern(
            atom,
            ctx,
            Some(&mut pending),
        )?));
        steps.append(&mut pending);
        Ok(())
    }

    #[allow(clippy::too_many_lines)]
    fn lower_rule(
        &mut self,
        rule: &super::model::Rule,
        implications: &[[Term; 3]],
        run: &Truncation,
    ) -> Result<(), String> {
        let mut premise = super::order_premise(&rule.premise);
        // Ground ids cannot prove a universal. A premise consisting of a
        // quantified implication, however, depends only on the fixed rule
        // set. Decide it once using the text engine's matcher. The usual
        // conclusion check below requires a ground head for this case.
        let never_fires = match super::premise_universals(&premise) {
            None => false,
            Some(us) if premise.iter().any(super::quantified_implication) => {
                let [atom] = premise.as_slice() else {
                    return Err(
                        "compiled-rules: a quantified implication must be the entire premise"
                            .into(),
                    );
                };
                let empty = super::Binding::new();
                let proved = implications.iter().any(|fact| {
                    let Some(pairs) = super::implication_pairs(atom, fact) else {
                        return false;
                    };
                    super::visit_formula_matches(&pairs, &empty, run, |b| {
                        super::independent_match(&b, &us[0], super::serialize::UNIVERSAL_VAR)
                    })
                });
                if let Some(reason) = run.get() {
                    return Err(format!("compiled-rules: {reason}"));
                }
                premise.clear();
                !proved
            }
            Some(_) => true,
        };
        let mut ctx = RuleCtx::default();
        let mut steps: Vec<Step> = Vec::new();
        let mut join_steps: Vec<usize> = Vec::new();
        let mut needs_full = false;

        for atom in &premise {
            let p = &atom[1];
            // Classify in the SAME precedence order as the text engine's premise loop.
            if let Some(op) = super::scope_op(p) {
                let name = match op {
                    super::ScopeOp::Includes => "log:includes",
                    super::ScopeOp::NotIncludes => "log:notIncludes",
                    super::ScopeOp::Supports => {
                        return Err(
                            "compiled-rules: log:supports is not in the compiled subset".into()
                        );
                    }
                };
                if !store_scope_subject(&atom[0], rule) {
                    return Err(format!(
                        "compiled-rules: {name} subject {:?} is not in the compiled subset (only an IRI, a literal other than `true`, or a variable used only as a containment subject always denotes the current store; `{{}}` is the empty formula)",
                        atom[0]
                    ));
                }
                let Term::Formula(inner) = &atom[2] else {
                    return Err(format!(
                        "compiled-rules: the {name} object must be a quoted {{ … }} formula"
                    ));
                };
                if !inner.iter().all(super::is_join_atom) {
                    return Err(format!(
                        "compiled-rules: only plain triple patterns are supported inside {name}"
                    ));
                }
                needs_full = true;
                if matches!(op, super::ScopeOp::Includes) {
                    // Positive containment exports its bindings to later steps.
                    for ia in inner {
                        self.lower_join(ia, &mut ctx, &mut steps, &mut join_steps)?;
                    }
                    continue;
                }
                // Keep the outer bindings, but scope new names to this group.
                // Reserve their slots in the row without exporting the names.
                let mut local = ctx.clone();
                let pats = inner
                    .iter()
                    .map(|ia| self.lower_pattern(ia, &mut local, None))
                    .collect::<Result<_, _>>()?;
                let wildcards = (ctx.n_slots..local.n_slots).collect();
                ctx.n_slots = local.n_slots;
                steps.push(Step::NotIncludes { pats, wildcards });
                continue;
            }
            if super::collect_op(p).is_some() {
                return Err(
                    "compiled-rules: log:collectAllIn / log:forAllIn are not in the compiled subset (scoped aggregation stays with the text engine)".into(),
                );
            }
            if super::list_generator(p).is_some() {
                return Err(format!(
                    "compiled-rules: list generator {p:?} is not in the compiled subset"
                ));
            }
            if let Some(f) = super::functional_builtin(p) {
                match f {
                    super::Func::Concat => {
                        let Term::List(members) = &atom[0] else {
                            return Err(
                                "compiled-rules: string:concatenation needs a ( … ) subject list"
                                    .into(),
                            );
                        };
                        let mut args = Vec::with_capacity(members.len());
                        for m in members {
                            args.push(self.input(m, &ctx, "string:concatenation")?);
                        }
                        let out = self.output(&atom[2], &mut ctx)?;
                        steps.push(Step::Concat(args, out));
                    }
                    super::Func::Scrape => {
                        let Term::List(members) = &atom[0] else {
                            return Err(
                                "compiled-rules: string:scrape needs a ( str regex ) subject list"
                                    .into(),
                            );
                        };
                        if members.len() != 2 {
                            return Err(
                                "compiled-rules: string:scrape needs exactly ( str regex )".into(),
                            );
                        }
                        let arg = self.input(&members[0], &ctx, "string:scrape")?;
                        let Term::Lit(pat, ..) = &members[1] else {
                            return Err(
                                "compiled-rules: the string:scrape regex must be a literal constant in the compiled subset".into(),
                            );
                        };
                        let regex = self.regexes.len();
                        self.regexes.push(super::bounded::regex_or_refuse(pat)?);
                        let pat_bytes = bounded::term_bytes(&members[1]);
                        let out = self.output(&atom[2], &mut ctx)?;
                        steps.push(Step::Scrape {
                            arg,
                            regex,
                            pat_bytes,
                            out,
                        });
                    }
                    super::Func::EncodeForUri => {
                        if matches!(atom[0], Term::List(_)) {
                            return Err(
                                "compiled-rules: string:encodeForUri takes a single value subject in the compiled subset".into(),
                            );
                        }
                        let arg = self.input(&atom[0], &ctx, "string:encodeForUri")?;
                        let out = self.output(&atom[2], &mut ctx)?;
                        steps.push(Step::EncodeForUri(arg, out));
                    }
                    _ => {
                        return Err(format!(
                            "compiled-rules: functional builtin {p:?} is not in the compiled subset"
                        ))
                    }
                }
                continue;
            }
            if super::binder_builtin(p).is_some() {
                // Resolve log:uri direction after premise ordering.
                let available = |term: &Term| match term {
                    Term::Var(v) => ctx.slots.get(v).is_some_and(|s| ctx.bound.contains(s)),
                    Term::Iri(_) | Term::Lit(..) | Term::Blank(_) => true,
                    _ => false,
                };
                if available(&atom[0]) {
                    let iri = self.input(&atom[0], &ctx, "log:uri")?;
                    let out = self.output(&atom[2], &mut ctx)?;
                    steps.push(Step::UriToText(iri, out));
                } else if available(&atom[2]) {
                    let text = self.input(&atom[2], &ctx, "log:uri")?;
                    let out = self.output(&atom[0], &mut ctx)?;
                    steps.push(Step::TextToUri(text, out));
                } else {
                    return Err("compiled-rules: log:uri needs one bound side (no preceding pattern binds either)".into());
                }
                continue;
            }
            if let Some(op) = super::builtin(p) {
                let a = self.input(&atom[0], &ctx, "comparison builtin")?;
                let b = self.input(&atom[2], &ctx, "comparison builtin")?;
                match op {
                    super::Builtin::LogEq => steps.push(Step::IdCompare {
                        a,
                        b,
                        negate: false,
                    }),
                    super::Builtin::LogNe => steps.push(Step::IdCompare { a, b, negate: true }),
                    super::Builtin::StrNotGt => steps.push(Step::StrNotGreaterThan { a, b }),
                    _ => {
                        return Err(format!(
                            "compiled-rules: comparison builtin {p:?} is not in the compiled subset"
                        ))
                    }
                }
                continue;
            }
            self.lower_join(atom, &mut ctx, &mut steps, &mut join_steps)?;
        }

        // Conclusions: every variable must be bound by the (positive part of the)
        // premise; existential blanks would need the engine's per-firing skolemizer.
        let mut conclusion = Vec::with_capacity(rule.conclusion.len());
        for t in &rule.conclusion {
            let mut row = [CTerm::Const(0); 3];
            for (i, term) in t.iter().enumerate() {
                row[i] = match term {
                    Term::Var(v) => match ctx.slots.get(v) {
                        Some(&s) if ctx.bound.contains(&s) => CTerm::Var(s),
                        _ => {
                            return Err(format!(
                                "compiled-rules: conclusion variable {} is not bound by the premise",
                                super::serialize::display_lossy(&Term::Var(v.clone()))
                            ))
                        }
                    },
                    Term::Blank(b) => {
                        return Err(format!(
                            "compiled-rules: existential blank _:{b} in a conclusion is not in the compiled subset (no per-firing skolemization)"
                        ))
                    }
                    Term::Triple(_) if !term.is_ground() => {
                        return Err(format!(
                            "compiled-rules: quoted triple {} with variables in a conclusion is not in the compiled subset (minting a triple term from bound components can violate RDF 1.2's structural constraints at derivation time, which eval() has no channel to report — the text engine derives it)",
                            super::serialize::display_lossy(term)
                        ))
                    }
                    other => CTerm::Const(self.sym(other)?),
                };
            }
            conclusion.push(row);
        }

        // Keep a non-firing rule's index and stratum.
        if never_fires {
            self.rules.push(CompiledRule {
                steps: Vec::new(),
                conclusion: Vec::new(),
                join_steps: Vec::new(),
                needs_full: false,
                n_slots: 0,
            });
            return Ok(());
        }
        self.rules.push(CompiledRule {
            steps,
            conclusion,
            join_steps,
            needs_full,
            n_slots: ctx.n_slots,
        });
        Ok(())
    }
}

fn intern_ground(dict: &mut Dict, t: &Term) -> Id {
    match t {
        Term::Iri(i) => dict.intern_iri(i),
        Term::Lit(v, dt, lang) => dict.intern_lit(v, dt, lang.as_deref()),
        Term::Blank(b) => dict.intern_blank(b),
        // A ground quoted triple interns through `Dict`'s content-addressed RDF 1.2
        // triple-term path — the SAME id a store-loaded `<<( s p o )>>` gets. `sym` /
        // `intern_ground_checked` already rejected every shape the conversion cannot
        // represent, so it cannot fail here.
        Term::Triple(_) => match super::n3_term_to_oxrdf(t) {
            Ok(ox) => dict.intern(&ox),
            Err(e) => {
                unreachable!("compiled-rules symbol tables hold only representable ground terms: {e}")
            }
        },
        // compile()/intern_facts() admit only ground symbols.
        _ => unreachable!("compiled-rules symbol tables hold only ground terms"),
    }
}

fn intern_ground_checked(dict: &mut Dict, t: &Term) -> Result<Id, String> {
    match t {
        Term::Iri(_) | Term::Lit(..) | Term::Blank(_) => Ok(intern_ground(dict, t)),
        Term::Triple(_) if t.is_ground() => {
            let ox = super::n3_term_to_oxrdf(t).map_err(|e| format!("intern_facts: {e}"))?;
            Ok(dict.intern(&ox))
        }
        other => Err(format!(
            "intern_facts: term {} has no dictionary representation",
            super::serialize::display_lossy(other)
        )),
    }
}

impl BoundRuleSet<'_> {
    /// Run the semi-naive forward fixpoint over `facts` (ids in the dictionary this set
    /// was [bound](CompiledRuleSet::bind) to) and return the full ground closure —
    /// input facts + the rule document's own facts + every derivation, de-duplicated.
    /// Treat the result as a SET (order is unspecified).
    ///
    /// `dict` is needed mutably because the string builtins (`log:uri`,
    /// `string:concatenation`, …) MINT terms (e.g. `urn:sparq:pair?…` principals) that
    /// must be interned into the caller's id space; join atoms never touch the
    /// dictionary.
    ///
    /// Runs under the default [`ClosureLimits`]; see [`BoundRuleSet::eval_with_limits`].
    ///
    /// # Errors
    ///
    /// As [`BoundRuleSet::eval_with_limits`].
    pub fn eval(&self, dict: &mut Dict, facts: &[[Id; 3]]) -> Result<Vec<[Id; 3]>, String> {
        self.eval_with_limits(dict, facts, ClosureLimits::default())
    }

    /// [`BoundRuleSet::eval`] under the supplied [`ClosureLimits`]. The closure is
    /// bounded by the same limits as the text engine's and refused with the same error;
    /// near a boundary the two engines can accept or refuse differently, since their
    /// fixpoint schedules differ.
    ///
    /// # Errors
    ///
    /// Returns `Err` if a round, fact, term-size or join-work limit is exceeded, or
    /// the deadline expires on a native target. No truncated closure is returned.
    ///
    /// The fact allowance covers the GIVEN facts too: each one is checked against
    /// `limits.max_facts` as it is inserted, so an input set past the allowance is refused
    /// while it is being read — before the whole set is held and before the round-0 delta
    /// is copied from it.
    pub fn eval_with_limits(
        &self,
        dict: &mut Dict,
        facts: &[[Id; 3]],
        limits: ClosureLimits,
    ) -> Result<Vec<[Id; 3]>, String> {
        self.eval_charged(dict, facts, limits)
            .map(|(closure, _)| closure)
    }

    /// [`BoundRuleSet::eval_with_limits`], also reporting what the closure charged against
    /// its allowance ([`ClosureCharge`]) — the seam a caller that runs SEVERAL closures
    /// under one aggregate cap of its own needs, since each closure gets its
    /// [`ClosureLimits`] afresh.
    ///
    /// # Errors
    ///
    /// As [`BoundRuleSet::eval_with_limits`].
    pub fn eval_charged(
        &self,
        dict: &mut Dict,
        facts: &[[Id; 3]],
        limits: ClosureLimits,
    ) -> Result<(Vec<[Id; 3]>, ClosureCharge), String> {
        let run = Truncation::top_level_with(limits);
        self.eval_closure(dict, facts, &run)
            .map_err(|error| error.message)
    }

    // Both entry points use the same schedule; typed diagnostics are read only on failure.
    fn eval_closure(
        &self,
        dict: &mut Dict,
        facts: &[[Id; 3]],
        run: &Truncation,
    ) -> Result<(Vec<[Id; 3]>, ClosureCharge), ClosureRefusal> {
        let result = (|| {
            let cs = self.compiled;
            let mut kernel = Kernel::new(&self.syms, run);
            kernel.regexes = &cs.regexes;
            let given = cs.facts.iter().map(|f| f.map(|i| self.syms[i as usize]));
            let mut store = kernel.load(facts.iter().copied().chain(given))?;
            for stratum in 0..cs.strata.n_strata {
                let rules = cs.rules.iter().enumerate().filter_map(|(i, rule)| {
                    cs.strata
                        .rule_stratum
                        .as_ref()
                        .is_none_or(|rs| rs[i] == stratum)
                        .then_some(rule)
                });
                kernel.run_stratum(dict, &mut store, rules)?;
            }
            let charge = ClosureCharge {
                join_rows: kernel.work.charged(),
                facts: store.list.len(),
            };
            Ok((store.list, charge))
        })();
        result.map_err(|message| ClosureRefusal {
            message,
            kind: run.kind(),
        })
    }

    /// Evaluates under the smaller of each closure cap and the ledger's remaining allowance.
    ///
    /// Successful calls debit the actual [`ClosureCharge`] to `JoinRows` and
    /// `ClosureFacts`. Failed calls debit neither. Acceptance matches [`Self::eval_charged`]
    /// followed by checking that charge against the ledger, but refusal occurs at the cap.
    /// Equal caps belong to the caller. An unbounded effective join cap is run as
    /// `usize::MAX - 1` to enable counting: `join_rows` is always `Some`, never a fabricated
    /// zero. The unreachable sentinel-sized closure is therefore refused at that value.
    /// Nested closures keep their own fresh per-closure allowances; only the top-level
    /// charge is debited here. This compiled subset currently has no nested closure builtin.
    ///
    /// # Errors
    /// A strictly narrower ledger cap or an elapsed deadline returns [`MeteredError::Ledger`].
    /// Other failures return [`MeteredError::Closure`] with the exact existing error string.
    /// The ledger refusal's `reached` is the first total past the cap (a lower bound
    /// when a batch of firings crosses it). Dictionary interning is not rolled back.
    pub fn eval_metered(
        &self,
        dict: &mut Dict,
        facts: &[[Id; 3]],
        limits: ClosureLimits,
        ledger: &mut Ledger,
    ) -> Result<(Vec<[Id; 3]>, ClosureCharge), MeteredError> {
        let joins = ledger.remaining(Dim::JoinRows);
        let facts_left = ledger.remaining(Dim::ClosureFacts);
        let effective = bounded::metered_limits(limits, joins, facts_left);
        let run = Truncation::top_level_with(effective);
        let (closure, charge) = self.eval_closure(dict, facts, &run).map_err(
            |ClosureRefusal { message: e, kind }| {
                let dim = match kind {
                    #[cfg(not(target_arch = "wasm32"))]
                    Some(bounded::CutKind::Deadline) => {
                        return MeteredError::Ledger(Exceeded::new(Dim::Deadline, usize::MAX, 0));
                    }
                    Some(bounded::CutKind::TotalJoinRows) if joins < limits.max_total_join_rows => {
                        Dim::JoinRows
                    }
                    Some(bounded::CutKind::Facts) if facts_left < limits.max_facts => {
                        Dim::ClosureFacts
                    }
                    Some(bounded::CutKind::Rounds) => {
                        return MeteredError::Closure(bounded::rounds_error(limits));
                    }
                    _ => return MeteredError::Closure(e),
                };
                MeteredError::Ledger(Exceeded::new(
                    dim,
                    match dim {
                        Dim::JoinRows => ledger.limits().join_rows,
                        _ => ledger.limits().closure_facts,
                    },
                    ledger
                        .spent(dim)
                        .saturating_add(ledger.remaining(dim))
                        .saturating_add(1),
                ))
            },
        )?;
        // Both charges have already been checked by the effective caps. The clone
        // also keeps compound publication atomic if a future dimension is added.
        let mut charged = ledger.clone();
        charged
            .charge(
                Dim::JoinRows,
                charge.join_rows.expect("metered joins are counted"),
            )
            .map_err(MeteredError::Ledger)?;
        charged
            .charge(Dim::ClosureFacts, charge.facts)
            .map_err(MeteredError::Ledger)?;
        *ledger = charged;
        Ok((closure, charge))
    }
}

#[cfg(test)]
mod tests {
    use super::super::kernel::triple_components;
    use super::*;
    use oxrdf::NamedNode;
    use rustc_hash::FxHashSet;
    use sparq_core::dict::NO_ID;

    /// The closure of `facts_src` + `rules_src` through BOTH engines, as sets of
    /// N-Triples-formatted strings (dictionary-independent), asserted EQUAL.
    fn assert_equivalent(facts_src: &str, rules_src: &str) -> FxHashSet<String> {
        let text = closure_text(facts_src, rules_src);
        let compiled = closure_compiled(facts_src, rules_src);
        let missing: Vec<_> = text.difference(&compiled).collect();
        let extra: Vec<_> = compiled.difference(&text).collect();
        assert!(
            missing.is_empty() && extra.is_empty(),
            "compiled closure diverges from reason_n3:\n  missing ({}): {missing:?}\n  extra ({}): {extra:?}",
            missing.len(),
            extra.len()
        );
        compiled
    }

    fn closure_text(facts_src: &str, rules_src: &str) -> FxHashSet<String> {
        let mut dict = Dict::new();
        let ids = crate::reason_n3(&mut dict, &format!("{facts_src}\n{rules_src}")).unwrap();
        triples_as_strings(&dict, &ids)
    }

    fn closure_compiled(facts_src: &str, rules_src: &str) -> FxHashSet<String> {
        let rules = compile(rules_src).unwrap();
        let mut dict = Dict::new();
        let facts = intern_facts(&mut dict, facts_src).unwrap();
        let (mut ids, _) =
            eval_charged(&mut dict, &facts, &rules, ClosureLimits::default()).expect("eval");
        let mut ledger = Ledger::new(sparq_core::meter::Limits::default());
        let (mut metered, _) = eval_metered(
            &mut dict,
            &facts,
            &rules,
            ClosureLimits::default(),
            &mut ledger,
        )
        .expect("metered eval");
        ids.sort_unstable();
        metered.sort_unstable();
        assert_eq!(
            metered, ids,
            "metered schedule must match every existing fixture"
        );
        triples_as_strings(&dict, &ids)
    }

    fn triples_as_strings(dict: &Dict, ids: &[[Id; 3]]) -> FxHashSet<String> {
        ids.iter()
            .map(|t| {
                format!(
                    "{} {} {}",
                    dict.term(t[0]),
                    dict.term(t[1]),
                    dict.term(t[2])
                )
            })
            .collect()
    }

    fn has(set: &FxHashSet<String>, s: &str, p: &str, o: &str) -> bool {
        set.contains(&format!("<{s}> <{p}> <{o}>"))
    }

    #[test]
    fn compile_counts_rules_and_doc_facts() {
        let rules = compile(
            "@prefix : <http://ex/> .\n:a :mode :b .\n{ ?x a :Man } => { ?x a :Mortal } .\n{ ?x a :Mortal } => { ?x a :Being } .",
        )
        .unwrap();
        assert_eq!(rules.n_rules(), 2);
        assert_eq!(rules.n_facts(), 1);
    }

    /// `log:uri` reads a side that is written in the rule as well as a bound one.
    #[test]
    fn log_uri_of_a_constant_matches_reason_n3() {
        let rules = "@prefix : <http://ex/> . @prefix log: <http://www.w3.org/2000/10/swap/log#> .\n\
             { ?x :p ?y . :named log:uri ?text } => { ?x :text ?text } .\n\
             { ?x :p ?y . ?iri log:uri \"http://ex/spelled\" } => { ?x :iri ?iri } .\n\
             { ?x :p ?y . :named log:uri \"http://ex/named\" } => { ?x :holds ?y } .\n\
             { ?x :p ?y . :named log:uri \"http://ex/other\" } => { ?x :wrong ?y } .";
        let s = assert_equivalent("@prefix : <http://ex/> . :a :p :b .", rules);
        assert!(has(&s, "http://ex/a", "http://ex/iri", "http://ex/spelled"));
        assert!(has(&s, "http://ex/a", "http://ex/holds", "http://ex/b"));
        assert!(s.contains("<http://ex/a> <http://ex/text> \"http://ex/named\""));
        assert_eq!(s.len(), 4);
    }

    #[test]
    fn simple_rule_matches_reason_n3() {
        let s = assert_equivalent(
            "@prefix : <http://ex/> . :Socrates a :Man .",
            "@prefix : <http://ex/> . { ?x a :Man } => { ?x a :Mortal } .",
        );
        assert!(has(
            &s,
            "http://ex/Socrates",
            "http://www.w3.org/1999/02/22-rdf-syntax-ns#type",
            "http://ex/Mortal"
        ));
    }

    #[test]
    fn recursive_ancestor_chain_semi_naive() {
        // A 30-deep parent chain: exercises the delta rounds of the semi-naive fixpoint.
        let mut facts = String::from("@prefix : <http://ex/> .\n");
        for i in 0..30 {
            facts.push_str(&format!(":n{i} :parent :n{} .\n", i + 1));
        }
        let rules = "@prefix : <http://ex/> .\n\
             { ?r :parent ?p . } => { ?r :ancestor ?p } .\n\
             { ?r :parent ?p . ?p :ancestor ?a . } => { ?r :ancestor ?a } .";
        let s = assert_equivalent(&facts, rules);
        assert!(has(
            &s,
            "http://ex/n0",
            "http://ex/ancestor",
            "http://ex/n30"
        ));
    }

    #[test]
    fn rule_document_facts_enter_the_closure() {
        // The rule doc carries plain facts (the acp-c.n3 mode-mapping shape).
        let s = assert_equivalent(
            "@prefix : <http://ex/> . :pol :allow :Read . :k :satisfied true .",
            "@prefix : <http://ex/> .\n:Read :allowPred :read .\n\
             { ?pol :allow ?m . ?m :allowPred ?pred . ?k :satisfied true . } => { :alice ?pred :r } .",
        );
        assert!(has(
            &s,
            "http://ex/Read",
            "http://ex/allowPred",
            "http://ex/read"
        ));
        assert!(has(&s, "http://ex/alice", "http://ex/read", "http://ex/r"));
    }

    #[test]
    fn not_includes_store_scoped_naf() {
        // Nearest-ancestor shape: r1 has its own ACL, r2 does not.
        let facts = "@prefix : <http://ex/> .\n\
             :r1 :parent :p . :r2 :parent :p . :p :ownAcl :acl .\n:r1 :ownAcl :acl1 .";
        let rules =
            "@prefix : <http://ex/> . @prefix log: <http://www.w3.org/2000/10/swap/log#> .\n\
             { ?r :parent ?p . ?p :ownAcl ?acl . ?S log:notIncludes { ?r :ownAcl ?x . } . }\n\
             => { ?r :inheritedAcl ?acl } .";
        let s = assert_equivalent(facts, rules);
        assert!(has(
            &s,
            "http://ex/r2",
            "http://ex/inheritedAcl",
            "http://ex/acl"
        ));
        assert!(!has(
            &s,
            "http://ex/r1",
            "http://ex/inheritedAcl",
            "http://ex/acl"
        ));
    }

    #[test]
    fn not_includes_multi_atom_body_with_shared_wildcard() {
        // The ODRL-spike prohibition carve-out shape: a wildcard (?px) shared across
        // the negation body's atoms, correlated with outer-bound vars.
        let facts = "@prefix : <http://ex/> .\n\
             :pol :permission :perm1 . :perm1 :action :read . :perm1 :target :t1 .\n\
             :pol :permission :perm2 . :perm2 :action :read . :perm2 :target :t2 .\n\
             :pol :prohibition :px1 . :px1 :action :read . :px1 :target :t1 .";
        let rules = "@prefix : <http://ex/> . @prefix log: <http://www.w3.org/2000/10/swap/log#> .\n\
             { ?pol :permission ?perm . ?perm :action ?act . ?perm :target ?tgt .\n\
               ?S log:notIncludes { ?pol :prohibition ?px . ?px :action ?act . ?px :target ?tgt . } . }\n\
             => { ?tgt :granted ?act } .";
        let s = assert_equivalent(facts, rules);
        assert!(has(
            &s,
            "http://ex/t2",
            "http://ex/granted",
            "http://ex/read"
        ));
        assert!(!has(
            &s,
            "http://ex/t1",
            "http://ex/granted",
            "http://ex/read"
        ));
    }

    #[test]
    fn log_uri_both_directions_and_minting() {
        // The wac.n3 pair-principal mint: log:uri forward, encodeForUri, concatenation,
        // log:uri reverse — the whole string tower in one rule.
        let facts = "@prefix : <http://ex/> .\n:auth :agent <https://alice.ex/card#me> . :auth :origin <https://app.ex> .";
        let rules = "@prefix : <http://ex/> .\n\
             @prefix log: <http://www.w3.org/2000/10/swap/log#> .\n\
             @prefix string: <http://www.w3.org/2000/10/swap/string#> .\n\
             { ?auth :agent ?a . ?auth :origin ?o . ?a log:uri ?as . ?o log:uri ?os .\n\
               ?as string:encodeForUri ?ae . ?os string:encodeForUri ?oe .\n\
               (\"urn:sparq:pair?agent=\" ?ae \"&client=\" ?oe) string:concatenation ?ps . ?p log:uri ?ps . }\n\
             => { ?p :minted true } .";
        let s = assert_equivalent(facts, rules);
        let expected = format!(
            "urn:sparq:pair?agent={}&client={}",
            crate::n3::encode_for_uri("https://alice.ex/card#me"),
            crate::n3::encode_for_uri("https://app.ex")
        );
        assert!(
            s.iter().any(|t| t.starts_with(&format!("<{expected}>"))),
            "expected minted principal <{expected}> in {s:?}"
        );
    }

    #[test]
    fn concatenation_coerces_typed_literals() {
        // Non-canonical integer + boolean + decimal coercion (engine value semantics).
        let s = assert_equivalent(
            "@prefix : <http://ex/> . :s :p \"07\"^^<http://www.w3.org/2001/XMLSchema#integer> .",
            "@prefix : <http://ex/> . @prefix string: <http://www.w3.org/2000/10/swap/string#> .\n\
             { ?s :p ?v . (\"n=\" ?v \"/\" \"0\"^^<http://www.w3.org/2001/XMLSchema#boolean> \"/\" \"2.50\"^^<http://www.w3.org/2001/XMLSchema#decimal>) string:concatenation ?out . }\n\
             => { ?s :out ?out } .",
        );
        assert!(
            s.contains("<http://ex/s> <http://ex/out> \"n=7/false/2.5\""),
            "typed-literal coercion diverged: {s:?}"
        );
    }

    #[test]
    fn scrape_and_parent_walk() {
        // The common.n3 parent-derivation shape: log:uri + string:scrape + log:uri.
        let facts = "@prefix solidx: <https://sparq.dev/ns/solidx#> .\n\
             <https://pod.ex/a/b.ttl> solidx:isResource true .\n\
             <https://pod.ex/a/> solidx:isResource true .";
        let rules = "@prefix solidx: <https://sparq.dev/ns/solidx#> .\n\
             @prefix string: <http://www.w3.org/2000/10/swap/string#> .\n\
             @prefix log: <http://www.w3.org/2000/10/swap/log#> .\n\
             { ?r solidx:isResource true . ?r log:uri ?rs .\n\
               (?rs \"^(.*/)[^/]+/?$\") string:scrape ?ps . ?p log:uri ?ps . }\n\
             => { ?r solidx:parentCand ?p } .\n\
             { ?r solidx:parentCand ?p . ?p solidx:isResource true . } => { ?r solidx:parent ?p } .";
        let s = assert_equivalent(facts, rules);
        assert!(has(
            &s,
            "https://pod.ex/a/b.ttl",
            "https://sparq.dev/ns/solidx#parent",
            "https://pod.ex/a/"
        ));
    }

    #[test]
    fn comparisons_not_equal_and_str_not_greater() {
        let facts = "@prefix : <http://ex/> .\n\
             :m :client :c1 . :m :client :Public .\n\
             :req :at \"2026-01-01T00:00:00Z\" . :req2 :at \"2027-01-01T00:00:00Z\" .";
        let rules = "@prefix : <http://ex/> . @prefix log: <http://www.w3.org/2000/10/swap/log#> .\n\
             @prefix string: <http://www.w3.org/2000/10/swap/string#> .\n\
             { ?m :client ?c . ?c log:notEqualTo :Public . } => { ?m :concrete ?c } .\n\
             { ?r :at ?t . ?t string:notGreaterThan \"2026-06-01T00:00:00Z\" . } => { ?r :inWindow true } .";
        let s = assert_equivalent(facts, rules);
        assert!(has(&s, "http://ex/m", "http://ex/concrete", "http://ex/c1"));
        assert!(!has(
            &s,
            "http://ex/m",
            "http://ex/concrete",
            "http://ex/Public"
        ));
        assert!(s.contains("<http://ex/req> <http://ex/inWindow> \"true\"^^<http://www.w3.org/2001/XMLSchema#boolean>"));
        assert!(!s
            .iter()
            .any(|t| t.starts_with("<http://ex/req2> <http://ex/inWindow>")));
    }

    #[test]
    fn variable_predicate_join() {
        // The acp-a provenance shape: a variable in predicate position, bound by data.
        let s = assert_equivalent(
            "@prefix : <http://ex/> . :m :provMatcher :creator . :r :creator :w .",
            "@prefix : <http://ex/> . { ?m :provMatcher ?kind . ?r ?kind ?w . } => { ?m :provAgent ?w } .",
        );
        assert!(has(&s, "http://ex/m", "http://ex/provAgent", "http://ex/w"));
    }

    #[test]
    fn pure_constant_rule_fires_once() {
        let s = assert_equivalent(
            "@prefix : <http://ex/> . :seed :is true .",
            "@prefix : <http://ex/> . {} => { :a :b :c } .",
        );
        assert!(has(&s, "http://ex/a", "http://ex/b", "http://ex/c"));
    }

    // -----------------------------------------------------------------------
    // RDF 1.2 / RDF-star quoted triples (sq-6d43t)
    // -----------------------------------------------------------------------

    #[test]
    fn ground_quoted_triple_is_a_plain_constant() {
        // A ground `<< … >>` is an ordinary symbol-table constant: it interns to the
        // dictionary's content-addressed triple-term id, so it works as a fact term, a
        // candidate pre-filter in a pattern, and a conclusion term.
        let s = assert_equivalent(
            "@prefix : <http://ex/> . << :a :p :b >> :says :alice . << :a :p :c >> :says :bob .",
            "@prefix : <http://ex/> . { << :a :p :b >> :says ?w } => { ?w :vouches :a . :meta :about << :a :p :b >> } .",
        );
        assert!(has(&s, "http://ex/alice", "http://ex/vouches", "http://ex/a"));
        assert!(
            !has(&s, "http://ex/bob", "http://ex/vouches", "http://ex/a"),
            "the ground quotation must filter candidates: {s:?}"
        );
        assert!(
            s.iter().any(|t| t.starts_with("<http://ex/meta> <http://ex/about> <<")),
            "a ground quoted triple must be derivable as a conclusion constant: {s:?}"
        );
    }

    #[test]
    fn ground_quoted_triple_is_a_builtin_argument() {
        // "a ground constant ANYWHERE" includes a builtin's operand — `log:notEqualTo`
        // compares the two ids, and the quotation's id is just another symbol.
        let s = assert_equivalent(
            "@prefix : <http://ex/> . << :a :p :b >> :says :alice . << :a :p :c >> :says :bob .",
            "@prefix : <http://ex/> . @prefix log: <http://www.w3.org/2000/10/swap/log#> .\n\
             { ?q :says ?w . ?q log:notEqualTo << :a :p :c >> . } => { ?w :nonMatching true } .",
        );
        assert!(s.contains("<http://ex/alice> <http://ex/nonMatching> \"true\"^^<http://www.w3.org/2001/XMLSchema#boolean>"));
        assert!(
            !s.iter().any(|t| t.starts_with("<http://ex/bob> <http://ex/nonMatching>")),
            "the quoted-triple operand must compare equal to its own id: {s:?}"
        );
    }

    #[test]
    fn quoted_triple_pattern_binds_inner_variables() {
        // The component-indexed match: the join binds the quoted TERM id, the unpack
        // step decomposes it into component ids and binds ?s / ?o from them.
        let s = assert_equivalent(
            "@prefix : <http://ex/> . << :a :p :b >> :says :alice . :a :p :b . << :a :q :d >> :says :bob .",
            "@prefix : <http://ex/> . { << ?s :p ?o >> :says ?w } => { ?s :linked ?o . ?w :vouches ?s } .",
        );
        assert!(has(&s, "http://ex/a", "http://ex/linked", "http://ex/b"));
        assert!(has(&s, "http://ex/alice", "http://ex/vouches", "http://ex/a"));
        // The `:q` quotation does not match the `:p` component constant, and the plain
        // `:a :p :b` triple is not a triple TERM, so neither fires the rule.
        assert!(
            !has(&s, "http://ex/bob", "http://ex/vouches", "http://ex/a"),
            "constant component must filter: {s:?}"
        );
    }

    #[test]
    fn quoted_triple_pattern_correlates_with_outer_bindings() {
        // ?s / ?o are bound by a PRECEDING plain atom, so the unpack step must CHECK
        // them against the components rather than rebind — the join direction the
        // access-control shape ("is this asserted triple vouched for?") needs.
        let s = assert_equivalent(
            "@prefix : <http://ex/> .\n\
             :a :p :b . :a :p :c .\n\
             << :a :p :b >> :assertedBy :alice .",
            "@prefix : <http://ex/> . { ?s :p ?o . << ?s :p ?o >> :assertedBy ?w . } => { ?o :sourced ?w } .",
        );
        assert!(has(&s, "http://ex/b", "http://ex/sourced", "http://ex/alice"));
        assert!(
            !has(&s, "http://ex/c", "http://ex/sourced", "http://ex/alice"),
            "only the quoted-AND-asserted triple is sourced — the unpack must CHECK the \
             already-bound ?s/?o against the components, not wave them through: {s:?}"
        );
    }

    #[test]
    fn quoted_triple_repeated_inner_variable() {
        // `<< ?x :p ?x >>` binds on the subject component and FILTERS on the object —
        // the left-to-right component order the text engine unifies in.
        let s = assert_equivalent(
            "@prefix : <http://ex/> . << :a :p :a >> :says :alice . << :a :p :b >> :says :bob .",
            "@prefix : <http://ex/> . { << ?x :p ?x >> :says ?w } => { ?x :selfAsserted ?w } .",
        );
        assert!(has(
            &s,
            "http://ex/a",
            "http://ex/selfAsserted",
            "http://ex/alice"
        ));
        assert!(
            !s.iter().any(|t| t.contains("<http://ex/selfAsserted> <http://ex/bob>")),
            "the repeated inner variable must filter: {s:?}"
        );
    }

    #[test]
    fn nested_quoted_triple_pattern() {
        // Two levels of quotation, nested through the OBJECT (the only nesting RDF 1.2
        // triple terms admit): the outer unpack binds the inner triple TERM id into a
        // fresh slot, and a second unpack step decomposes that.
        let s = assert_equivalent(
            "@prefix : <http://ex/> .\n\
             :m1 :meta << :a :r << :b :q :c >> >> .\n\
             :m2 :meta << :a :r << :b :q :d >> >> .",
            "@prefix : <http://ex/> . { ?m :meta << ?a :r << ?b :q :c >> >> } => { ?m :outer ?a . ?m :inner ?b } .",
        );
        assert!(has(&s, "http://ex/m1", "http://ex/outer", "http://ex/a"));
        assert!(has(&s, "http://ex/m1", "http://ex/inner", "http://ex/b"));
        assert!(
            !s.iter().any(|t| t.starts_with("<http://ex/m2> <http://ex/inner>")),
            "the innermost object constant must filter the nested match: {s:?}"
        );
    }

    #[test]
    fn quoted_triple_in_subject_and_object_positions() {
        // A quotation in SUBJECT position of the atom (the common annotation shape) and
        // one in OBJECT position, in the same rule.
        let s = assert_equivalent(
            "@prefix : <http://ex/> . << :a :p :b >> :because << :c :q :d >> .",
            "@prefix : <http://ex/> . { << ?s :p ?o >> :because << ?s2 :q ?o2 >> } => { ?s :chain ?o2 . ?s2 :grounds ?o } .",
        );
        assert!(has(&s, "http://ex/a", "http://ex/chain", "http://ex/d"));
        assert!(has(&s, "http://ex/c", "http://ex/grounds", "http://ex/b"));
    }

    #[test]
    fn quoted_pattern_does_not_match_an_asserted_triple() {
        // RDF-star OPACITY, at the id level: `<< ?s ?p ?o >>` matches a triple TERM,
        // never a plain asserted triple. With every component a variable, the only thing
        // standing between the two is the unpack step's term-KIND check.
        let s = assert_equivalent(
            "@prefix : <http://ex/> . :a :p :b . :a :says :alice .",
            "@prefix : <http://ex/> . { << ?s ?p ?o >> :says ?w } => { ?s :fromQuote ?o } .",
        );
        assert!(
            !s.iter().any(|t| t.contains("<http://ex/fromQuote>")),
            "a quoted pattern fired on an asserted triple: {s:?}"
        );
    }

    #[test]
    fn quoted_triple_rule_is_semi_naive_over_derived_facts() {
        // The quoted-triple atom is an ordinary delta position: a fact DERIVED in round
        // 1 must still drive the quotation match in round 2.
        let s = assert_equivalent(
            "@prefix : <http://ex/> . :seed :trusts :alice . << :a :p :b >> :says :alice .",
            "@prefix : <http://ex/> .\n\
             { :seed :trusts ?w } => { ?w :active true } .\n\
             { << ?s :p ?o >> :says ?w . ?w :active true . } => { ?s :accepted ?o } .",
        );
        assert!(has(&s, "http://ex/a", "http://ex/accepted", "http://ex/b"));
    }

    #[test]
    fn intern_facts_accepts_ground_quoted_triples() {
        let mut dict = Dict::new();
        let facts = intern_facts(
            &mut dict,
            "@prefix : <http://ex/> . << :a :p :b >> :says :alice .",
        )
        .unwrap();
        assert_eq!(facts.len(), 1);
        // The subject id is the dictionary's content-addressed triple term, and it
        // decomposes back into exactly the component ids.
        let comps = triple_components(&dict, facts[0][0]).expect("subject is a triple term");
        assert_eq!(
            comps,
            [
                dict.intern_iri("http://ex/a"),
                dict.intern_iri("http://ex/p"),
                dict.intern_iri("http://ex/b"),
            ]
        );
        // …and a NON-triple id decomposes to None (the unpack step's row filter).
        assert!(triple_components(&dict, facts[0][2]).is_none());
        assert!(triple_components(&dict, NO_ID).is_none());
    }

    #[test]
    fn quoted_triple_shapes_outside_the_subset_error_loudly() {
        // Variables inside a quotation in a CONCLUSION: minting can violate RDF 1.2's
        // structural constraints at derivation time, with no channel to report it.
        assert!(compile(
            "@prefix : <http://ex/> . { ?x :p ?y } => { << ?x :p ?y >> :derivedFrom :rule1 } ."
        )
        .unwrap_err()
        .contains("in a conclusion is not in the compiled subset"));
        // …but a GROUND quotation in a conclusion is fine.
        assert!(compile(
            "@prefix : <http://ex/> . { ?x :p ?y } => { << :a :p :b >> :derivedFrom :rule1 } ."
        )
        .is_ok());
        // Variables inside a quotation in a log:notIncludes body: the anti-join runs a
        // flat list of plain patterns.
        assert!(compile(
            "@prefix : <http://ex/> . @prefix log: <http://www.w3.org/2000/10/swap/log#> .\n\
             { ?x :p ?y . ?S log:notIncludes { << ?a :q ?b >> :says ?x . } . } => { ?x :ok true } ."
        )
        .unwrap_err()
        .contains("log:notIncludes body"));
        // A quoted FORMULA inside a quotation is still outside the subset.
        assert!(compile(
            "@prefix : <http://ex/> . { << ?s :p { :a :b :c } >> :says ?w } => { ?s :ok true } ."
        )
        .unwrap_err()
        .contains("not a compilable constant"));
        // A quoted triple whose subject is a literal has no RDF 1.2 representation.
        assert!(compile(
            "@prefix : <http://ex/> . { << \"lit\" :p :o >> :says ?w } => { ?w :ok true } ."
        )
        .unwrap_err()
        .contains("is not an IRI or blank node"));
        // A quotation NESTED IN SUBJECT POSITION: the text engine matches it at the term
        // level, but no dictionary triple term can have a triple-term subject, so the
        // id-level path says so at compile time instead of never firing.
        assert!(compile(
            "@prefix : <http://ex/> . { << << ?x :q ?y >> :r ?z >> :meta ?m } => { ?x :ok ?y } ."
        )
        .unwrap_err()
        .contains("no other subject kind"));
        // Same for a variable predicate's sibling: a literal in predicate position.
        assert!(compile(
            "@prefix : <http://ex/> . { << ?s \"lit\" ?o >> :says ?w } => { ?w :ok true } ."
        )
        .unwrap_err()
        .contains("no other predicate kind"));
    }

    #[test]
    fn unsupported_constructs_error_loudly() {
        // Backward rule.
        assert!(
            compile("@prefix : <http://ex/> . { ?x a :Man } <= { ?x a :Human } .")
                .unwrap_err()
                .contains("backward")
        );
        // Unsupported functional builtin.
        assert!(compile(
            "@prefix : <http://ex/> . @prefix math: <http://www.w3.org/2000/10/swap/math#> .\n{ ?x :p ?a . (?a 1) math:sum ?b . } => { ?x :q ?b } ."
        )
        .unwrap_err()
        .contains("not in the compiled subset"));
        // Unsupported comparison builtin.
        assert!(compile(
            "@prefix : <http://ex/> . @prefix math: <http://www.w3.org/2000/10/swap/math#> .\n{ ?x :p ?a . ?a math:greaterThan 1 . } => { ?x :big true } ."
        )
        .unwrap_err()
        .contains("not in the compiled subset"));
        // List generator.
        assert!(compile(
            "@prefix : <http://ex/> . @prefix list: <http://www.w3.org/2000/10/swap/list#> .\n{ ?x :p ?l . ?l list:member ?m . } => { ?x :has ?m } ."
        )
        .unwrap_err()
        .contains("list generator"));
        // Only the store can be searched by compiled containment.
        assert!(compile(
            "@prefix : <http://ex/> . @prefix log: <http://www.w3.org/2000/10/swap/log#> .\n{ { :a :b :c } log:includes { :a :b :c } . } => { :s :ok true } ."
        )
        .unwrap_err()
        .contains("log:includes"));
        // Conclusion existential blank.
        assert!(
            compile("@prefix : <http://ex/> . { ?x a :Man } => { ?x :knows _:someone } .")
                .unwrap_err()
                .contains("existential blank")
        );
        // Unbound conclusion variable.
        assert!(
            compile("@prefix : <http://ex/> . { ?x a :Man } => { ?x :knows ?y } .")
                .unwrap_err()
                .contains("not bound by the premise")
        );
        // Unresolvable builtin input.
        assert!(compile(
            "@prefix : <http://ex/> . @prefix string: <http://www.w3.org/2000/10/swap/string#> .\n{ ?u string:encodeForUri ?e . } => { :s :enc ?e } ."
        )
        .unwrap_err()
        .contains("not bound by any preceding pattern"));
    }

    #[test]
    fn intern_facts_rejects_rule_documents() {
        let mut dict = Dict::new();
        let err = intern_facts(
            &mut dict,
            "@prefix : <http://ex/> . { ?x a :A } => { ?x a :B } .",
        )
        .unwrap_err();
        assert!(err.contains("contains rules"));
    }

    #[test]
    fn bind_interns_the_symbol_table_into_the_caller_dict() {
        let rules =
            compile("@prefix : <http://ex/> . { ?x a :Man } => { ?x a :Mortal } .").unwrap();
        let mut dict = Dict::new();
        let bound = rules.bind(&mut dict);
        // The rule vocabulary is now resolvable in the caller's dictionary.
        let mortal = dict.lookup(&oxrdf::Term::NamedNode(NamedNode::new_unchecked(
            "http://ex/Mortal",
        )));
        assert_ne!(
            mortal, 0,
            "bind() must intern rule constants into the caller Dict"
        );
        // And the bound set evaluates against ids from that same dictionary.
        let man = dict.intern_iri("http://ex/Man");
        let ty = dict.intern_iri("http://www.w3.org/1999/02/22-rdf-syntax-ns#type");
        let socrates = dict.intern_iri("http://ex/Socrates");
        let closure = bound.eval(&mut dict, &[[socrates, ty, man]]).expect("eval");
        assert!(closure.contains(&[socrates, ty, mortal]));
    }

    #[test]
    fn repeated_variable_within_one_atom() {
        let s = assert_equivalent(
            "@prefix : <http://ex/> . :a :p :a . :a :p :b .",
            "@prefix : <http://ex/> . { ?x :p ?x . } => { ?x :selfLoop true } .",
        );
        assert!(s.contains("<http://ex/a> <http://ex/selfLoop> \"true\"^^<http://www.w3.org/2001/XMLSchema#boolean>"));
        assert!(!s
            .iter()
            .any(|t| t.starts_with("<http://ex/b> <http://ex/selfLoop>")));
    }
}
