//! [RIF-Core](https://www.w3.org/TR/rif-core/) Horn rules (`rif-core`).
//!
//! [`Document::closure`] checks range restriction and lowers the resolved
//! rules directly to the id-level kernel shared with Datalog and compiled N3.
//! [`Document::to_n3_source`] exports the same facts, implications and builtin
//! calls as N3. Both entry points run the checks in [`Document::validate`].
//!
//! [`Document::entails`] asks whether a condition follows from the document, and
//! [`Combination::entails`] whether it follows from a document and RDF graphs.
//!
//! # Rule forms
//!
//! A rule with an empty body asserts its ground head as facts. Other rules
//! have a conjunction of [`Atom::Frame`], [`Atom::Member`], [`Atom::Subclass`]
//! and [`Atom::Relation`] patterns, equalities and [`Builtin`] calls. A term can
//! hold the call of a function ([`Term::External`]), in the head too. The
//! conditions can stand in any order; [`Document::validate`] says which rules
//! are safe. A rule whose body is a disjunction is one rule for each part.
//! See [`UNIMPLEMENTED`] for the boundary of the supported dialect.
//!
//! # Equality
//!
//! A body `Equal` is resolved by substitution before evaluation. It does
//! not read `owl:sameAs` facts.
//!
//! * Identical terms contribute no bindings. In particular, `?x = ?x`
//!   alone cannot bind a head variable.
//! * `?x = t` substitutes `t` throughout the rule, including its head.
//!   `?x = ?y` unifies the names, so both positions must match the same term.
//!   Two lists of one length are equal when their items are.
//! * Constants are equal when they have one value: `1 = 1.0`, but not
//!   `1 = 1.0E0`, whose datatypes have separate values. Two IRIs are not equal.
//!   An equality that never holds makes the rule vacuous. Even a vacuous rule
//!   must be safe.
//! * A literal without a known value (`"abc"^^xs:integer`, a datatype outside
//!   RIF) in an equality returns [`RifError::DistinctGroundEqual`]. An equality
//!   in the head returns [`RifError::EqualInConclusion`].
//!
//! # Builtins and lists
//!
//! The first round follows premise order. Later rounds start with each
//! pattern in turn bound to the previous round's new facts. This can turn
//! a function output into a value check. Rules that can also read stored
//! list cells keep premise order and read the full store each round.
//! Documents containing a transitivity rule use the N3 chainer's path
//! evaluation, which extends paths through generating edges.
//!
//! [`crate::rif_dtb`] evaluates the builtins on typed values, and the N3 matcher
//! supplies unification and term-size checks. A literal is lowered to the one term of
//! its value, so results join with facts by value. Trailing builtins share temporary
//! results directly. Lists passed between steps have evaluation-local ids.
//! Stored lists and structural patterns use the term chainer directly,
//! including shared RDF cells on output. The same path preserves the N3
//! meaning of reserved predicates in frames and empty conclusions. Names
//! that can change N3 tokenization and lists past the parser's nesting limit
//! use the original source path.

use crate::n3::bounded::{self, Truncation};
use crate::n3::kernel::{
    CTerm, CompiledRule, FactStore, Kernel, PatternStep, RuleCtx, Step, StratumEnd, TermStep,
    TermTable,
};
use crate::n3::{self, parser, NegationCycles, Term as N3Term};
pub use crate::rif_dtb::{Builtin, Datatype};
use crate::rif_dtb::LOCAL;
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use sparq_core::dict::{Dict, Id};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

mod combination;
mod resolve;
pub use combination::{Combination, GraphError, Regime};
use resolve::{resolve, Resolved};

/// RIF datatype / standard-vocabulary IRIs used when lowering.
const RDF_TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
const RDFS_SUBCLASS_OF: &str = "http://www.w3.org/2000/01/rdf-schema#subClassOf";
const XSD: &str = "http://www.w3.org/2001/XMLSchema#";
/// The symbol space of constants that only their own document knows.
const RIF_LOCAL: &str = "http://www.w3.org/2007/rif#local";
/// The start of the predicates that hold positional atoms. See [`relation_iri`].
const RELATION: &str = "urn:sparq:rif:relation:";
/// The subject of an atom without arguments.
const ATOM: &str = "urn:sparq:rif:atom";
/// The start of every IRI that this module makes up.
const RESERVED: &str = "urn:sparq:rif:";

/// RIF features deliberately NOT implemented by this Core front-end — reported as
/// documented out-of-scope (never faked into a passing test). RIF-Core is the
/// monotone Horn subset, so the nonmonotonic / production / non-Core items here
/// are not even *in* the dialect; the rest are larger-dialect surface tracked for
/// honesty. Cross-referenced by the expressivity suite so the gaps are legible.
// sq-pbz04.5.2 — deferral ledger (§3.2) added below.
pub const UNIMPLEMENTED: &[&str] = &[
    // NONMONOTONIC / NON-CORE by dialect (would break monotonicity — excluded by design):
    "negation-as-failure (Naf) — RIF-Core is monotone; NAF is not in the dialect",
    "RIF-BLD strong negation (Negation)",
    "RIF-PRD actions (Assert/Retract/Modify) + conflict resolution",
    "aggregation (min/max/count/sum over a group)",
    // LARGER-DIALECT logic surface, tracked-not-implemented:
    "uninterpreted function symbols (RIF-BLD); the functions of RIF-DTB can stand in terms",
    "RDF graphs with the profiles D, OWL-Direct and OWL-RDF-Based; Simple, RDF and RDFS are there",
    "an equality with a literal whose value is not known, because it is ill-typed or its \
     datatype is outside RIF: refused with DistinctGroundEqual",
    // Built-ins: all of RIF-DTB is there; what a call cannot decide has no value.
    "regular expressions with a Unicode block name (\\p{IsGreek}) or a back-reference \
     (pred:matches, func:replace) — such a call is reported as undecided, never as false",
    "XML content beyond elements with one attribute (rdf:XMLLiteral with namespaces, \
     several attributes, comments or processing instructions): whether it is canonical \
     is not decided",
];

/// A RIF-Core term: a constant (IRI or typed literal), a universally-quantified
/// variable, or a `List` (RIF's `List(…)` term, used by the list builtins).
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum Term {
    /// An IRI constant (RIF `Const` of type `rif:iri`).
    Iri(String),
    /// A typed literal `"lex"^^<dt>` (RIF `Const` of an XSD type). The datatype
    /// IRI is stored explicitly; a plain string uses `xsd:string`.
    Lit {
        /// The lexical form.
        lex: String,
        /// The datatype IRI.
        datatype: String,
    },
    /// A universally-quantified variable (`?v`).
    Var(String),
    /// A RIF `List(…)` term (first-class, like N3 collections).
    List(Vec<Term>),
    /// The value of a function, `External(f(args…))`. It may stand wherever a term may,
    /// also in a conclusion and inside another call. Where the function has no value, the
    /// rule concludes nothing.
    External {
        /// The function. A predicate is refused with [`RifError::PredicateAsTerm`].
        op: Builtin,
        /// Its arguments.
        args: Vec<Term>,
    },
}

impl Term {
    /// An `xsd:integer` literal constant — convenience for facts/tests.
    pub fn int(n: i64) -> Term {
        Term::Lit { lex: n.to_string(), datatype: format!("{}integer", XSD) }
    }

    /// An `xsd:string` literal constant.
    pub fn string(s: impl Into<String>) -> Term {
        Term::Lit { lex: s.into(), datatype: format!("{}string", XSD) }
    }

    /// A `rif:local` constant: a name that no other document knows. In the closure it is an
    /// IRI under `urn:sparq:rif:local:`.
    pub fn local(name: impl Into<String>) -> Term {
        Term::Lit { lex: name.into(), datatype: RIF_LOCAL.to_string() }
    }

    /// Is this term a variable (`?v`)?
    pub fn is_var(&self) -> bool {
        matches!(self, Term::Var(_))
    }

    /// Collect every variable name occurring in this term.
    fn vars_into(&self, out: &mut BTreeSet<String>) {
        match self {
            Term::Var(v) => {
                out.insert(v.clone());
            }
            Term::List(items) | Term::External { args: items, .. } => {
                items.iter().for_each(|t| t.vars_into(out));
            }
            Term::Iri(_) | Term::Lit { .. } => {}
        }
    }

    /// The term with `f` applied to its variables and constants.
    pub(crate) fn map_leaves(&self, f: &mut impl FnMut(&Term) -> Term) -> Term {
        let mut each = |items: &[Term]| items.iter().map(|t| t.map_leaves(f)).collect();
        match self {
            Term::List(items) => Term::List(each(items)),
            Term::External { op, args } => Term::External { op: *op, args: each(args) },
            leaf => f(leaf),
        }
    }
}

/// Lower a term without calls to the N3 term model. A literal becomes the one term of its
/// value, so that `"01"^^xs:byte` joins with `1` and with the results of the built-ins.
fn lower_term(t: &Term) -> N3Term {
    match t {
        Term::Iri(i) => N3Term::Iri(i.clone()),
        Term::Lit { lex, datatype } if datatype == RIF_LOCAL => {
            N3Term::Iri(format!("{LOCAL}{}", utf8_percent_encode(lex, NON_ALPHANUMERIC)))
        }
        Term::Lit { lex, datatype } => {
            let literal = N3Term::Lit(lex.clone(), datatype.clone(), None);
            crate::rif_dtb::canonical(&literal).unwrap_or(literal)
        }
        Term::Var(v) => N3Term::Var(v.clone()),
        Term::List(items) => N3Term::List(items.iter().map(lower_term).collect()),
        Term::External { .. } => unreachable!("resolved rules have no nested calls"),
    }
}

/// The predicate that holds the atoms `name(…)` with `arity` arguments in a closure and in
/// the N3 source, or `None` when `name` is neither an IRI nor a `rif:local` constant.
///
/// RIF keeps `p(a b)` apart from the frame `a[p -> b]`, so the predicate is not `name`
/// itself. The atom is stored as one triple:
///
/// | Atom | Triple |
/// |---|---|
/// | `p()` | `<urn:sparq:rif:atom> P true` |
/// | `p(a)` | `a P true` |
/// | `p(a b)` | `a P b` |
/// | `p(a b c …)` | `( a b … ) P last` |
pub fn relation_iri(name: &Term, arity: usize) -> Option<String> {
    if matches!(name, Term::List(_) | Term::External { .. }) {
        return None;
    }
    let N3Term::Iri(name) = lower_term(name) else { return None };
    Some(format!("{RELATION}{arity}:{name}"))
}

/// A RIF-Core **condition atom** — what appears as a fact, a body conjunct, or a
/// head conclusion. (RIF-Core's positive atom forms, plus the builtin call.)
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Atom {
    /// A **frame**: `obj[pred -> val]` — RIF's frame atom, the workhorse positive
    /// atom (lowers to the triple `obj pred val`).
    Frame {
        /// The frame object.
        obj: Term,
        /// The slot predicate.
        pred: Term,
        /// The slot value.
        val: Term,
    },
    /// **Membership**: `obj # class` (lowers to `obj rdf:type class`). So it is the same as
    /// the frame `obj[rdf:type -> class]`, which RIF says only of combinations with RDF.
    /// RIF-Core has it in conditions only; here a conclusion can hold it too.
    Member {
        /// The member.
        obj: Term,
        /// The class.
        class: Term,
    },
    /// **Subclass**: `sub ## sup` (lowers to `sub rdfs:subClassOf sup`, like the frame).
    /// An extension: RIF-Core has no such atoms. The members of `sub` do not become
    /// members of `sup` by it.
    Subclass {
        /// The subclass.
        sub: Term,
        /// The superclass.
        sup: Term,
    },
    /// **Relation**: `name(args…)`, RIF's positional atom with any number of arguments.
    /// Independent of the frame `a[name -> b]`; [`relation_iri`] says how the closure
    /// holds it.
    Relation {
        /// The name, an IRI or a `rif:local` constant.
        name: Term,
        /// The arguments.
        args: Vec<Term>,
    },
    /// **Equality**: `a = b` (body-only). Solved by substitution before the rule is
    /// evaluated, never by reading `owl:sameAs` triples. See the module documentation.
    Equal {
        /// The left term.
        left: Term,
        /// The right term.
        right: Term,
    },
    /// A **builtin** call `op(args…)`. In a body: a filter (predicate) or a
    /// value-computing function (the last arg is the output). NOT allowed in a
    /// head.
    Builtin {
        /// The builtin operator.
        op: Builtin,
        /// Its arguments.
        args: Vec<Term>,
    },
}

impl Atom {
    fn vars(&self) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        self.each_term(&mut |t| t.vars_into(&mut out));
        out
    }

    /// Call `f` on every term, the name of a relation included.
    pub(crate) fn each_term(&self, f: &mut impl FnMut(&Term)) {
        match self {
            Atom::Frame { obj: a, pred: b, val: c } => [a, b, c].into_iter().for_each(f),
            Atom::Member { obj: a, class: b }
            | Atom::Subclass { sub: a, sup: b }
            | Atom::Equal { left: a, right: b } => [a, b].into_iter().for_each(f),
            Atom::Relation { name, args } => std::iter::once(name).chain(args).for_each(f),
            Atom::Builtin { args, .. } => args.iter().for_each(f),
        }
    }

    /// The atom with `f` applied to every term.
    pub(crate) fn map(&self, f: &mut impl FnMut(&Term) -> Term) -> Atom {
        let mapped: Result<_, std::convert::Infallible> = self.try_map(&mut |t| Ok(f(t)));
        match mapped {
            Ok(atom) => atom,
            Err(never) => match never {},
        }
    }

    fn try_map<E>(&self, f: &mut impl FnMut(&Term) -> Result<Term, E>) -> Result<Atom, E> {
        Ok(match self {
            Atom::Frame { obj, pred, val } => Atom::Frame { obj: f(obj)?, pred: f(pred)?, val: f(val)? },
            Atom::Member { obj, class } => Atom::Member { obj: f(obj)?, class: f(class)? },
            Atom::Subclass { sub, sup } => Atom::Subclass { sub: f(sub)?, sup: f(sup)? },
            Atom::Equal { left, right } => Atom::Equal { left: f(left)?, right: f(right)? },
            Atom::Relation { name, args } => {
                Atom::Relation { name: f(name)?, args: args.iter().map(f).collect::<Result<_, _>>()? }
            }
            Atom::Builtin { op, args } => {
                Atom::Builtin { op: *op, args: args.iter().map(f).collect::<Result<_, _>>()? }
            }
        })
    }

    /// Lower an atom of a resolved rule to one N3 triple.
    fn to_n3(&self) -> [N3Term; 3] {
        let fixed = |i: &str| N3Term::Iri(i.to_string());
        let holds = || N3Term::Lit("true".into(), parser::XSD_BOOLEAN.into(), None);
        let list = |items: &[Term]| N3Term::List(items.iter().map(lower_term).collect());
        match self {
            Atom::Frame { obj, pred, val } => [lower_term(obj), lower_term(pred), lower_term(val)],
            Atom::Member { obj, class } => [lower_term(obj), fixed(RDF_TYPE), lower_term(class)],
            Atom::Subclass { sub, sup } => [lower_term(sub), fixed(RDFS_SUBCLASS_OF), lower_term(sup)],
            Atom::Relation { name, args } => {
                let iri = relation_iri(name, args.len()).expect("checked name");
                let (subject, object) = match args.as_slice() {
                    [] => (fixed(ATOM), holds()),
                    [a] => (lower_term(a), holds()),
                    [a, b] => (lower_term(a), lower_term(b)),
                    [first @ .., last] => (list(first), lower_term(last)),
                };
                [subject, N3Term::Iri(iri), object]
            }
            // `( arguments ) pred:name true`, or `( arguments ) func:name result`.
            Atom::Builtin { op, args } if op.is_filter() => [list(args), N3Term::Iri(op.iri()), holds()],
            Atom::Builtin { op, args } => {
                let (result, inputs) = args.split_last().expect("checked arity");
                [list(inputs), N3Term::Iri(op.iri()), lower_term(result)]
            }
            Atom::Equal { .. } => unreachable!("resolved rules have no equalities"),
        }
    }
}

/// A RIF-Core **rule**: `Forall ?v… ( head :- body )`. An empty `body` makes the
/// head a (universally-closed) **fact** when ground.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Rule {
    /// The conclusion atoms (a conjunctive head). Must be positive (no builtins).
    pub head: Vec<Atom>,
    /// The premise atoms (a conjunction). May contain builtins.
    pub body: Vec<Atom>,
}

impl Rule {
    /// A ground **fact** (empty body, single head atom).
    pub fn fact(head: Atom) -> Rule {
        Rule { head: vec![head], body: Vec::new() }
    }

    /// An implication `head :- body`.
    pub fn implies(head: Vec<Atom>, body: Vec<Atom>) -> Rule {
        Rule { head, body }
    }
}

/// A RIF-Core document: a set of rules (facts are rules with an empty body).
#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct Document {
    /// The rules (and facts) of the document.
    pub rules: Vec<Rule>,
}

/// A condition to ask of a document ([`Document::entails`]): that one of the conjunctions in
/// `any` holds for some values of its variables. An empty conjunction is true, and without
/// any conjunction the condition is false.
#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct Condition {
    /// The conjunctions, each with variables of its own.
    pub any: Vec<Vec<Atom>>,
}

impl Condition {
    /// Rules that conclude `goal()` where the condition holds, and `goal`, a name that no
    /// other rule has. The local constants get names that are not `taken`.
    fn as_rules(&self, taken: &mut BTreeSet<String>) -> (Vec<Rule>, Term) {
        let rules = self.any.iter().map(|all| Rule::implies(Vec::new(), all.clone())).collect();
        let mut asked = Document { rules };
        asked.rename_locals(taken);
        let goal = Term::local(apart("goal", taken));
        for rule in &mut asked.rules {
            rule.head.push(Atom::Relation { name: goal.clone(), args: Vec::new() });
        }
        (asked.rules, goal)
    }
}

/// Why a RIF-Core document was rejected. RIF-Core requires DATALOG **safety**
/// (range-restriction); violating it is rejected up front rather than letting the
/// chainer loop or over-derive.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum RifError {
    /// A head variable is not bound by any positive body atom (unsafe rule — the
    /// head is not range-restricted).
    UnboundHeadVar {
        /// The offending variable name.
        var: String,
    },
    /// A variable in an equality of the body that nothing gives a value, such as both of
    /// those in `?x = ?y` when they stand nowhere else.
    UnboundBodyVar {
        /// The variable name.
        var: String,
    },
    /// An argument of a call that no other condition of the body can bind, in whatever
    /// order they are evaluated.
    UnboundBuiltinInput {
        /// The offending variable name.
        var: String,
    },
    /// A builtin was used with the wrong arity.
    BadBuiltinArity {
        /// The builtin.
        op: Builtin,
        /// The supplied argument count.
        got: usize,
        /// The nearest argument count it takes, counting a function's result.
        want: usize,
    },
    /// A builtin appeared in a rule HEAD (builtins are body-only).
    BuiltinInHead {
        /// The offending builtin.
        op: Builtin,
    },
    /// An `Equal` atom appeared in a rule HEAD. RIF-Core (unlike RIF-BLD) does
    /// **not** permit equality in conclusions — it is a Core syntactic restriction.
    /// `validate()` rejects any rule whose head contains an `Equal` atom with this
    /// error. sq-pbz04.5.4
    EqualInConclusion,
    /// A body `Equal` compares two distinct constants of which one is not a valid literal of
    /// its datatype, such as `"-1"^^xsd:positiveInteger`, or is too large to compare.
    DistinctGroundEqual {
        /// The left-hand term (rendered as a string for display).
        left: String,
        /// The right-hand term (rendered as a string for display).
        right: String,
    },
    /// A predicate stands where a term is expected; only functions have a value.
    PredicateAsTerm {
        /// The predicate.
        op: Builtin,
    },
    /// The name of a relation is neither an IRI nor a `rif:local` constant.
    RelationName {
        /// The name (rendered as a string for display).
        name: String,
    },
    /// The document uses an IRI under `urn:sparq:rif:`, where the closure keeps relations
    /// and local constants.
    ReservedIri {
        /// The IRI.
        iri: String,
    },
    /// A nonmonotonic / non-Core construct was supplied (defensive — these are not
    /// representable in the [`Atom`] model, so this is reserved for importers and
    /// internal lowering invariants).
    Nonmonotonic {
        /// What was rejected.
        what: String,
    },
}

impl fmt::Display for RifError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RifError::UnboundHeadVar { var } => write!(
                f,
                "unsafe RIF-Core rule: head variable ?{} is not range-restricted \
                 (no positive body atom binds it)",
                var
            ),
            RifError::UnboundBuiltinInput { var } => write!(
                f,
                "unsafe RIF-Core rule: builtin input ?{} is not range-restricted \
                 (no other condition of the body can bind it)",
                var
            ),
            RifError::BadBuiltinArity { op, got, want } => write!(
                f,
                "RIF-Core builtin {:?} expects {} argument(s), got {}",
                op, want, got
            ),
            RifError::BuiltinInHead { op } => write!(
                f,
                "RIF-Core builtin {:?} may not appear in a rule head (builtins are body-only)",
                op
            ),
            // sq-pbz04.5.4
            RifError::EqualInConclusion => write!(
                f,
                "RIF-Core does not permit Equal (=) in a rule conclusion; use RIF-BLD \
                 for equality-in-head semantics (Core syntactic restriction)"
            ),
            RifError::UnboundBodyVar { var } => {
                write!(f, "unsafe RIF-Core rule: nothing in the body binds ?{}", var)
            }
            RifError::DistinctGroundEqual { left, right } => write!(
                f,
                "RIF-Core equality {} = {} cannot be decided: a literal is not valid for its \
                 datatype, or is too large",
                left, right
            ),
            RifError::PredicateAsTerm { op } => write!(
                f,
                "RIF-Core predicate {:?} stands where a term is expected (only functions have a value)",
                op
            ),
            RifError::RelationName { name } => write!(
                f,
                "RIF-Core relation name {} is neither an IRI nor a rif:local constant",
                name
            ),
            RifError::ReservedIri { iri } => {
                write!(f, "<{}> is reserved for the closures of RIF documents", iri)
            }
            RifError::Nonmonotonic { what } => write!(
                f,
                "RIF-Core is monotone: {} is not in the dialect (negation/production \
                 constructs are excluded)",
                what
            ),
        }
    }
}

impl std::error::Error for RifError {}

impl Document {
    /// An empty document.
    pub fn new() -> Document {
        Document::default()
    }

    /// Add a rule (or fact) to the document.
    pub fn push(&mut self, rule: Rule) {
        self.rules.push(rule);
    }

    /// **Validate** the document for RIF-Core **safety / range-restriction** and
    /// **syntactic restrictions** — the load-bearing invariant. Returns `Ok(())` if
    /// every rule is valid, else the first [`RifError`].
    ///
    /// A rule is safe when its body can be put in an order in which
    /// * every call finds its arguments bound by the conditions before it: all of them,
    ///   except that `pred:iri-string` needs only one and `pred:list-contains` only the
    ///   list; and
    /// * every variable of the rule ends up bound, by an atom that matches facts, by the
    ///   result of a call, or by an equality with a term whose variables are bound.
    ///
    /// The order in which the body is written does not matter. A body that is in such an
    /// order already is evaluated as written; otherwise the next condition is always the
    /// first that can be evaluated.
    ///
    /// In addition:
    /// * Builtins must have correct arity and may not appear in a head as atoms. The value
    ///   of a function may, as a [`Term::External`].
    /// * `Equal` atoms may **not** appear in a head (`RifError::EqualInConclusion`).
    /// * Equalities are solved first. `?x = t` binds `?x`, but `?x = ?x` binds nothing.
    ///   A rule whose equalities never hold (`1 = 2`) is checked like any other.
    pub fn validate(&self) -> Result<(), RifError> {
        self.checked_rules(drop)
    }

    fn checked_rules(&self, mut emit: impl FnMut(Rule)) -> Result<(), RifError> {
        let relations = self.relations();
        for rule in &self.rules {
            for h in &rule.head {
                match h {
                    Atom::Builtin { op, .. } => {
                        return Err(RifError::BuiltinInHead { op: *op });
                    }
                    Atom::Equal { .. } => {
                        return Err(RifError::EqualInConclusion);
                    }
                    _ => {}
                }
            }
            for atom in rule.head.iter().chain(&rule.body) {
                check_names(atom)?;
            }
            let Resolved { mut rule, satisfiable } = resolve(rule)?;
            if satisfiable {
                if !relations.is_empty() {
                    rule.body = frames_only(rule.body, &relations);
                }
                emit(rule);
            }
        }
        Ok(())
    }

    /// Lower the (validated) document to an N3 source string. Facts become
    /// top-level triples; implications become `{ body } => { head }` N3 rules. The
    /// builtins keep their `func:` and `pred:` names, which N3 rules here read as calls
    /// too (feature `rif-builtins`).
    ///
    /// Returns [`RifError`] if validation fails (so a caller cannot run an unsafe
    /// document by going straight to lowering).
    pub fn to_n3_source(&self) -> Result<String, RifError> {
        let mut out = String::new();
        self.checked_rules(|rule| {
            if rule.body.is_empty() {
                // Fact(s): emit each head atom as a ground triple.
                for h in &rule.head {
                    out.push_str(&n3_triple(&h.to_n3()));
                    out.push_str(" .\n");
                }
            } else {
                out.push_str("{ ");
                for atom in &rule.body {
                    out.push_str(&n3_triple(&atom.to_n3()));
                    out.push_str(" . ");
                }
                out.push_str("} => { ");
                for h in &rule.head {
                    out.push_str(&n3_triple(&h.to_n3()));
                    out.push_str(" . ");
                }
                out.push_str("} .\n");
            }
        })?;
        Ok(out)
    }

    /// Return the validated document's monotone closure in `dict`.
    /// Rules lower directly to id-level steps. See the module documentation
    /// for the treatment of lists in stored triples, and [`relation_iri`] and
    /// [`Term::local`] for the names under `urn:sparq:rif:`.
    pub fn closure(&self, dict: &mut Dict) -> Result<Vec<[Id; 3]>, RifError> {
        self.lower()?.evaluate(self, dict, &Truncation::top_level())?.map_err(|e| RifError::Nonmonotonic {
            what: format!("internal lowering error: {e}"),
        })
    }

    /// Whether `condition` is true in every interpretation that makes this document true.
    ///
    /// `None` means that this is not known: the evaluation reached a limit, a comparison or
    /// a regular expression could not be decided, or a function had no value for some
    /// arguments, where RIF leaves its value open. It also means that `pred:iri-string` met
    /// `rdf:first`, `rdf:rest`, `rdf:nil` or the name of an N3 built-in. Otherwise these IRIs
    /// mean no more than others here, although they have the meaning of N3 in
    /// [`Document::closure`]. The local constants of the condition are
    /// not those of this document.
    ///
    /// ```
    /// use sparq_reason::rif::{Atom, Builtin, Condition, Document, Rule, Term};
    /// let age = |obj: Term, val: Term| {
    ///     Atom::Relation { name: Term::Iri("http://ex/age".into()), args: vec![obj, val] }
    /// };
    /// let mut document = Document::new();
    /// document.push(Rule::fact(age(Term::Iri("http://ex/ann".into()), Term::int(41))));
    /// // Exists ?x ?n ( age(?x ?n) and ?n > 40 )
    /// let n = Term::Var("n".into());
    /// let older = Atom::Builtin { op: Builtin::NumericGreaterThan, args: vec![n.clone(), Term::int(40)] };
    /// let condition = Condition { any: vec![vec![older, age(Term::Var("x".into()), n)]] };
    /// assert_eq!(document.entails(&condition), Ok(Some(true)));
    /// ```
    pub fn entails(&self, condition: &Condition) -> Result<Option<bool>, RifError> {
        let (asked, goal) = condition.as_rules(&mut self.locals());
        let document = Document { rules: self.rules.iter().cloned().chain(asked).collect() };
        Ok(document.concludes(&goal, false, &mut Dict::new())?.0)
    }

    /// Whether this document concludes `goal()`, and its closure in `dict` as far as that is
    /// known. `lists` says whether `rdf:first`, `rdf:rest` and `rdf:nil` are about lists.
    fn concludes(
        &self,
        goal: &Term,
        lists: bool,
        dict: &mut Dict,
    ) -> Result<(Option<bool>, Vec<[Id; 3]>), RifError> {
        self.validate()?;
        let run = Truncation::top_level();
        let Plain { document, names, computed } = self.plain(lists)?;
        let closure = document.lower()?.evaluate(&document, dict, &run)?;
        let id = |name: &Term, arity| {
            let name = relation_iri(name, arity).expect("the name of a relation");
            dict.lookup(&oxrdf::NamedNode::new_unchecked(name).into())
        };
        let (goal, computed) = (id(goal, 0), id(&computed, 1));
        let taken = |t: &[Id; 3]| {
            t[1] == computed
                && matches!(dict.term(t[0]), oxrdf::Term::NamedNode(n) if names.contains_key(n.as_str()))
        };
        let answer = match &closure {
            Ok(triples) if triples.iter().any(taken) => None,
            Ok(triples) if triples.iter().any(|t| t[1] == goal) => Some(true),
            Ok(_) if run.exhaustive() => Some(false),
            _ => None,
        };
        let mut closure = closure.unwrap_or_default();
        closure.retain(|t| t[1] != computed);
        for (name, new) in names {
            let N3Term::Iri(new) = lower_term(&new) else { unreachable!("a local constant") };
            let (name, new) = (dict.intern_iri(&name), dict.lookup_iri(&new));
            for id in closure.iter_mut().flatten().filter(|id| **id == new) {
                *id = name;
            }
        }
        Ok((answer, closure))
    }

    /// This document with new names for the IRIs that N3 rules, which evaluate it, read in
    /// ways of their own: `rdf:first`, `rdf:rest` and `rdf:nil` are about lists there, and
    /// predicates such as `math:sum` are calls. With `lists` the first three keep their names.
    fn plain(&self, lists: bool) -> Result<Plain, RifError> {
        let mut rules = Vec::with_capacity(self.rules.len());
        for rule in &self.rules {
            let Resolved { rule, satisfiable } = resolve(rule)?;
            rules.extend(satisfiable.then_some(rule));
        }
        let mut document = Document { rules };
        let about_lists = [parser::RDF_FIRST, parser::RDF_REST, parser::RDF_NIL].map(String::from);
        let predicates = document.atoms().filter_map(|atom| match atom {
            Atom::Frame { pred: Term::Iri(p), .. } if n3::is_computed(p) => Some(p.clone()),
            _ => None,
        });
        let mut own: BTreeSet<String> = predicates.collect();
        if lists {
            own.retain(|name| !about_lists.contains(name));
        } else {
            own.extend(about_lists);
        }
        let mut taken = self.locals();
        let mut fresh = |name: &str| {
            let new = apart(name, &taken);
            taken.insert(new.clone());
            Term::local(new)
        };
        let names: BTreeMap<String, Term> =
            own.into_iter().map(|name| (name.clone(), fresh(&name))).collect();
        let mut rename = |t: &Term| {
            t.map_leaves(&mut |leaf| match leaf {
                Term::Iri(i) => names.get(i).unwrap_or(leaf).clone(),
                other => other.clone(),
            })
        };
        for rule in &mut document.rules {
            for atom in rule.head.iter_mut().chain(&mut rule.body) {
                *atom = atom.map(&mut rename);
            }
        }
        // No built-in reads a local constant, but this one makes an IRI from a string.
        let computed = fresh("computed");
        let mut found = Vec::new();
        for rule in &document.rules {
            for (i, atom) in rule.body.iter().enumerate() {
                if let Atom::Builtin { op: Builtin::IriString, args } = atom {
                    let head = Atom::Relation { name: computed.clone(), args: vec![args[0].clone()] };
                    found.push(Rule::implies(vec![head], rule.body[..=i].to_vec()));
                }
            }
        }
        document.rules.append(&mut found);
        Ok(Plain { document, names, computed })
    }

    /// The predicates that hold the positional atoms of the conclusions.
    fn relations(&self) -> Vec<Term> {
        let names = self.rules.iter().flat_map(|rule| &rule.head).filter_map(|atom| match atom {
            Atom::Relation { name, args } => relation_iri(name, args.len()),
            _ => None,
        });
        names.collect::<BTreeSet<_>>().into_iter().map(Term::Iri).collect()
    }

    /// The atoms of all conclusions and conditions.
    pub(crate) fn atoms(&self) -> impl Iterator<Item = &Atom> {
        self.rules.iter().flat_map(|rule| rule.head.iter().chain(&rule.body))
    }

    /// The names of the `rif:local` constants.
    pub(crate) fn locals(&self) -> BTreeSet<String> {
        let mut names = BTreeSet::new();
        for atom in self.atoms() {
            atom.each_term(&mut |t| {
                t.map_leaves(&mut |leaf| {
                    if let Term::Lit { lex, datatype } = leaf {
                        if datatype == RIF_LOCAL {
                            names.insert(lex.clone());
                        }
                    }
                    leaf.clone()
                });
            });
        }
        names
    }

    /// Give the `rif:local` constants names that are not `taken`, and take them.
    pub(crate) fn rename_locals(&mut self, taken: &mut BTreeSet<String>) {
        let own = self.locals();
        if own.is_disjoint(taken) {
            taken.extend(own);
            return;
        }
        let renamed: BTreeMap<String, String> = own
            .into_iter()
            .map(|name| {
                let new = apart(&name, taken);
                taken.insert(new.clone());
                (name, new)
            })
            .collect();
        let mut rename = |t: &Term| {
            t.map_leaves(&mut |leaf| match leaf {
                Term::Lit { lex, datatype } if datatype == RIF_LOCAL => Term::local(&renamed[lex]),
                other => other.clone(),
            })
        };
        for rule in &mut self.rules {
            for atom in rule.head.iter_mut().chain(&mut rule.body) {
                *atom = atom.map(&mut rename);
            }
        }
    }

    fn lower(&self) -> Result<Lowered, RifError> {
        let mut parsed = parser::Parsed {
            facts: Vec::new(),
            rules: Vec::new(),
            backward_rules: Vec::new(),
            base: String::new(),
        };
        let mut structural = false;
        let mut lexical = false;
        self.checked_rules(|rule| {
            let mut conclusion: Vec<_> = rule.head.iter().map(Atom::to_n3).collect();
            let depth = usize::from(!rule.body.is_empty());
            for t in conclusion.iter_mut().flatten() {
                lexical |= !normalize(t, depth);
                structural |= matches!(t, N3Term::List(_));
            }
            if rule.body.is_empty() {
                parsed.facts.extend(conclusion);
                return;
            }
            let mut premise = Vec::new();
            for atom in &rule.body {
                let mut pat = atom.to_n3();
                for t in &mut pat {
                    lexical |= !normalize(t, 1);
                }
                if !matches!(atom, Atom::Builtin { .. }) {
                    structural |=
                        !n3::is_join_atom(&pat) || pat.iter().any(|t| matches!(t, N3Term::List(_)));
                }
                premise.push(pat);
            }
            if conclusion.is_empty() {
                // N3 reads the empty formula as true, leaving an asserted implication.
                structural = true;
                parsed.facts.push([
                    N3Term::Formula(premise),
                    N3Term::Iri(parser::LOG_IMPLIES.into()),
                    N3Term::Lit("true".into(), parser::XSD_BOOLEAN.into(), None),
                ]);
            } else {
                parsed.rules.push(n3::Rule {
                    premise,
                    conclusion,
                });
            }
        })?;
        Ok(if lexical {
            Lowered::Source
        } else if structural || parsed.rules.iter().any(n3::transitive_rule) {
            Lowered::Structural(parsed)
        } else {
            Lowered::Kernel(parsed)
        })
    }
}

/// `body` with a test after each frame whose predicate is a variable: the triples of
/// positional atoms, whose predicates are the `relations`, are no frames.
fn frames_only(body: Vec<Atom>, relations: &[Term]) -> Vec<Atom> {
    let mut out = Vec::with_capacity(body.len());
    let mut tested = BTreeSet::new();
    for atom in body {
        let test = match &atom {
            Atom::Frame { pred: Term::Var(p), .. } if tested.insert(p.clone()) => Some(Atom::Builtin {
                op: Builtin::ListIntersect,
                args: vec![
                    Term::List(vec![Term::Var(p.clone())]),
                    Term::List(relations.to_vec()),
                    Term::List(Vec::new()),
                ],
            }),
            _ => None,
        };
        out.push(atom);
        out.extend(test);
    }
    out
}

/// See [`Document::plain`].
struct Plain {
    document: Document,
    /// The IRIs that the document has other names for, and those names. An answer is not
    /// known if a built-in computes one of the IRIs.
    names: BTreeMap<String, Term>,
    /// The name of the relation that holds every IRI which is computed from a string.
    computed: Term,
}

enum Lowered {
    Kernel(parser::Parsed),
    Structural(parser::Parsed),
    Source,
}

impl Lowered {
    /// The closure of `document`, which this is the lowered form of. The inner error is
    /// that of a limit.
    fn evaluate(
        self,
        document: &Document,
        dict: &mut Dict,
        run: &Truncation,
    ) -> Result<Result<Vec<[Id; 3]>, String>, RifError> {
        Ok(match self {
            Lowered::Kernel(parsed) => evaluate(dict, parsed, run),
            Lowered::Structural(parsed) => n3::structural_closure(dict, parsed, run),
            // Validation permits names that change N3 tokenization.
            Lowered::Source => n3::reason_n3_in(dict, &document.to_n3_source()?, NegationCycles::Reject, run),
        })
    }
}

/// `name`, or the first of `name~1`, `name~2` … that is not `taken`.
fn apart(name: &str, taken: &BTreeSet<String>) -> String {
    let numbered = (1..).map(|n: u64| format!("{name}~{n}"));
    std::iter::once(name.to_string()).chain(numbered).find(|n| !taken.contains(n)).expect("endless")
}

// Validation checks bindings. A name that changes tokenization still needs
// the lexer. In N3 the rdf:nil IRI denotes the empty list.
fn normalize(t: &mut N3Term, depth: usize) -> bool {
    let iri = |i: &str| !i.contains(|c: char| c <= ' ' || r#"<>"{}|^\`"#.contains(c));
    match t {
        N3Term::Iri(i) if i == parser::RDF_NIL => {
            *t = N3Term::List(Vec::new());
            true
        }
        N3Term::Iri(i) => iri(i),
        N3Term::Lit(_, dt, _) => iri(dt),
        N3Term::Var(v) => v
            .chars()
            .all(|c| !c.is_ascii() || c.is_ascii_alphanumeric() || matches!(c, '_' | '-')),
        N3Term::List(ms) => {
            bounded::enter_nesting(depth + 1).is_ok()
                && ms.iter_mut().all(|m| normalize(m, depth + 1))
        }
        _ => false,
    }
}

fn evaluate(
    dict: &mut Dict,
    parsed: parser::Parsed,
    run: &Truncation,
) -> Result<Vec<[Id; 3]>, String> {
    let mut terms = TermTable::new(run);
    let mut store = FactStore::default();
    for f in &parsed.facts {
        store.insert(f.each_ref().map(|t| terms.intern(t)));
    }
    let mut initial = Vec::with_capacity(parsed.rules.len());
    let mut later = Vec::new();
    let mut syms = Vec::new();
    let mut triple = |atom: &[N3Term; 3], ctx: &mut RuleCtx| {
        atom.each_ref().map(|t| match t {
            N3Term::Var(v) => CTerm::Var(ctx.slot(v)),
            t => {
                let i = syms.len();
                syms.push(terms.intern(t));
                CTerm::Const(i as u32)
            }
        })
    };
    for rule in &parsed.rules {
        let needs_full = rule.premise.iter().any(n3::reads_outside_joins);
        let prefix = rule
            .premise
            .iter()
            .rposition(n3::is_join_atom)
            .map_or(0, |i| i + 1);
        let (patterns, tail) = rule.premise.split_at(prefix);
        // A delta seed can bind a function's output before the function
        // runs. The term matcher then checks its value instead of binding it.
        let mut plan = |seed: Option<usize>| {
            let mut ctx = RuleCtx::default();
            let mut steps = Vec::with_capacity(rule.premise.len());
            let rest = (0..patterns.len()).filter(|&i| Some(i) != seed);
            for i in seed.into_iter().chain(rest) {
                let pat = &patterns[i];
                if n3::is_join_atom(pat) {
                    let mut pattern = PatternStep::new(triple(pat, &mut ctx), &mut ctx.bound);
                    if n3::reads_outside_joins(pat) {
                        pattern.virtual_list = Some(TermStep::new(pat.clone(), &mut ctx));
                    }
                    steps.push(Step::Pattern(pattern));
                } else {
                    steps.push(Step::Builtin(TermStep::new(pat.clone(), &mut ctx)));
                }
            }
            let conclusion = rule
                .conclusion
                .iter()
                .map(|t| triple(t, &mut ctx))
                .collect();
            if !tail.is_empty() {
                steps.push(Step::Builtin(TermStep::tail(tail, &ctx)));
            }
            CompiledRule {
                steps,
                join_steps: if seed.is_some() { vec![0] } else { Vec::new() },
                conclusion,
                n_slots: ctx.n_slots,
                needs_full,
            }
        };
        let first = plan(None);
        if needs_full {
            later.push(first.clone());
        } else {
            for (i, step) in first.steps.iter().enumerate() {
                if matches!(step, Step::Pattern(_)) {
                    later.push(plan(Some(i)));
                }
            }
        }
        initial.push(first);
    }
    let mut kernel = Kernel::new(&syms, run);
    kernel.terms = Some(&mut terms);
    let rules = |delta| if delta { later.iter() } else { initial.iter() };
    match kernel.run_rounds(dict, &mut store, rules)? {
        StratumEnd::Closed => terms.finish(dict, &store),
        StratumEnd::ListFact => n3::structural_closure(dict, parsed, run),
    }
}

/// Refuse names that RIF or this module does not allow.
fn check_names(atom: &Atom) -> Result<(), RifError> {
    fn reserved(t: &Term) -> Option<&str> {
        match t {
            Term::Iri(i) => i.starts_with(RESERVED).then_some(i),
            Term::List(items) | Term::External { args: items, .. } => items.iter().find_map(reserved),
            Term::Lit { .. } | Term::Var(_) => None,
        }
    }
    let mut found = None;
    atom.each_term(&mut |t| {
        if found.is_none() {
            found = reserved(t).map(str::to_string);
        }
    });
    if let Some(iri) = found {
        return Err(RifError::ReservedIri { iri });
    }
    match atom {
        Atom::Relation { name, args } if relation_iri(name, args.len()).is_none() => {
            Err(RifError::RelationName { name: format!("{name:?}") })
        }
        _ => Ok(()),
    }
}

/// Render one N3 triple `s p o`.
fn n3_triple(t: &[N3Term; 3]) -> String {
    format!("{} {} {}", n3_term(&t[0]), n3_term(&t[1]), n3_term(&t[2]))
}

/// Render an N3 term to its surface syntax (IRIs in `<…>`, vars as `?v`, literals
/// `"lex"^^<dt>`, lists `( … )`).
fn n3_term(t: &N3Term) -> String {
    match t {
        N3Term::Iri(i) => format!("<{}>", i),
        N3Term::Var(v) => format!("?{}", v),
        N3Term::Lit(lex, dt, lang) => match lang {
            Some(l) => format!("\"{}\"@{}", escape_lit(lex), l),
            None => format!("\"{}\"^^<{}>", escape_lit(lex), dt),
        },
        N3Term::Blank(b) => format!("_:{}", b),
        N3Term::List(items) => {
            let inner: Vec<String> = items.iter().map(n3_term).collect();
            format!("( {} )", inner.join(" "))
        }
        // A nested formula cannot appear in a lowered RIF-Core document.
        N3Term::Formula(_) => "{ }".to_string(),
        // RIF-Core has no frame/term form that lowers to an RDF-star quoted
        // triple, but render one faithfully if it ever flows through.
        N3Term::Triple(tr) => {
            format!("<< {} {} {} >>", n3_term(&tr[0]), n3_term(&tr[1]), n3_term(&tr[2]))
        }
    }
}

/// Escape a literal lexical form for N3 double-quoted strings.
fn escape_lit(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            _ => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxrdf::{NamedNode, Term as OT};
    use sparq_core::dict::Dict;

    fn iri(s: &str) -> Term {
        Term::Iri(s.to_string())
    }
    fn var(s: &str) -> Term {
        Term::Var(s.to_string())
    }

    /// Id of an IRI in `dict` (0 if absent) — mirrors the n3 module's test helper.
    fn id(dict: &Dict, i: &str) -> Id {
        dict.lookup(&OT::NamedNode(NamedNode::new_unchecked(i.to_string())))
    }

    /// Does the closure contain the ground IRI triple (s, p, o)?
    fn has(dict: &Dict, closure: &[[Id; 3]], s: &str, p: &str, o: &str) -> bool {
        let (a, b, c) = (id(dict, s), id(dict, p), id(dict, o));
        a != 0 && b != 0 && c != 0 && closure.contains(&[a, b, c])
    }

    /// The lexical value of an `xsd:integer` object in an (s, p, ?) frame.
    fn int_object(dict: &Dict, closure: &[[Id; 3]], s: &str, p: &str) -> Option<String> {
        use oxrdf::Term as OxT;
        let (a, b) = (id(dict, s), id(dict, p));
        closure.iter().find(|t| t[0] == a && t[1] == b).map(|t| match dict.term(t[2]) {
            OxT::Literal(l) => l.value().to_string(),
            other => other.to_string(),
        })
    }

    #[test]
    fn indexed_pattern_respects_the_join_budget() {
        let edge = |obj, val| Atom::Frame {
            obj,
            pred: iri("urn:e"),
            val,
        };
        let mut doc = Document::new();
        doc.push(Rule::fact(edge(iri("urn:a"), iri("urn:b"))));
        doc.push(Rule::fact(edge(iri("urn:b"), iri("urn:c"))));
        doc.push(Rule::implies(
            vec![Atom::Member {
                obj: var("z"),
                class: iri("urn:End"),
            }],
            // No third edge. Only the intermediate rows can spend the budget.
            vec![
                edge(iri("urn:a"), var("y")),
                edge(var("y"), var("z")),
                edge(var("z"), var("w")),
            ],
        ));
        let Lowered::Kernel(parsed) = doc.lower().unwrap() else {
            panic!("expected indexed joins");
        };
        let limits = crate::ClosureLimits {
            max_join_rows: 1,
            ..Default::default()
        };
        let run = Truncation::top_level_with(limits);
        let error = evaluate(&mut Dict::new(), parsed, &run).unwrap_err();
        assert!(error.contains("max_join_rows"), "{error}");
    }

    #[test]
    fn term_step_refuses_the_same_oversized_argument_as_n3() {
        use crate::n3::{reason_n3_with_limits, ClosureLimits, NegationCycles};

        let mut doc = Document::new();
        doc.push(Rule::implies(
            vec![Atom::Member {
                obj: var("out"),
                class: iri("urn:C"),
            }],
            vec![Atom::Builtin {
                op: Builtin::StringConcat,
                args: vec![
                    Term::string("x".repeat(160)),
                    Term::string("y".repeat(160)),
                    var("out"),
                ],
            }],
        ));
        let limits = ClosureLimits {
            max_term_bytes: 256,
            ..ClosureLimits::default()
        };
        let mut dict = Dict::new();
        let run = Truncation::top_level_with(limits);
        let Lowered::Kernel(parsed) = doc.lower().unwrap() else {
            panic!("scalar builtin must lower to a kernel step");
        };
        let got = evaluate(&mut dict, parsed, &run).unwrap_err();
        let expected = reason_n3_with_limits(
            &mut Dict::new(),
            &doc.to_n3_source().unwrap(),
            NegationCycles::Reject,
            limits,
        )
        .unwrap_err();
        assert!(expected.contains("max_term_bytes"));
        assert_eq!(got, expected);
    }

    #[test]
    fn term_constructors_and_vars() {
        assert_eq!(
            Term::int(7),
            Term::Lit { lex: "7".into(), datatype: format!("{}integer", XSD) }
        );
        assert_eq!(
            Term::string("hi"),
            Term::Lit { lex: "hi".into(), datatype: format!("{}string", XSD) }
        );
        assert!(var("x").is_var());
        assert!(!iri("u").is_var());
        let mut vs = BTreeSet::new();
        Term::List(vec![var("a"), iri("u"), var("b")]).vars_into(&mut vs);
        assert_eq!(vs, ["a".to_string(), "b".to_string()].into_iter().collect());
    }

    #[test]
    fn builtin_arity_and_filter_flags() {
        assert!(Builtin::NumericLessThan.is_filter());
        assert!(!Builtin::NumericAdd.is_filter());
        assert_eq!(Builtin::NumericAdd.inputs(), (2, Some(2)));
        assert_eq!(Builtin::NumericLessThan.inputs(), (2, Some(2)));
        assert_eq!(Builtin::StringLength.inputs(), (1, Some(1)));
    }

    #[test]
    fn atom_vars() {
        let f = Atom::Frame { obj: var("o"), pred: iri("p"), val: var("v") };
        assert_eq!(f.vars(), ["o".to_string(), "v".to_string()].into_iter().collect());
    }

    #[test]
    fn rule_constructors() {
        let fact = Rule::fact(Atom::Member { obj: iri("a"), class: iri("C") });
        assert!(fact.body.is_empty());
        let r = Rule::implies(
            vec![Atom::Member { obj: var("x"), class: iri("C") }],
            vec![Atom::Member { obj: var("x"), class: iri("D") }],
        );
        assert_eq!(r.body.len(), 1);
    }

    #[test]
    fn document_new_and_push() {
        let mut d = Document::new();
        assert!(d.rules.is_empty());
        d.push(Rule::fact(Atom::Member { obj: iri("a"), class: iri("C") }));
        assert_eq!(d.rules.len(), 1);
    }

    /// The load-bearing MONOTONE Horn closure over frame + membership.
    #[test]
    fn closure_propagates_membership() {
        // Forall ?x ( ?x # C :- ?x # D ) ; a # D.
        let mut doc = Document::new();
        doc.push(Rule::fact(Atom::Member { obj: iri("http://ex/a"), class: iri("http://ex/D") }));
        doc.push(Rule::implies(
            vec![Atom::Member { obj: var("x"), class: iri("http://ex/C") }],
            vec![Atom::Member { obj: var("x"), class: iri("http://ex/D") }],
        ));
        let mut dict = Dict::new();
        let closure = doc.closure(&mut dict).expect("safe document");
        assert!(
            has(&dict, &closure, "http://ex/a", RDF_TYPE, "http://ex/C"),
            "a is a C, derived from the rule + a # D"
        );
    }

    /// Monotonicity: adding a fact only ADDS conclusions, never retracts.
    #[test]
    fn closure_is_monotone() {
        let rule = Rule::implies(
            vec![Atom::Frame { obj: var("x"), pred: iri("http://ex/q"), val: var("y") }],
            vec![Atom::Frame { obj: var("x"), pred: iri("http://ex/p"), val: var("y") }],
        );
        let base_fact = Rule::fact(Atom::Frame {
            obj: iri("http://ex/a"),
            pred: iri("http://ex/p"),
            val: iri("http://ex/b"),
        });

        let mut doc1 = Document::new();
        doc1.push(rule.clone());
        doc1.push(base_fact.clone());
        let mut d1 = Dict::new();
        let c1 = doc1.closure(&mut d1).unwrap();
        // a q b is derived.
        assert!(has(&d1, &c1, "http://ex/a", "http://ex/q", "http://ex/b"));

        // Add a SECOND fact; the closure must derive its consequence TOO (monotone:
        // superset, plus a new conclusion).
        let mut doc2 = doc1.clone();
        doc2.push(Rule::fact(Atom::Frame {
            obj: iri("http://ex/c"),
            pred: iri("http://ex/p"),
            val: iri("http://ex/d"),
        }));
        let mut d2 = Dict::new();
        let c2 = doc2.closure(&mut d2).unwrap();
        // Everything still derivable, plus the new c q d.
        assert!(has(&d2, &c2, "http://ex/a", "http://ex/q", "http://ex/b"));
        assert!(has(&d2, &c2, "http://ex/c", "http://ex/q", "http://ex/d"));
        assert!(
            c2.len() > c1.len(),
            "adding a fact added a conclusion; never retracted one"
        );
    }

    /// A numeric FUNCTION builtin computes its output and a head can use it.
    #[test]
    fn builtin_function_computes_output() {
        let mut doc = Document::new();
        doc.push(Rule::fact(Atom::Frame {
            obj: iri("http://ex/a"),
            pred: iri("http://ex/x"),
            val: Term::int(2),
        }));
        doc.push(Rule::fact(Atom::Frame {
            obj: iri("http://ex/a"),
            pred: iri("http://ex/y"),
            val: Term::int(3),
        }));
        doc.push(Rule::implies(
            vec![Atom::Frame {
                obj: iri("http://ex/a"),
                pred: iri("http://ex/sum"),
                val: var("z"),
            }],
            vec![
                Atom::Frame { obj: iri("http://ex/a"), pred: iri("http://ex/x"), val: var("x") },
                Atom::Frame { obj: iri("http://ex/a"), pred: iri("http://ex/y"), val: var("y") },
                Atom::Builtin {
                    op: Builtin::NumericAdd,
                    args: vec![var("x"), var("y"), var("z")],
                },
            ],
        ));
        let mut dict = Dict::new();
        let closure = doc.closure(&mut dict).unwrap();
        assert_eq!(
            int_object(&dict, &closure, "http://ex/a", "http://ex/sum").as_deref(),
            Some("5"),
            "2 + 3 = 5"
        );
    }

    /// A numeric PREDICATE builtin filters the body.
    #[test]
    fn builtin_predicate_filters() {
        let mut doc = Document::new();
        doc.push(Rule::fact(Atom::Frame {
            obj: iri("http://ex/a"),
            pred: iri("http://ex/age"),
            val: Term::int(20),
        }));
        doc.push(Rule::fact(Atom::Frame {
            obj: iri("http://ex/b"),
            pred: iri("http://ex/age"),
            val: Term::int(10),
        }));
        // adult(?p) :- ?p age ?n , ?n > 18
        doc.push(Rule::implies(
            vec![Atom::Member { obj: var("p"), class: iri("http://ex/Adult") }],
            vec![
                Atom::Frame { obj: var("p"), pred: iri("http://ex/age"), val: var("n") },
                Atom::Builtin {
                    op: Builtin::NumericGreaterThan,
                    args: vec![var("n"), Term::int(18)],
                },
            ],
        ));
        let mut dict = Dict::new();
        let closure = doc.closure(&mut dict).unwrap();
        assert!(
            has(&dict, &closure, "http://ex/a", RDF_TYPE, "http://ex/Adult"),
            "a (age 20) is an Adult"
        );
        assert!(
            !has(&dict, &closure, "http://ex/b", RDF_TYPE, "http://ex/Adult"),
            "b (age 10) is NOT an Adult"
        );
    }

    #[test]
    fn validate_rejects_unbound_head_var() {
        let mut doc = Document::new();
        doc.push(Rule::implies(
            vec![Atom::Frame { obj: var("x"), pred: iri("http://ex/p"), val: var("y") }],
            vec![Atom::Member { obj: var("x"), class: iri("http://ex/C") }],
        ));
        assert_eq!(doc.validate(), Err(RifError::UnboundHeadVar { var: "y".to_string() }));
        // And closure refuses to run it.
        let mut dict = Dict::new();
        assert!(doc.closure(&mut dict).is_err());
    }

    #[test]
    fn validate_rejects_unbound_builtin_input() {
        let mut d = Document::new();
        d.push(Rule::implies(
            vec![Atom::Member { obj: var("p"), class: iri("http://ex/C") }],
            vec![
                Atom::Member { obj: var("p"), class: iri("http://ex/D") },
                Atom::Builtin {
                    op: Builtin::NumericGreaterThan,
                    args: vec![var("n"), Term::int(0)],
                },
            ],
        ));
        assert_eq!(d.validate(), Err(RifError::UnboundBuiltinInput { var: "n".to_string() }));
    }

    #[test]
    fn validate_rejects_builtin_in_head() {
        let mut d = Document::new();
        d.push(Rule::implies(
            vec![Atom::Builtin {
                op: Builtin::NumericLessThan,
                args: vec![var("a"), var("b")],
            }],
            vec![Atom::Frame { obj: var("a"), pred: iri("http://ex/p"), val: var("b") }],
        ));
        assert_eq!(d.validate(), Err(RifError::BuiltinInHead { op: Builtin::NumericLessThan }));
    }

    #[test]
    fn validate_rejects_bad_arity() {
        let mut d = Document::new();
        d.push(Rule::implies(
            vec![Atom::Member { obj: var("x"), class: iri("http://ex/C") }],
            vec![
                Atom::Member { obj: var("x"), class: iri("http://ex/D") },
                Atom::Builtin { op: Builtin::NumericAdd, args: vec![var("x")] },
            ],
        ));
        assert!(matches!(
            d.validate(),
            Err(RifError::BadBuiltinArity { op: Builtin::NumericAdd, got: 1, want: 3 })
        ));
    }

    // ---------------------------------------------------------- Equal-atom tests
    // sq-pbz04.5.4 — the three Equal-atom semantic requirements:
    // (1) Equal in conclusion is rejected (non-vacuous);
    // (2) ground-identity body Equal works (trivially true, rule fires);
    // (3) value-equality (distinct ground constants) is fail-closed-abstained.

    /// (1) Equal in a CONCLUSION — both as a fact head and as a rule head —
    /// MUST be rejected with `EqualInConclusion`. This is a non-vacuous test:
    /// it asserts the validator catches the case and that `closure` refuses it.
    #[test]
    fn validate_rejects_equal_in_conclusion() {
        // Case A: a "fact" with an Equal head (Rule::fact wraps a single head atom;
        // an empty body makes it a fact, so the head IS the conclusion).
        let mut d = Document::new();
        d.push(Rule::fact(Atom::Equal { left: iri("http://ex/a"), right: iri("http://ex/b") }));
        assert_eq!(
            d.validate(),
            Err(RifError::EqualInConclusion),
            "Equal as a fact head (conclusion) must be rejected"
        );
        let mut dict = Dict::new();
        assert!(d.closure(&mut dict).is_err(), "closure must refuse Equal-in-conclusion");

        // Case B: an implication whose head contains an Equal.
        let mut d2 = Document::new();
        d2.push(Rule::implies(
            vec![Atom::Equal { left: var("x"), right: iri("http://ex/b") }],
            vec![Atom::Member { obj: var("x"), class: iri("http://ex/C") }],
        ));
        assert_eq!(
            d2.validate(),
            Err(RifError::EqualInConclusion),
            "Equal in a rule head must be rejected"
        );
    }

    /// (2) Ground-identity body Equal: `t = t` (syntactically identical terms) is
    /// trivially true and is ELIMINATED at lowering — the rule fires as if the
    /// atom were absent. This exercises the real path (`closure`), not a mock.
    #[test]
    fn body_equal_ground_identity_works() {
        // Rule: ?x # Adult :- ?x age ?n , ?n = ?n
        // The `?n = ?n` atom is ground-identical after substitution → eliminated.
        // The rule should fire just as if the Equal atom were not there.
        let mut doc = Document::new();
        doc.push(Rule::fact(Atom::Frame {
            obj: iri("http://ex/p"),
            pred: iri("http://ex/age"),
            val: Term::int(30),
        }));
        doc.push(Rule::implies(
            vec![Atom::Member { obj: var("x"), class: iri("http://ex/Adult") }],
            vec![
                Atom::Frame { obj: var("x"), pred: iri("http://ex/age"), val: var("n") },
                // ?n = ?n is trivially true; eliminated at lowering.
                Atom::Equal { left: var("n"), right: var("n") },
            ],
        ));
        doc.validate().expect("ground-identity body Equal is valid");
        let mut dict = Dict::new();
        let closure = doc.closure(&mut dict).expect("closure must succeed");
        assert!(
            has(&dict, &closure, "http://ex/p", RDF_TYPE, "http://ex/Adult"),
            "rule fires with trivially-true ground-identity body Equal eliminated"
        );
    }

    /// (2b) A body `?n=?n` that is the SOLE binder of a head variable must be
    /// REJECTED as UnboundHeadVar: the atom is eliminated at lowering, so the head
    /// variable would be genuinely unbound in the emitted N3 rule. sq-26vwp.
    #[test]
    fn body_equal_identity_sole_binder_rejects_unbound_head_var() {
        // Rule: ?n rdf:type C :- ?n = ?n
        // `?n` is ONLY "bound" by the ?n=?n Equal atom, which is eliminated.
        // validate() must catch this and return UnboundHeadVar { var: "n" }.
        let mut d = Document::new();
        d.push(Rule::implies(
            vec![Atom::Member { obj: var("n"), class: iri("http://ex/C") }],
            vec![Atom::Equal { left: var("n"), right: var("n") }],
        ));
        assert_eq!(
            d.validate(),
            Err(RifError::UnboundHeadVar { var: "n".to_string() }),
            "head var solely bound by a ?n=?n (elided) atom must be rejected UnboundHeadVar"
        );
        let mut dict = Dict::new();
        assert!(d.closure(&mut dict).is_err(), "closure must refuse sole-binder ?n=?n");

        // Contrast: ?n=?n alongside a real binder is VALID (existing test case).
        // Rule: ?x # Adult :- ?x age ?n , ?n = ?n   → OK (Frame binds x and n).
        let mut d2 = Document::new();
        d2.push(Rule::implies(
            vec![Atom::Member { obj: var("x"), class: iri("http://ex/Adult") }],
            vec![
                Atom::Frame { obj: var("x"), pred: iri("http://ex/age"), val: var("n") },
                Atom::Equal { left: var("n"), right: var("n") },
            ],
        ));
        assert_eq!(
            d2.validate(),
            Ok(()),
            "?n=?n alongside a Frame binder is valid (Frame already binds n)"
        );
    }

    // ---- Equality of constants is equality of their values. ----

    /// The document `<a> # D` with the rule `?x # C :- ?x # D , l = r`.
    fn equality(l: Term, r: Term) -> Document {
        let member = |t: Term, class| Atom::Member { obj: t, class: iri(class) };
        let mut d = Document::new();
        d.push(Rule::fact(member(iri("http://ex/a"), "http://ex/D")));
        d.push(Rule::implies(
            vec![member(var("x"), "http://ex/C")],
            vec![member(var("x"), "http://ex/D"), Atom::Equal { left: l, right: r }],
        ));
        d
    }

    fn lit((lex, dt): (&str, &str)) -> Term {
        Term::Lit { lex: lex.to_string(), datatype: format!("{XSD}{dt}") }
    }

    /// Whether the rule of [`equality`] fires, or `None` when the document is refused because
    /// the equality can't be decided. A rule whose equality is false is still valid.
    fn equal(l: Term, r: Term) -> Option<bool> {
        let d = equality(l, r);
        let mut dict = Dict::new();
        match d.validate() {
            Ok(()) => {
                let closure = d.closure(&mut dict).expect("closure succeeds");
                Some(has(&dict, &closure, "http://ex/a", RDF_TYPE, "http://ex/C"))
            }
            Err(RifError::DistinctGroundEqual { .. }) => {
                assert!(d.closure(&mut dict).is_err() && d.to_n3_source().is_err());
                None
            }
            Err(e) => panic!("{e}"),
        }
    }

    // One more than `i128::MAX`, and two more.
    const HUGE: &str = "170141183460469231731687303715884105728";
    const HUGE_PLUS_ONE: &str = "170141183460469231731687303715884105729";

    #[test]
    fn equal_literals_have_one_value() {
        for (l, r) in [
            // The integer types are parts of `xsd:decimal`.
            (("1", "integer"), ("1.0", "decimal")),
            (("1", "positiveInteger"), ("1", "integer")),
            (("0", "nonNegativeInteger"), ("0", "integer")),
            (("0", "nonPositiveInteger"), ("0", "integer")),
            (("-1", "negativeInteger"), ("-1", "integer")),
            (("127", "byte"), ("127", "integer")),
            (("-128", "byte"), ("-128.0", "decimal")),
            (("255", "unsignedByte"), ("255", "integer")),
            (("0", "unsignedLong"), ("-0.0", "decimal")),
            (("18446744073709551615", "unsignedLong"), ("18446744073709551615", "integer")),
            (("1.0E0", "double"), ("1", "double")),
            (("NaN", "double"), ("NaN", "double")),
            (("true", "boolean"), ("1", "boolean")),
            (("a", "token"), ("a", "string")),
            (("2026-07-31T24:00:00", "dateTime"), ("2026-08-01T00:00:00", "dateTime")),
            (("P1D", "dayTimeDuration"), ("PT24H", "duration")),
            // Numbers of any size are compared by their digits.
            ((HUGE, "integer"), (&format!("+{HUGE}"), "integer")),
            ((HUGE, "integer"), (&format!("000{HUGE}"), "integer")),
            ((HUGE, "integer"), (&format!("{HUGE}.00"), "decimal")),
            ((&format!("{HUGE}.5"), "decimal"), (&format!("+{HUGE}.50"), "decimal")),
        ] {
            assert_eq!(equal(lit(l), lit(r)), Some(true), "{l:?} = {r:?}");
        }
    }

    #[test]
    fn a_rule_with_a_false_equality_concludes_nothing() {
        for (l, r) in [
            (("1", "integer"), ("2", "integer")),
            (("1", "integer"), ("1", "string")),
            // XML Schema keeps exact numbers, floats and doubles apart.
            (("1", "integer"), ("1.0E0", "double")),
            (("2.50", "decimal"), ("2.5", "float")),
            (("1", "float"), ("1", "double")),
            (("NaN", "double"), ("1", "double")),
            (("true", "boolean"), ("false", "boolean")),
            (("a", "string"), ("b", "string")),
            (("2026-07-31", "date"), ("2026-07-30", "date")),
            // A `f64` can't tell these apart.
            ((HUGE, "integer"), (HUGE_PLUS_ONE, "integer")),
            ((HUGE, "integer"), (&format!("-{HUGE}"), "integer")),
            ((&format!("{HUGE}.5"), "decimal"), (&format!("{HUGE}.6"), "decimal")),
        ] {
            assert_eq!(equal(lit(l), lit(r)), Some(false), "{l:?} = {r:?}");
        }
        let (a, b, one) = (iri("http://ex/a"), iri("http://ex/b"), Term::int(1));
        let list = |items: &[&Term]| Term::List(items.iter().map(|&t| t.clone()).collect());
        for (l, r) in [
            (a.clone(), b.clone()),
            (a.clone(), one.clone()),
            (a.clone(), Term::local("a")),
            (Term::local("a"), Term::local("b")),
            (list(&[&one]), one.clone()),
            (list(&[&one]), list(&[])),
            (list(&[&a, &one]), list(&[&b, &one])),
        ] {
            assert_eq!(equal(l.clone(), r.clone()), Some(false), "{l:?} = {r:?}");
        }
        // Lists are equal item by item.
        assert_eq!(equal(list(&[&a, &one]), list(&[&a, &lit(("1.0", "decimal"))])), Some(true));
    }

    #[test]
    fn an_equality_with_an_invalid_literal_is_refused() {
        for (l, r) in [
            (("abc", "integer"), ("1", "integer")),
            (("1.5", "integer"), ("1", "integer")),
            ((&format!("{HUGE}.5"), "integer"), ("1", "integer")),
            // Outside the bounds of the datatype.
            (("-1", "positiveInteger"), ("-1", "integer")),
            (("0", "positiveInteger"), ("0", "integer")),
            (("-1", "nonNegativeInteger"), ("-1", "integer")),
            (("1", "nonPositiveInteger"), ("1", "integer")),
            (("0", "negativeInteger"), ("0", "integer")),
            (("128", "byte"), ("128", "integer")),
            (("-129", "byte"), ("-129", "integer")),
            (("32768", "short"), ("32768", "integer")),
            (("-1", "unsignedLong"), ("-1", "integer")),
            (("18446744073709551616", "unsignedLong"), ("18446744073709551616", "integer")),
            (("256", "unsignedByte"), ("256", "integer")),
            ((HUGE, "unsignedByte"), (HUGE, "integer")),
        ] {
            assert_eq!(equal(lit(l), lit(r)), None, "{l:?} = {r:?}");
            assert_eq!(equal(lit(r), lit(l)), None, "{r:?} = {l:?}");
        }
    }

    /// A rule whose body is value-space unsatisfiable is STILL range-restriction
    /// checked — vacuity must not excuse an unsafe rule (`validate` deliberately ignores
    /// the satisfiability flag; only lowering acts on it).
    #[test]
    fn unsatisfiable_body_is_still_range_restriction_checked() {
        let lit = |lex: &str| Term::Lit {
            lex: lex.to_string(),
            datatype: format!("{}integer", XSD),
        };
        let mut d = Document::new();
        d.push(Rule::implies(
            vec![Atom::Member { obj: var("y"), class: iri("http://ex/C") }],
            vec![Atom::Equal { left: lit("1"), right: lit("2") }],
        ));
        assert!(
            matches!(d.validate(), Err(RifError::UnboundHeadVar { .. })),
            "an unsafe head variable is reported even though the body is unsatisfiable"
        );
    }

    /// The values are compared after the variables have theirs: `?x = 1 ,
    /// ?y = "1.0"^^xsd:decimal , ?x = ?y` reduces the last atom to `1 = 1.0`.
    #[test]
    fn body_equal_subst_created_numeric_ground_is_decided() {
        let dec = |lex: &str| Term::Lit {
            lex: lex.to_string(),
            datatype: format!("{}decimal", XSD),
        };
        let mut d = Document::new();
        d.push(Rule::implies(
            vec![Atom::Member { obj: iri("http://ex/s"), class: iri("http://ex/C") }],
            vec![
                Atom::Equal { left: var("x"), right: Term::int(1) },
                Atom::Equal { left: var("y"), right: dec("1.0") },
                Atom::Equal { left: var("x"), right: var("y") },
            ],
        ));
        d.validate().expect("substitution-created 1 = 1.0 is value-space TRUE");
        let mut dict = Dict::new();
        let closure = d.closure(&mut dict).expect("closure succeeds");
        assert!(
            has(&dict, &closure, "http://ex/s", RDF_TYPE, "http://ex/C"),
            "the substitution-created numeric equality holds, so the fact is derived"
        );
    }

    // ---- sq-26vwp — variable / mixed Equal via compile-time substitution ----

    /// V2 (under-derivation gone): `?x = ?y` is UNIFIED at compile time, so the rule
    /// fires exactly when the two variables bind the SAME node — with NO `owl:sameAs`
    /// assertion needed (RIF reflexivity `t = t` is honoured). Exercises `closure`.
    #[test]
    fn body_equal_var_unification_same_node_fires() {
        // Rule: ?x # SelfManaged :- ?x manager ?y , ?x = ?y
        let mut doc = Document::new();
        doc.push(Rule::fact(Atom::Frame {
            obj: iri("http://ex/alice"),
            pred: iri("http://ex/manager"),
            val: iri("http://ex/alice"),
        }));
        doc.push(Rule::fact(Atom::Frame {
            obj: iri("http://ex/bob"),
            pred: iri("http://ex/manager"),
            val: iri("http://ex/carol"),
        }));
        doc.push(Rule::implies(
            vec![Atom::Member { obj: var("x"), class: iri("http://ex/SelfManaged") }],
            vec![
                Atom::Frame { obj: var("x"), pred: iri("http://ex/manager"), val: var("y") },
                Atom::Equal { left: var("x"), right: var("y") },
            ],
        ));
        doc.validate().expect("?x=?y unifies; rule is valid");
        let mut dict = Dict::new();
        let closure = doc.closure(&mut dict).expect("closure succeeds");
        assert!(
            has(&dict, &closure, "http://ex/alice", RDF_TYPE, "http://ex/SelfManaged"),
            "alice manages herself (same node) -> SelfManaged, no owl:sameAs needed (V2 fixed)"
        );
        assert!(
            !has(&dict, &closure, "http://ex/bob", RDF_TYPE, "http://ex/SelfManaged"),
            "bob's manager is carol (distinct node) -> NOT SelfManaged"
        );
    }

    /// V1 (over-derivation gone): an asserted `owl:sameAs` DATA triple between
    /// DISTINCT nodes must NOT satisfy `?x = ?y`. Equality is compile-time identity,
    /// not the `owl:sameAs` vocabulary. The same rule DOES fire on a genuine
    /// same-node pair, proving it is not vacuously false.
    #[test]
    fn body_equal_var_no_sameas_over_derivation() {
        let owl_same = "http://www.w3.org/2002/07/owl#sameAs";
        // Rule: ?x # SelfRel :- ?x rel ?y , ?x = ?y
        let mut doc = Document::new();
        // a rel b  (a and b are DISTINCT nodes)
        doc.push(Rule::fact(Atom::Frame {
            obj: iri("http://ex/a"),
            pred: iri("http://ex/rel"),
            val: iri("http://ex/b"),
        }));
        // a owl:sameAs b  (a vocabulary DATA triple — must NOT license RIF equality)
        doc.push(Rule::fact(Atom::Frame {
            obj: iri("http://ex/a"),
            pred: iri(owl_same),
            val: iri("http://ex/b"),
        }));
        // c rel c  (same node — SHOULD fire, so the rule is non-vacuous)
        doc.push(Rule::fact(Atom::Frame {
            obj: iri("http://ex/c"),
            pred: iri("http://ex/rel"),
            val: iri("http://ex/c"),
        }));
        doc.push(Rule::implies(
            vec![Atom::Member { obj: var("x"), class: iri("http://ex/SelfRel") }],
            vec![
                Atom::Frame { obj: var("x"), pred: iri("http://ex/rel"), val: var("y") },
                Atom::Equal { left: var("x"), right: var("y") },
            ],
        ));
        let mut dict = Dict::new();
        let closure = doc.closure(&mut dict).expect("closure succeeds");
        assert!(
            !has(&dict, &closure, "http://ex/a", RDF_TYPE, "http://ex/SelfRel"),
            "a rel b with an asserted a owl:sameAs b must NOT derive a # SelfRel (V1 fixed)"
        );
        assert!(
            has(&dict, &closure, "http://ex/c", RDF_TYPE, "http://ex/SelfRel"),
            "c rel c (same node) DOES derive c # SelfRel -> the rule is non-vacuous"
        );
    }

    /// `?v = <target>` substitutes the ground term for the variable throughout the
    /// rule; the rule then fires only where the substituted constant matches.
    #[test]
    fn body_equal_var_ground_substitution_end_to_end() {
        // Rule: ?x # Special :- ?x p ?v , ?v = <target>
        let mut doc = Document::new();
        doc.push(Rule::fact(Atom::Frame {
            obj: iri("http://ex/a"),
            pred: iri("http://ex/p"),
            val: iri("http://ex/target"),
        }));
        doc.push(Rule::fact(Atom::Frame {
            obj: iri("http://ex/b"),
            pred: iri("http://ex/p"),
            val: iri("http://ex/other"),
        }));
        doc.push(Rule::implies(
            vec![Atom::Member { obj: var("x"), class: iri("http://ex/Special") }],
            vec![
                Atom::Frame { obj: var("x"), pred: iri("http://ex/p"), val: var("v") },
                Atom::Equal { left: var("v"), right: iri("http://ex/target") },
            ],
        ));
        doc.validate().expect("?v=<target> substitutes; valid");
        let mut dict = Dict::new();
        let closure = doc.closure(&mut dict).expect("closure succeeds");
        assert!(
            has(&dict, &closure, "http://ex/a", RDF_TYPE, "http://ex/Special"),
            "a p target -> Special (substitution ?v:=target)"
        );
        assert!(
            !has(&dict, &closure, "http://ex/b", RDF_TYPE, "http://ex/Special"),
            "b p other -> NOT Special"
        );
    }

    /// A head variable bound SOLELY by `?x = <a>` is bound-by-substitution (contrast
    /// the `?x = ?x` sole-binder case, which is `UnboundHeadVar`): the rule collapses
    /// to the unconditional fact `<a> # C`, and NO `owl:sameAs` is ever emitted.
    #[test]
    fn body_equal_var_ground_binds_head_var() {
        let mut d = Document::new();
        d.push(Rule::implies(
            vec![Atom::Member { obj: var("x"), class: iri("http://ex/C") }],
            vec![Atom::Equal { left: var("x"), right: iri("http://ex/a") }],
        ));
        assert_eq!(d.validate(), Ok(()), "?x=<a> binds ?x by substitution -> valid");
        // to_n3 collapses the rule to a FACT (empty resolved body) and emits no sameAs.
        let src = d.to_n3_source().unwrap();
        assert!(!src.contains("=>"), "rule with only ?x=<a> collapses to a fact (no `=>`)");
        assert!(!src.contains("sameAs"), "no owl:sameAs is ever emitted");
        let mut dict = Dict::new();
        let closure = d.closure(&mut dict).expect("closure succeeds");
        assert!(
            has(&dict, &closure, "http://ex/a", RDF_TYPE, "http://ex/C"),
            "<a> # C is derived unconditionally (?x:=<a>)"
        );
    }

    /// Chained equalities `?x = ?y , ?y = <target>` collapse both variables to the
    /// ground term via fixpoint substitution.
    #[test]
    fn body_equal_chained_collapse_to_ground() {
        // Rule: ?a # Matched :- ?a p ?x , ?x = ?y , ?y = <target>
        let mut doc = Document::new();
        doc.push(Rule::fact(Atom::Frame {
            obj: iri("http://ex/s"),
            pred: iri("http://ex/p"),
            val: iri("http://ex/target"),
        }));
        doc.push(Rule::implies(
            vec![Atom::Member { obj: var("a"), class: iri("http://ex/Matched") }],
            vec![
                Atom::Frame { obj: var("a"), pred: iri("http://ex/p"), val: var("x") },
                Atom::Equal { left: var("x"), right: var("y") },
                Atom::Equal { left: var("y"), right: iri("http://ex/target") },
            ],
        ));
        doc.validate().expect("chained equalities resolve; valid");
        let mut dict = Dict::new();
        let closure = doc.closure(&mut dict).expect("closure succeeds");
        assert!(
            has(&dict, &closure, "http://ex/s", RDF_TYPE, "http://ex/Matched"),
            "s p target -> Matched (chained ?x=?y, ?y=target both become target)"
        );
    }

    /// A substitution can CREATE a ground identity: `?x = <a> , ?y = <a> , ?x = ?y`
    /// makes the last atom reduce to `<a> = <a>`, eliminated (re-run to fixpoint).
    #[test]
    fn body_equal_subst_creates_ground_identity() {
        // Rule: ?z # C :- ?z p ?x , ?x = <a> , ?y = <a> , ?x = ?y
        let mut doc = Document::new();
        doc.push(Rule::fact(Atom::Frame {
            obj: iri("http://ex/s"),
            pred: iri("http://ex/p"),
            val: iri("http://ex/a"),
        }));
        doc.push(Rule::implies(
            vec![Atom::Member { obj: var("z"), class: iri("http://ex/C") }],
            vec![
                Atom::Frame { obj: var("z"), pred: iri("http://ex/p"), val: var("x") },
                Atom::Equal { left: var("x"), right: iri("http://ex/a") },
                Atom::Equal { left: var("y"), right: iri("http://ex/a") },
                Atom::Equal { left: var("x"), right: var("y") },
            ],
        ));
        doc.validate().expect("substitution-created ground identity eliminated; valid");
        let mut dict = Dict::new();
        let closure = doc.closure(&mut dict).expect("closure succeeds");
        assert!(
            has(&dict, &closure, "http://ex/s", RDF_TYPE, "http://ex/C"),
            "s p a -> C (x=a, y=a make x=y collapse to a=a, eliminated)"
        );
    }

    /// The same with two constants: `?x = <a> , ?y = <b> , ?x = ?y` never holds.
    #[test]
    fn body_equal_subst_creates_distinct_ground() {
        let mut d = Document::new();
        d.push(Rule::implies(
            vec![Atom::Member { obj: iri("http://ex/s"), class: iri("http://ex/C") }],
            vec![
                Atom::Equal { left: var("x"), right: iri("http://ex/a") },
                Atom::Equal { left: var("y"), right: iri("http://ex/b") },
                Atom::Equal { left: var("x"), right: var("y") },
            ],
        ));
        assert_eq!(d.closure(&mut Dict::new()), Ok(Vec::new()));
        assert_eq!(d.to_n3_source(), Ok(String::new()));
    }

    /// Occurs-check: `?x = (?x)` (a variable equal to a list containing itself) is
    /// cyclic and is rejected fail-closed rather than looped.
    #[test]
    fn body_equal_occurs_check_fails_closed() {
        let mut d = Document::new();
        d.push(Rule::implies(
            vec![Atom::Member { obj: iri("http://ex/s"), class: iri("http://ex/C") }],
            vec![Atom::Equal { left: var("x"), right: Term::List(vec![var("x")]) }],
        ));
        assert!(d.validate().is_err(), "cyclic ?x = (?x) must fail closed (occurs-check)");
    }

    #[test]
    fn rif_error_displays() {
        let e = RifError::UnboundHeadVar { var: "y".to_string() };
        assert!(e.to_string().contains("range-restricted"));
        let e = RifError::Nonmonotonic { what: "Naf".to_string() };
        assert!(e.to_string().contains("monotone"));
        let e = RifError::BadBuiltinArity { op: Builtin::NumericAdd, got: 1, want: 3 };
        assert!(e.to_string().contains("argument"));
        let e = RifError::BuiltinInHead { op: Builtin::NumericLessThan };
        assert!(e.to_string().contains("body-only"));
        let e = RifError::UnboundBuiltinInput { var: "n".to_string() };
        assert!(e.to_string().contains("range-restricted"));
        let e = RifError::EqualInConclusion;
        assert!(
            e.to_string().contains("conclusion"),
            "EqualInConclusion display mentions conclusion"
        );
        let e = RifError::DistinctGroundEqual { left: "l".into(), right: "r".into() };
        assert!(e.to_string().contains("l = r cannot be decided"));
        let e = RifError::PredicateAsTerm { op: Builtin::NumericLessThan };
        assert!(e.to_string().contains("only functions have a value"));
        let e = RifError::RelationName { name: "n".into() };
        assert!(e.to_string().contains("neither an IRI nor a rif:local constant"));
        let e = RifError::ReservedIri { iri: "urn:sparq:rif:x".into() };
        assert!(e.to_string().contains("<urn:sparq:rif:x> is reserved"));
    }

    #[test]
    fn to_n3_source_emits_facts_and_rules() {
        let mut d = Document::new();
        d.push(Rule::fact(Atom::Member { obj: iri("http://ex/a"), class: iri("http://ex/C") }));
        d.push(Rule::implies(
            vec![Atom::Subclass { sub: var("c"), sup: iri("http://ex/Top") }],
            vec![Atom::Subclass { sub: var("c"), sup: iri("http://ex/Mid") }],
        ));
        let src = d.to_n3_source().unwrap();
        assert!(src.contains("=>"), "the rule lowers to an N3 implication");
        assert!(src.contains("rdf-syntax-ns#type"), "membership lowers to rdf:type");
        assert!(src.contains("subClassOf"), "subclass lowers to rdfs:subClassOf");
    }

    #[test]
    fn unimplemented_lists_naf_exclusion() {
        assert!(
            UNIMPLEMENTED.iter().any(|s| s.contains("Naf") && s.contains("monotone")),
            "the documented out-of-scope list names the NAF exclusion"
        );
    }
}
