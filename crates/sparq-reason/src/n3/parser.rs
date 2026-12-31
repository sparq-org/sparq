//! A focused Notation3 parser — the subset needed for rule reasoning (EYE-style).
//!
//! oxttl parses Turtle/N-Triples but NOT N3's rule/formula extensions, so we hand-roll a
//! recursive-descent parser over the common N3 surface:
//! - `@prefix`/`@base`, prefixed names, `<iri>`, `a` (= rdf:type)
//! - literals: `"s"`, `"s"^^<dt>`, `"s"@lang`, `"s"@lang--rtl`, integers, decimals, doubles, `true`/`false`
//! - `_:blank`, `?var` (universally-quantified N3 variables)
//! - `{ … }` formulae (graph terms), `( … )` collections (RDF lists)
//! - `<< s p o >>` / `<<( s p o )>>` RDF-star quoted-triple TERMS (nested,
//!   variables anywhere; both spellings are one [`Term::Triple`] value)
//! - predicate sugar `=>` (log:implies), `<=` (reverse implies), `=` (owl:sameAs),
//!   `is EXPR of` (inverse predicate) and `has EXPR`
//! - paths (`!`/`^`, also in predicate position), inverted predicates (`<-`),
//!   relative-IRI resolution against a document base (RFC 3986 incl. dot
//!   segments and query-only references), cwm's undeclared-`:`-prefix-as-`<#>`
//!   and well-known-prefix conventions
//! - `@forAll`/`@forSome` quantifiers (document and formula scope), `@keywords`
//!   (bare words as `:word`; the explicit `@a`/`@true`/`@false` forms),
//!   `[id :s …]` iriPropertyLists, zero-predicate statements, `{}` = `true`
//! - statement structure with `;` (predicate lists) and `,` (object lists)
//!
//! [`parse_turtle_with_base`] runs the same parser as STRICT W3C TURTLE:
//! every N3-only construct is rejected, statements must be `.`-terminated,
//! prefixes must be declared, and PN_LOCAL/LANGTAG/escape rules are enforced
//! (the TurtleTests suite passes 297/297 in this mode).

use sparq_core::dict::split_lang_dir;
use std::borrow::Cow;

use super::model::{Rule, Term};
use super::serialize::{
    formula_universal, local_name, CONCLUSION_UNIVERSAL, FORMULA_UNIVERSAL, PREMISE_BLANK_VAR, PREMISE_UNIVERSAL, UNIVERSAL_VAR,
};

pub const RDF_TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
pub const RDF_NIL: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#nil";
pub const RDF_FIRST: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#first";
pub const RDF_REST: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#rest";
pub const LOG_IMPLIES: &str = "http://www.w3.org/2000/10/swap/log#implies";
/// The modern N3 CG spelling; `<=` parses to this.
pub const LOG_IMPLIED_BY: &str = "http://www.w3.org/2000/10/swap/log#isImpliedBy";
/// cwm's historical spelling — accepted on input, normalized to [`LOG_IMPLIED_BY`].
pub const LOG_IMPLIED_BY_LEGACY: &str = "http://www.w3.org/2000/10/swap/log#impliedBy";
pub const OWL_SAME_AS: &str = "http://www.w3.org/2002/07/owl#sameAs";
pub const XSD_INTEGER: &str = "http://www.w3.org/2001/XMLSchema#integer";
pub const XSD_DECIMAL: &str = "http://www.w3.org/2001/XMLSchema#decimal";
pub const XSD_DOUBLE: &str = "http://www.w3.org/2001/XMLSchema#double";
pub const XSD_BOOLEAN: &str = "http://www.w3.org/2001/XMLSchema#boolean";
pub(super) const XSD_STRING: &str = "http://www.w3.org/2001/XMLSchema#string";
const RDF_LANG_STRING: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#langString";
const RDF_DIR_LANG_STRING: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#dirLangString";

/// The datatype of a literal with this language tag, which may end with a base direction
/// (`ar--rtl`), as in the dictionary.
pub(super) fn language_datatype(lang: &str) -> &'static str {
    match split_lang_dir(lang) {
        (_, Some(_)) => RDF_DIR_LANG_STRING,
        (_, None) => RDF_LANG_STRING,
    }
}

/// A parsed N3 document: ground/rule statements separated by the caller.
pub struct Parsed {
    /// Top-level ground triples (facts).
    pub facts: Vec<[Term; 3]>,
    /// `{ premise } => { conclusion }` forward rules.
    pub rules: Vec<Rule>,
    /// `{ conclusion } <= { premise }` BACKWARD rules — goal-directed, never fired forward.
    /// `{ conclusion } <= true.` is a backward rule with an empty (always-provable) premise.
    pub backward_rules: Vec<Rule>,
    /// The document's base IRI ("" when none) — log:parsedAsN3/log:semantics
    /// resolve relative IRIs against it.
    pub base: String,
}

pub fn parse(src: &str) -> Result<Parsed, String> {
    parse_with_base(src, "")
}

/// Parse `src` as STRICT TURTLE (the W3C Turtle grammar): every N3-only
/// construct — formulae, `?vars`, paths, `=>`/`<=`/`=`, `is…of`/`has`,
/// quantifiers, undeclared-prefix leniency — is a syntax error, and
/// statements must be `.`-terminated.
pub fn parse_turtle_with_base(src: &str, base: &str) -> Result<Parsed, String> {
    let mut p = Parser::new(src);
    p.base = base.to_string();
    p.strict = true;
    let stmts = p.document()?;
    Ok(Parsed { facts: stmts, rules: Vec::new(), backward_rules: Vec::new(), base: base.to_string() })
}

/// As [`parse`], but resolves relative IRIs (in IRIREFs and `@prefix`/`@base`
/// directives) against `base` — the document's own location, RFC 3986-style.
/// An empty `base` keeps relative IRIs as written (the historical behavior).
pub fn parse_with_base(src: &str, base: &str) -> Result<Parsed, String> {
    parse_with_base_checked(src, base).map_err(|e| match e {
        ParseFailure::Syntax(m) => m,
        ParseFailure::Resource(e) => e.message().to_string(),
    })
}

/// Why [`parse_with_base_checked`] failed.
pub(crate) enum ParseFailure {
    /// The text is not N3.
    Syntax(String),
    /// A parser limit (nesting depth, [`super::bounded::enter_nesting`]): a resource
    /// limit, not a syntax error.
    Resource(super::bounded::LimitError),
}

/// As [`parse_with_base`], telling a syntax error from the nesting limit.
pub(crate) fn parse_with_base_checked(src: &str, base: &str) -> Result<Parsed, ParseFailure> {
    parse_with_extra_checked(src, base, std::iter::empty())
}

/// As [`parse_with_base_checked`], with `extra` statements appended AS TERMS after the
/// document's own — classified (facts / forward rules / backward rules) and
/// premise-blank-rewritten exactly as if they had been written at the end of `src`, but
/// never put through text.
///
/// This is the lossless path for a caller that holds parsed terms and must reason over
/// them again with a rules document (the incremental N3 fallback and its `why`): a term
/// carrying an `@forAll` universal (`?__ua.<iri>`) has no surface spelling that re-parses
/// to the same variable, so a serialize-then-parse round trip would rename it — and a
/// rename can merge it with another variable (GH #6701 review).
pub(crate) fn parse_with_extra_checked(
    src: &str,
    base: &str,
    extra: impl IntoIterator<Item = [Term; 3]>,
) -> Result<Parsed, ParseFailure> {
    parse_charged_checked(src, base, extra, None)
}

/// As [`parse_with_extra_checked`]; with `allowance`, every byte the parse keeps is charged
/// against `allowance` BEFORE it is allocated, and the parse stops
/// ([`ParseFailure::Resource`]) once the next allocation would pass it
/// ([`super::bounded::charge_parse`]). All of it goes through one choke point,
/// [`Parser::charge`]:
/// * every string a term or a directive keeps: a decoded literal (charged as it grows), an
///   expanded prefixed name, a resolved IRI (its bound, settled once resolved), a name, a
///   number, a fresh blank, a fixed IRI (`a`, `=>`, a datatype), a prefix, a base and a
///   quantified name;
/// * a fixed [`super::bounded::TERM_NODE_BYTES`] for each term node, once, where it is built;
/// * a copy of a term ([`super::bounded::term_bytes`], a formula's full contents included)
///   before it is made: the subject or predicate shared by a `;` / `,` list (the first
///   statement takes the term itself), the node a property list names, a path step's
///   variable, a quantified term, and a rule's renamed premise blanks.
///
/// Also charged: the initial `base` (before it is copied), each directive's map entry and
/// each open formula's quantifier scope, the table of a rule's premise blanks, the table of
/// the document's own labels that a generated one could equal, and the labels in use under
/// `@forSome`.
///
/// A parse whose result is its only use of a term is charged exactly the result's
/// [`super::bounded::term_bytes`] (plus its base and directives). Not charged: the scratch
/// buffer one token is read into before it is resolved or expanded, and an error message
/// that quotes a token (each bounded by the length of the source token, and dropped); the
/// spare capacity of a string, vector or map; the parser's fixed-size state; and `extra`.
pub(crate) fn parse_charged_checked(
    src: &str,
    base: &str,
    extra: impl IntoIterator<Item = [Term; 3]>,
    allowance: Option<usize>,
) -> Result<Parsed, ParseFailure> {
    parse_charged(src, base, extra, allowance, false, false)
}

/// As [`parse_with_extra_checked`], with `facts` IN PLACE OF the document's own facts:
/// the document contributes only its rules. For a caller that already holds the
/// document's facts among `facts` (the incremental N3 graph's base, which a `delete`
/// may have shrunk), so a fact it deleted does not come back from the source text.
pub(crate) fn parse_rules_with_facts_checked(
    src: &str,
    base: &str,
    facts: impl IntoIterator<Item = [Term; 3]>,
) -> Result<Parsed, ParseFailure> {
    parse_charged(src, base, facts, None, false, true)
}

/// As [`parse_charged_checked`], for a document that becomes a QUOTED FORMULA
/// (`log:parsedAsN3`, `log:semantics`): its top level is that formula, so a top-level
/// `@forAll` binds in it exactly as `{ @forAll … }` written inline does (GH #6754) — each
/// mention reads as [`FORMULA_UNIVERSAL`] named for its depth below the document, never as
/// a document-level [`UNIVERSAL_VAR`]. The parsed formula is then the same term as its
/// inline spelling, and an executable clause holding it is checked like one.
pub(crate) fn parse_quoted_charged_checked(
    src: &str,
    base: &str,
    allowance: Option<usize>,
) -> Result<Parsed, ParseFailure> {
    parse_charged(src, base, std::iter::empty(), allowance, true, false)
}

fn parse_charged(
    src: &str,
    base: &str,
    extra: impl IntoIterator<Item = [Term; 3]>,
    allowance: Option<usize>,
    quoted: bool,
    replace_facts: bool,
) -> Result<Parsed, ParseFailure> {
    let mut p = Parser::new(src);
    p.left = allowance;
    p.allowance = allowance.unwrap_or(0);
    let frame = std::mem::size_of::<std::collections::HashMap<String, Term>>();
    let r = p.new_string(&[base]).and_then(|b| {
        p.base = b;
        if quoted {
            // The document's own quantifier scope is a formula's: charged like one, and
            // given back once the parse is done.
            p.charge(frame)?;
            p.open_scope();
        }
        let parsed = parse_document(&mut p, base, extra, replace_facts);
        if quoted {
            p.close_scope();
            p.release(frame);
        }
        parsed
    });
    r.map_err(|m| match p.stopped.take() {
        Some(e) => ParseFailure::Resource(e),
        None => ParseFailure::Syntax(m),
    })
}

/// `replace_facts`: the document's own facts are dropped (its rules are kept) and `extra`
/// stands in for them ([`parse_rules_with_facts_checked`]).
fn parse_document(
    p: &mut Parser<'_>,
    base: &str,
    extra: impl IntoIterator<Item = [Term; 3]>,
    replace_facts: bool,
) -> Result<Parsed, String> {
    let facts = p.document()?;
    classify(p, base, facts, extra, replace_facts)
}

/// The document's statements `facts` split into facts, forward rules and backward rules.
pub(super) fn classify(
    p: &mut Parser<'_>,
    base: &str,
    mut facts: Vec<[Term; 3]>,
    extra: impl IntoIterator<Item = [Term; 3]>,
    replace_facts: bool,
) -> Result<Parsed, String> {
    // The document's own statements come first; with `replace_facts`, those left facts
    // once the rules are taken out are dropped.
    let own = if replace_facts { facts.len() } else { 0 };
    let mut at = 0usize;
    facts.extend(extra);
    let mut rules = Vec::new();
    let mut backward_rules = Vec::new();
    // A rule statement leaves the facts; its formulas MOVE into the rule (a charged parse
    // charged them once, as they were built).
    let take = |t: &mut Term| match t {
        Term::Formula(ts) => std::mem::take(ts),
        _ => Vec::new(),
    };
    // The boolean, however it is written; the string "true" is no formula.
    let is_true = |t: &Term| matches!(t, Term::Lit(v, dt, None) if v == "true" && dt == XSD_BOOLEAN);
    // rules written with the legacy `log:impliedBy`, which a re-encoding spells
    // `log:isImpliedBy` (`reencode_statements`)
    let mut legacy = 0usize;
    facts.retain_mut(|[s, pred, o]| {
        let own_fact = at < own;
        at += 1;
        let Term::Iri(i) = &*pred else {
            return !own_fact;
        };
        let implies = i == LOG_IMPLIES;
        let implied_by = i == LOG_IMPLIED_BY || i == LOG_IMPLIED_BY_LEGACY;
        match (&*s, &*o) {
            // { premise } => { conclusion }
            (Term::Formula(_), Term::Formula(_)) if implies => {
                rules.push(Rule { premise: take(s), conclusion: take(o) });
            }
            // { conclusion } <= { premise } — a backward rule. EYE never fires these
            // forward: they are tried goal-directed when a forward-rule premise (or an
            // EYE-style query rule `{goal} => {goal}`) needs an atom they can conclude.
            // Verified against eyereasoner/eye reasoning/backward: the premise is often a
            // pure builtin over the goal's bindings, which can ONLY be evaluated once the
            // goal instantiates the variables — a forward reversal would derive nothing.
            (Term::Formula(_), Term::Formula(_)) if implied_by => {
                backward_rules.push(Rule { premise: take(o), conclusion: take(s) });
                legacy += usize::from(i == LOG_IMPLIED_BY_LEGACY);
            }
            // `{} => { conclusion }` — `{}` IS the literal true (N3 CG), an
            // always-true premise: fires unconditionally.
            (l, Term::Formula(_)) if implies && is_true(l) => {
                rules.push(Rule { premise: Vec::new(), conclusion: take(o) });
            }
            // { conclusion } <= true. — an always-provable backward fact schema (EYE's
            // idiom for backward base cases).
            (Term::Formula(_), l) if implied_by && is_true(l) => {
                backward_rules.push(Rule { premise: Vec::new(), conclusion: take(s) });
                legacy += usize::from(i == LOG_IMPLIED_BY_LEGACY);
            }
            _ => return !own_fact,
        }
        false
    });
    // N3 semantics: a blank node inside a rule is an EXISTENTIAL — in the
    // premise it matches anything (like a variable), and a premise-bound
    // label shared with the conclusion carries its binding (the cwm/EYE
    // `[is :p of :x]`-in-premise idiom). Rewrite rule-scoped premise blanks
    // to fresh per-rule variables so the matcher treats them so. Blanks
    // INSIDE quoted `{ … }` formulae are NOT rewritten — a quoted graph's
    // existentials belong to that graph (log:includes scoping needs them as
    // graph-local terms, not rule variables); blanks appearing ONLY in a
    // conclusion also stay blanks (instantiated fresh per firing).
    //
    // The generated name is UNFORGEABLE in source, which is what lets
    // [`super::serialize::write_rule`] undo the rewrite from the name alone:
    // `read_name` never accepts a `.`, so no `?…` a document can write is ever
    // spelled `__bn.<i>.<label>` — whereas an underscore form like `__bn0_x` IS
    // a legal source variable and would make the reverse mapping a guess. Both halves are
    // pinned by
    // `tests/n3_pass_all.rs::a_source_variable_spelled_like_the_rewrite_stays_a_variable`.
    for (ri, r) in rules.iter_mut().chain(backward_rules.iter_mut()).enumerate() {
        let Rule { premise, conclusion } = r;
        // Every blank `rewrite_terms` reaches in the premise is a premise blank (the two
        // walk the same terms), so the premise renames all of them; the conclusion renames
        // those whose label is one.
        let mut occurrences = 0usize;
        each_blank(premise, &mut |_| occurrences += 1);
        if occurrences == 0 {
            continue;
        }
        let renamed = |l: &str| PREMISE_BLANK_VAR.len() + decimal_digits(ri) + 1 + l.len();
        // The set borrows the premise's labels; its table, and the new names, are charged
        // before they are allocated (the old names are dropped).
        let table = label_table_bytes(occurrences);
        p.charge(table)?;
        let mut premise_blanks: std::collections::HashSet<&str> =
            std::collections::HashSet::with_capacity(occurrences);
        each_blank(premise, &mut |l| {
            premise_blanks.insert(l);
        });
        if p.left.is_some() {
            let mut grown = 0usize;
            each_blank(premise, &mut |l| grown = grown.saturating_add(renamed(l)));
            each_blank(conclusion, &mut |l| {
                if premise_blanks.contains(l) {
                    grown = grown.saturating_add(renamed(l));
                }
            });
            p.charge(grown)?;
        }
        let rename = |t: &mut Term| {
            if let Term::Blank(l) = t {
                *t = Term::Var(format!("{}{}.{}", PREMISE_BLANK_VAR, ri, l));
            }
        };
        rewrite_terms(conclusion, false, &|t: &mut Term| {
            if matches!(t, Term::Blank(l) if premise_blanks.contains(l.as_str())) {
                rename(t);
            }
        });
        drop(premise_blanks);
        p.release(table);
        rewrite_terms(premise, false, &rename);
    }
    p.charge(legacy.saturating_mul(LOG_IMPLIED_BY.len() - LOG_IMPLIED_BY_LEGACY.len()))?;
    p.charge(base.len())?;
    // Scoping only renames `__uf.<n>.<iri>` to the shorter `__up.<iri>` / `__uc.<iri>`, so it
    // needs no charge.
    rules.iter_mut().chain(backward_rules.iter_mut()).for_each(scope_rule);
    Ok(Parsed { facts, rules, backward_rules, base: base.to_string() })
}

/// Rewrite every formula-level universal of `stmts` (the content of one formula) that the
/// formula ITSELF declares — a mention whose de Bruijn distance equals its depth below
/// `stmts` — to the depth-free name `prefix + iri`. Universals of inner formulae are left
/// as they are.
pub(super) fn own_universals_to(stmts: &mut [[Term; 3]], prefix: &str) {
    fn go(t: &mut Term, depth: usize, prefix: &str) {
        match t {
            Term::Var(v) => {
                if let Some((n, iri)) = formula_universal(v) {
                    if n == depth {
                        *t = Term::Var(format!("{prefix}{iri}"));
                    }
                }
            }
            Term::Formula(ts) => ts.iter_mut().flatten().for_each(|m| go(m, depth + 1, prefix)),
            Term::List(ms) => ms.iter_mut().for_each(|m| go(m, depth, prefix)),
            Term::Triple(tr) => tr.iter_mut().for_each(|m| go(m, depth, prefix)),
            _ => {}
        }
    }
    stmts.iter_mut().flatten().for_each(|t| go(t, 0, prefix));
}

/// The inverse of [`own_universals_to`]: every `prefix + iri` variable in `stmts` becomes
/// the formula-level universal `stmts`' formula declares, named for its depth.
pub(super) fn own_universals_from(stmts: &mut [[Term; 3]], prefix: &str) {
    fn go(t: &mut Term, depth: usize, prefix: &str) {
        match t {
            Term::Var(v) => {
                if let Some(iri) = v.strip_prefix(prefix) {
                    *t = Term::Var(format!("{FORMULA_UNIVERSAL}{depth}.{iri}"));
                }
            }
            Term::Formula(ts) => ts.iter_mut().flatten().for_each(|m| go(m, depth + 1, prefix)),
            Term::List(ms) => ms.iter_mut().for_each(|m| go(m, depth, prefix)),
            Term::Triple(tr) => tr.iter_mut().for_each(|m| go(m, depth, prefix)),
            _ => {}
        }
    }
    stmts.iter_mut().flatten().for_each(|t| go(t, 0, prefix));
}

/// Give a rule's two sides their own universals (GH #6754): the premise's become the rule's
/// local binders ([`PREMISE_UNIVERSAL`]) and the conclusion's become
/// [`CONCLUSION_UNIVERSAL`]. Every other formula-level universal stays a quoted formula's
/// own, which the engine matches only by identity and never substitutes.
pub(super) fn scope_rule(r: &mut Rule) {
    own_universals_to(&mut r.premise, PREMISE_UNIVERSAL);
    own_universals_to(&mut r.conclusion, CONCLUSION_UNIVERSAL);
}

/// [`scope_rule`] undone: the rule's two sides as the formulae the source wrote.
pub(super) fn unscope_rule(r: &Rule) -> Rule {
    let mut r = r.clone();
    own_universals_from(&mut r.premise, PREMISE_UNIVERSAL);
    own_universals_from(&mut r.conclusion, CONCLUSION_UNIVERSAL);
    r
}

/// The prefixes cwm resolves without declaration (its reference outputs rely
/// on them).
fn well_known_prefix(pfx: &str) -> Option<&'static str> {
    Some(match pfx {
        "rdf" => "http://www.w3.org/1999/02/22-rdf-syntax-ns#",
        "rdfs" => "http://www.w3.org/2000/01/rdf-schema#",
        "owl" => "http://www.w3.org/2002/07/owl#",
        "xsd" => "http://www.w3.org/2001/XMLSchema#",
        "log" => "http://www.w3.org/2000/10/swap/log#",
        "math" => "http://www.w3.org/2000/10/swap/math#",
        "string" => "http://www.w3.org/2000/10/swap/string#",
        "list" => "http://www.w3.org/2000/10/swap/list#",
        "time" => "http://www.w3.org/2000/10/swap/time#",
        _ => return None,
    })
}

/// Call `f` on the label of each blank in `stmts` that [`rewrite_terms`] (not into
/// formulae) reaches: lists and quoted triples are walked, quoted formulae are not.
fn each_blank<'a>(stmts: &'a [[Term; 3]], f: &mut impl FnMut(&'a str)) {
    for t in stmts.iter().flatten() {
        each_blank_term(t, f);
    }
}

fn each_blank_term<'a>(t: &'a Term, f: &mut impl FnMut(&'a str)) {
    match t {
        Term::Blank(l) => f(l),
        Term::List(ms) => ms.iter().for_each(|m| each_blank_term(m, f)),
        // Quoted triples are TRANSPARENT structure (like lists): a premise
        // blank inside `<< … >>` is a rule-scoped existential and becomes a
        // matching variable.
        Term::Triple(t) => t.iter().for_each(|m| each_blank_term(m, f)),
        _ => {}
    }
}

/// An upper bound on the bytes of a hash set of `n` borrowed labels: its buckets (a power
/// of two at least 8/7 of `n`, and at least 4) of one `&str` and one control byte each.
fn label_table_bytes(n: usize) -> usize {
    let buckets = n.saturating_mul(8).div_euclid(7).saturating_add(1).next_power_of_two().max(4);
    buckets.saturating_mul(std::mem::size_of::<&str>() + 1).saturating_add(16)
}

fn rewrite_terms(stmts: &mut [[Term; 3]], into_formulae: bool, f: &impl Fn(&mut Term)) {
    for row in stmts.iter_mut() {
        for t in row.iter_mut() {
            rewrite_term(t, into_formulae, f);
        }
    }
}

fn rewrite_term(t: &mut Term, into_formulae: bool, f: &impl Fn(&mut Term)) {
    match t {
        Term::Formula(inner) => {
            if into_formulae {
                rewrite_terms(inner, into_formulae, f);
            }
        }
        Term::List(ms) => {
            for m in ms.iter_mut() {
                rewrite_term(m, into_formulae, f);
            }
        }
        Term::Triple(tr) => {
            for m in tr.iter_mut() {
                rewrite_term(m, into_formulae, f);
            }
        }
        _ => f(t),
    }
}

/// What the labels of the blank nodes start with that the parser generates: for `[ … ]`,
/// for a step of a path, and for an IRI under `@forSome`. A label that the document writes
/// itself is never generated ([`Parser::written_labels`]).
const BLANK_LABEL: &str = "_b";
const PATH_LABEL: &str = "__path";
const EXISTENTIAL_LABEL: &str = "__ex_";

pub(super) struct Parser<'a> {
    // Keep the validated text for slicing spans and the byte view for scanning.
    source: &'a str,
    s: &'a [u8],
    i: usize,
    pub(super) base: String,
    // Prefix names are unescaped spans of the source. Resolve the first
    // directly and use the table only for additional declarations.
    first_prefix: Option<(&'a str, String)>,
    prefixes: std::collections::HashMap<&'a str, String>,
    /// `@forAll`/`@forSome` quantifier scopes (document level at index 0, one
    /// frame per open formula): resolved IRI → the Var/Blank it stands for.
    quants: Vec<std::collections::HashMap<String, Term>>,
    /// STRICT TURTLE mode: reject every N3-only construct (formulae,
    /// variables, paths, rule arrows, quantifiers, undeclared prefixes) and
    /// require `.`-terminated statements — the W3C Turtle grammar.
    strict: bool,
    /// `@keywords` (cwm): when declared, BARE words read as `:word` in the
    /// default prefix unless listed as keywords.
    keywords: Option<std::collections::HashSet<String>>,
    bnode: usize,
    pathvar: usize,
    /// The document's own labels that a generated one could equal, once one is generated.
    written: Option<std::collections::HashSet<&'a str>>,
    /// The labels given to IRIs under `@forSome`.
    existentials: std::collections::HashSet<String>,
    /// The number that the last of them with a number has.
    exnumber: usize,
    /// Current `{`/`(`/`[` nesting depth — bounded so pathological inputs
    /// produce a parse ERROR instead of exhausting the stack (the recursive-
    /// descent parser recurses per nesting level).
    depth: usize,
    /// The limit the parse stopped on, if it did ([`ParseFailure::Resource`]).
    stopped: Option<super::bounded::LimitError>,
    /// The bytes a charged parse may still allocate ([`parse_charged_checked`]); `None`
    /// for an uncharged parse.
    left: Option<usize>,
    /// A charged parse's whole allowance, which a release never raises `left` past.
    allowance: usize,
    #[cfg(test)]
    plain_terms: usize,
    #[cfg(test)]
    plain_statements: usize,
}

/// A term every statement of a `;` / `,` list shares ([`Parser::share`]).
enum Shared {
    /// Not yet in a statement.
    Owned(Term),
    /// In statement `.0` of the list's output, at position `.1`.
    At((usize, usize)),
}

impl<'a> Parser<'a> {
    pub(super) fn new(src: &'a str) -> Parser<'a> {
        Parser {
            source: src,
            s: src.as_bytes(),
            i: 0,
            base: String::new(),
            first_prefix: None,
            prefixes: Default::default(),
            quants: vec![Default::default()],
            strict: false,
            keywords: None,
            bnode: 0,
            pathvar: 0,
            written: None,
            existentials: std::collections::HashSet::new(),
            exnumber: 1,
            depth: 0,
            stopped: None,
            left: None,
            allowance: 0,
            #[cfg(test)]
            plain_terms: 0,
            #[cfg(test)]
            plain_statements: 0,
        }
    }

    // ---- the charge (parse_charged_checked) -----------------------------------
    // Every allocation a charged parse keeps goes through `charge`, before it is made.

    /// Charge `bytes` that are about to be allocated to a charged parse's allowance; an
    /// uncharged parse is not charged. Past the allowance the parse stops: the limit is
    /// recorded ([`ParseFailure::Resource`]) and the error unwinds it.
    fn charge(&mut self, bytes: usize) -> Result<(), String> {
        let Some(left) = self.left else {
            return Ok(());
        };
        match super::bounded::charge_parse(left, bytes) {
            Ok(left) => {
                self.left = Some(left);
                Ok(())
            }
            Err(e) => {
                let message = e.message().to_string();
                self.stopped = Some(e);
                Err(message)
            }
        }
    }

    /// Give back `bytes` charged for an allocation that has been dropped (or that came out
    /// smaller than charged).
    fn release(&mut self, bytes: usize) {
        if let Some(left) = &mut self.left {
            *left = left.saturating_add(bytes).min(self.allowance);
        }
    }

    /// Give back a dropped term's [`super::bounded::term_bytes`].
    fn release_term(&mut self, t: &Term) {
        if self.left.is_some() {
            self.release(super::bounded::term_bytes(t));
        }
    }

    /// `parts` joined into a new string, charged before it is allocated.
    fn new_string(&mut self, parts: &[&str]) -> Result<String, String> {
        let n = parts.iter().map(|p| p.len()).fold(0usize, usize::saturating_add);
        self.charge(n)?;
        let mut out = String::with_capacity(n);
        for p in parts {
            out.push_str(p);
        }
        Ok(out)
    }

    /// Append `piece` to `buf`, a string a term keeps, charged before it grows.
    fn append(&mut self, buf: &mut String, piece: &str) -> Result<(), String> {
        self.charge(piece.len())?;
        buf.push_str(piece);
        Ok(())
    }

    /// Append `c` to `buf` (as [`Parser::append`]).
    fn append_char(&mut self, buf: &mut String, c: char) -> Result<(), String> {
        self.charge(c.len_utf8())?;
        buf.push(c);
        Ok(())
    }

    /// `t`, a term node whose strings are already charged, with its node charged.
    fn node(&mut self, t: Term) -> Result<Term, String> {
        self.charge(super::bounded::TERM_NODE_BYTES)?;
        Ok(t)
    }

    /// An IRI term for the fixed `iri`.
    fn fixed_iri(&mut self, iri: &str) -> Result<Term, String> {
        let iri = self.new_string(&[iri])?;
        self.node(Term::Iri(iri))
    }

    /// A literal of the fixed lexical form `lex` and datatype `dt`.
    fn fixed_lit(&mut self, lex: &str, dt: &str) -> Result<Term, String> {
        let lex = self.new_string(&[lex])?;
        let dt = self.new_string(&[dt])?;
        self.node(Term::Lit(lex, dt, None))
    }

    /// A copy of `t`, its full [`super::bounded::term_bytes`] (a formula's contents
    /// included) charged before it is made.
    fn copy(&mut self, t: &Term) -> Result<Term, String> {
        if self.left.is_some() {
            self.charge(super::bounded::term_bytes(t))?;
        }
        Ok(t.clone())
    }

    /// `iri` resolved against the base, charged: its bound before it is resolved, settled
    /// to its length after.
    pub(super) fn resolved(&mut self, iri: &str) -> Result<String, String> {
        let bound = if self.base.is_empty() || has_scheme(iri) {
            iri.len()
        } else {
            // RFC 3986 §5.2: the base's scheme, authority and path up to its last `/`, a
            // `/` for an empty path, then the reference; removing dot segments only shortens.
            self.base.len().saturating_add(iri.len()).saturating_add(1)
        };
        self.charge(bound)?;
        let out = resolve_iri(&self.base, iri);
        if out.len() > bound {
            self.charge(out.len() - bound)?;
        } else {
            self.release(bound - out.len());
        }
        Ok(out)
    }

    /// A shared term (a list's subject or predicate) for its next statement, at `at`: the
    /// term itself the first time, then a charged copy of the first statement's.
    fn share(&mut self, held: &mut Shared, out: &[[Term; 3]], at: (usize, usize)) -> Result<Term, String> {
        match std::mem::replace(held, Shared::At(at)) {
            Shared::Owned(t) => Ok(t),
            Shared::At(first) => {
                *held = Shared::At(first);
                self.copy(&out[first.0][first.1])
            }
        }
    }

    // ---- lexing helpers ------------------------------------------------------
    fn ws(&mut self) {
        loop {
            while self.i < self.s.len() && is_ws_byte(self.s[self.i]) {
                self.i += 1;
            }
            if self.i < self.s.len() && self.s[self.i] == b'#' {
                while self.i < self.s.len() && !matches!(self.s[self.i], b'\n' | b'\r') {
                    self.i += 1;
                }
            } else {
                break;
            }
        }
    }
    fn peek(&self) -> Option<u8> {
        self.s.get(self.i).copied()
    }
    // Probe the current byte. The enclosing production skips whitespace and
    // comments once before testing alternatives at the same token boundary.
    fn eat(&mut self, b: u8) -> bool {
        if self.peek() == Some(b) {
            self.i += 1;
            true
        } else {
            false
        }
    }
    /// Is the byte at `at` the dot that ends a statement, and not the start of a number
    /// such as `.5`, the longer token?
    fn dot_at(&self, at: usize) -> bool {
        self.s.get(at) == Some(&b'.') && !self.s.get(at + 1).is_some_and(u8::is_ascii_digit)
    }
    fn eat_dot(&mut self) -> bool {
        let dot = self.dot_at(self.i);
        self.i += usize::from(dot);
        dot
    }
    fn starts_with(&self, kw: &str) -> bool {
        self.s[self.i..].starts_with(kw.as_bytes())
    }
    /// Case-insensitive keyword test (the SPARQL-style `PREFIX`/`BASE`
    /// directives are case-insensitive in Turtle), as a WHOLE token.
    fn starts_with_ci(&self, kw: &str) -> bool {
        let end = self.i + kw.len();
        if end > self.s.len() {
            return false;
        }
        self.s[self.i..end].eq_ignore_ascii_case(kw.as_bytes())
            && self.word_ends(end)
    }

    // ---- top level -----------------------------------------------------------
    fn document(&mut self) -> Result<Vec<[Term; 3]>, String> {
        let mut out = Vec::new();
        loop {
            self.ws();
            if self.i >= self.s.len() {
                break;
            }
            if self.starts_with("@prefix") || self.starts_with_ci("PREFIX") {
                self.directive_prefix()?;
            } else if self.starts_with("@base") || self.starts_with_ci("BASE") {
                self.directive_base()?;
            } else if self.starts_with("@forAll") || self.starts_with("@forSome") {
                if self.strict {
                    return Err("quantifiers are not Turtle".into());
                }
                self.directive_quantifier()?;
            } else if self.starts_with("@keywords") {
                if self.strict {
                    return Err("@keywords is not Turtle".into());
                }
                self.directive_keywords()?;
            } else if let Some(triple) = self.plain_statement() {
                #[cfg(test)]
                {
                    self.plain_statements += 1;
                }
                out.push(triple);
            } else {
                self.statement(&mut out)?;
            }
        }
        Ok(out)
    }

    /// `@forAll t1, t2 .` / `@forSome t1, t2 .` — declare quantified terms for
    /// the CURRENT scope (document, or the innermost open formula). Each
    /// declared IRI thereafter reads as a variable (forAll) or an existential
    /// blank (forSome) within that scope. Names derive from the IRI so the
    /// same declaration in two documents (action vs reference) compares equal.
    ///
    /// A DOCUMENT-level `@forAll` of an IRI reads as `__ua.<iri>`. A FORMULA-level one binds
    /// only in its formula (GH #6754): each mention reads as `__uf.<n>.<iri>`
    /// ([`FORMULA_UNIVERSAL`]), `n` counting the formula boundaries up to the declaring
    /// formula, so sibling formulae, a nested re-declaration and a rule's two sides never
    /// share one, while copies of one closed formula stay equal terms.
    fn directive_quantifier(&mut self) -> Result<(), String> {
        let universal = self.starts_with("@forAll");
        self.i += if universal { 7 } else { 8 };
        loop {
            self.ws();
            let iri = match self.peek() {
                Some(b'<') => self.read_iriref()?,
                _ => self.read_prefixed_name()?,
            };
            self.quantify(universal, iri)?;
            self.ws();
            if !self.eat(b',') {
                break;
            }
        }
        self.eat_dot();
        Ok(())
    }

    /// Declare `iri` universal or existential in the innermost open scope.
    pub(super) fn quantify(&mut self, universal: bool, iri: String) -> Result<(), String> {
        // A universal is keyed by its FULL IRI under an unforgeable prefix (GH #5391):
        // two `@forAll` IRIs sharing a local name stay two variables, and no source
        // quickvar can spell it (a `.` cannot occur in a VARNAME), so none can collide
        // with or capture it. A formula-level one is named per mention ([`Self::quantified`]).
        let term = if universal && self.quants.len() > 1 {
            let name = self.new_string(&[FORMULA_UNIVERSAL])?;
            self.node(Term::Var(name))?
        } else if universal {
            let name = self.new_string(&[UNIVERSAL_VAR, &iri])?;
            self.node(Term::Var(name))?
        } else {
            if matches!(self.quants.last().and_then(|scope| scope.get(&iri)), Some(Term::Blank(_))) {
                return Ok(()); // declared twice in one scope
            }
            let name = self.existential_label(&iri)?;
            self.node(Term::Blank(name))?
        };
        self.charge(std::mem::size_of::<(String, Term)>())?; // the map entry
        self.quants.last_mut().expect("scope stack").insert(iri, term);
        Ok(())
    }

    /// A label for `iri` under `@forSome`. It is made of the local name, so that the same
    /// declaration in two documents gives the same label. If another declaration already
    /// has that label, or the document writes it, a number follows: `@forSome` in another
    /// formula, or of another IRI with the same local name, declares another node.
    fn existential_label(&mut self, iri: &str) -> Result<String, String> {
        let local = local_name(iri);
        self.written_labels()?;
        let mut name = self.new_string(&[EXISTENTIAL_LABEL, &local])?;
        while self.existentials.contains(&name) || self.written.as_ref().is_some_and(|w| w.contains(name.as_str())) {
            // `local` has no dot, so this never is the first label of another name.
            self.exnumber += 1;
            self.release(name.len());
            name = self.new_string(&[EXISTENTIAL_LABEL, &local, ".", &self.exnumber.to_string()])?;
        }
        self.charge(std::mem::size_of::<String>() + name.len())?;
        self.existentials.insert(name.clone());
        Ok(name)
    }

    /// A charged copy of the quantified stand-in for `iri`, innermost scope first. A
    /// formula-level universal (its frame holds the bare [`FORMULA_UNIVERSAL`] marker) is
    /// named by its de Bruijn distance from this mention to the declaring formula. The
    /// copy is sized from the borrowed frame entry and charged before it is built.
    fn quantified(&mut self, iri: &str) -> Result<Option<Term>, String> {
        let top = self.quants.len() - 1;
        let Some((k, stand_in)) =
            self.quants.iter().enumerate().rev().find_map(|(k, frame)| frame.get(iri).map(|t| (k, t)))
        else {
            return Ok(None);
        };
        if matches!(stand_in, Term::Var(v) if v == FORMULA_UNIVERSAL) {
            let n = top - k;
            self.charge(formula_universal_bytes(n, iri))?;
            return Ok(Some(Term::Var(format!("{FORMULA_UNIVERSAL}{n}.{iri}"))));
        }
        let bytes = super::bounded::term_bytes(stand_in);
        self.charge(bytes)?;
        Ok(self.quants[k].get(iri).cloned())
    }

    /// The term the IRI `iri` (charged) reads as: its quantified stand-in, the empty list
    /// for `rdf:nil`, or the IRI.
    pub(super) fn iri_term(&mut self, iri: String) -> Result<Term, String> {
        if let Some(q) = self.quantified(&iri)? {
            self.release(iri.len());
            return Ok(q);
        }
        let term = iri_or_nil(iri);
        if matches!(term, Term::List(_)) {
            self.release(RDF_NIL.len());
        }
        self.node(term)
    }

    fn directive_prefix(&mut self) -> Result<(), String> {
        let at_form = self.starts_with("@prefix");
        self.i += if at_form { 7 } else { 6 };
        self.ws();
        let pfx = self.read_pname_prefix()?;
        self.ws();
        let iri = self.read_iriref()?;
        // Preserve the per-declaration charge for both storage locations,
        // including redeclarations, even though the key now borrows its text.
        self.charge(std::mem::size_of::<(String, String)>())?;
        match &mut self.first_prefix {
            None => self.first_prefix = Some((pfx, iri)),
            Some((name, ns)) if *name == pfx => *ns = iri,
            Some(_) => {
                self.prefixes.insert(pfx, iri);
            }
        }
        self.ws();
        let dotted = self.eat_dot();
        if self.strict && at_form != dotted {
            return Err("'@prefix' needs a final '.'; SPARQL-style PREFIX must not have one".into());
        }
        Ok(())
    }
    fn directive_base(&mut self) -> Result<(), String> {
        let at_form = self.starts_with("@base");
        self.i += if at_form { 5 } else { 4 };
        self.ws();
        // read_iriref already resolves the new base against the current one.
        self.base = self.read_iriref()?;
        self.ws();
        let dotted = self.eat_dot();
        if self.strict && at_form != dotted {
            return Err("'@base' needs a final '.'; SPARQL-style BASE must not have one".into());
        }
        Ok(())
    }

    /// `@keywords a, is, of.` (cwm) — thereafter BARE words are `:word` names
    /// unless they appear in the declared keyword list.
    fn directive_keywords(&mut self) -> Result<(), String> {
        self.i += 9;
        let mut kws = std::collections::HashSet::new();
        loop {
            self.ws();
            if self.peek() == Some(b'.') {
                break;
            }
            let name = self.read_name()?;
            if name.is_empty() {
                break;
            }
            self.charge(std::mem::size_of::<String>())?; // the set entry
            kws.insert(name);
            self.ws();
            if !self.eat(b',') {
                break;
            }
        }
        self.eat_dot();
        if kws.is_empty() {
            // `@keywords .` (no keywords at all) is rejected — the N3 CG
            // suite marks the empty form invalid (cwm_syntax keywords1/2)
            // while the with_keywords corpus always declares a non-empty set.
            return Err("@keywords requires at least one keyword".into());
        }
        self.keywords = Some(kws);
        Ok(())
    }

    /// `subject predicateObjectList .` with `;` and `,`. A bare
    /// blankNodePropertyList (`[ :p :o ] .`) needs no predicateObjectList —
    /// its triples were already emitted while reading the subject; N3 also
    /// allows a bare subject (`:a .`, `{:b} .` — zero predicates).
    fn statement(&mut self, out: &mut Vec<[Term; 3]>) -> Result<(), String> {
        let bracket_subject = self.peek() == Some(b'[');
        let subj = self.term(out)?;
        if self.strict
            && !matches!(subj, Term::Iri(_) | Term::Blank(_) | Term::List(_))
        {
            return Err(format!("invalid Turtle subject {subj:?}"));
        }
        if (self.dot_at(self.i) || matches!(self.peek(), Some(b'}') | None))
            && (if self.strict {
                bracket_subject
            } else {
                true // N3: zero-predicate statements are legal
            })
        {
            if !self.eat_dot() && self.strict {
                return Err("statement must end with '.'".into());
            }
            // a bare subject is kept by no statement
            self.release_term(&subj);
            return Ok(());
        }
        self.predicate_object_list(subj, out)?;
        if !self.eat_dot() && self.strict {
            return Err("statement must end with '.'".into());
        }
        Ok(())
    }

    /// The statements of `subj`'s predicate-object list, into `out`; where the first of
    /// them keeps `subj`. The first statement takes `subj` and each predicate itself; each
    /// later one keeps a charged copy ([`Parser::share`]).
    fn predicate_object_list(&mut self, subj: Term, out: &mut Vec<[Term; 3]>) -> Result<(usize, usize), String> {
        let mut subj = Shared::Owned(subj);
        let mut first = None;
        loop {
            let (pred, swapped) = self.verb(out)?;
            let mut pred = Shared::Owned(pred);
            loop {
                let obj = self.term(out)?;
                let i = out.len();
                let at = (i, if swapped { 2 } else { 0 });
                let s = self.share(&mut subj, out, at)?;
                let p = self.share(&mut pred, out, (i, 1))?;
                first.get_or_insert(at);
                out.push(if swapped { [obj, p, s] } else { [s, p, obj] });
                if !self.eat(b',') {
                    break;
                }
            }
            if !self.eat(b';') {
                break;
            }
            self.ws();
            while self.eat(b';') {
                self.ws(); // `;;` is legal (empty list items)
            }
            if self.dot_at(self.i) || matches!(self.peek(), Some(b']') | Some(b'}') | None) {
                break; // trailing `;`
            }
        }
        // the verb and object above are mandatory: a list keeps at least one statement
        first.ok_or_else(|| "empty predicate-object list".to_string())
    }

    /// A predicate position: returns `(predicate, swapped)` — `swapped` is the
    /// classic N3 inverse-predicate syntax `is EXPR of` (object and subject
    /// trade places); `has EXPR` is the explicit forward form.
    fn verb(&mut self, _out: &mut Vec<[Term; 3]>) -> Result<(Term, bool), String> {
        if !self.strict {
            if self.starts_with("=>") {
                self.i += 2;
                return Ok((self.fixed_iri(LOG_IMPLIES)?, false));
            }
            if self.starts_with("<=") && !self.iri_ahead() {
                self.i += 2;
                // `conclusion <= premise` — log:isImpliedBy; `parse` routes it into
                // the backward-rule set (goal-directed resolution, see module doc).
                return Ok((self.fixed_iri(LOG_IMPLIED_BY)?, false));
            }
            // `<- expr` — inverted predicate (N3 2023): `:s <- :p :o` ≡ `:o :p :s`.
            if self.starts_with("<-") && !self.iri_ahead() {
                self.i += 2;
                let pred = self.term(_out)?;
                return Ok((pred, true));
            }
            if self.peek() == Some(b'=') {
                self.i += 1;
                return Ok((self.fixed_iri(OWL_SAME_AS)?, false));
            }
        }
        // `a` keyword (rdf:type) — only when a standalone token. Under
        // `@keywords` the bare form needs 'a' declared; `@a` always works.
        let a_allowed = match &self.keywords {
            Some(kws) => kws.contains("a"),
            None => true,
        };
        if a_allowed && self.starts_with("a") && self.word_ends(self.i + 1) {
            self.i += 1;
            return Ok((self.fixed_iri(RDF_TYPE)?, false));
        }
        if !self.strict && self.starts_with("@a") && self.word_ends(self.i + 2) {
            self.i += 2;
            return Ok((self.fixed_iri(RDF_TYPE)?, false));
        }
        // `is EXPR of` — inverse predicate; `has EXPR` — explicit forward.
        if !self.strict {
            if self.keyword("is") {
                let pred = self.term(_out)?;
                if !self.keyword("of") {
                    return Err(format!("expected 'of' after 'is <pred>' at byte {}", self.i));
                }
                return Ok((pred, true));
            }
            if self.keyword("has") {
                return Ok((self.term(_out)?, false));
            }
        }
        let pred = self.term(_out)?; // N3 allows paths in predicate position
        if self.strict && !matches!(pred, Term::Iri(_)) {
            return Err(format!("invalid Turtle predicate {pred:?}"));
        }
        Ok((pred, false))
    }

    /// Is the `<` at the cursor the start of an IRIREF (`<-s>`, `<=s>`), and not of an
    /// arrow? An IRIREF is the longer token, so it wins where both can be read.
    fn iri_ahead(&self) -> bool {
        let mut j = self.i + 1;
        loop {
            j += iriref_span(&self.s[j..]);
            match self.s.get(j) {
                Some(b'>') => return true,
                Some(b'\\') => j += 1,
                _ => return false,
            }
        }
    }

    /// Does the word that ends at `end` stand alone, and not start a longer name?
    /// `a[` and `true.` hold a word, `ab`, `a:b` and `a.b:c` don't.
    fn word_ends(&self, end: usize) -> bool {
        let name = |c: u8| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-') || c >= 0x80;
        match self.s.get(end) {
            None => true,
            Some(b'.') => {
                // A prefix may hold dots, but not end with one.
                let rest = &self.s[end..];
                match rest.iter().position(|&c| !name(c) && c != b'.') {
                    Some(n) => rest[n] != b':' || rest[n - 1] == b'.',
                    None => true,
                }
            }
            Some(&c) => !name(c) && c != b':',
        }
    }

    /// Consume a whole keyword at the cursor, including N3's explicit `@kw` form.
    fn keyword(&mut self, kw: &str) -> bool {
        let at = !self.strict && self.peek() == Some(b'@');
        let start = self.i + usize::from(at);
        let end = start + kw.len();
        if self.s[start..].starts_with(kw.as_bytes()) && self.word_ends(end) {
            self.i = end;
            true
        } else {
            false
        }
    }

    // ---- terms ---------------------------------------------------------------
    /// Parse a term and leave the cursor at the next token in both dialects.
    #[inline]
    fn term(&mut self, out: &mut Vec<[Term; 3]>) -> Result<Term, String> {
        let base = match self.plain_term() {
            Some(term) => term,
            None => self.atom(out)?,
        };
        self.ws();
        if !self.strict && matches!(self.peek(), Some(b'!' | b'^')) {
            return self.path(base, out);
        }
        Ok(base)
    }

    /// Mixed statements still benefit from reading individual IRIs.
    #[inline]
    fn plain_term(&mut self) -> Option<Term> {
        if !self.plain_terms_allowed() {
            return None;
        }
        let mut at = self.i;
        let (ns, local) = self.plain_iri(&mut at)?;
        let term = iri_or_nil(expand_name(ns, local));
        self.i = at;
        #[cfg(test)]
        {
            self.plain_terms += 1;
        }
        Some(term)
    }

    fn plain_terms_allowed(&self) -> bool {
        // Only the general reader charges allocations and substitutes quantified IRIs.
        self.left.is_none() && !self.strict && self.quants.len() == 1 && self.quants[0].is_empty()
    }

    /// Only bare, dot-terminated IRI triples can bypass the statement grammar.
    /// Probe on a local cursor so a path, list or comment can resume at the
    /// original subject without undoing allocations or parser state.
    fn plain_statement(&mut self) -> Option<[Term; 3]> {
        if !self.plain_terms_allowed() {
            return None;
        }
        let mut at = self.i;
        let sub = self.plain_iri(&mut at)?;
        let pred = self.plain_iri(&mut at)?;
        let obj = self.plain_iri(&mut at)?;
        if !self.dot_at(at) {
            return None;
        }
        let row = [sub, pred, obj].map(|(ns, local)| iri_or_nil(expand_name(ns, local)));
        self.i = at + 1;
        Some(row)
    }

    /// Borrow a short declared name ending in whitespace or an IRIREF
    /// needing no resolution or escapes. Leave other tokens to the full lexer.
    #[inline]
    fn plain_iri(&self, at: &mut usize) -> Option<(&str, &str)> {
        let start = *at;
        let (ns, local, mut end) = match *self.s.get(start)? {
            b'<' if self.base.is_empty() => {
                let end = start + 1 + iriref_span(&self.s[start + 1..]);
                if self.s.get(end) != Some(&b'>') {
                    return None;
                }
                ("", &self.source[start + 1..end], end + 1)
            }
            b':' | b'a'..=b'z' | b'A'..=b'Z' => {
                // Both statement and term probes can precede pname_token.
                // Bound their combined work even when the delimiter is late.
                let probe = &self.s[..self.s.len().min(start + 16)];
                let mut colon = start;
                while probe.get(colon)?.is_ascii_alphanumeric() {
                    colon += 1;
                }
                if probe[colon] != b':' {
                    return None;
                }
                let local = colon + 1;
                if probe.get(local) == Some(&b'-') {
                    return None;
                }
                let end = local
                    + probe[local..].iter().position(|&c| {
                        !c.is_ascii_alphanumeric() && !matches!(c, b'_' | b'-' | b':')
                    })?;
                if !is_ws_byte(probe[end]) {
                    return None;
                }
                let ns = self.namespace(&self.source[start..colon])?;
                (ns, &self.source[local..end], end)
            }
            _ => return None,
        };
        while self.s.get(end).is_some_and(|&c| is_ws_byte(c)) {
            end += 1;
        }
        *at = end;
        Some((ns, local))
    }

    /// Continue an N3 path expression `node (! pred | ^ pred)*`. `A!P` is the object
    /// reached by `A P ?o`; `A^P` is the subject reaching `A` via `?s P A`. Each step
    /// introduces a fresh variable and emits the connecting triple into `out` (so paths in
    /// rule premises join correctly).
    fn path(&mut self, mut base: Term, out: &mut Vec<[Term; 3]>) -> Result<Term, String> {
        loop {
            match self.peek() {
                Some(b'!') => {
                    self.i += 1;
                    let pred = self.atom(out)?;
                    let next = self.fresh_pathvar()?;
                    let kept = self.copy(&next)?;
                    out.push([base, pred, kept]);
                    base = next;
                }
                Some(b'^') if self.s.get(self.i + 1) == Some(&b'^') => {
                    // a `^^dt` cast on a non-literal term (old euler/N3QL
                    // surface): consume and ignore the datatype.
                    if matches!(base, Term::Lit(..)) {
                        return Err(format!("a second datatype at byte {}", self.i));
                    }
                    self.i += 2;
                    let dt = self.read_iri_or_prefixed()?;
                    self.release(dt.len());
                }
                Some(b'^') => {
                    self.i += 1;
                    let pred = self.atom(out)?;
                    let next = self.fresh_pathvar()?;
                    let kept = self.copy(&next)?;
                    out.push([kept, pred, base]);
                    base = next;
                }
                _ => break,
            }
            self.ws();
        }
        Ok(base)
    }

    pub(super) fn fresh_pathvar(&mut self) -> Result<Term, String> {
        // Path steps mint EXISTENTIALS (cwm prints them as bnodes); inside a
        // rule premise the blank→variable rewrite turns them into join vars.
        self.pathvar = self.next_label(PATH_LABEL, self.pathvar)?;
        self.numbered_blank(PATH_LABEL, self.pathvar)
    }

    /// The blank `{prefix}{n}`, charged before its name is allocated.
    fn numbered_blank(&mut self, prefix: &str, n: usize) -> Result<Term, String> {
        let digits = decimal_digits(n);
        self.charge(prefix.len() + digits)?;
        let mut name = String::with_capacity(prefix.len() + digits);
        name.push_str(prefix);
        // writing to a String cannot fail
        let _ = std::fmt::Write::write_fmt(&mut name, format_args!("{n}"));
        self.node(Term::Blank(name))
    }

    /// A single atomic term (no path operators). Each reader charges the term it builds.
    fn atom(&mut self, out: &mut Vec<[Term; 3]>) -> Result<Term, String> {
        self.ws();
        match self.peek() {
            // `<<` opens an RDF-star / RDF 1.2 quoted-triple term — never a valid
            // IRIREF prefix (`<` is excluded inside an IRIREF), so one byte of
            // lookahead disambiguates.
            Some(b'<') if self.s.get(self.i + 1) == Some(&b'<') => {
                if self.strict {
                    return Err("quoted triples are not Turtle 1.1".into());
                }
                self.read_quoted_triple(out)
            }
            Some(b'<') => {
                let iri = self.read_iriref()?;
                self.iri_term(iri)
            }
            Some(b'"') | Some(b'\'') => self.read_literal(),
            Some(b'?') => {
                if self.strict {
                    return Err("variables are not Turtle".into());
                }
                self.i += 1;
                let v = self.read_name()?;
                if v.is_empty() {
                    return Err(format!("expected a variable name at byte {}", self.i));
                }
                let verb = |kw: &str| {
                    self.s[self.i + 1..].starts_with(kw.as_bytes()) && self.word_ends(self.i + 1 + kw.len())
                };
                if self.peek() == Some(b'@') && !["a", "is", "has", "of", "true", "false"].into_iter().any(verb) {
                    // `?D@de` (euler-era language cast on a variable): ignore.
                    let tag = self.language_tag()?;
                    self.release(tag.len());
                }
                self.node(Term::Var(v))
            }
            Some(b'_') => {
                // _:label
                self.i += 1;
                self.ws();
                if !self.eat(b':') {
                    return Err(format!("expected ':' after '_' at byte {}", self.i));
                }
                let label = self.read_blank_label()?;
                self.node(Term::Blank(label))
            }
            Some(b'{') => {
                if self.strict {
                    return Err("formulae are not Turtle".into());
                }
                self.read_formula()
            }
            Some(b'(') => self.read_collection(out),
            Some(b'[') => self.read_bnode_propertylist(out),
            Some(c) if c.is_ascii_digit() || c == b'+' || c == b'-' || c == b'.' => self.read_number(),
            Some(b'@') if !self.strict => {
                // `@true` / `@false` (the explicit keyword forms under @keywords)
                if self.starts_with("@true") {
                    self.i += 5;
                    return self.fixed_lit("true", XSD_BOOLEAN);
                }
                if self.starts_with("@false") {
                    self.i += 6;
                    return self.fixed_lit("false", XSD_BOOLEAN);
                }
                Err(format!("unexpected '@' token at byte {}", self.i))
            }
            Some(_) => {
                // prefixed name, `true`/`false`, or `a`
                let bool_allowed = |kws: &Option<std::collections::HashSet<String>>, w: &str| {
                    match kws {
                        Some(set) => set.contains(w),
                        None => true,
                    }
                };
                if bool_allowed(&self.keywords, "true") && self.keyword("true") {
                    return self.fixed_lit("true", XSD_BOOLEAN);
                }
                if bool_allowed(&self.keywords, "false") && self.keyword("false") {
                    return self.fixed_lit("false", XSD_BOOLEAN);
                }
                let iri = self.read_prefixed_name()?;
                self.iri_term(iri)
            }
            None => Err("unexpected end of input".into()),
        }
    }

    // IRIREFs and prefixed names only stop at ASCII delimiters or escapes.
    // Check the boundaries on the original str without revalidating its contents.
    fn token_span(&self, start: usize) -> Result<&'a str, String> {
        self.source
            .get(start..self.i)
            .ok_or_else(|| "invalid UTF-8 token boundary".to_string())
    }

    /// Each escape contributes a character to the scratch string. With none
    /// the entire token is still a slice of the input, even for an empty IRI.
    fn finish_token(&self, start: usize, mut decoded: String) -> Result<Cow<'a, str>, String> {
        let tail = self.token_span(start)?;
        if decoded.is_empty() {
            Ok(Cow::Borrowed(tail))
        } else {
            decoded.push_str(tail);
            Ok(Cow::Owned(decoded))
        }
    }

    fn read_iriref(&mut self) -> Result<String, String> {
        let iri = self.iriref_token()?;
        self.resolved(&iri)
    }

    fn iriref_token(&mut self) -> Result<Cow<'a, str>, String> {
        if !self.eat(b'<') {
            return Err(format!("expected IRI at byte {}", self.i));
        }
        let mut start = self.i;
        let mut iri = String::new();
        loop {
            self.i += iriref_span(&self.s[self.i..]);
            let Some(c) = self.peek() else { return Err("unterminated IRI".into()) };
            match c {
                b'>' => {
                    let value = self.finish_token(start, iri)?;
                    self.i += 1;
                    return Ok(value);
                }
                b'\\' => {
                    // only \uXXXX / \UXXXXXXXX are legal inside an IRIREF —
                    // and the DECODED character is held to the same charset.
                    iri.push_str(self.token_span(start)?);
                    self.i += 1;
                    let ch = self.read_unicode_escape()?;
                    if forbidden_iri_char(ch) {
                        return Err(format!("escaped character {ch:?} is not allowed in an IRI"));
                    }
                    iri.push(ch);
                    start = self.i;
                }
                _ => return Err(format!("illegal character 0x{c:02x} in IRI")),
            }
        }
    }

    /// `\uXXXX` or `\UXXXXXXXX` with the backslash already consumed.
    fn read_unicode_escape(&mut self) -> Result<char, String> {
        let kind = self.peek().ok_or("truncated escape")?;
        let digits = match kind {
            b'u' => 4,
            b'U' => 8,
            other => return Err(format!("illegal escape '\\{}'", other as char)),
        };
        self.i += 1;
        if self.i + digits > self.s.len() {
            return Err("truncated unicode escape".into());
        }
        let hex = std::str::from_utf8(&self.s[self.i..self.i + digits]).map_err(|e| e.to_string())?;
        if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(format!("bad unicode escape '{hex}'")); // `from_str_radix` takes a sign
        }
        let cp = u32::from_str_radix(hex, 16).map_err(|_| format!("bad unicode escape '{hex}'"))?;
        self.i += digits;
        char::from_u32(cp).ok_or_else(|| format!("invalid code point U+{cp:X}"))
    }

    fn read_pname_prefix(&mut self) -> Result<&'a str, String> {
        // read up to ':' (dots are legal inside a prefix name: `e.g:`)
        let start = self.i;
        while self.i < self.s.len() && self.s[self.i] != b':' && !is_ws_byte(self.s[self.i]) {
            self.i += 1;
        }
        if self.peek() != Some(b':') {
            return Err(format!("expected ':' after prefix name at byte {}", self.i));
        }
        let pfx = self.token_span(start)?;
        self.i += 1;
        // A borrowed prefix costs the same parse allowance as an owned one.
        self.charge(pfx.len())?;
        Ok(pfx)
    }

    fn pname_token(&mut self) -> Result<Cow<'a, str>, String> {
        let start = self.i;
        let mut span = start;
        let mut tok = String::new();
        // Where the local name starts, once the prefix's ':' is read.
        let mut local = usize::MAX;
        while self.i < self.s.len() {
            let c = self.s[self.i];
            if is_ws_byte(c)
                || matches!(c, b';' | b',' | b']' | b'}' | b')' | b'(' | b'[' | b'{' | b'!' | b'^' | b'#')
                || matches!(c, b'"' | b'\'' | b'<' | b'>' | b'=' | b'@' | b'?' | b'+')
            {
                break; // the next token, or a comment: never part of an (unescaped) pname
            }
            if c == b'\\' {
                // PN_LOCAL_ESC: the escaped punctuation char, literally.
                tok.push_str(self.token_span(span)?);
                self.i += 1;
                let Some(e) = self.peek() else { return Err("truncated pname escape".into()) };
                if !br"_~.-!$&'()*+,;=/?#@%".contains(&e) {
                    return Err(format!("illegal pname escape '\\{}'", e as char));
                }
                tok.push(e as char);
                self.i += 1;
                span = self.i;
                continue;
            }
            if c == b':' && local == usize::MAX {
                self.i += 1;
                local = self.i;
                continue;
            }
            if c == b'.' {
                // Dots are part of the name only between its characters (`:a.b` yes;
                // `:a. ` and `:.` no — the statement's dot).
                let dots = self.dots();
                let cont = self.i != local
                    && self.s.get(self.i + dots).is_some_and(|&n| {
                        n.is_ascii_alphanumeric() || matches!(n, b'_' | b'-' | b'%' | b'\\' | b':') || n >= 0x80
                    });
                if !cont {
                    break;
                }
                self.i += dots;
                continue;
            }
            if c == b'-' && self.i == local {
                break; // a local name can't start with '-', a number can
            }
            if self.strict {
                // W3C Turtle PN rules on the RAW characters (escapes were
                // handled above): '%' needs two hex digits; other ASCII
                // punctuation must be escaped.
                if c == b'%' {
                    let ok = self.s.get(self.i + 1).is_some_and(u8::is_ascii_hexdigit)
                        && self.s.get(self.i + 2).is_some_and(u8::is_ascii_hexdigit);
                    if !ok {
                        return Err("bad %-sequence in prefixed name".into());
                    }
                } else if c.is_ascii()
                    && !c.is_ascii_alphanumeric()
                    && !matches!(c, b'_' | b'-' | b'.' | b':' | b'%')
                {
                    return Err(format!("character '{}' must be escaped in a local name", c as char));
                }
            }
            self.i += 1;
        }
        self.finish_token(span, tok)
    }

    fn namespace(&self, prefix: &str) -> Option<&str> {
        match &self.first_prefix {
            Some((name, ns)) if *name == prefix => Some(ns),
            _ => self.prefixes.get(prefix).map(String::as_str),
        }
    }

    /// Expand a prefixed name or a bare word under `@keywords`. Only the
    /// expanded IRI is kept, and is charged before allocation.
    fn read_prefixed_name(&mut self) -> Result<String, String> {
        let start = self.i;
        let token = self.pname_token()?;
        let tok = token.as_ref();
        // A prefix ends at the first ASCII colon, always a UTF-8 boundary.
        let (pfx, local) = match tok.bytes().position(|b| b == b':') {
            Some(i) => (&tok[..i], &tok[i + 1..]),
            None if self
                .keywords
                .as_ref()
                .is_some_and(|kws| !tok.is_empty() && !kws.contains(tok)) =>
            {
                ("", tok)
            }
            None => return Err(format!("bad token '{tok}' at {start}")),
        };
        let Some(mut ns) = self.namespace(pfx) else {
            return self.undeclared_name(pfx, local);
        };
        // Only a charged parse needs to reborrow the namespace after mutating the parser.
        if self.left.is_some() {
            self.charge(ns.len().saturating_add(local.len()))?;
            ns = self.namespace(pfx).expect("declared prefix");
        }
        Ok(expand_name(ns, local))
    }

    /// Expand a prefixed name whose prefix the document has not declared.
    pub(super) fn undeclared_name(&mut self, pfx: &str, local: &str) -> Result<String, String> {
        if self.strict {
            return Err(format!("unknown prefix '{pfx}:'"));
        }
        // cwm resolves the well-known SWAP/RDF prefixes without declaration.
        if let Some(ns) = well_known_prefix(pfx) {
            return self.new_string(&[ns, local]);
        }
        if !pfx.is_empty() {
            return Err(format!("unknown prefix '{pfx}:'"));
        }
        // An undeclared default prefix reads as @prefix : <#>.
        let ns = self.resolved("#")?;
        let out = self.new_string(&[&ns, local]);
        self.release(ns.len());
        out
    }

    /// LANGTAG: `@[a-zA-Z]+('-'[a-zA-Z0-9]+)*`, then perhaps `--ltr` or `--rtl`, the base direction
    /// of RDF 1.2. The canonical form is lowercase.
    fn language_tag(&mut self) -> Result<String, String> {
        self.i += 1;
        let mut lang = self.read_name()?;
        let valid = !lang.is_empty()
            && split_lang_dir(&lang).0.split('-').enumerate().all(|(k, part)| {
                !part.is_empty()
                    && part.bytes().all(|c| {
                        c.is_ascii_alphabetic() || (k > 0 && c.is_ascii_digit())
                    })
            });
        if !valid {
            return Err(format!("invalid language tag '@{lang}'"));
        }
        lang.make_ascii_lowercase();
        Ok(lang)
    }

    /// Skip a name.
    fn scan_name(&mut self) {
        while self.i < self.s.len() {
            let c = self.s[self.i];
            if c.is_ascii_alphanumeric() || c == b'_' || c == b'-' {
                self.i += 1;
            } else if c >= 0x80 {
                self.i += utf8_len(c); // whole code point (PN_CHARS go beyond ASCII)
            } else {
                break;
            }
        }
    }

    /// The text from `start` to the cursor, charged before it is copied.
    fn read_span(&mut self, start: usize) -> Result<String, String> {
        let end = self.i.min(self.s.len());
        self.charge(end - start)?;
        Ok(String::from_utf8_lossy(&self.s[start..end]).into_owned())
    }

    fn read_name(&mut self) -> Result<String, String> {
        let start = self.i;
        self.scan_name();
        self.read_span(start)
    }

    /// How many dots stand at the cursor.
    fn dots(&self) -> usize {
        self.s[self.i..].iter().take_while(|&&c| c == b'.').count()
    }

    /// A blank-node label ([`Parser::scan_blank_label`]).
    fn read_blank_label(&mut self) -> Result<String, String> {
        let start = self.i;
        self.scan_blank_label();
        self.read_span(start)
    }

    /// Skip a blank-node label: like a name, but dots are allowed INSIDE
    /// (`_:b.0` — Turtle BLANK_NODE_LABEL), and it does not start with `-`.
    fn scan_blank_label(&mut self) {
        let start = self.i;
        if self.peek() != Some(b'-') {
            self.scan_name();
        }
        while self.i > start && self.peek() == Some(b'.') {
            let dots = self.dots();
            let cont = self.s.get(self.i + dots).is_some_and(|&n| {
                n.is_ascii_alphanumeric() || matches!(n, b'_' | b'-') || n >= 0x80
            });
            if !cont {
                break;
            }
            self.i += dots;
            self.scan_name();
        }
    }

    /// The labels the document writes itself and the parser could also generate
    /// (`_b<n>`, `__path<n>`, `__ex_<name>`), collected when it first generates one. Each
    /// stands right behind a `:`; a `:_b1` that is no label (a prefixed name, or text of a
    /// string) only makes the parser skip one more name.
    fn written_labels(&mut self) -> Result<&std::collections::HashSet<&'a str>, String> {
        if self.written.is_none() {
            let source = self.source;
            let starts = || {
                source.match_indices(":_").map(|(at, _)| at + 1).filter(|&at| {
                    let label = &source[at..];
                    [BLANK_LABEL, PATH_LABEL, EXISTENTIAL_LABEL].iter().any(|p| label.starts_with(p))
                })
            };
            let n = starts().count();
            let mut labels = std::collections::HashSet::new();
            if n > 0 {
                self.charge(label_table_bytes(n))?;
                labels.reserve(n);
                let at = self.i;
                for start in starts() {
                    self.i = start;
                    self.scan_blank_label();
                    labels.insert(&source[start..self.i]);
                }
                self.i = at;
            }
            self.written = Some(labels);
        }
        Ok(self.written.get_or_insert_with(std::collections::HashSet::new))
    }

    /// The first number after `n` whose label `{prefix}{number}` the document does not
    /// write itself.
    fn next_label(&mut self, prefix: &str, mut n: usize) -> Result<usize, String> {
        let written = self.written_labels()?;
        n += 1;
        if !written.is_empty() {
            while written.contains(format!("{prefix}{n}").as_str()) {
                n += 1;
            }
        }
        Ok(n)
    }

    fn read_literal(&mut self) -> Result<Term, String> {
        let quote = self.s[self.i];
        // triple-quoted?
        let triple = self.s[self.i..].starts_with(&[quote, quote, quote]);
        if triple {
            self.i += 3;
        } else {
            self.i += 1;
        }
        let mut val = String::new();
        loop {
            if self.i >= self.s.len() {
                return Err("unterminated literal".into());
            }
            let c = self.s[self.i];
            if !triple && matches!(c, b'\n' | b'\r') {
                return Err(format!("a line break in a short string at byte {}", self.i));
            }
            if c == b'\\' {
                self.i += 1;
                let Some(e) = self.peek() else { return Err("truncated escape".into()) };
                match e {
                    b'n' => self.append_char(&mut val, '\n')?,
                    b't' => self.append_char(&mut val, '\t')?,
                    b'r' => self.append_char(&mut val, '\r')?,
                    b'b' => self.append_char(&mut val, '\u{8}')?,
                    b'f' => self.append_char(&mut val, '\u{c}')?,
                    b'"' => self.append_char(&mut val, '"')?,
                    b'\'' => self.append_char(&mut val, '\'')?,
                    b'\\' => self.append_char(&mut val, '\\')?,
                    b'u' | b'U' => {
                        let c = self.read_unicode_escape()?;
                        self.append_char(&mut val, c)?;
                        continue;
                    }
                    other => return Err(format!("illegal string escape '\\{}'", other as char)),
                }
                self.i += 1;
                continue;
            }
            if c == quote {
                if triple {
                    if self.s[self.i..].starts_with(&[quote, quote, quote]) {
                        self.i += 3;
                        break;
                    }
                } else {
                    self.i += 1;
                    break;
                }
            }
            // utf-8 safe push
            let ch_len = utf8_len(c);
            let s = self.s;
            let ch = std::str::from_utf8(&s[self.i..self.i + ch_len]).map_err(|e| e.to_string())?;
            self.append(&mut val, ch)?;
            self.i += ch_len;
        }
        // datatype / lang, which are tokens of their own: white space may stand before them
        self.ws();
        if self.s[self.i..].starts_with(b"^^") {
            self.i += 2;
            let dt = self.read_iri_or_prefixed()?;
            self.node(Term::Lit(val, dt, None))
        } else if self.peek() == Some(b'@') {
            let lang = self.language_tag()?;
            let dt = self.new_string(&[language_datatype(&lang)])?;
            self.node(Term::Lit(val, dt, Some(lang)))
        } else {
            let dt = self.new_string(&[XSD_STRING])?;
            self.node(Term::Lit(val, dt, None))
        }
    }

    fn read_iri_or_prefixed(&mut self) -> Result<String, String> {
        self.ws();
        if self.peek() == Some(b'<') {
            self.read_iriref()
        } else {
            self.read_prefixed_name()
        }
    }

    fn read_number(&mut self) -> Result<Term, String> {
        let start = self.i;
        let mut is_decimal = false;
        let mut is_double = false;
        let mut digits = 0usize;
        if matches!(self.peek(), Some(b'+') | Some(b'-')) {
            self.i += 1;
        }
        while self.i < self.s.len() {
            let c = self.s[self.i];
            let exp_next = |j: usize, s: &[u8]| {
                matches!(s.get(j), Some(b'e') | Some(b'E'))
                    && match s.get(j + 1) {
                        Some(b'+') | Some(b'-') => s.get(j + 2).is_some_and(u8::is_ascii_digit),
                        Some(d) => d.is_ascii_digit(),
                        None => false,
                    }
            };
            if c.is_ascii_digit() {
                digits += 1;
                self.i += 1;
            } else if c == b'.'
                && !is_decimal
                && !is_double
                && (self.s.get(self.i + 1).is_some_and(u8::is_ascii_digit)
                    || exp_next(self.i + 1, self.s))
            {
                // `1.5`, or `123.E+1` (Turtle DOUBLE allows an empty fraction)
                is_decimal = true;
                self.i += 1;
            } else if (c == b'e' || c == b'E') && digits > 0 && !is_double && exp_next(self.i, self.s)
            {
                is_double = true;
                self.i += 1;
                if matches!(self.peek(), Some(b'+') | Some(b'-')) {
                    self.i += 1;
                }
            } else {
                break;
            }
        }
        if digits == 0 {
            return Err(format!("expected a number at byte {start}"));
        }
        let txt = self.read_span(start)?;
        let dt = if is_double { XSD_DOUBLE } else if is_decimal { XSD_DECIMAL } else { XSD_INTEGER };
        let dt = self.new_string(&[dt])?;
        self.node(Term::Lit(txt, dt, None))
    }

    pub(super) fn enter(&mut self) -> Result<(), String> {
        self.depth += 1;
        if let Err(e) = super::bounded::enter_nesting(self.depth) {
            let message = e.message().to_string();
            self.stopped = Some(e);
            return Err(message);
        }
        Ok(())
    }

    fn read_formula(&mut self) -> Result<Term, String> {
        self.enter()?;
        self.eat(b'{');
        // formula-local quantifier scope (released when the formula closes)
        self.charge(std::mem::size_of::<std::collections::HashMap<String, Term>>())?;
        self.open_scope();
        let mut triples = Vec::new();
        loop {
            self.ws();
            if self.eat(b'}') {
                break;
            }
            if self.i >= self.s.len() {
                return Err("unterminated formula".into());
            }
            if self.starts_with("@forAll") || self.starts_with("@forSome") {
                self.directive_quantifier()?;
            } else if self.starts_with("@prefix") || self.starts_with_ci("PREFIX") {
                self.directive_prefix()?;
            } else if self.starts_with("@base") || self.starts_with_ci("BASE") {
                self.directive_base()?;
            } else {
                self.statement(&mut triples)?;
            }
        }
        self.close_scope();
        self.release(std::mem::size_of::<std::collections::HashMap<String, Term>>());
        self.leave();
        if triples.is_empty() {
            // `{}` IS the literal true (N3 CG: the empty graph holds vacuously).
            return self.fixed_lit("true", XSD_BOOLEAN);
        }
        self.node(Term::Formula(triples))
    }

    /// An RDF-star / RDF 1.2 quoted-triple term: `<< s p o >>` or the RDF 1.2
    /// triple-term spelling `<<( s p o )>>` (the `(` must FOLLOW `<<` with no
    /// whitespace — `<< (1 2) :p :o >>` keeps its list subject). Both forms
    /// produce the same first-class [`Term::Triple`] value; components may be
    /// any N3 term, including variables and nested quoted triples. NOTE: N3
    /// itself has not pinned RDF-star syntax (see GH #2012); this follows the
    /// classic RDF-star reading where `<< s p o >>` IS the triple term — it is
    /// NOT expanded into RDF 1.2's `rdf:reifies` reifier sugar.
    fn read_quoted_triple(&mut self, out: &mut Vec<[Term; 3]>) -> Result<Term, String> {
        self.enter()?;
        self.i += 2; // the caller verified `<<`
        // RDF 1.2 triple-term form: the literal token `<<(` (no whitespace).
        let paren = self.s.get(self.i) == Some(&b'(');
        if paren {
            self.i += 1;
        }
        let s = self.term(out)?;
        let p = self.term(out)?;
        let o = self.term(out)?;
        if paren && !self.eat(b')') {
            return Err(format!("expected ')' closing a <<( … )>> triple term at byte {}", self.i));
        }
        self.ws();
        if !self.s[self.i..].starts_with(b">>") {
            return Err(format!("expected '>>' closing a quoted triple at byte {}", self.i));
        }
        self.i += 2;
        self.leave();
        self.charge(super::bounded::TERM_NODE_BYTES)?;
        Ok(Term::Triple(Box::new([s, p, o])))
    }

    fn read_collection(&mut self, out: &mut Vec<[Term; 3]>) -> Result<Term, String> {
        self.enter()?;
        self.eat(b'(');
        let mut items = Vec::new();
        loop {
            self.ws();
            if self.eat(b')') {
                break;
            }
            if self.i >= self.s.len() {
                return Err("unterminated collection".into());
            }
            items.push(self.term(out)?);
        }
        self.leave();
        // A collection is a FIRST-CLASS list term (N3 semantics); `()` = rdf:nil
        // = the empty list.
        self.node(Term::List(items))
    }

    fn read_bnode_propertylist(&mut self, out: &mut Vec<[Term; 3]>) -> Result<Term, String> {
        self.enter()?;
        self.eat(b'[');
        self.ws();
        // N3's iriPropertyList: `[id :s :p :o]` names the node :s (not a bnode).
        let node = if !self.strict && self.keyword("id") {
            let named = self.term(out)?;
            if !matches!(named, Term::Iri(_)) {
                // the term is not printed: a charged parse holds no second copy of it
                return Err(format!("iriPropertyList id must be an IRI (before byte {})", self.i));
            }
            named
        } else {
            self.fresh_bnode()?
        };
        self.ws();
        let node = if self.eat(b']') {
            node
        } else {
            // the list's first statement keeps the node; the term returned is a copy
            let (i, j) = self.predicate_object_list(node, out)?;
            self.ws();
            if !self.eat(b']') {
                return Err(format!("expected ']' closing a property list at byte {}", self.i));
            }
            let named = &out[i][j];
            self.copy(named)?
        };
        self.leave();
        Ok(node)
    }

    /// A nested construct closes.
    pub(super) fn leave(&mut self) {
        self.depth -= 1;
    }

    /// A formula opens its quantifier scope.
    pub(super) fn open_scope(&mut self) {
        self.quants.push(Default::default());
    }

    /// A formula closes its quantifier scope.
    pub(super) fn close_scope(&mut self) {
        self.quants.pop();
    }

    pub(super) fn fresh_bnode(&mut self) -> Result<Term, String> {
        self.bnode = self.next_label(BLANK_LABEL, self.bnode)?;
        self.numbered_blank(BLANK_LABEL, self.bnode)
    }
}

/// RFC 3986 §5.2 reference resolution through `oxiri` — the SAME automaton oxttl and
/// sparq-core's native Turtle path resolve with (#3707). The contract stays infallible and
/// lenient, as the N3 parser must never fail (or panic) on hostile bytes:
///
/// - no base, or a reference that already carries a scheme (RFC 3986 §4.3): returned AS
///   WRITTEN (no dot-segment normalisation of an absolute IRI);
/// - a base or reference `oxiri` rejects (e.g. a malformed `%`-escape): the reference is
///   returned as written rather than guessed at.
///
/// `resolve_iri(base, "#")` is the cwm empty-prefix convention (`<base>#`).
pub(super) fn resolve_iri(base: &str, iri: &str) -> String {
    if base.is_empty() || has_scheme(iri) {
        return iri.to_string();
    }
    oxiri::IriRef::parse(base)
        .and_then(|base| base.resolve(iri))
        .map_or_else(|_| iri.to_string(), |resolved| {
            // The buffer has room for the base and `iri`, however short the result is.
            let mut resolved = resolved.into_inner();
            resolved.shrink_to_fit();
            resolved
        })
}

/// The number of decimal digits `n` prints with.
/// The charged size of the term `?__uf.<n>.<iri>`: the name plus one term node.
fn formula_universal_bytes(n: usize, iri: &str) -> usize {
    (FORMULA_UNIVERSAL.len() + decimal_digits(n) + 1)
        .saturating_add(iri.len())
        .saturating_add(super::bounded::TERM_NODE_BYTES)
}

fn decimal_digits(mut n: usize) -> usize {
    let mut digits = 1;
    while n >= 10 {
        n /= 10;
        digits += 1;
    }
    digits
}

/// Does `iri` carry a scheme (RFC 3986 §4.3)? Such a reference resolves to itself.
fn has_scheme(iri: &str) -> bool {
    iri.split_once(':').is_some_and(|(scheme, _)| {
        scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    })
}

/// In N3, rdf:nil denotes the empty list even when written as an IRI.
fn iri_or_nil(iri: String) -> Term {
    if iri == RDF_NIL {
        Term::List(Vec::new())
    } else {
        Term::Iri(iri)
    }
}

pub(super) fn expand_name(ns: &str, local: &str) -> String {
    let mut out = String::with_capacity(ns.len().saturating_add(local.len()));
    out.push_str(ns);
    out.push_str(local);
    out
}

const fn forbidden_iri_char(ch: char) -> bool {
    ch <= ' ' || matches!(ch, '<' | '>' | '"' | '{' | '}' | '|' | '^' | '`')
}

/// Bytes before the next IRIREF terminator, escape or forbidden character.
fn iriref_span(bytes: &[u8]) -> usize {
    const STOP: [bool; 256] = {
        let mut table = [false; 256];
        let mut i = 0;
        while i < table.len() {
            table[i] = i as u8 == b'\\' || forbidden_iri_char(i as u8 as char);
            i += 1;
        }
        table
    };
    bytes
        .iter()
        .position(|&c| STOP[c as usize])
        .unwrap_or(bytes.len())
}

/// Byte-level whitespace test for the byte-wise lexer — ONLY ASCII bytes count.
/// In valid UTF-8 the byte values 0x85 / 0xA0 occur exclusively as CONTINUATION
/// bytes of a multibyte character, yet read as U+0085 NEL / U+00A0 NBSP through
/// `(byte as char).is_whitespace()`, which split token scans MID-character and
/// panicked the `from_utf8` in `read_pname_prefix` (sq-t8z0r randomized-fuzz
/// finding, GH #1903). Genuine non-ASCII whitespace (NEL / NBSP / U+2028 …) is
/// not token whitespace in Turtle/N3 anyway, so restricting to ASCII both fixes
/// the split and matches the spec.
fn is_ws_byte(b: u8) -> bool {
    matches!(b, b' ' | b'\t'..=b'\r')
}

fn utf8_len(b: u8) -> usize {
    if b < 0x80 {
        1
    } else if b >> 5 == 0b110 {
        2
    } else if b >> 4 == 0b1110 {
        3
    } else {
        4
    }
}

#[cfg(test)]
mod resolve_iri_tests {
    use super::resolve_iri;

    // roborev 2318 regression: excess `..` segments must NOT ascend
    // above the path root and swallow the authority (RFC 3986 §5.2.4 step 2C:
    // a leading `..` against an empty/root output buffer is discarded, never
    // popping past root). The finding claimed `../../../x` against
    // `http://example.org/a/b/c.n3` would yield `http://example.orgx`.
    #[test]
    fn excess_dotdot_does_not_pop_root() {
        assert_eq!(
            resolve_iri("http://example.org/a/b/c.n3", "../../../x"),
            "http://example.org/x"
        );
        // Exactly enough `..` to reach root, plus more, all clamp at root.
        assert_eq!(
            resolve_iri("http://example.org/a/b/c.n3", "../../x"),
            "http://example.org/x"
        );
        assert_eq!(
            resolve_iri("http://example.org/a/b/c.n3", "../x"),
            "http://example.org/a/x"
        );
        // Authority is preserved even with a single excess `..` from a shallow base.
        assert_eq!(
            resolve_iri("http://example.org/a", "../../x"),
            "http://example.org/x"
        );
    }

    // RFC 3986 §5.4 normal + abnormal reference-resolution examples (the ones
    // exercising dot-segment removal), against base `http://a/b/c/d;p?q`.
    #[test]
    fn rfc3986_dot_segment_examples() {
        let base = "http://a/b/c/d;p?q";
        for (rel, want) in [
            ("g", "http://a/b/c/g"),
            ("./g", "http://a/b/c/g"),
            ("g/", "http://a/b/c/g/"),
            ("/g", "http://a/g"),
            ("..", "http://a/b/"),
            ("../", "http://a/b/"),
            ("../g", "http://a/b/g"),
            ("../..", "http://a/"),
            ("../../", "http://a/"),
            ("../../g", "http://a/g"),
            // Abnormal: extra `..` must not climb past root.
            ("../../../g", "http://a/g"),
            ("../../../../g", "http://a/g"),
            ("/./g", "http://a/g"),
            ("/../g", "http://a/g"),
            (".", "http://a/b/c/"),
            ("./", "http://a/b/c/"),
        ] {
            assert_eq!(resolve_iri(base, rel), want, "rel={rel}");
        }
    }

    // #3707: the rest of the RFC 3986 §5.4 table (normal + abnormal), now that resolution goes
    // through oxiri — query/fragment/params/same-document forms the old helpers special-cased.
    #[test]
    fn rfc3986_full_examples() {
        let base = "http://a/b/c/d;p?q";
        for (rel, want) in [
            ("g:h", "g:h"),
            ("//g", "http://g"),
            ("?y", "http://a/b/c/d;p?y"),
            ("g?y", "http://a/b/c/g?y"),
            ("#s", "http://a/b/c/d;p?q#s"),
            ("g#s", "http://a/b/c/g#s"),
            ("g?y#s", "http://a/b/c/g?y#s"),
            (";x", "http://a/b/c/;x"),
            ("g;x?y#s", "http://a/b/c/g;x?y#s"),
            ("", "http://a/b/c/d;p?q"),
            ("g.", "http://a/b/c/g."),
            (".g", "http://a/b/c/.g"),
            ("g..", "http://a/b/c/g.."),
            ("..g", "http://a/b/c/..g"),
            ("./../g", "http://a/b/g"),
            ("./g/.", "http://a/b/c/g/"),
            ("g/./h", "http://a/b/c/g/h"),
            ("g/../h", "http://a/b/c/h"),
            ("g;x=1/./y", "http://a/b/c/g;x=1/y"),
            ("g;x=1/../y", "http://a/b/c/y"),
            // dot segments inside the query / fragment are NOT removed
            ("g?y/./x", "http://a/b/c/g?y/./x"),
            ("g#s/../x", "http://a/b/c/g#s/../x"),
        ] {
            assert_eq!(resolve_iri(base, rel), want, "rel={rel}");
        }
    }

    // #3707: the lenient, infallible contract the N3 parser relies on.
    #[test]
    fn lenient_contract() {
        // No base, or a reference with a scheme: returned AS WRITTEN (an absolute IRI's dot
        // segments are not normalised — oxiri's resolve would, so this guard is load-bearing).
        assert_eq!(resolve_iri("", "../x"), "../x");
        assert_eq!(
            resolve_iri("http://ex/a", "http://h/a/../b"),
            "http://h/a/../b"
        );
        // cwm empty-prefix convention + fragment replacement on the base.
        assert_eq!(resolve_iri("http://ex/doc.n3", "#"), "http://ex/doc.n3#");
        assert_eq!(
            resolve_iri("http://ex/doc.n3#old", "#new"),
            "http://ex/doc.n3#new"
        );
        assert_eq!(resolve_iri("http://ex/doc.n3#old", ""), "http://ex/doc.n3");
        // Authority-only base: the merged path gains its root '/' (RFC 3986 §5.2.3).
        assert_eq!(resolve_iri("http://ex", "x"), "http://ex/x");
        // A relative base still resolves.
        assert_eq!(resolve_iri("//host/p", "q"), "//host/q");
    }

    // #3707 intentional differences from the retired hand-rolled resolver, pinned:
    // (1) a base with NO authority merges per RFC 3986 §5.2.3 (the old code appended `/ref`
    //     to the whole base: `urn:x:y` + `z` gave `urn:x:y/z`);
    // (2) a reference or base oxiri rejects is returned as written instead of being glued
    //     onto the base — never an error, never a panic.
    // A 100k-pair differential over every `<…>` in the pinned w3c/N3 suite showed these are
    // the ONLY divergences.
    #[test]
    fn intentional_differences_from_the_old_resolver() {
        assert_eq!(resolve_iri("urn:x:y", "z"), "urn:z");
        assert_eq!(resolve_iri("urn:x:y", "#f"), "urn:x:y#f");
        assert_eq!(resolve_iri("http://ex/a", "%zz"), "%zz");
        assert_eq!(resolve_iri("not a base", "x"), "x");
        for hostile in ["%", "%G0", "[", "a#b#c", "\u{fffe}", "//[::1", "//h:x/"] {
            let _ = resolve_iri("http://ex/a/b", hostile);
            let _ = resolve_iri(hostile, "x");
        }
    }
}

// ---- behavioural tests for the public N3 parser surface (sq-jd5s) ----
// Drive the `parse` / `parse_with_base` / `parse_turtle_with_base` API and assert on the
// produced facts/rules and on the error path, exercising the lowest-covered parser branches.
#[cfg(test)]
pub(super) mod parse_surface_tests {
    use super::*;

    /// The smallest allowance `src` parses in.
    fn smallest_allowance(src: &str) -> usize {
        let fits = |bytes| match parse_charged_checked(src, "", std::iter::empty(), Some(bytes)) {
            Ok(_) => true,
            Err(ParseFailure::Resource(_)) => false,
            Err(_) => panic!("{src} is N3"),
        };
        let (mut low, mut high) = (0, 1 << 20);
        assert!(fits(high) && !fits(low), "{src}");
        while high - low > 1 {
            let mid = (low + high) / 2;
            *(if fits(mid) { &mut high } else { &mut low }) = mid;
        }
        high
    }

    fn parsed(src: &str) -> Parsed {
        match parse_charged_checked(src, "", std::iter::empty(), None) {
            Ok(parsed) => parsed,
            Err(_) => panic!("{src} is N3"),
        }
    }

    /// The older `log:impliedBy` is re-encoded as `log:isImpliedBy`: the growth is charged
    /// by the parse, so the re-encoded document fits the allowance exactly.
    #[test]
    fn rule_parts_respelled_on_reencoding_are_charged() {
        let body = |n: &str| format!("{{ <http://ex/{n}> <http://ex/p> <http://ex/o> }}");
        let (now, then) = (LOG_IMPLIED_BY, LOG_IMPLIED_BY_LEGACY);
        for (rule, forward) in [
            (format!("true => {} .", body("s")), true),
            (format!("{} <= true .", body("s")), false),
            (format!("{} <{now}> true .", body("s")), false),
            (format!("{} <{then}> true .", body("s")), false),
            (format!("{} <{now}> {} .", body("s"), body("t")), false),
            (format!("{} <{then}> {} .", body("s"), body("t")), false),
        ] {
            let src = format!("{rule}\n").repeat(64);
            let parsed = parsed(&src);
            let counts = (parsed.rules.len(), parsed.backward_rules.len());
            assert_eq!(counts, if forward { (64, 0) } else { (0, 64) }, "{rule}");
            let fits: usize = super::super::reencode_statements(parsed)
                .iter()
                .flatten()
                .map(super::super::bounded::term_bytes)
                .sum();
            assert_eq!(smallest_allowance(&src), fits, "{rule}");
        }
    }

    /// The rewrite of a premise's blank nodes needs a table of their labels and the new
    /// names, and both are charged before they are allocated.
    #[test]
    fn the_new_names_of_premise_blanks_are_charged() {
        let rule = |b: &str| {
            let other = "{ <a:a> <a:b> <a:c> } => { <a:a> <a:b> <a:d> } . ".repeat(11);
            format!("{other} {{ {b}one <a:p> ( {b}two {b}one ) }} => {{ {b}two <a:q> _:new , {b}one }} .")
        };
        let blanks = rule("_:");
        let rewritten = &parsed(&blanks).rules[11];
        let mut names = Vec::new();
        for t in rewritten.premise.iter().chain(&rewritten.conclusion).flatten() {
            let members = match t {
                Term::List(ms) => &ms[..],
                t => std::slice::from_ref(t),
            };
            names.extend(members.iter().filter_map(|t| match t {
                Term::Var(v) => Some(v.as_str()),
                _ => None,
            }));
        }
        assert_eq!(names.len(), 6, "{names:?}");
        assert!(names.iter().all(|n| n.starts_with("__bn.11.")), "{names:?}");
        assert_eq!(
            smallest_allowance(&blanks) - smallest_allowance(&rule("?")),
            label_table_bytes(3) + names.iter().map(|n| n.len()).sum::<usize>()
        );
    }

    /// The charge for a table of `n` labels covers what the standard table allocates: a
    /// slot and a control byte for each bucket, of which at most 7 of 8 are used.
    #[test]
    fn the_charge_for_a_label_table_covers_its_buckets() {
        for n in 1..500 {
            let set = std::collections::HashSet::<&str>::with_capacity(n);
            let buckets = (set.capacity() * 8 / 7).next_power_of_two();
            let used = buckets * (std::mem::size_of::<&str>() + 1);
            let charged = label_table_bytes(n);
            assert!(used <= charged, "{n} labels use {used} bytes, not {charged}");
            assert!(charged <= 2 * used + 64, "{n} labels use {used} bytes, not {charged}");
        }
    }

    /// The table of the document's own labels is charged, and so is a label under `@forSome`:
    /// as the scope's entry, and once more as a label in use.
    #[test]
    fn the_labels_that_a_generated_one_avoids_are_charged() {
        let doc = |b: &str| format!("_:{b}1 <a:p> _:{b}2 . [] <a:p> <a:o> .");
        assert_eq!(
            smallest_allowance(&doc("_b")) - smallest_allowance(&doc("xb")),
            label_table_bytes(2)
        );
        let src = "@forSome <http://ex/x> . <http://ex/x> <a:p> <a:o> .";
        let terms = parsed(src).facts.iter().flatten().map(super::super::bounded::term_bytes).sum::<usize>();
        let label = "__ex_x".len();
        let scope = "http://ex/x".len()
            + label
            + super::super::bounded::TERM_NODE_BYTES
            + std::mem::size_of::<(String, Term)>();
        assert_eq!(smallest_allowance(src), terms + scope + std::mem::size_of::<String>() + label);
    }

    /// The initial base is charged before it is copied: a base past the allowance stops
    /// the parse before it reads a byte (here, before the syntax error it would report).
    #[test]
    fn an_initial_base_past_the_allowance_is_refused_before_it_is_copied() {
        let base = format!("http://ex/{}/", "a".repeat(4096));
        let refused = parse_charged_checked("@@@", &base, std::iter::empty(), Some(1024));
        assert!(matches!(refused, Err(ParseFailure::Resource(_))), "refused for its base");
        let fits = parse_charged_checked("@@@", &base, std::iter::empty(), Some(1 << 20));
        assert!(matches!(fits, Err(ParseFailure::Syntax(_))), "a syntax error once it fits");
    }

    /// An absolute IRI is kept as written, and needs no room for the base.
    #[test]
    fn an_absolute_iri_needs_no_room_for_the_base() {
        let facts = "<http://ex/s> <http://ex/p> <http://ex/o> .";
        for n in [1, 100, 10_000] {
            let base = format!("http://ex/{}/", "a".repeat(n));
            let src = format!("@base <{base}> . {facts}");
            assert_eq!(smallest_allowance(&src), base.len() + smallest_allowance(facts));
        }
    }

    /// A named property list (`[ id <s> … ]`) is built once: the node it names is
    /// charged once, and each statement that keeps it once more.
    #[test]
    fn a_named_property_list_that_fits_the_allowance_exactly_is_accepted() {
        for src in [
            "<http://ex/a> <http://ex/b> [ id <http://ex/s> ] .",
            "<http://ex/a> <http://ex/b> [ id <http://ex/s> <http://ex/p> <http://ex/o> ] .",
            "[ id <http://ex/s> <http://ex/p> <http://ex/o> ] <http://ex/q> <http://ex/r> .",
        ] {
            let Ok(parsed) = parse_charged_checked(src, "", std::iter::empty(), None) else {
                panic!("{src} is N3")
            };
            let fits: usize =
                parsed.facts.iter().flatten().map(super::super::bounded::term_bytes).sum();
            assert!(
                parse_charged_checked(src, "", std::iter::empty(), Some(fits)).is_ok(),
                "{src} fits {fits} bytes"
            );
            assert!(
                matches!(
                    parse_charged_checked(src, "", std::iter::empty(), Some(fits - 1)),
                    Err(ParseFailure::Resource(_))
                ),
                "{src} does not fit {} bytes",
                fits - 1
            );
        }
    }

    /// A formula-level universal's per-mention name (`?__uf.<n>.<iri>`) is charged before
    /// it is built, at the size it has. A formula fact holding mentions at several de Bruijn
    /// distances needs exactly its terms' bytes plus the declaration's scope entry (the
    /// declared IRI kept as the key, the marker string, its node and the map entry), and is
    /// refused one byte short.
    #[test]
    fn formula_universal_mentions_fit_the_allowance_exactly() {
        let declaration = "http://ex/x".len()
            + FORMULA_UNIVERSAL.len()
            + super::super::bounded::TERM_NODE_BYTES
            + std::mem::size_of::<(String, Term)>();
        for src in [
            "<http://ex/a> <http://ex/p> { @forAll <http://ex/x> . <http://ex/x> <http://ex/q> <http://ex/z> } .",
            "<http://ex/a> <http://ex/p> { @forAll <http://ex/x> . <http://ex/x> <http://ex/q> { <http://ex/x> <http://ex/r> <http://ex/x> } } .",
        ] {
            let Ok(parsed) = parse_charged_checked(src, "", std::iter::empty(), None) else {
                panic!("{src} is N3")
            };
            let fits: usize = declaration
                + parsed.facts.iter().flatten().map(super::super::bounded::term_bytes).sum::<usize>();
            assert!(
                parse_charged_checked(src, "", std::iter::empty(), Some(fits)).is_ok(),
                "{src} fits {fits} bytes"
            );
            assert!(
                matches!(
                    parse_charged_checked(src, "", std::iter::empty(), Some(fits - 1)),
                    Err(ParseFailure::Resource(_))
                ),
                "{src} does not fit {} bytes",
                fits - 1
            );
        }
    }

    fn iri(s: &str) -> Term {
        Term::Iri(s.into())
    }

    fn charged_parser(src: &str) -> Parser<'_> {
        let mut p = Parser::new(src);
        p.left = Some(usize::MAX);
        p.allowance = usize::MAX;
        p
    }

    #[test]
    fn plain_iris_match_charged_terms_and_decline_without_consuming_input() {
        for (src, direct) in [
            ("<αβ>!<p> ^ <q> .", true),
            ("<>^^<type> .", true),
            ("<http://www.w3.org/1999/02/22-rdf-syntax-ns#nil> .", true),
            (": \t# comment\n.", true),
            (":abc_-:3 ! :p .", true),
            (":12345678901234 .", true),
            (":123456789012345 .", false),
            (":12345678901234é .", false),
            ("x2:key\r\n.", true),
            ("true:value .", true),
            ("true .", false),
            ("_:label .", false),
            (":a.b .", false),
            (":last.", false),
            (":é .", false),
            (r":a\!b .", false),
            ("other:term .", false),
            ("<< ?s ?p ?o >> .", false),
            (r"<a\u0042é\U0001F600> .", false),
            (r"<a\u003e> .", false),
            ("<unterminated", false),
            ("<a b> .", false),
            (r"<a\u005cb> .", false),
        ] {
            let mut fast = Parser::new(src);
            let mut general = charged_parser(src);
            for p in [&mut fast, &mut general] {
                p.first_prefix = Some(("", "urn:".into()));
                p.prefixes.insert("x2", "urn:two:".into());
                p.prefixes.insert("true", "urn:bool:".into());
            }
            let (mut rows, mut expected) = (vec![], vec![]);
            assert_eq!(fast.term(&mut rows), general.term(&mut expected), "{src}");
            assert_eq!((fast.i, rows), (general.i, expected), "{src}");
            assert_eq!(fast.plain_terms, usize::from(direct), "{src}");
            assert_eq!(general.plain_terms, 0);
        }
        // Both parsers use the same IRIREF scanner. Check its forbidden bytes
        // independently, including the corresponding Unicode escapes.
        for b in (0..=b' ').chain(*b"<\"{}|^`") {
            for src in [format!("<a{}b>", b as char), format!("<a\\u{b:04x}b>")] {
                let mut p = Parser::new(&src);
                assert!(p.term(&mut vec![]).is_err(), "{src:?}");
                assert_eq!(p.plain_terms, 0);
            }
        }
    }

    #[test]
    fn plain_iris_leave_long_prefixed_names_to_the_lexer() {
        let long = "abcdef0123456789".repeat(8);
        for (prefix, local) in [("key", long.as_str()), (long.as_str(), "value")] {
            for suffix in [".", " .", ".more .", ", 'other' ."] {
                let src = format!(
                    "@prefix : <urn:> . @prefix {prefix}: <urn:key:> . :s :p {prefix}:{local}{suffix}"
                );
                let mut fast = Parser::new(&src);
                let expected = charged_parser(&src).document().unwrap();
                assert_eq!(fast.document().unwrap(), expected, "{src}");
                assert_eq!(fast.plain_statements, 0, "{src}");
                // Only the short subject and predicate take the term shortcut.
                assert_eq!(fast.plain_terms, 2, "{src}");
            }
        }
    }

    #[test]
    fn plain_iris_observe_declarations_scopes_and_dialect() {
        for (src, strict, direct) in [
            (
                "@prefix : <x> . :s :p :o . @prefix : <y> . :s :p :o .",
                false,
                2,
            ),
            (
                "<s><-p><o>. <x> <p> <http://www.w3.org/1999/02/22-rdf-syntax-ns#nil> .",
                false,
                2,
            ),
            ("<s> <=> <o> .", false, 1),
            ("<s> <- <p> <o> .", false, 0),
            ("<s> <p> <o>!<q> .", false, 0),
            ("<s> <p> <o>, <b> ; <q> <c> .", false, 0),
            ("<s> <p> # comment\n <o> .", false, 0),
            ("<s> <p> <o>", false, 0),
            ("@base <http://ex/> . <s> <p> <o> .", false, 0),
            ("@forAll <s> . <s> <p> <o> .", false, 0),
            ("@forSome <o> . <s> <p> <o> .", false, 0),
            ("{ <s> <p> <o> } => { <x> <y> <z> } .", false, 0),
            ("@prefix : <x> . :s :p :-bad .", true, 0),
        ] {
            let mut fast = Parser::new(src);
            let mut general = charged_parser(src);
            fast.strict = strict;
            general.strict = strict;
            assert_eq!(fast.document(), general.document(), "{src}");
            assert_eq!(fast.plain_statements, direct, "{src}");
            assert_eq!(general.plain_statements, 0);
        }
    }

    #[test]
    fn terms_stop_at_the_next_token_and_only_n3_continues_paths() {
        let one = Term::Blank("__path1".into());
        let two = Term::Blank("__path2".into());
        for gap in [" ", "\t# ignored ! ^\r\n", "\u{b}\u{c}", " # é\n # .\n"] {
            for strict in [false, true] {
                for suffix in ["", "! <p> ^ <q>", "^^ <dt>"] {
                    let src = format!("<s>{gap}{}{gap};", suffix.replace(' ', gap));
                    let mut p = Parser::new(&src);
                    p.strict = strict;
                    let mut rows = Vec::new();
                    let term = p.term(&mut rows).unwrap();
                    if !strict && suffix.starts_with('!') {
                        assert_eq!(term, two);
                        assert_eq!(
                            rows,
                            [
                                [iri("s"), iri("p"), one.clone()],
                                [two.clone(), iri("q"), one.clone()],
                            ]
                        );
                    } else {
                        assert_eq!(term, iri("s"));
                        assert!(rows.is_empty());
                    }
                    let next = if strict && !suffix.is_empty() {
                        suffix.as_bytes()[0]
                    } else {
                        b';'
                    };
                    assert_eq!(p.peek(), Some(next), "{src:?}");
                }
            }
        }
    }

    #[test]
    fn token_probes_leave_separators_to_the_enclosing_production() {
        let mut p = Parser::new(" # comment\n@prefix");
        assert!(!p.starts_with("@prefix"));
        assert!(!p.starts_with_ci("BASE"));
        assert!(!p.keyword("is"));
        assert!(!p.eat(b'@'));
        assert_eq!(p.i, 0);
        p.ws();
        assert!(p.starts_with("@prefix"));

        let turtle = |s: &str| parse_turtle_with_base(s, "").map(|p| p.facts);
        for src in [
            "@base <urn:base> . @prefix e: <urn:> . e:s e:p e:o , e:r ; ; a e:t ; .",
            "PrEfIx e: <urn:> _ :s e:p e:o .",
            r"@prefix ÅѠ: <urn:é/> . ÅѠ:β\.🙂 ÅѠ:p <é\u00E9Ѡ> .",
            "[ <p> <o> ] <q> ( <a> <b> ) .",
            "@forAll <x> , <y> . <x> is <p> of <y> .",
            "@keywords a , is , of . [ id <s> <p> <o> ] @is <q> @of <t> .",
        ] {
            let spaced = src.replace(' ', " # separator\n");
            assert_eq!(parse(&spaced).unwrap().facts, parse(src).unwrap().facts);
            assert_eq!(turtle(&spaced), turtle(src));
        }
    }

    #[test]
    fn unescaped_iri_tokens_borrow_the_source_and_match_decoded_tokens() {
        // The delimiter after each spelling belongs to the enclosing production.
        for (plain, escaped, expected) in [
            ("<é/Ѡ🙂>", r"<\u00E9/Ѡ\U0001F642>", "é/Ѡ🙂"),
            ("<aβb>", r"<\u0061β\u0062>", "aβb"),
            ("é:Ѡ.x-y", r"é:Ѡ\.x\-y", "é:Ѡ.x-y"),
            ("e:_%23", r"e:\_%23", "e:_%23"),
        ] {
            for strict in [false, true] {
                for (spelling, borrowed) in [(plain, true), (escaped, false)] {
                    let text = format!("{spelling};");
                    let mut p = Parser::new(&text);
                    p.strict = strict;
                    let token = if spelling.starts_with('<') {
                        p.iriref_token()
                    } else {
                        p.pname_token()
                    }
                    .unwrap();
                    assert_eq!(token, expected);
                    assert_eq!(matches!(token, Cow::Borrowed(_)), borrowed, "{text}");
                    assert_eq!(p.peek(), Some(b';'));
                }
            }
        }
        assert!(matches!(
            Parser::new("<>").iriref_token(),
            Ok(Cow::Borrowed(""))
        ));
    }

    #[test]
    fn inline_namespace_matches_the_map_through_redeclarations() {
        // Declare an unused prefix first to force all the tested names
        // through the map. Equal offsets make diagnostics comparable too.
        let extra = "@prefix unused: <urn:other:> . ";
        for (name, body) in [
            (
                "",
                r#":s :p :o, :a:b . @prefix : <new/> . :s :p "x"^^:dt ."#,
            ),
            (
                "é",
                r"é:s é:p é:a\#b . @prefix éx: <urn:q:> . éx:s é:p é:x:y .",
            ),
            (
                "e.g",
                "e.g:s e.g:p e.g:o . @prefix e.g: <#> . e.g:s a e.g:v .",
            ),
            ("a", "a:s a a:o . @prefix ab: <urn:q:> . ab:s a:p ab:x ."),
            (
                "p",
                "@prefix q: <urn:q:> . q:x p:y q:z . PREFIX p: <urn:new:> p:s q:p p:o .",
            ),
            (
                "p",
                "{ @prefix p: <urn:inner:> . p:x p:y p:z } => { p:s p:p p:o } .",
            ),
            (
                "rdf",
                "rdf:s rdf:type rdf:nil . @prefix rdf: <urn:next:> . rdf:s a rdf:o .",
            ),
            ("", "@keywords a, is . s a o ."),
            ("e", "@forAll e:s . { e:s e:p e:o } => { e:s e:q e:o } ."),
            ("e", "e:s e:p missing:o ."),
            ("e", "e:s e:p bad ."),
        ] {
            let doc = format!("@prefix {name}: <urn:first:> . {body}");
            let direct = format!("{}{doc}", " ".repeat(extra.len()));
            let mapped = format!("{extra}{doc}");
            for (strict, limit) in [(false, None), (true, None), (false, Some(usize::MAX))] {
                let run = |src: &str, in_map| {
                    let mut p = Parser::new(src);
                    p.strict = strict;
                    p.left = limit;
                    p.allowance = limit.unwrap_or(0);
                    let result = p.document();
                    let entry = p.prefixes.get_key_value(name);
                    assert_eq!(entry.is_some(), in_map, "{src}");
                    if let Some((key, _)) = entry {
                        assert!(src.as_bytes().as_ptr_range().contains(&key.as_ptr()));
                    }
                    result
                };
                assert_eq!(run(&direct, false), run(&mapped, true), "{doc}");
            }
        }
    }

    #[test]
    fn prefix_expansion_charges_decoded_terms_and_keeps_escaped_delimiters() {
        let prefix = "@prefix e: <urn:> . ";
        let expected = [[iri("urn:é"), iri("urn:p"), iri("urn:a#Ѡ;b")]];
        let fits = std::mem::size_of::<(String, String)>()
            + "e".len()
            + "urn:".len()
            + expected[0]
                .iter()
                .map(super::super::bounded::term_bytes)
                .sum::<usize>();
        for body in [r"e:é e:p e:a\#Ѡ\;b .", r"<urn:\u00e9> e:p <urn:a#Ѡ;b> ."] {
            let src = format!("{prefix}{body}");
            assert_eq!(parse_turtle_with_base(&src, "").unwrap().facts, expected);
            let charged = |n| parse_charged_checked(&src, "", std::iter::empty(), Some(n));
            let Ok(doc) = charged(fits) else {
                panic!("{src} should fit")
            };
            assert_eq!(doc.facts, expected);
            assert!(matches!(charged(fits - 1), Err(ParseFailure::Resource(_))));
        }
    }

    #[test]
    fn prefixed_names_and_a_keyword_and_base_resolution() {
        // @base resolves the relative IRI <Alice>; `a` is rdf:type; the prefixed name expands.
        let p = parse_with_base(
            "@prefix ex: <http://ex/> . <Alice> a ex:Person .",
            "http://base/",
        )
        .expect("valid turtle-ish N3");
        assert_eq!(p.facts.len(), 1);
        assert_eq!(
            p.facts[0],
            [iri("http://base/Alice"), iri(RDF_TYPE), iri("http://ex/Person")],
            "relative subject resolved against @base; `a` -> rdf:type; prefix expanded"
        );
        assert_eq!(p.base, "http://base/");
    }

    #[test]
    fn typed_lang_bool_integer_decimal_double_literals() {
        let p = parse(
            r#"<http://ex/s> <http://ex/p> "txt"@en, "v"^^<http://ex/dt>, true, 42, 3.5, 6.0e2 ."#,
        )
        .expect("literal object list");
        let objs: Vec<&Term> = p.facts.iter().map(|t| &t[2]).collect();
        let rdf_lang_string = "http://www.w3.org/1999/02/22-rdf-syntax-ns#langString";
        assert!(
            objs.contains(&&Term::Lit("txt".into(), rdf_lang_string.into(), Some("en".into()))),
            "lang-tagged literal carries rdf:langString + the lowercased tag"
        );
        assert!(objs.contains(&&Term::Lit("v".into(), "http://ex/dt".into(), None)), "typed");
        assert!(objs.contains(&&Term::Lit("true".into(), XSD_BOOLEAN.into(), None)), "boolean");
        assert!(objs.contains(&&Term::Lit("42".into(), XSD_INTEGER.into(), None)), "integer");
        assert!(objs.contains(&&Term::Lit("3.5".into(), XSD_DECIMAL.into(), None)), "decimal");
        assert!(objs.contains(&&Term::Lit("6.0e2".into(), XSD_DOUBLE.into(), None)), "double");
    }

    #[test]
    fn forward_and_backward_rules_and_sameas_sugar() {
        // `=>` is a forward rule; `<=` is a backward rule; `=` is owl:sameAs sugar.
        let p = parse(
            "{ ?x <http://ex/p> ?y } => { ?x <http://ex/q> ?y } .\n\
             { <http://ex/a> <http://ex/r> <http://ex/b> } <= true .\n\
             <http://ex/a> = <http://ex/b> .",
        )
        .expect("rules + sameAs");
        assert_eq!(p.rules.len(), 1, "one forward rule");
        assert_eq!(p.rules[0].premise.len(), 1);
        assert_eq!(p.rules[0].conclusion.len(), 1);
        assert_eq!(p.backward_rules.len(), 1, "one backward rule");
        assert!(p.backward_rules[0].premise.is_empty(), "`<= true` is an empty premise");
        assert!(
            p.facts.iter().any(|t| t[1] == iri(OWL_SAME_AS)),
            "`=` desugars to owl:sameAs"
        );
    }

    #[test]
    fn is_of_inverse_predicate_swaps_subject_object() {
        // `<http://ex/b> is <http://ex/p> of <http://ex/a>` asserts (a p b) — inverse predicate.
        let p = parse("<http://ex/b> is <http://ex/p> of <http://ex/a> .").expect("is..of");
        assert_eq!(
            p.facts[0],
            [iri("http://ex/a"), iri("http://ex/p"), iri("http://ex/b")],
            "`X is P of Y` asserts (Y P X)"
        );
    }

    #[test]
    fn collection_expands_to_first_rest_nil() {
        // A `( ... )` list object is materialised as an N3 List term value.
        let p = parse("<http://ex/s> <http://ex/p> ( <http://ex/a> <http://ex/b> ) .")
            .expect("collection");
        match &p.facts[0][2] {
            Term::List(items) => {
                assert_eq!(items, &vec![iri("http://ex/a"), iri("http://ex/b")], "list members");
            }
            other => panic!("expected a List object, got {other:?}"),
        }
    }

    #[test]
    fn predicate_and_object_lists_with_semicolon_and_comma() {
        // `;` shares the subject; `,` shares subject+predicate.
        let p = parse(
            "<http://ex/s> <http://ex/p> <http://ex/o1>, <http://ex/o2> ; <http://ex/q> <http://ex/o3> .",
        )
        .expect("predicate/object lists");
        assert_eq!(p.facts.len(), 3, "two objects on p + one on q");
        assert!(p.facts.iter().all(|t| t[0] == iri("http://ex/s")), "subject shared via `;`");
    }

    #[test]
    fn strict_turtle_rejects_n3_only_constructs() {
        // parse_turtle_with_base is STRICT W3C Turtle: N3-only forms are syntax errors.
        for src in [
            "{ ?x <http://ex/p> ?y } => { ?x <http://ex/q> ?y } .", // formula + =>
            "?x <http://ex/p> <http://ex/o> .",                     // ?var
            "<http://ex/a> = <http://ex/b> .",                      // = sugar
            "<http://ex/b> is <http://ex/p> of <http://ex/a> .",    // is..of
        ] {
            assert!(
                parse_turtle_with_base(src, "").is_err(),
                "strict Turtle must reject N3-only construct: {src}"
            );
        }
        // ...but it ACCEPTS plain Turtle.
        let ok = parse_turtle_with_base("<http://ex/s> <http://ex/p> <http://ex/o> .", "")
            .expect("plain turtle accepted in strict mode");
        assert_eq!(ok.facts.len(), 1);
        assert!(ok.rules.is_empty() && ok.backward_rules.is_empty());
    }

    #[test]
    fn malformed_input_returns_err_not_panic() {
        // Each is a genuinely-broken document the parser must REPORT (Err) rather than panic on —
        // exercising distinct error-return branches.
        for bad in [
            "<http://ex/s> <http://ex/p>",                  // missing object + terminator
            "<http://ex/s> <http://ex/p> \"unterminated .", // unterminated string literal
            "{ ?x <http://ex/p> ?y => .",                   // unbalanced formula brace
            "<http://ex/s> <http://ex/p> \"v\"@1bad .",      // invalid language tag (digit-led)
        ] {
            assert!(parse(bad).is_err(), "expected a parse error for: {bad:?}");
        }
    }

    /// `n` levels of one recursive production around `:z`, each level one parser nesting
    /// level (#6732).
    pub(in crate::n3) fn nested(production: &str, n: usize) -> String {
        let mut t = String::from(":z");
        for _ in 0..n {
            t = match production {
                "list" => format!("({t})"),
                "formula" => format!("{{ :a :b {t} }}"),
                "formula subject" => format!("{{ {t} :b :c }}"),
                "blank node object" => format!("[ :p {t} ]"),
                "blank node predicate" => format!("[ {t} :o ]"),
                "is of" => format!("[ is {t} of :o ]"),
                "inverse predicate" => format!("[ <- {t} :o ]"),
                "quoted triple" => format!("<< {t} :p :o >>"),
                "triple term" => format!("<<( :s :p {t} )>>"),
                "path forward" => format!(":x!({t})"),
                "path backward" => format!(":x^[ :p {t} ]"),
                _ => unreachable!("{production}"),
            };
        }
        format!("@prefix : <http://ex/> .\n:s :p {t} .\n")
    }

    /// The recursive productions [`nested`] builds; the first two are also Turtle.
    pub(in crate::n3) const PRODUCTIONS: [&str; 11] = [
        "list",
        "blank node object",
        "blank node predicate",
        "formula",
        "formula subject",
        "is of",
        "inverse predicate",
        "quoted triple",
        "triple term",
        "path forward",
        "path backward",
    ];

    /// Run `f` on a thread with the smallest stack the parser supports.
    pub(in crate::n3) fn on_small_stack<T: Send + 'static>(
        f: impl FnOnce() -> T + Send + 'static,
    ) -> T {
        std::thread::Builder::new()
            .stack_size(2 << 20)
            .spawn(f)
            .expect("spawn")
            .join()
            .unwrap_or_else(|e| std::panic::resume_unwind(e))
    }

    /// #6732: every recursive production nested to the parser's limit parses on a 2 MiB
    /// stack, and one level more is the nesting-limit error, never a stack overflow.
    #[test]
    fn nesting_to_the_limit_fits_a_small_stack_for_every_production() {
        let limit = super::super::bounded::parse_depth();
        let past = format!("nesting deeper than {limit}");
        for production in PRODUCTIONS {
            let past = past.clone();
            let (at, over, turtle) = on_small_stack(move || {
                let turtle = matches!(production, "list" | "blank node object").then(|| {
                    let turtle = |n| parse_turtle_with_base(&nested(production, n), "").map(drop);
                    (turtle(limit), turtle(limit + 1))
                });
                (
                    parse(&nested(production, limit)).map(drop),
                    parse(&nested(production, limit + 1)).map(drop),
                    turtle,
                )
            });
            assert_eq!(at, Ok(()), "{production} at the limit");
            assert_eq!(over, Err(past.clone()), "{production} past the limit");
            if let Some((at, over)) = turtle {
                assert_eq!(at, Ok(()), "{production} at the limit, Turtle");
                assert_eq!(
                    over,
                    Err(past.clone()),
                    "{production} past the limit, Turtle"
                );
            }
        }
    }
}
