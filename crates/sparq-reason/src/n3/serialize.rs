//! N3 surface-syntax **serialization** — the crate's single writer for [`Term`]s, ground
//! statements, and (`sq-xqchl.2`) whole RULES.
//!
//! The term/statement writers moved here from `incremental` (which used them as the
//! fallback / differential-oracle path) so the rule writer below shares ONE definition of
//! how a term is rendered — a second copy is how a serializer and its parser drift apart.
//! The writers are split by construction (see `Unit`): the EXACT writers ([`write_term`],
//! [`write_statement`], [`serialize_facts`], [`write_rule`]) return text that parses back
//! to the same terms — blank labels verbatim, language tags already lowercase, plain strings
//! re-acquiring `xsd:string`, IRIs `IRIREF`-escaped — or a [`NotRepresentable`] error, never
//! a fallback spelling; ordinary backward variables receive a bijective legal spelling.
//! The DISPLAY writers ([`display_lossy`], [`statement_display_lossy`])
//! always produce text, for people to read only. Identity comes from [`statement_keys`].
//!
//! # Echoing rules back out (EYE `--pass-all` / `--pass-all-ground`)
//!
//! The forward chainer CONSUMES rules — [`crate::reason_n3`] returns only entailed ground
//! facts — so a caller that wants EYE's "deductive closure PLUS the rules" output needs the
//! rules rendered back into N3. [`write_rule`] does that from the PARSED rule (not the
//! source text), which is why two details differ from the input document verbatim:
//!
//! * **Premise blank nodes.** The parser rewrites a rule-scoped premise blank `_:x` to a
//!   fresh rule variable `?__bn.<rule>.x` (N3 semantics: a premise existential matches like a
//!   variable). [`write_rule`] maps that name back to `_:x`, so the emitted rule re-parses
//!   to the same rule rather than leaking an engine-internal variable name. The name is one
//!   no document can write — an N3 variable name cannot contain a `.` — so this reverses the
//!   parser's own rewrite and only that: a source variable spelled `?__bn0_x` is legal, is
//!   NOT the rewrite, and stays a variable.
//! * **`@forAll` universals.** The parser reads a DOCUMENT-level `@forAll`-declared IRI as
//!   the variable `?__ua.<iri>` (`UNIVERSAL_VAR`), unforgeable for the same reason. It is
//!   written BACK as that IRI under one DOCUMENT-level `@forAll <iri> .` line before the
//!   first unit that uses it, which re-parses to the same variable (GH #5391, GH #6701
//!   review). A FORMULA-level declaration binds only in its formula (GH #6754,
//!   `FORMULA_UNIVERSAL`; a rule side's own are `PREMISE_UNIVERSAL` /
//!   `CONCLUSION_UNIVERSAL`), and is written back in that formula, before its first use. See `Unit`
//!   for the shapes the exact writers refuse. Only
//!   [`RuleVars::VarIris`], which grounds variables into `var:` IRIs and is not meant to be
//!   re-reasoned, names a universal by its local name.
//! * **Prefixes / layout.** Everything is written in full `<…>` IRI form, one statement per
//!   line — no `@prefix` declarations are reconstructed. The document is semantically the
//!   same N3, not byte-identical to the input.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use super::model::{Rule, Term};

const XSD_STRING: &str = "http://www.w3.org/2001/XMLSchema#string";

/// The SWAP **variable** namespace. A universal rule variable `?x` written as
/// `<http://www.w3.org/2000/10/swap/var#x>` is EYE's convention for a rule carried in a
/// document that must contain no syntactic variables — see [`RuleVars::VarIris`].
pub const VAR_NS: &str = "http://www.w3.org/2000/10/swap/var#";

/// The engine-internal prefix the N3 parser gives a rewritten premise blank node
/// (`_:x` in rule `i` becomes the variable `__bn.{i}.x`) — reversed by [`write_rule`].
///
/// The `.` is load-bearing, not decoration: the parser's variable-name lexer (`read_name`)
/// stops at a `.`, so NO variable a document can write is ever spelled this way. That is
/// what makes [`premise_blank_label`] a decode of the parser's own provenance rather than a
/// guess from a spelling a user could also pick — `?__bn0_x`, the underscore form, IS a
/// legal source variable and must stay a variable.
pub(super) const PREMISE_BLANK_VAR: &str = "__bn.";

/// The engine-internal prefix the N3 parser gives a DOCUMENT-level `@forAll` universal
/// (`@forAll :x` reads `:x` as the variable `__ua.<full IRI of :x>`; a formula-level one is
/// [`FORMULA_UNIVERSAL`]). The `.`
/// makes it unforgeable exactly as for [`PREMISE_BLANK_VAR`] — no source quickvar can be
/// spelled with it, so none can collide with or capture it — and keying on the full IRI
/// keeps `@forAll a:x, b:x` two variables.
pub(super) const UNIVERSAL_VAR: &str = "__ua.";

/// The engine-internal prefix of a FORMULA-level `@forAll` universal (GH #6754):
/// `@forAll :x` inside a formula reads each later mention of `:x` in that formula (and its
/// inner formulae) as `__uf.<n>.<full IRI>`, where `n` is the number of formula boundaries
/// between the mention and the declaring formula (a de Bruijn index; 0 at the declaring
/// formula's own top level). The name is canonical — it depends only on the term's own
/// structure, so two copies of one closed formula are the same term wherever they sit —
/// and unforgeable for the same reason as [`UNIVERSAL_VAR`].
pub(super) const FORMULA_UNIVERSAL: &str = "__uf.";

/// A rule PREMISE's own formula-level universal (`__up.<iri>`), renamed from
/// [`FORMULA_UNIVERSAL`] for the firing's independence check. Only that
/// premise can mention it, so no other formula's binder can capture or be captured by it.
pub(super) const PREMISE_UNIVERSAL: &str = "__up.";

/// A rule CONCLUSION's own formula-level universal (`__uc.<iri>`), renamed like
/// [`PREMISE_UNIVERSAL`]. A forward firing asserts the conclusion, which puts its own
/// universals at document level (`__ua.<iri>`); a backward rule matches goals through it.
pub(super) const CONCLUSION_UNIVERSAL: &str = "__uc.";

/// A formula-level universal taken apart: its de Bruijn distance and declared IRI.
pub(super) fn formula_universal(v: &str) -> Option<(usize, &str)> {
    let (n, iri) = v.strip_prefix(FORMULA_UNIVERSAL)?.split_once('.')?;
    // At most nine digits, so the value fits (the parser's nesting limit keeps it far
    // below that).
    if n.is_empty() || n.len() > 9 || !n.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((n.bytes().fold(0, |a, b| a * 10 + usize::from(b - b'0')), iri))
}

/// `v` with the backward chainer's freshened-copy prefixes (`__bw<n>.`, one chunk per rule
/// application the variable was standardized apart by, `<n>` the FINGERPRINT of the proof-tree
/// node that application sits at — `BwPath`) stripped, when what remains is an `@forAll`
/// universal. Escaped `__bx<n>.` copies retain the same universal-copy refusal at output.
/// Each chunk's digits are read by maximal munch, so a name decomposes only one way.
fn universal_base(v: &str) -> Option<&str> {
    // A copied universal starts with its own marker, or has another internal prefix
    // after the first application separator. Ordinary original names need no decoding.
    if !v.starts_with(UNIVERSAL_VAR)
        && !v
            .split_once(super::MINTED_VAR_SEPARATOR)
            .is_some_and(|(_, original)| original.starts_with("__"))
    {
        return None;
    }
    let mut rest = v;
    loop {
        if rest.starts_with(UNIVERSAL_VAR) {
            return Some(rest);
        }
        rest = super::minted_parts(rest)
            .or_else(|| super::escaped_parts(rest))?
            .1;
    }
}

/// An `@forAll` universal variable name taken apart: its declared IRI and its base name
/// (backward-chaining copy prefixes stripped). `None` for any other variable.
///
/// Besides the parser's own names this accepts the backward chainer's freshened copies
/// (`rename_vars` prefixes `__bw<n>.`): standardizing a rule apart must not strip a
/// universal of its provenance. Exact, not heuristic: the `.` cannot occur in a source
/// variable name.
pub(super) fn universal(v: &str) -> Option<(&str, &str)> {
    let base = universal_base(v)?;
    Some((base.strip_prefix(UNIVERSAL_VAR)?, base))
}

/// The declared IRI behind an `@forAll` universal variable name, or `None` for any other
/// variable ([`universal`]).
pub(super) fn universal_iri(v: &str) -> Option<&str> {
    universal(v).map(|u| u.0)
}

/// `name` made into something the parser's variable lexer reads back whole: every
/// character a variable name cannot carry becomes `_` (`u` when nothing is left).
fn sanitize_name(name: &str) -> String {
    let s: String = name
        .chars()
        .map(|c| match c {
            'a'..='z' | 'A'..='Z' | '0'..='9' | '_' | '-' => c,
            _ if !c.is_ascii() => c,
            _ => '_',
        })
        .collect();
    if s.is_empty() { "u".to_string() } else { s }
}

/// The declared IRI's local name as a variable-name base ([`sanitize_name`]).
pub(super) fn local_name(iri: &str) -> String {
    sanitize_name(iri.rsplit(['#', '/']).next().unwrap_or(iri))
}

/// Can `?name` be written as is — does the parser's `read_name` read exactly `name` back?
fn spellable_var(name: &str) -> bool {
    !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || !c.is_ascii())
}

/// The common generated spelling needs only its one internal separator changed to `_`.
/// Complex original names retain an explicit spelling in the unit's plan.
fn default_generated(v: &str, out: &mut String) -> bool {
    let Some((prefix, original)) = generated_spelling(v) else {
        return false;
    };
    write_generated(prefix, original, out);
    true
}

fn generated_spelling(v: &str) -> Option<(&str, &str)> {
    let (_, original) = super::minted_parts(v).or_else(|| super::escaped_parts(v))?;
    if !spellable_var(original) {
        return None;
    }
    let end = v.len() - original.len() - super::MINTED_VAR_SEPARATOR.len_utf8();
    Some((&v[..end], original))
}

fn write_generated(prefix: &str, original: &str, out: &mut String) {
    out.push_str(prefix);
    out.push('_');
    out.push_str(original);
}

/// Simple generated spellings are injective: tag, digits and original name each retain
/// their own boundary. Only a source spelling with a generated tag, or a complex name,
/// can require an exception. Display plans still reserve their universal fallback names.
fn needs_generated_plan(v: &str) -> bool {
    // This is a collision hint, not validation: Unit::exact still rejects unsupported
    // prefixes. A simple suffix needs no repeated fingerprint decoding here.
    match v.split_once(super::MINTED_VAR_SEPARATOR) {
        Some((_, original)) => !spellable_var(original),
        None => v.starts_with(super::MINTED_VAR) || v.starts_with(super::ESCAPED_VAR),
    }
}

/// Write `iri` as an N3 `IRIREF`, `<…>`. A backslash is the one character the parser can
/// DECODE into an IRI (from `\`) that it does not accept raw, so it goes back out
/// escaped. The other characters `IRIREF` forbids (controls, space, `<>"{}|^` and the
/// backtick) are escaped the same way; the parser refuses them even escaped, so an IRI
/// carrying one (which no parse can have produced) is not representable in N3 at all.
fn write_iriref(iri: &str, out: &mut String) {
    out.push('<');
    for c in iri.chars() {
        if (c as u32) <= 0x20 || matches!(c, '<' | '>' | '"' | '{' | '}' | '|' | '^' | '`' | '\\') {
            out.push_str(&format!("\\u{:04X}", c as u32));
        } else {
            out.push(c);
        }
    }
    out.push('>');
}

/// Every IRI `t` mentions plainly (as an IRI term, at any depth).
fn plain_iris<'a>(t: &'a Term, out: &mut BTreeSet<&'a str>) {
    match t {
        Term::Iri(i) => {
            out.insert(i);
        }
        Term::List(ms) => ms.iter().for_each(|m| plain_iris(m, out)),
        Term::Triple(tr) => tr.iter().for_each(|m| plain_iris(m, out)),
        Term::Formula(ts) => ts.iter().flatten().for_each(|m| plain_iris(m, out)),
        _ => {}
    }
}

/// Does the IRI `iri` occur as an IRI term anywhere in `t` (any depth)? An `@forAll <iri>`
/// declaration captures every such occurrence after it in its scope, nested formulae
/// included.
fn mentions_iri(t: &Term, iri: &str) -> bool {
    match t {
        Term::Iri(i) => i == iri,
        Term::List(ms) => ms.iter().any(|m| mentions_iri(m, iri)),
        Term::Triple(tr) => tr.iter().any(|m| mentions_iri(m, iri)),
        Term::Formula(ts) => ts.iter().flatten().any(|m| mentions_iri(m, iri)),
        _ => false,
    }
}

/// Every variable name in `t`, at any depth.
fn all_vars<'a>(t: &'a Term, out: &mut BTreeSet<&'a str>) {
    match t {
        Term::Var(v) => {
            out.insert(v);
        }
        Term::List(ms) => ms.iter().for_each(|m| all_vars(m, out)),
        Term::Triple(tr) => tr.iter().for_each(|m| all_vars(m, out)),
        Term::Formula(ts) => ts.iter().flatten().for_each(|m| all_vars(m, out)),
        _ => {}
    }
}

/// Why a re-reasonable writer ([`write_term`], [`write_statement`], [`serialize_facts`],
/// [`write_rule`], [`crate::reason_n3_pass_all`]) refused: the input has no exact N3 form,
/// so any text written for it would re-parse — and re-reason — as something else.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotRepresentable {
    /// A universal has no place for its document-level `@forAll` in this output (a lone
    /// term or rule), or that declaration would capture a plain mention of its IRI. See
    /// `Unit`.
    UnrepresentableScope(String),
    /// Two distinct variables would be written as one (a universal and its
    /// backward-chaining copy, or two copies, anywhere in the output).
    MergesVariables(String),
    /// A variable whose internal name has no N3 spelling.
    Unspellable(String),
    /// The written text re-parses as something else — the parser normalizes a term, reads
    /// the statement as a rule, or rejects it.
    Reparse(String),
}

impl NotRepresentable {
    fn message(&self) -> &str {
        match self {
            Self::UnrepresentableScope(m) | Self::MergesVariables(m) | Self::Unspellable(m) | Self::Reparse(m) => m,
        }
    }

    /// The same refusal, its message prefixed with what was being written.
    fn within(self, what: &str) -> Self {
        let m = format!("{what}: {}", self.message());
        match self {
            Self::UnrepresentableScope(_) => Self::UnrepresentableScope(m),
            Self::MergesVariables(_) => Self::MergesVariables(m),
            Self::Unspellable(_) => Self::Unspellable(m),
            Self::Reparse(_) => Self::Reparse(m),
        }
    }
}

impl std::fmt::Display for NotRepresentable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for NotRepresentable {}

/// Why one universal of a unit has no placement ([`Unit::place`]).
enum Unplaced {
    /// The output declares no `@forAll` for it before the unit (a lone term or rule).
    NoOwner,
    /// A plain mention of the IRI in the unit would be captured by the declaration.
    Captured,
}

/// Every naming decision for ONE top-level unit of output — a statement (fact), a rule, or
/// a lone term — made before anything is written. A standalone unit plans its own names;
/// a document unit borrows the document-wide ordinary-variable spelling plan, alongside
/// the document-level declarations it sits under. Other units can therefore reserve a
/// spelling that this unit would otherwise use.
///
/// # Two writers, split by construction
///
/// * The **re-reasonable** writers ([`write_term`], [`write_statement`],
///   [`serialize_facts`], [`write_rule`], `write_document`) plan with [`Unit::exact`]. Their
///   output parses back to the very same terms, variable names of universals included, or
///   they return [`NotRepresentable`]. There is no fallback spelling.
///   Exactness is CHECKED, not predicted: after the static planning checks, every exact
///   writer re-parses its WHOLE output (the whole document for [`serialize_facts`] and
///   `write_document`) and compares it to its input up to one bijection over variables
///   that spans every statement ([`same`]), so any normalisation the parser applies, and
///   any many-to-one variable mapping, is a refusal. The cost is one parse of the written
///   text.
/// * The **display** writers ([`display_lossy`], [`statement_display_lossy`]) plan with
///   [`Unit::lossy`] and always produce text, for diagnostics a person reads. Their output
///   is not fed back to a parser anywhere in the crate.
///
/// # Scoping universals: where each is declared
///
/// A FORMULA-level universal (`__uf.<n>.<iri>`, GH #6754) is declared in the formula that
/// binds it — the one `n` formula boundaries out from the mention — with `@forAll <iri> .`
/// right before the first statement that mentions it ([`formula_declarations`]), which
/// re-parses to the same names when anything does. Refused, replaying the parser's scoping
/// over that plan
/// ([`NotRepresentable::UnrepresentableScope`]): a plain mention of that IRI the declaration
/// would capture, a mention the declaration of an inner formula would shadow, and a mention
/// whose declaring formula is not in the output.
///
/// A DOCUMENT-level universal is one variable, `__ua.<iri>`, in the whole document. So the
/// exact writers declare each ONCE, on a document `@forAll <iri> .` line
/// right before the first unit (fact or rule) that uses it: `serialize_facts` keeps the
/// facts' order; `write_document` orders its units so that every plain mention of an IRI
/// comes before its universal's line. That re-parses to the same variable. [`write_term`] and [`write_rule`] write no document, so
/// they refuse a universal ([`NotRepresentable::UnrepresentableScope`]); so does a plain
/// mention of a declared IRI in that unit or any later one, which the line would capture.
///
/// The GATE is the re-parse: every exact writer re-parses its whole output and requires the
/// same terms up to one variable bijection under which every universal keeps its EXACT
/// internal name (`log:equalTo` compares names). A placement that would change anything is
/// a refusal. A backward-chaining copy of a universal (`__bw<n>.__ua.<iri>`) can only be
/// spelled as `<iri>`, which reads back as the universal itself — a different term — so it
/// is refused ([`NotRepresentable::Unspellable`]).
///
/// Also refused: two distinct variables for one universal anywhere in the output (a
/// universal and its backward-chaining copy, or two copies:
/// [`NotRepresentable::MergesVariables`]); a variable whose internal name has no legal
/// spelling, except ordinary backward names written under a bijection
/// ([`NotRepresentable::Unspellable`]).
///
/// The display writers write every universal, throughout the unit, as a plain variable named the IRI's local name, then `_2`, `_3`, …
/// until it differs from every variable name in the unit (unspellable variables are
/// renamed the same way). Two different facts can therefore display alike, so identity —
/// provenance addressing — comes from [`statement_keys`], never from display strings.
struct Unit<'a> {
    /// Document-level universals (base names) declared OUTSIDE the unit, before it.
    outer: BTreeSet<String>,
    /// Universals (base names) written as a plain variable (display only) → that name.
    names: BTreeMap<String, String>,
    /// Spelling exceptions: collisions with a default generated spelling, and complex
    /// unspellable names. Ordinary generated names use their separator-replaced default.
    renamed: std::borrow::Cow<'a, BTreeMap<String, String>>,
}

impl<'a> Unit<'a> {
    /// The universals of the unit made of `terms` that cannot be written under `outer` (the
    /// universals, by base name, whose document-level `@forAll` is already declared before
    /// the unit), by base name with IRI and why.
    fn unplaced(terms: &[&Term], outer: &BTreeSet<String>) -> Vec<(String, String, Unplaced)> {
        let mut unplaced = Vec::new();
        for base in vars_of(terms.iter().copied()) {
            let Some((iri, base)) = universal(base) else { continue };
            if !outer.contains(base) {
                unplaced.push((base.to_string(), iri.to_string(), Unplaced::NoOwner));
            } else if terms.iter().any(|t| mentions_iri(t, iri)) {
                unplaced.push((base.to_string(), iri.to_string(), Unplaced::Captured));
            }
        }
        unplaced.dedup_by(|a, b| a.0 == b.0);
        unplaced
    }

    /// Plan the unit made of `terms` for an EXACT writer, under the document-level
    /// declarations `outer`: the plan, or why no exact N3 form exists.
    fn exact(
        terms: &[&Term],
        outer: &BTreeSet<String>,
        renamed: Option<&'a BTreeMap<String, String>>,
    ) -> Result<Unit<'a>, NotRepresentable> {
        let mut vars = BTreeSet::new();
        terms.iter().for_each(|t| all_vars(t, &mut vars));
        check_no_merge(vars.iter().copied())?;
        if let Some(v) = vars.iter().find(|v| {
            !binder_named(v) && !spellable_var(v) && !super::minted_var(v) && !super::escaped_var(v)
        }) {
            return Err(NotRepresentable::Unspellable(format!(
                "the variable `{v}` has no N3 spelling"
            )));
        }
        // A backward-chaining copy (`__bw<n>.__ua.<iri>`) is a DIFFERENT term from the
        // universal: N3 text can only spell it as `<iri>`, which reads back as `__ua.<iri>`
        // and so compares differently under `log:equalTo` (GH #6701 review round 13).
        if let Some((v, iri)) = vars.iter().find_map(|v| universal(v).filter(|u| u.1 != *v).map(|u| (v, u.0))) {
            return Err(NotRepresentable::Unspellable(format!(
                "the variable `{v}` is a backward-chaining copy of the @forAll universal <{iri}>; N3 text can only \
                 spell it as <{iri}>, which reads back as the universal itself, a different term"
            )));
        }
        if let Some(why) = terms.iter().find_map(|t| formula_scope_problem(t, &mut Vec::new())) {
            return Err(NotRepresentable::UnrepresentableScope(why));
        }
        if let Some((_, iri, why)) = Unit::unplaced(terms, outer).first() {
            return Err(NotRepresentable::UnrepresentableScope(match why {
                Unplaced::NoOwner => format!(
                    "the @forAll universal <{iri}> needs a document-level @forAll line, and this output is not \
                     a document that can declare it before the unit"
                ),
                Unplaced::Captured => format!(
                    "the document-level @forAll <{iri}> declaration would also capture a plain mention of <{iri}>"
                ),
            }));
        }
        // Ordinary backward names can be written under a bijective plain-variable
        // renaming. Universal copies still require the exact-name refusal above.
        let renamed = match renamed {
            Some(plan) => std::borrow::Cow::Borrowed(plan),
            None => std::borrow::Cow::Owned(Unit::generated_names(terms)),
        };
        Ok(Unit {
            outer: outer.clone(),
            names: BTreeMap::new(),
            renamed,
        })
    }

    /// Reserve a legal spelling, adding a suffix only when another variable owns it.
    fn fresh_name(base: String, taken: &mut BTreeSet<String>) -> String {
        let mut name = base.clone();
        let mut n = 2;
        while !taken.insert(name.clone()) {
            name = format!("{base}_{n}");
            n += 1;
        }
        name
    }

    /// Legal names for ordinary backward variables, reserved against all source names
    /// in `terms`. Document writers share this plan across their statement/rule units.
    fn generated_names(terms: &[&Term]) -> BTreeMap<String, String> {
        if terms
            .iter()
            .any(|t| super::mentions_var(t, &needs_generated_plan))
        {
            Unit::name_plan(terms, false).renamed.into_owned()
        } else {
            BTreeMap::new()
        }
    }

    /// Plan the unit made of `terms` for DISPLAY: always succeeds; what [`Unit::exact`]
    /// refuses gets a collision-free plain-variable spelling unit-wide.
    fn lossy(terms: &[&Term]) -> Unit<'a> {
        Unit::name_plan(terms, true)
    }

    /// The shared spelling plan. Exact generated-name planning needs no display-only
    /// universal placement or fallback names.
    fn name_plan(terms: &[&Term], display: bool) -> Unit<'a> {
        let unplaced = if display {
            Unit::unplaced(terms, &BTreeSet::new())
        } else {
            Vec::new()
        };
        let mut vars = BTreeSet::new();
        terms.iter().for_each(|t| all_vars(t, &mut vars));
        let mut taken: BTreeSet<String> = vars
            .iter()
            .filter(|v| !binder_named(v) && spellable_var(v))
            .map(|v| v.to_string())
            .collect();
        let names = unplaced
            .into_iter()
            .map(|(base, iri, _)| (base, Unit::fresh_name(local_name(&iri), &mut taken)))
            .collect();
        let renamed = vars
            .iter()
            .filter(|v| !binder_named(v) && !spellable_var(v))
            .filter_map(|v| {
                let (base, default) = match generated_spelling(v) {
                    Some((prefix, original)) => {
                        let mut base = String::with_capacity(v.len());
                        write_generated(prefix, original, &mut base);
                        (base, true)
                    }
                    None => (sanitize_name(v), false),
                };
                if default && !taken.contains(&base) {
                    taken.insert(base);
                    None
                } else {
                    Some((v.to_string(), Unit::fresh_name(base, &mut taken)))
                }
            })
            .collect();
        Unit {
            outer: BTreeSet::new(),
            names,
            renamed: std::borrow::Cow::Owned(renamed),
        }
    }

    /// Write `t`, a term at the unit's top level.
    fn term(&self, t: &Term, out: &mut String) {
        let active = self.outer.iter().filter_map(|b| universal(b).map(|(iri, _)| (iri.to_string(), b.clone()))).collect();
        self.scoped(t, &active, out);
    }

    /// Write `t`; `active` maps each IRI whose document-level `@forAll` is in effect to the
    /// universal (base name) it binds.
    fn scoped(&self, t: &Term, active: &BTreeMap<String, String>, out: &mut String) {
        match t {
            Term::Iri(i) => write_iriref(i, out),
            Term::Lit(v, _, Some(lang)) => {
                out.push('"');
                quote_into(v, out);
                out.push('"');
                out.push('@');
                out.push_str(lang);
            }
            Term::Lit(v, dt, None) => {
                out.push('"');
                quote_into(v, out);
                out.push('"');
                if dt != XSD_STRING {
                    out.push_str("^^");
                    write_iriref(dt, out);
                }
            }
            Term::Blank(l) => {
                out.push_str("_:");
                out.push_str(l);
            }
            // A formula-level universal is written as its IRI under the `@forAll` its
            // declaring formula gets below; the re-parse check refuses any placement that
            // reads back differently (a shadowed or captured mention).
            Term::Var(v) if formula_universal(v).is_some() => {
                write_iriref(formula_universal(v).map_or(v.as_str(), |u| u.1), out)
            }
            Term::Var(v) => match universal(v) {
                Some((iri, base)) if active.get(iri).is_some_and(|b| b == base) => write_iriref(iri, out),
                Some((iri, base)) => match self.names.get(base) {
                    Some(name) => {
                        out.push('?');
                        out.push_str(name);
                    }
                    // Not reachable from an exact plan; written as its IRI, it would re-parse
                    // as something else and the exactness check would refuse.
                    None => write_iriref(iri, out),
                },
                None => {
                    out.push('?');
                    if let Some(name) = self.renamed.get(v.as_str()) {
                        out.push_str(name);
                    } else if !default_generated(v, out) {
                        debug_assert!(spellable_var(v), "unplanned variable spelling: {v}");
                        out.push_str(v);
                    }
                }
            },
            Term::List(ms) => {
                out.push('(');
                for m in ms {
                    out.push(' ');
                    self.scoped(m, active, out);
                }
                out.push_str(" )");
            }
            Term::Formula(ts) => {
                out.push('{');
                for (row, decls) in ts.iter().zip(formula_declarations(ts)) {
                    if !decls.is_empty() {
                        out.push(' ');
                        write_declarations(decls.into_iter(), out);
                    }
                    for t in row {
                        out.push(' ');
                        self.scoped(t, active, out);
                    }
                    out.push_str(" .");
                }
                out.push_str(" }");
            }
            // RDF-star quoted-triple term — round-trips through the N3 parser's
            // `<< s p o >>` form (GH #2012). [FABLE-5]
            Term::Triple(tr) => {
                out.push_str("<< ");
                self.scoped(&tr[0], active, out);
                out.push(' ');
                self.scoped(&tr[1], active, out);
                out.push(' ');
                self.scoped(&tr[2], active, out);
                out.push_str(" >>");
            }
        }
    }

    fn statement(&self, f: &[Term; 3], out: &mut String) {
        self.term(&f[0], out);
        out.push(' ');
        self.term(&f[1], out);
        out.push(' ');
        self.term(&f[2], out);
        out.push_str(" .\n");
    }
}

/// Is `v` an `@forAll` universal's engine name, document- or formula-level — written as its
/// IRI under a declaration, never as `?…`?
fn binder_named(v: &str) -> bool {
    universal_iri(v).is_some() || formula_universal(v).is_some()
}

/// The IRIs the formula with content `ts` itself declares `@forAll` (GH #6754): those of the
/// formula-level universals mentioned at the distance of this formula, in IRI order.
fn own_formula_universals(ts: &[[Term; 3]]) -> BTreeSet<&str> {
    fn go<'a>(t: &'a Term, depth: usize, out: &mut BTreeSet<&'a str>) {
        match t {
            Term::Var(v) => {
                if let Some((n, iri)) = formula_universal(v) {
                    if n == depth {
                        out.insert(iri);
                    }
                }
            }
            Term::Formula(ts) => ts.iter().flatten().for_each(|m| go(m, depth + 1, out)),
            Term::List(ms) => ms.iter().for_each(|m| go(m, depth, out)),
            Term::Triple(tr) => tr.iter().for_each(|m| go(m, depth, out)),
            _ => {}
        }
    }
    let mut out = BTreeSet::new();
    ts.iter().flatten().for_each(|t| go(t, 0, &mut out));
    out
}

/// Where the formula with content `ts` declares its own universals: per statement, the
/// IRIs whose `@forAll` goes right before it — the first statement that mentions each. As
/// late as possible, so the declaration captures as few earlier plain mentions as it can.
fn formula_declarations(ts: &[[Term; 3]]) -> Vec<BTreeSet<&str>> {
    let mut seen = BTreeSet::new();
    (0..ts.len()).map(|i| own_formula_universals(&ts[i..=i]).into_iter().filter(|iri| seen.insert(*iri)).collect()).collect()
}

/// Why `t` cannot be written with each formula-level universal declared `@forAll` where
/// [`formula_declarations`] puts it (GH #6754), or `None` — the parser's own scoping,
/// replayed over the planned text. `stack` holds the IRIs each enclosing formula of the
/// unit has declared so far, outermost first. Refused: a plain mention of an IRI a
/// declaration in effect would capture, a mention of an outer formula's universal after an
/// inner formula declared the same IRI (shadowed), a document-level universal there
/// (likewise), and a formula-level universal whose declaring formula is not in the output.
fn formula_scope_problem<'a>(t: &'a Term, stack: &mut Vec<BTreeSet<&'a str>>) -> Option<String> {
    match t {
        Term::Formula(ts) => {
            stack.push(BTreeSet::new());
            let mut why = None;
            for (row, decls) in ts.iter().zip(formula_declarations(ts)) {
                if let Some(top) = stack.last_mut() {
                    top.extend(decls);
                }
                why = row.iter().find_map(|m| formula_scope_problem(m, stack));
                if why.is_some() {
                    break;
                }
            }
            stack.pop();
            why
        }
        Term::List(ms) => ms.iter().find_map(|m| formula_scope_problem(m, stack)),
        Term::Triple(tr) => tr.iter().find_map(|m| formula_scope_problem(m, stack)),
        Term::Iri(i) => stack.iter().any(|d| d.contains(i.as_str())).then(|| {
            format!("the formula-level @forAll <{i}> declaration would capture a plain mention of <{i}>")
        }),
        Term::Var(v) => {
            if let Some((n, iri)) = formula_universal(v) {
                // not-a-cut: not-evaluation (a mention whose declaring formula is outside the unit)
                let Some(target) = stack.len().checked_sub(n + 1) else {
                    return Some(format!(
                        "the formula-level @forAll universal <{iri}> belongs to a formula that is not part of this output"
                    ));
                };
                match stack.iter().rposition(|d| d.contains(iri)) {
                    Some(k) if k == target => None,
                    Some(k) if k > target => Some(format!(
                        "the formula-level @forAll universal <{iri}> would be shadowed by an inner formula's own @forAll <{iri}>"
                    )),
                    _ => Some(format!("the formula-level @forAll universal <{iri}> would be read before its declaration")),
                }
            } else {
                let iri = universal_iri(v)?;
                stack.iter().any(|d| d.contains(iri)).then(|| {
                    format!("the document-level @forAll universal <{iri}> would be shadowed by a formula's own @forAll <{iri}>")
                })
            }
        }
        _ => None,
    }
}

/// Refuse when two distinct variable names among `vars` are the same universal (a
/// universal and its backward-chaining copy, or two copies): N3 text spells every one of
/// them as the universal's IRI under its one declaration, which would merge them.
fn check_no_merge<'a>(vars: impl Iterator<Item = &'a str>) -> Result<(), NotRepresentable> {
    let mut by_base: BTreeMap<&str, &str> = BTreeMap::new();
    for v in vars {
        if let Some((iri, base)) = universal(v) {
            if let Some(other) = by_base.insert(base, v) {
                if other != v {
                    return Err(NotRepresentable::MergesVariables(format!(
                        "the variables `{other}` and `{v}` are distinct, but both are the @forAll universal <{iri}> \
                         (backward-chaining copies) and N3 text can only spell either as <{iri}>, which would \
                         merge them"
                    )));
                }
            }
        }
    }
    Ok(())
}

fn quote_into(v: &str, out: &mut String) {
    for c in v.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            _ => out.push(c),
        }
    }
}

fn write_declarations<'a>(iris: impl Iterator<Item = &'a str>, out: &mut String) {
    out.push_str("@forAll");
    for (i, iri) in iris.enumerate() {
        out.push_str(if i == 0 { " " } else { ", " });
        write_iriref(iri, out);
    }
    out.push_str(" .");
}

/// A lossless, injective key for one term: two keys are equal EXACTLY when the terms are
/// equal under `Term`'s own (derived) equality — the identity the engine uses for facts,
/// hashing, `log:equalTo` and formula unification. One tagged, prefix-free, structural
/// encoding of EVERY field — `I` IRI, `L` literal (lexical form, datatype, then `@` + tag
/// or `-` for none), `B` blank, `V` variable (full internal name), `(…)` list, `{…;}`
/// formula (rows in their order, duplicates kept), `<…>` quoted triple — with each string
/// quoted and its `"` and `\` escaped. Never a rendering: the display writer drops fields
/// (a language-tagged literal's datatype) and spells different variables alike.
///
/// No normalisation the engine does not do: a formula is an ORDERED vector of rows to the
/// engine, so two formulae with the same rows in another order, or with a duplicated row,
/// are different facts and get different keys. Blank-node labels and backward-chaining
/// copies (`__bw<n>.__ua.<iri>`) are likewise kept as the distinct terms they are. The
/// key itself uses no interning ids, pointers, hashes, locale or number formatting, but it is
/// only as reproducible as the TERMS. For the same parsed input, an existential's skolem
/// label (`__sk<n>_<label>`) does not depend on hash-set traversal or hasher width: it is
/// numbered in the sorted order of each round's firing keys (GH #6749), and a
/// `log:conclusion` formula's derived rows are sorted under [`row_cmp`] (GH #6844). A
/// backward-chaining copy's `__bw<n>.` prefix is likewise the fingerprint of the derivation
/// that standardized that rule application apart — its evaluation scope, its place in the
/// proof tree and the goal it was proving — not how many applications ran before it
/// (GH #6844). It is not canonical across reordered isomorphic documents, and a binding value
/// that still carries traversal order (a `log:collectAllIn` list) can still move it (GH
/// #6844).
fn term_key(t: &Term) -> String {
    let mut s = String::new();
    enc_term(t, &mut s);
    s
}

/// `t`'s [`term_key`] bytes APPENDED to `out`: the encoder itself, so a caller building a
/// longer key can write one term into a buffer it already owns instead of taking a fresh
/// `String` per term ([`goal_key`], [`formula_canonical_key`]).
fn enc_term(t: &Term, out: &mut String) {
    fn quoted(s: &str, out: &mut String) {
        out.push('"');
        for c in s.chars() {
            if matches!(c, '"' | '\\') {
                out.push('\\');
            }
            out.push(c);
        }
        out.push('"');
    }
    match t {
        Term::Iri(i) => {
            out.push('I');
            quoted(i, out);
        }
        Term::Lit(v, dt, lang) => {
            out.push('L');
            quoted(v, out);
            quoted(dt, out);
            match lang {
                Some(l) => {
                    out.push('@');
                    quoted(l, out);
                }
                None => out.push('-'),
            }
        }
        Term::Blank(b) => {
            out.push('B');
            quoted(b, out);
        }
        Term::Var(v) => {
            out.push('V');
            quoted(v, out);
        }
        Term::List(ms) => {
            out.push('(');
            ms.iter().for_each(|m| enc_term(m, out));
            out.push(')');
        }
        Term::Formula(ts) => {
            out.push('{');
            for row in ts {
                row.iter().for_each(|m| enc_term(m, out));
                out.push(';');
            }
            out.push('}');
        }
        Term::Triple(tr) => {
            out.push('<');
            tr.iter().for_each(|m| enc_term(m, out));
            out.push('>');
        }
    }
}

/// `body` appended to `out` behind its byte length and a `:` — the length-prefixed framing
/// [`goal_key`] and [`formula_canonical_key`] share. The digits go straight into `out`, so
/// framing a part allocates nothing of its own.
fn push_framed(body: &str, out: &mut String) {
    push_len(body.len(), out);
    out.push(':');
    out.push_str(body);
}

/// `n`'s decimal digits appended to `out` with no intermediate `String` — what
/// `n.to_string()` allocated, once per part of every key built here.
fn push_len(n: usize, out: &mut String) {
    // `n` is always a byte length, so twenty digits is the most a 64-bit `usize` can
    // produce and the buffer is never the limit.
    let mut buf = [0u8; 20];
    let mut at = buf.len();
    let mut rest = n;
    loop {
        at -= 1;
        buf[at] = b'0' + (rest % 10) as u8;
        rest /= 10;
        if rest == 0 {
            break;
        }
    }
    // Pushed as `char`s: each is ASCII, so each is one byte, and this needs no UTF-8
    // validation pass over the digits the way building a `&str` from the buffer would.
    for &d in &buf[at..] {
        out.push(d as char);
    }
}

/// A backward proof GOAL's canonical identity string: each term's `term_key` written behind
/// its byte length, so the concatenation of three of them is injective over the goal's terms
/// without resting on a key being self-delimiting (today's keys are, being tagged and
/// quoted; this does not need them to stay so).
///
/// This goes into the identity of a proof-tree node (`BwPath`), which NAMES a
/// standardize-apart space; it is not provenance, so it is deliberately not counted as a
/// keyed call (`KEY_CALLS`): the plain materialization paths stay unkeyed, and a document
/// with no `<=` rule never reaches this.
///
/// The form over OWNED terms, which is what this module's tests pin the key through; the
/// evaluation itself goes through [`goal_key_of`], of which this is the `T = Term` case.
#[cfg(test)]
pub(super) fn goal_key(g: &[Term; 3]) -> String {
    goal_key_of(g)
}

/// [`goal_key`] over three terms held however the caller holds them — owned, or borrowed
/// from the walk that resolved them ([`super::bounded::walked_atom_cow`]), which is what
/// lets the backward path key a goal without first copying its terms. ONE implementation:
/// [`goal_key`] is this at `T = Term`, so the two cannot produce different keys.
pub(super) fn goal_key_of<T: std::borrow::Borrow<Term>>(g: &[T; 3]) -> String {
    // The framing needs a term's byte length BEFORE its bytes, so the three terms are
    // encoded end to end into ONE scratch buffer with their boundaries recorded, and the
    // framing is then written into an `out` sized from what they came to. That is two
    // allocations for the whole goal — and for an ordinary goal neither of them grows as it
    // is written — where a fresh `term_key` `String` plus a fresh `len().to_string()` per
    // term was six that each grew from nothing. This runs once per goal of every backward
    // proof search, and that growth was a substantial part of the cost GH #7095 added
    // (GH #6844 follow-up).
    let mut part = String::with_capacity(KEY_SCRATCH);
    let mut ends = [0usize; 3];
    for (t, end) in g.iter().zip(ends.iter_mut()) {
        enc_term(t.borrow(), &mut part);
        *end = part.len();
    }
    let mut out = String::with_capacity(part.len() + 3 * FRAME_MAX);
    let mut from = 0;
    for end in ends {
        push_framed(&part[from..end], &mut out);
        from = end;
    }
    out
}

/// What the key builders here reserve for the terms they are about to encode, before they
/// know how long those come to: enough that an ordinary goal or row never grows the buffer,
/// and only terms far larger than those pay one growth.
const KEY_SCRATCH: usize = 192;

/// The most [`push_framed`] can add beyond the body itself: twenty digits of a `usize` byte
/// length and the `:`.
const FRAME_MAX: usize = 21;

/// FNV-1a over `s`'s bytes in explicit `u64` arithmetic, so the value does not depend on
/// the target's word size (native vs `wasm32`) the way a `usize`-wide hasher would. What a
/// proof-tree node's identity is folded to for its name (`BwCtx::node`, which refuses to
/// hand one fold to two identities).
pub(super) fn fnv1a64(s: &str) -> u64 {
    fold_bytes(FNV_OFFSET, s.as_bytes())
}

/// FNV-1a's 64-bit offset basis.
const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;

/// FNV-1a over `bytes`, continuing from `h` — `fnv1a64`'s loop, usable incrementally.
fn fold_bytes(mut h: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// A proof-tree node key's fold: FNV-1a over `tag`, then each of `parts` big-endian, so
/// the value is the same on `wasm32` as on a 64-bit target. The tag separates the key
/// SHAPES (`NodeKey`), so a root, a step and a site cannot be read as one another, and
/// every part is a fixed eight bytes, so no part's digits can run into the next's.
///
/// This is what names a node WITHOUT building its identity as a string: a key's parts
/// already carry the parent node's fold, so the whole path above it is accounted for by
/// one `u64` however deep the proof goes. It is not collision-free — nothing 64 bits wide
/// is — which is why every fold handed out is registered against the exact key it came
/// from, and a second, different key with the same fold fails the run (`BwCtx::node`).
pub(super) fn fold_key(tag: u8, parts: &[u64]) -> u64 {
    let mut h = fold_bytes(FNV_OFFSET, &[tag]);
    for p in parts {
        h = fold_bytes(h, &p.to_be_bytes());
    }
    h
}

/// The canonical identity string of a FORMULA, for the salt a nested `log:conclusion`
/// closure's root identities carry (`BwCtx::scope_salt`): each row's `goal_key` behind its
/// byte length, so the concatenation is injective over the rows in order.
///
/// It exists because `n3::formula_key` — the import-cycle guard's key — is `FxHasher` over
/// `[[Term; 3]]::hash`, and rustc-hash picks its multiplier by `target_pointer_width` and
/// does extra rounds on a 32-bit target. That value is fine for a guard that only has to
/// agree with itself inside one run, and WRONG for anything a NAME is built from: it would
/// make the names minted inside a nested closure differ between a 64-bit target and
/// `wasm32`, which is the whole property GH #6844 is about. This is explicit `u64`
/// arithmetic over `term_key`s and so is the same on every target.
pub(super) fn formula_canonical_key(ts: &[[Term; 3]]) -> String {
    let mut out = String::from("F");
    // Two reused, pre-sized buffers, as [`goal_key`]: one for the row being framed and one
    // for the terms being framed into it. Byte-for-byte what a nested `goal_key` per row
    // gave.
    let mut row_buf = String::with_capacity(KEY_SCRATCH + 3 * FRAME_MAX);
    let mut part = String::with_capacity(KEY_SCRATCH);
    for row in ts {
        row_buf.clear();
        part.clear();
        let mut ends = [0usize; 3];
        for (t, end) in row.iter().zip(ends.iter_mut()) {
            enc_term(t, &mut part);
            *end = part.len();
        }
        let mut from = 0;
        for end in ends {
            push_framed(&part[from..end], &mut row_buf);
            from = end;
        }
        push_framed(&row_buf, &mut out);
    }
    out
}

/// The identity keys of one statement's three terms (`term_key`): equal exactly when the
/// statements are equal, whatever their renderings. What a proof carries for provenance
/// addressing (`ProofNode::key`).
pub fn statement_keys(f: &[Term; 3]) -> [String; 3] {
    #[cfg(test)]
    KEY_CALLS.with(|c| c.set(c.get() + 1));
    [term_key(&f[0]), term_key(&f[1]), term_key(&f[2])]
}

/// A deterministic TOTAL order on terms, for the engine's own canonical sorts (GH #6844):
/// variant first (in `Term`'s declaration order), then the variant's fields in order,
/// comparing a list, formula or triple term componentwise (a formula over its rows'
/// terms in sequence) with a shorter sequence before a longer one that extends it.
///
/// `Equal` exactly when the terms are equal under `Term`'s own equality — the identity
/// [`term_key`] encodes — so the order is as reproducible as the terms themselves. It is NOT
/// the order of the `term_key` STRINGS (no tag bytes, no quoting), and nothing depends on
/// that: a canonical sort only needs one order that every run and every target agrees on.
/// Unlike keying it allocates nothing and stops at the first component that differs, which
/// is why the plain materialization paths can afford it (`ListExpander` sorts every list
/// value it interns).
pub(super) fn term_cmp(a: &Term, b: &Term) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    /// The variant's position in `Term`'s declaration order.
    fn tag(t: &Term) -> u8 {
        match t {
            Term::Iri(_) => 0,
            Term::Lit(..) => 1,
            Term::Blank(_) => 2,
            Term::Var(_) => 3,
            Term::Formula(_) => 4,
            Term::List(_) => 5,
            Term::Triple(_) => 6,
        }
    }
    fn seq<'a>(
        a: impl Iterator<Item = &'a Term>,
        b: impl Iterator<Item = &'a Term>,
    ) -> Ordering {
        let (mut a, mut b) = (a, b);
        loop {
            return match (a.next(), b.next()) {
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Less,
                (Some(_), None) => Ordering::Greater,
                (Some(x), Some(y)) => match term_cmp(x, y) {
                    Ordering::Equal => continue,
                    o => o,
                },
            };
        }
    }
    match (a, b) {
        (Term::Iri(x), Term::Iri(y))
        | (Term::Blank(x), Term::Blank(y))
        | (Term::Var(x), Term::Var(y)) => x.cmp(y),
        (Term::Lit(v, dt, lang), Term::Lit(w, et, mang)) => {
            v.cmp(w).then_with(|| dt.cmp(et)).then_with(|| lang.cmp(mang))
        }
        (Term::List(x), Term::List(y)) => seq(x.iter(), y.iter()),
        (Term::Triple(x), Term::Triple(y)) => seq(x.iter(), y.iter()),
        // Every row is exactly three terms, so the flattened sequence's length determines
        // the row count: comparing the rows' terms in sequence separates two formulae
        // exactly when `Term`'s own equality does, with no row-count tie-break needed.
        (Term::Formula(x), Term::Formula(y)) => seq(x.iter().flatten(), y.iter().flatten()),
        _ => tag(a).cmp(&tag(b)),
    }
}

/// One statement's terms compared in subject, predicate, object order under [`term_cmp`] —
/// the canonical order of a formula's rows (GH #6844).
pub(super) fn row_cmp(a: &[Term; 3], b: &[Term; 3]) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    a.iter()
        .zip(b)
        .map(|(x, y)| term_cmp(x, y))
        .find(|o| *o != Ordering::Equal)
        .unwrap_or(Ordering::Equal)
}

#[cfg(test)]
thread_local! {
    /// How many statements this thread has keyed — lets tests check that the plain
    /// (unkeyed) reasoning paths never pay for proof identity.
    pub(crate) static KEY_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// `t` as its written text re-parses: a backward-chaining copy of a universal
/// (`__bw<n>.__ua.<iri>`) reads back as the universal itself — a change, used only to name
/// the refusal (the exact writers refuse copies before writing).
fn as_reparsed(t: &Term) -> Term {
    match t {
        Term::Var(v) => match universal(v) {
            Some((_, base)) => Term::Var(base.to_string()),
            None => t.clone(),
        },
        Term::List(ms) => Term::List(ms.iter().map(as_reparsed).collect()),
        Term::Triple(tr) => Term::Triple(Box::new([as_reparsed(&tr[0]), as_reparsed(&tr[1]), as_reparsed(&tr[2])])),
        Term::Formula(ts) => Term::Formula(ts.iter().map(|r| r.clone().map(|m| as_reparsed(&m))).collect()),
        _ => t.clone(),
    }
}

/// A one-to-one pairing of names (variables, or the blank nodes of one formula) between the
/// terms a writer was given and the terms its output re-parses to.
#[derive(Default)]
struct Bijection<'a> {
    fwd: HashMap<&'a str, &'a str>,
    back: HashMap<&'a str, &'a str>,
}

impl<'a> Bijection<'a> {
    /// Pair `w` (given) with `g` (re-parsed): true if consistent with every pair so far in
    /// BOTH directions — so two distinct names never meet one name, and one name never
    /// splits into two.
    fn pair(&mut self, w: &'a str, g: &'a str) -> bool {
        match (self.fwd.get(w), self.back.get(g)) {
            (None, None) => {
                self.fwd.insert(w, g);
                self.back.insert(g, w);
                true
            }
            (Some(&x), Some(&y)) => x == g && y == w,
            _ => false,
        }
    }
}

/// Is `g` (re-parsed) the term `w` (given), up to a BIJECTIVE renaming — never by name?
///
/// * Variables pair one-to-one across the whole unit (an N3 variable is quantified in the
///   outermost formula), and a universal (or a backward-chaining copy of one) must read
///   back under its EXACT internal name — that name is what `log:equalTo` and other
///   documents' formulae compare against — while a non-universal stays a non-universal.
/// * Blank nodes pair one-to-one within each formula, the scope a blank node has in N3 —
///   each `{ … }` starts a fresh pairing — and within the unit's top level.
/// * Everything else must be equal.
fn same<'a>(w: &'a Term, g: &'a Term, vars: &mut Bijection<'a>, blanks: &mut Bijection<'a>) -> bool {
    match (w, g) {
        // A universal must come back under its EXACT internal name (`log:equalTo` compares
        // names): no renumbering, and no copy prefix stripped (GH #6701 review round 13).
        (Term::Var(a), Term::Var(b)) if binder_named(a) || binder_named(b) => a == b && vars.pair(a, b),
        (Term::Var(a), Term::Var(b)) => vars.pair(a, b),
        (Term::Blank(a), Term::Blank(b)) => blanks.pair(a, b),
        (Term::List(a), Term::List(b)) => a.len() == b.len() && a.iter().zip(b).all(|(x, y)| same(x, y, vars, blanks)),
        (Term::Triple(a), Term::Triple(b)) => a.iter().zip(b.iter()).all(|(x, y)| same(x, y, vars, blanks)),
        (Term::Formula(a), Term::Formula(b)) => {
            let mut inner = Bijection::default();
            a.len() == b.len()
                && a.iter().zip(b).all(|(r, q)| r.iter().zip(q).all(|(x, y)| same(x, y, vars, &mut inner)))
        }
        _ => w == g,
    }
}

/// [`same`] over parallel term sequences — a whole output unit or document, in written order
/// — sharing ONE variable bijection and one top-level blank pairing across all of them; on a
/// mismatch, why.
fn same_terms(want: &[Term], got: &[Term]) -> Result<(), NotRepresentable> {
    let (mut vars, mut blanks) = (Bijection::default(), Bijection::default());
    if want.len() == got.len() && want.iter().zip(got).all(|(w, g)| same(w, g, &mut vars, &mut blanks)) {
        return Ok(());
    }
    let normalized: Vec<Term> = want.iter().map(as_reparsed).collect();
    if normalized == got {
        return Err(NotRepresentable::MergesVariables(
            "writing it would merge distinct variables into one (a universal and its backward-chaining \
             copy, or two copies, all spell as the same @forAll IRI)"
                .into(),
        ));
    }
    let both = want.len().min(got.len());
    let k = (0..both).find(|&k| normalized[k] != got[k]).unwrap_or(both);
    Err(NotRepresentable::Reparse(match (normalized.get(k), got.get(k)) {
        (Some(w), Some(g)) => format!(
            "the term {} re-parses as {} (the N3 parser normalizes it, or reads it under another scope)",
            shown(w, g),
            shown(g, w)
        ),
        _ => format!("its N3 form re-parses as {} terms, not {}", got.len(), want.len()),
    }))
}

/// One rule as written into a document: its two sides in written order, and its arrow.
type RuleOut = ([Term; 2], RuleKind);

/// The exactness CHECK every exact writer runs on its WHOLE output: parse `text` back with
/// the crate's N3 parser and require exactly the statements `facts` (in written order) and
/// the rules `rules` (in written order), up to ONE bijective renaming of variables across
/// all of them ([`same`]). This is what makes "exact or refused" hold by construction
/// rather than by enumerating the parser's normalisations (a lowercased language tag,
/// `rdf:nil` read as `()`, a formula-`log:implies`-formula statement read as a rule, an IRI
/// the `IRIREF` grammar rejects, a universal read under a different `@forAll`, …): whatever
/// the parser would change, the writer refuses. Because the bijection spans the document,
/// two variables that are distinct in different statements (`__bw0.__ua.x` in one,
/// `__bw1.__ua.x` in another) can never both read back as one.
fn verify_document(
    text: &str,
    facts: &[&[Term; 3]],
    rules: &[RuleOut],
    cuts: &super::bounded::Truncation,
) -> Result<(), NotRepresentable> {
    // Re-read under the caller's run record: a nesting cut while re-reading is a refusal
    // like any other.
    let p = super::bounded::parse_n3(text, "", cuts)
        .map_err(|e| NotRepresentable::Reparse(format!("its N3 form does not re-parse ({e})")))?;
    let (fwd, bwd): (Vec<&RuleOut>, Vec<&RuleOut>) = rules.iter().partition(|r| r.1 == RuleKind::Forward);
    if p.facts.len() != facts.len() || p.rules.len() != fwd.len() || p.backward_rules.len() != bwd.len() {
        return Err(NotRepresentable::Reparse(format!(
            "its N3 form re-parses as {} statements, {} forward and {} backward rules, not {}, {} and {} (a \
             formula related by log:implies / log:isImpliedBy is a rule in N3 text)",
            p.facts.len(),
            p.rules.len(),
            p.backward_rules.len(),
            facts.len(),
            fwd.len(),
            bwd.len()
        )));
    }
    let mut want: Vec<Term> = Vec::new();
    let mut got: Vec<Term> = Vec::new();
    for (w, g) in facts.iter().zip(&p.facts) {
        want.extend(w.iter().cloned());
        got.extend(g.iter().cloned());
    }
    for (ws, gs, kind) in [(&fwd, &p.rules, RuleKind::Forward), (&bwd, &p.backward_rules, RuleKind::Backward)] {
        for (w, g) in ws.iter().zip(gs) {
            want.extend(w.0.iter().cloned());
            got.extend(rule_sides(g, kind, RuleVars::N3));
        }
    }
    same_terms(&want, &got)
}

/// The subject/predicate a lone term is checked under ([`write_term`]).
const CHECK_IRI: &str = "urn:sparq:serialize:check";

/// Write one N3 term in its surface syntax: IRIs `<…>`, literals `"lex"` (+ `@lang` /
/// `^^<dt>`, `xsd:string` left implicit), blanks `_:l`, variables `?v`, lists `( … )`,
/// formulae `{ … }`, RDF-star quoted triples `<< s p o >>`.
///
/// The term is its own unit. Exact: the text parses back to `t` — the writer re-parses its
/// own output to check — or this returns [`NotRepresentable`] and writes nothing (see
/// `Unit`). The check costs one parse of the written text.
pub fn write_term(t: &Term, out: &mut String) -> Result<(), NotRepresentable> {
    let mut s = String::new();
    Unit::exact(&[t], &BTreeSet::new(), None)?.term(t, &mut s);
    let k = Term::Iri(CHECK_IRI.into());
    verify_document(&format!("<{CHECK_IRI}> <{CHECK_IRI}> {s} ."), &[&[k.clone(), k, t.clone()]], &[], &super::bounded::Truncation::top_level())?;
    out.push_str(&s);
    Ok(())
}

/// A term as N3-like text for a person to READ — a diagnostic, a proof-node string. Never
/// fails, and never exact: a universal no `@forAll` can scope is shown as a plain variable
/// (see `Unit`). Not for anything a parser or the reasoner reads back; use
/// [`write_term`] for that, and [`statement_keys`] for identity.
pub fn display_lossy(t: &Term) -> String {
    let mut s = String::new();
    Unit::lossy(&[t]).term(t, &mut s);
    s
}

/// Write one statement as `s p o .` plus a newline — its own unit. Exact, like
/// [`write_term`] (re-parsed and compared before it is written): on [`NotRepresentable`]
/// nothing is written.
pub fn write_statement(f: &[Term; 3], out: &mut String) -> Result<(), NotRepresentable> {
    out.push_str(&serialize_facts(std::iter::once(f))?);
    Ok(())
}

/// The three terms of one statement rendered as that ONE unit for a person to read — the
/// strings a proof node shows ([`display_lossy`] semantics: never fails, not exact). A
/// function of the statement alone, so a fact reads the same in every proof; for identity
/// use [`statement_keys`].
pub fn statement_display_lossy(f: &[Term; 3]) -> [String; 3] {
    let unit = Unit::lossy(&[&f[0], &f[1], &f[2]]);
    // Index the borrowed terms — the plan is keyed by their formulae's addresses.
    [0, 1, 2].map(|k| {
        let mut s = String::new();
        unit.term(&f[k], &mut s);
        s
    })
}

/// Plan and write one statement of a document as its own unit, under the document-level
/// universals `outer` declared before it (not yet verified).
fn statement_text(
    f: &[Term; 3],
    outer: &BTreeSet<String>,
    renamed: &BTreeMap<String, String>,
) -> Result<String, NotRepresentable> {
    let mut s = String::new();
    let unit = Unit::exact(&[&f[0], &f[1], &f[2]], outer, Some(renamed))
        .map_err(|e| in_statement(f, e))?;
    unit.statement(f, &mut s);
    Ok(s)
}

/// The universals (base names) in `terms` — each declared at document level.
fn document_universals<'a>(terms: impl Iterator<Item = &'a Term>) -> BTreeSet<String> {
    vars_of(terms).into_iter().filter_map(universal).map(|(_, base)| base.to_string()).collect()
}

/// The document-level `@forAll` declarations of one output document, written lazily: each
/// universal gets its line right before the first unit that uses it, and every unit after that line is checked for a plain mention of its IRI, which the
/// line would capture.
#[derive(Default)]
struct DocumentBinders {
    declared: BTreeSet<String>,
}

impl DocumentBinders {
    /// Before writing the unit made of `terms`: declare its new document-level universals,
    /// refuse a plain mention of any declared IRI, and return the universals in effect.
    fn before<'a>(&mut self, terms: impl Iterator<Item = &'a Term> + Clone, out: &mut String) -> Result<BTreeSet<String>, NotRepresentable> {
        let new: BTreeSet<String> = document_universals(terms.clone()).difference(&self.declared).cloned().collect();
        if !new.is_empty() {
            write_declarations(new.iter().filter_map(|b| universal_iri(b)), out);
            out.push('\n');
            self.declared.extend(new);
        }
        for iri in self.declared.iter().filter_map(|b| universal_iri(b)) {
            if terms.clone().any(|t| mentions_iri(t, iri)) {
                return Err(NotRepresentable::UnrepresentableScope(format!(
                    "the document-level @forAll <{iri}> declaration would capture a plain mention of <{iri}> \
                     written after it"
                )));
            }
        }
        Ok(self.declared.clone())
    }
}

/// Every variable name in `terms`.
fn vars_of<'a>(terms: impl Iterator<Item = &'a Term>) -> BTreeSet<&'a str> {
    let mut vars = BTreeSet::new();
    terms.for_each(|t| all_vars(t, &mut vars));
    vars
}

/// Serialize facts back to N3, one statement per line in the given order, each its own
/// unit; each universal gets its document `@forAll` line right before the first fact
/// that uses it. Exact: the WHOLE text is re-parsed and compared to the facts under
/// one variable bijection spanning every statement (`Unit`); the
/// first refusal fails the whole call.
pub fn serialize_facts<'a>(facts: impl Iterator<Item = &'a [Term; 3]>) -> Result<String, NotRepresentable> {
    let facts: Vec<&[Term; 3]> = facts.collect();
    check_no_merge(vars_of(facts.iter().flat_map(|f| f.iter())).into_iter())?;
    let terms: Vec<&Term> = facts.iter().flat_map(|f| f.iter()).collect();
    let renamed = Unit::generated_names(&terms);
    let mut binders = DocumentBinders::default();
    let mut out = String::new();
    for f in &facts {
        let outer = binders.before(f.iter(), &mut out).map_err(|e| in_statement(f, e))?;
        out.push_str(&statement_text(f, &outer, &renamed)?);
    }
    verify_document(&out, &facts, &[], &super::bounded::Truncation::top_level())?;
    Ok(out)
}

/// `e`, prefixed with the statement it was raised for (shown via [`statement_display_lossy`]).
fn in_statement(f: &[Term; 3], e: NotRepresentable) -> NotRepresentable {
    let [s, p, o] = statement_display_lossy(f);
    e.within(&format!("cannot write `{s} {p} {o} .` as N3 that re-parses to it"))
}

/// Write one output DOCUMENT: closure `facts` and `rules` — the `--pass-all` layout
/// ([`crate::reason_n3_pass_all`]). Statements and rules share one ordinary-variable
/// spelling plan across the document. Each universal gets a document `@forAll` line
/// right before the first unit that uses it, so every unit that mentions its IRI PLAINLY
/// must come before every unit that uses the universal: units are laid out in a stable
/// topological order of those constraints, ties broken by the plain layout (facts sorted
/// by their text — deterministic output — then rules in order). Refused only when no order
/// exists: one unit mixing a plain mention and the universal, or a cycle. Exact: the whole
/// document is re-parsed and compared; any statement or rule with no lossless form fails
/// the document.
pub(super) fn write_document(
    facts: &[&[Term; 3]],
    rules: &[(&Rule, RuleKind)],
    vars: RuleVars,
    cuts: &super::bounded::Truncation,
    out: &mut String,
) -> Result<(), NotRepresentable> {
    let sides: Vec<RuleOut> = rules.iter().map(|(r, kind)| (rule_sides(r, *kind, vars), *kind)).collect();
    check_no_merge(vars_of(facts.iter().flat_map(|f| f.iter()).chain(sides.iter().flat_map(|r| r.0.iter()))).into_iter())?;
    // Plan ordinary generated names across the whole document, so a name in one
    // statement cannot coincide with a source variable in another statement.
    let terms: Vec<&Term> = facts
        .iter()
        .flat_map(|f| f.iter())
        .chain(sides.iter().flat_map(|r| r.0.iter()))
        .collect();
    let renamed = Unit::generated_names(&terms);
    // The units in their plain layout (sorted facts, then rules), each with its terms.
    let mut lines = Vec::with_capacity(facts.len());
    for f in facts {
        lines.push((
            statement_text(f, &document_universals(f.iter()), &renamed)?,
            *f,
        ));
    }
    lines.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    let units: Vec<Vec<&Term>> =
        lines.iter().map(|(_, f)| f.iter().collect()).chain(sides.iter().map(|r| r.0.iter().collect())).collect();
    // not-a-cut: not-evaluation (unit index split: `None` is a statement, `Some` a rule)
    let refuse = |k: usize, e: NotRepresentable| match k.checked_sub(lines.len()) {
        None => in_statement(lines[k].1, e),
        Some(r) => in_rule(&sides[r].0, sides[r].1, e),
    };
    // Constraints: every unit mentioning an IRI plainly comes before every unit using its
    // universal. One gate node per such IRI (plain units → gate → universal units) keeps the
    // graph linear in the document's size.
    let mut users: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (j, u) in units.iter().enumerate() {
        for v in vars_of(u.iter().copied()) {
            if let Some((iri, _)) = universal(v) {
                let js = users.entry(iri).or_default();
                if js.last() != Some(&j) {
                    js.push(j);
                }
            }
        }
    }
    let gates: BTreeMap<&str, usize> = users.keys().enumerate().map(|(g, iri)| (*iri, units.len() + g)).collect();
    let mut after: Vec<Vec<usize>> = vec![Vec::new(); units.len() + gates.len()];
    let mut blockers = vec![0usize; after.len()];
    for (iri, js) in &users {
        for &j in js {
            after[gates[iri]].push(j);
            blockers[j] += 1;
        }
    }
    for (k, u) in units.iter().enumerate() {
        let mut plain = BTreeSet::new();
        u.iter().for_each(|t| plain_iris(t, &mut plain));
        for iri in plain.into_iter().filter(|i| gates.contains_key(i)) {
            // not-a-cut: not-evaluation (a sorted-membership test; `Err` means absent)
            if users[iri].binary_search(&k).is_ok() {
                return Err(refuse(k, NotRepresentable::UnrepresentableScope(format!(
                    "the document-level @forAll <{iri}> declaration would also capture a plain mention of <{iri}>"
                ))));
            }
            after[k].push(gates[iri]);
            blockers[gates[iri]] += 1;
        }
    }
    // Kahn's algorithm, always taking the earliest ready unit of the plain layout (a gate
    // opens as soon as it is ready).
    let mut ready: BTreeSet<usize> = (0..after.len()).filter(|&k| blockers[k] == 0).collect();
    let mut order = Vec::with_capacity(units.len());
    while let Some(k) = ready.range(units.len()..).next().copied().or_else(|| ready.first().copied()) {
        ready.remove(&k);
        if k < units.len() {
            order.push(k);
        }
        for &j in &after[k] {
            blockers[j] -= 1;
            if blockers[j] == 0 {
                ready.insert(j);
            }
        }
    }
    if order.len() < units.len() {
        let k = (0..units.len()).find(|k| blockers[*k] > 0).unwrap_or(0);
        return Err(refuse(k, NotRepresentable::UnrepresentableScope(
            "its @forAll universals and plain mentions of their IRIs form a cycle across units: no order of the \
             document puts every plain mention before the universal's declaration"
                .into(),
        )));
    }
    let mut binders = DocumentBinders::default();
    let mut doc = String::new();
    let (mut fact_order, mut rule_order): (Vec<&[Term; 3]>, Vec<RuleOut>) = (Vec::new(), Vec::new());
    for k in order {
        // not-a-cut: not-evaluation (unit index split: `None` is a statement, `Some` a rule)
        match k.checked_sub(lines.len()) {
            None => {
                let (text, f) = &lines[k];
                binders.before(f.iter(), &mut doc).map_err(|e| in_statement(f, e))?;
                doc.push_str(text);
                fact_order.push(f);
            }
            Some(r) => {
                let (s, kind) = &sides[r];
                let outer = binders
                    .before(s.iter(), &mut doc)
                    .map_err(|e| in_rule(s, *kind, e))?;
                let unit = Unit::exact(&[&s[0], &s[1]], &outer, Some(&renamed))
                    .map_err(|e| in_rule(s, *kind, e))?;
                write_rule_sides(&unit, s, *kind, &mut doc);
                rule_order.push((s.clone(), *kind));
            }
        }
    }
    verify_document(&doc, &fact_order, &rule_order, cuts)?;
    out.push_str(&doc);
    Ok(())
}

/// How a rule's universal variables are written when the rule is echoed into an output
/// document ([`write_rule`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuleVars {
    /// N3 variables, `?x` — EYE `--pass-all`. The emitted rule re-parses as the SAME rule,
    /// so the document can be fed straight back into the reasoner.
    N3,
    /// SWAP `var:` IRIs, `<http://www.w3.org/2000/10/swap/var#x>` ([`VAR_NS`]) — EYE
    /// `--pass-all-ground`. EVERY variable of the echoed rule is grounded, at any depth:
    /// through lists and quoted triples, and into quoted `{ … }` formulae too (an N3 `?x`
    /// is quantified in the outermost formula, so the same name is the same variable
    /// however deeply it is nested). No `?x` survives in a rule, which is what a
    /// downstream consumer that cannot handle one needs. It is NOT re-reasonable:
    /// re-parsed, those IRIs are constants, and the rule only fires on literally-matching
    /// `var:` data. Blank nodes are left as blank nodes.
    ///
    /// This grounds RULES. A formula-valued FACT is data and is echoed verbatim, so a
    /// document that asserts one carrying a variable (`:a :p { ?x :q :b }.`) still shows
    /// that `?x` in the closure half — see [`crate::reason_n3_pass_all`].
    VarIris,
}

/// Which arrow a rule is written with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuleKind {
    /// A forward rule, `{ premise } => { conclusion } .` (`log:implies`).
    Forward,
    /// A goal-directed backward rule, `{ conclusion } <= { premise } .` (`log:isImpliedBy`).
    Backward,
}

/// Write one rule as an N3 statement (`{ … } => { … } .` / `{ … } <= { … } .`) plus a
/// newline, rendering its variables per `vars`.
///
/// The premise-blank rewrite the parser applies is undone first — see the module docs — so
/// a `RuleVars::N3` round trip yields the same rule. Exact, like [`write_term`] (the
/// written rule is re-parsed and compared before it is written): a rule that would change
/// on re-parse is [`NotRepresentable`], and nothing is written. That includes a rule whose
/// premise and conclusion share an `@forAll` universal
/// ([`NotRepresentable::UnrepresentableScope`]): only a document-level declaration scopes
/// both sides, and a lone rule has no document to put it in — `write_document` (used by
/// [`crate::reason_n3_pass_all`]) writes that shape (see `Unit`).
pub fn write_rule(r: &Rule, kind: RuleKind, vars: RuleVars, out: &mut String) -> Result<(), NotRepresentable> {
    let sides = rule_sides(r, kind, vars);
    check_no_merge(vars_of(sides.iter()).into_iter()).map_err(|e| in_rule(&sides, kind, e))?;
    let unit = Unit::exact(&[&sides[0], &sides[1]], &BTreeSet::new(), None)
        .map_err(|e| in_rule(&sides, kind, e))?;
    let mut s = String::new();
    write_rule_sides(&unit, &sides, kind, &mut s);
    verify_document(&s, &[], &[(sides.clone(), kind)], &super::bounded::Truncation::top_level()).map_err(|e| in_rule(&sides, kind, e))?;
    out.push_str(&s);
    Ok(())
}

/// `e`, prefixed with the rule it was raised for (shown via a display plan).
fn in_rule(sides: &[Term; 2], kind: RuleKind, e: NotRepresentable) -> NotRepresentable {
    let lossy = Unit::lossy(&[&sides[0], &sides[1]]);
    let mut shown = String::new();
    write_rule_sides(&lossy, sides, kind, &mut shown);
    e.within(&format!("cannot write the rule `{}` as N3 that re-parses to it", shown.trim_end()))
}

/// `t` for a refusal message: its display form, plus its full structure when that display
/// form is the same as `other`'s (they differ in a field the surface syntax does not show,
/// such as a language-tagged literal's datatype).
fn shown(t: &Term, other: &Term) -> String {
    let d = display_lossy(t);
    if d == display_lossy(other) { format!("`{d}` ({t:?})") } else { format!("`{d}`") }
}

/// A rule's two sides as formula TERMS in written order (left of the arrow first), each
/// term put through [`rule_term`] — so its universals are scoped like any formula's.
fn rule_sides(r: &Rule, kind: RuleKind, vars: RuleVars) -> [Term; 2] {
    // Each side's own universals back under the formula that declares them (GH #6754).
    let r = &super::parser::unscope_rule(r);
    let (left, right) = match kind {
        RuleKind::Forward => (&r.premise, &r.conclusion),
        RuleKind::Backward => (&r.conclusion, &r.premise),
    };
    let names = match vars {
        RuleVars::VarIris => ground_names(r),
        RuleVars::N3 => HashMap::new(),
    };
    let side = |stmts: &[[Term; 3]]| {
        Term::Formula(stmts.iter().map(|row| row.clone().map(|t| rule_term(&t, vars, &names))).collect())
    };
    [side(left), side(right)]
}

fn write_rule_sides(unit: &Unit<'_>, sides: &[Term; 2], kind: RuleKind, out: &mut String) {
    unit.term(&sides[0], out);
    out.push_str(match kind {
        RuleKind::Forward => " => ",
        RuleKind::Backward => " <= ",
    });
    unit.term(&sides[1], out);
    out.push_str(" .\n");
}

/// [`RuleVars::VarIris`] only: the `var:` local name of each universal in `r` — its
/// [`local_name`], suffixed `_2`, `_3`, … until it differs from every other variable name
/// in the rule, so grounding never merges two variables.
fn ground_names(r: &Rule) -> HashMap<String, String> {
    fn walk<'a>(t: &'a Term, seen: &mut BTreeSet<&'a str>) {
        match t {
            Term::Var(v) => {
                seen.insert(v);
            }
            Term::List(ms) => ms.iter().for_each(|m| walk(m, seen)),
            Term::Triple(tr) => tr.iter().for_each(|m| walk(m, seen)),
            Term::Formula(ts) => ts.iter().flatten().for_each(|m| walk(m, seen)),
            _ => {}
        }
    }
    let mut seen = BTreeSet::new();
    for t in r.premise.iter().chain(&r.conclusion).flatten() {
        walk(t, &mut seen);
    }
    let (universals, rest): (Vec<&str>, Vec<&str>) = seen.into_iter().partition(|v| binder_named(v));
    let mut taken: HashSet<String> = rest.into_iter().map(str::to_string).collect();
    // Every formula-level universal of one IRI grounds to one name: a de Bruijn name differs
    // with the mention's depth, and grounding drops the scopes anyway.
    let mut by_binder: HashMap<String, String> = HashMap::new();
    let mut names = HashMap::new();
    for v in universals {
        let (key, iri) = match formula_universal(v) {
            Some((_, iri)) => (format!("{FORMULA_UNIVERSAL}{iri}"), iri),
            None => (v.to_string(), universal_iri(v).unwrap_or(v)),
        };
        let name = by_binder
            .entry(key)
            .or_insert_with(|| {
                let base = local_name(iri);
                let mut name = base.clone();
                let mut n = 2;
                while !taken.insert(name.clone()) {
                    name = format!("{base}_{n}");
                    n += 1;
                }
                name
            })
            .clone();
        names.insert(v.to_string(), name);
    }
    names
}

/// A rule-side term prepared for output: the parser's `?__bn.<i>.x` premise-blank variables
/// become `_:x` again, and — under [`RuleVars::VarIris`] — every remaining variable becomes
/// its `var:` IRI.
///
/// The premise-blank half mirrors the parser's own rule rewrite (`rewrite_term`,
/// `into_formulae = false`): it descends through lists and quoted triples, which are
/// transparent rule structure, but a quoted `{ … }` formula's BLANKS are graph-local and
/// were never rewritten, so there is nothing to undo in there.
///
/// Variables are different, and [`RuleVars::VarIris`] therefore does descend into a
/// formula: an N3 `?x` is quantified in the OUTERMOST formula, so the `?x` inside a quoted
/// graph is the same rule variable (`apply_deep` substitutes bindings into formulae). Left
/// alone it would leave a `?x` in a document whose whole point is to carry none — N3
/// builtins routinely take formula arguments, so that is a common shape, not a corner.
/// Under [`RuleVars::VarIris`] an `@forAll` universal is grounded too, under its
/// [`ground_names`] entry; under [`RuleVars::N3`] it is left for [`write_term`] to declare.
fn rule_term(t: &Term, vars: RuleVars, names: &HashMap<String, String>) -> Term {
    let sub = |m: &Term| rule_term(m, vars, names);
    match t {
        Term::List(ms) => Term::List(ms.iter().map(sub).collect()),
        Term::Triple(tr) => Term::Triple(Box::new([sub(&tr[0]), sub(&tr[1]), sub(&tr[2])])),
        Term::Formula(ts) => {
            Term::Formula(ts.iter().map(|r| [sub(&r[0]), sub(&r[1]), sub(&r[2])]).collect())
        }
        Term::Var(v) => {
            if let Some(label) = premise_blank_label(v) {
                return Term::Blank(label.to_string());
            }
            match vars {
                RuleVars::VarIris => {
                    Term::Iri(format!("{VAR_NS}{}", names.get(v).map_or(v.as_str(), String::as_str)))
                }
                RuleVars::N3 => t.clone(),
            }
        }
        _ => t.clone(),
    }
}

/// The original blank-node label behind a rewritten premise blank
/// `__bn.<digits>.<label>`, or `None` for an ordinary variable.
///
/// Exact, not heuristic: only the parser can mint a variable name containing a `.`
/// ([`PREMISE_BLANK_VAR`]), so a `Some` here is that rewrite and nothing else. The rule
/// index and the `.` separator are both mandatory, and a label may itself contain dots
/// (`_:a.b` is a legal Turtle blank label) — hence the split on the FIRST dot after the
/// digits, which cannot be part of either.
fn premise_blank_label(v: &str) -> Option<&str> {
    let rest = v.strip_prefix(PREMISE_BLANK_VAR)?;
    let (digits, label) = rest.split_once('.')?;
    (!digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())).then_some(label)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rendered(t: &Term) -> String {
        let mut s = String::new();
        write_term(t, &mut s).expect("exactly representable");
        s
    }

    const LANG_STRING: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#langString";

    #[test]
    fn complex_generated_names_keep_defaults_distinct() {
        let iri = |name: &str| Term::Iri(format!("http://ex/{name}"));
        let fact = |subject: &str, name: &str| {
            let v = Term::Var(name.into());
            [
                iri(subject),
                iri("p"),
                Term::Formula(vec![[v.clone(), iri("same"), v]]),
            ]
        };
        // Both sanitize to the same base. No legal source name can force the slow path:
        // the complex original name itself must keep the shared exception plan active.
        let complex = fact("complex", "__bx7.__bw8.y");
        let simple = fact("simple", "__bx7.__bw8_y");
        let text = serialize_facts([&complex, &simple].into_iter())
            .expect("complex names and defaults stay distinct");
        let parsed = super::super::parser::parse(&text).expect("the complete document parses");
        assert_eq!(parsed.facts.len(), 2);
        let variable = |subject: &str| {
            let row = parsed.facts.iter().find(|r| r[0] == iri(subject)).unwrap();
            assert_eq!(row[1], iri("p"));
            let Term::Formula(ts) = &row[2] else {
                panic!("{row:?}")
            };
            assert_eq!(ts.len(), 1);
            assert_eq!(ts[0][1], iri("same"));
            assert_eq!(ts[0][0], ts[0][2], "repeated occurrences keep sharing");
            let Term::Var(v) = &ts[0][0] else {
                panic!("{row:?}")
            };
            v.clone()
        };
        assert_ne!(
            variable("complex"),
            variable("simple"),
            "distinct variables never merge"
        );
    }

    #[test]
    fn ordinary_backward_names_round_trip_in_every_exact_writer() {
        let iri = |name: &str| Term::Iri(format!("http://ex/{name}"));
        let minted = Term::Var("__bw7.x".into());
        let source = [iri("source"), iri("p"), Term::Var("__bw7_x".into())];
        let formula = Term::Formula(vec![[minted.clone(), iri("p"), minted.clone()]]);
        let returned = [iri("returned"), iri("p"), formula.clone()];
        let rule = Rule {
            premise: vec![[minted.clone(), iri("p"), iri("c")]],
            conclusion: vec![[minted, iri("q"), iri("c")]],
        };

        let mut term_text = String::new();
        write_term(&formula, &mut term_text).expect("a backward formula has a legal spelling");
        let parsed_term = super::super::parser::parse(&format!(
            "<http://ex/returned> <http://ex/p> {term_text} ."
        ))
        .expect("term export parses");
        assert_eq!(parsed_term.facts.len(), 1);
        let mut statement_text = String::new();
        write_statement(&returned, &mut statement_text)
            .expect("a backward fact has a legal spelling");
        let parsed_statement =
            super::super::parser::parse(&statement_text).expect("statement export parses");
        assert_eq!(parsed_statement.facts, parsed_term.facts);
        let Term::Formula(rows) = &parsed_term.facts[0][2] else {
            panic!("{:?}", parsed_term.facts)
        };
        assert_eq!(rows.len(), 1);
        assert!(matches!(&rows[0][0], Term::Var(_)));
        assert_eq!(rows[0][1], iri("p"));
        assert_eq!(rows[0][0], rows[0][2], "standalone exports retain sharing");
        for kind in [RuleKind::Forward, RuleKind::Backward] {
            let mut rule_text = String::new();
            write_rule(&rule, kind, RuleVars::N3, &mut rule_text)
                .expect("a backward name in a rule has a legal spelling");
            let parsed_rule = super::super::parser::parse(&rule_text).expect("rule export parses");
            assert!(parsed_rule.facts.is_empty());
            let rules = match kind {
                RuleKind::Forward => &parsed_rule.rules,
                RuleKind::Backward => &parsed_rule.backward_rules,
            };
            assert_eq!(rules.len(), 1);
            let written = rules[0].premise[0][0].clone();
            assert!(matches!(&written, Term::Var(_)));
            assert_eq!(
                rules[0].premise,
                vec![[written.clone(), iri("p"), iri("c")]]
            );
            assert_eq!(rules[0].conclusion, vec![[written, iri("q"), iri("c")]]);
            let mut text = String::new();
            write_document(
                &[&source, &returned],
                &[(&rule, kind)],
                RuleVars::N3,
                &super::super::bounded::Truncation::top_level(),
                &mut text,
            )
            .expect("facts and rules share one bijective spelling plan");
            let parsed = super::super::parser::parse(&text).expect("export parses");
            assert_eq!(parsed.facts.len(), 2);
            assert!(
                parsed.facts.contains(&source),
                "the source spelling is retained"
            );
            let fact = parsed
                .facts
                .iter()
                .find(|f| f[0] == iri("returned"))
                .unwrap();
            let Term::Formula(rows) = &fact[2] else {
                panic!("{fact:?}")
            };
            let written = &rows[0][0];
            assert_eq!(&rows[0][2], written, "a repeated variable remains shared");
            assert_ne!(
                written, &source[2],
                "source and generated variables stay distinct"
            );
            let rules = match kind {
                RuleKind::Forward => &parsed.rules,
                RuleKind::Backward => &parsed.backward_rules,
            };
            assert_eq!(rules.len(), 1);
            assert_eq!(
                &rules[0].premise[0][0], written,
                "fact and premise share the variable"
            );
            assert_eq!(
                &rules[0].conclusion[0][0], written,
                "fact and conclusion share the variable"
            );
        }
    }

    #[test]
    fn a_goal_key_is_injective_over_the_goals_terms() {
        // Goals that differ in any term get different keys, so the proof-tree node
        // identities holding them differ and their fingerprints name different
        // standardize-apart spaces (`BwPath`); equal goals get one key, which is what lets a
        // goal re-proved in a later round take the name it had.
        let iri = |s: &str| Term::Iri(s.to_string());
        let a = [iri("http://ex/ab"), iri("http://ex/p"), iri("http://ex/c")];
        // Different in the subject only, and the difference is exactly where one term's key
        // ends and the next one's begins.
        let b = [iri("http://ex/a"), iri("http://ex/bp"), iri("http://ex/c")];
        assert_ne!(goal_key(&a), goal_key(&b), "{}", goal_key(&a));
        // Different in the predicate only.
        let c = [iri("http://ex/ab"), iri("http://ex/q"), iri("http://ex/c")];
        assert_ne!(goal_key(&a), goal_key(&c), "{}", goal_key(&c));
        // Same goal, same key: the name a later round mints for a goal it has proved before
        // is the same name, which is what lets a closure saturate.
        assert_eq!(goal_key(&a), goal_key(&a.clone()));
        // A variable in the goal is part of its identity: resolving `?f` is a different goal
        // from resolving a bound value.
        let with_var = [iri("http://ex/ab"), iri("http://ex/p"), Term::Var("f".into())];
        assert_ne!(goal_key(&a), goal_key(&with_var));
    }

    #[test]
    fn the_node_fold_is_the_specified_fnv1a_in_u64_arithmetic() {
        // Pinned against the published FNV-1a 64 test vectors, so a proof-tree node's
        // fingerprint is the same value on a 32-bit target (`wasm32`) as on a 64-bit one —
        // a `usize`-wide hasher is not.
        assert_eq!(fnv1a64(""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a64("a"), 0xaf63_dc4c_8601_ec8c);
        assert_eq!(fnv1a64("foobar"), 0x8594_4171_f739_67e8);
    }

    /// A corpus for the framing differential below: shapes that cross every branch of
    /// `enc_term` and every digit boundary of the length prefix a part is framed behind.
    fn framing_corpus() -> Vec<[Term; 3]> {
        let iri = |s: &str| Term::Iri(s.to_string());
        let var = |s: &str| Term::Var(s.to_string());
        let lit = |v: &str, d: &str| Term::Lit(v.to_string(), d.to_string(), None);
        let lang = |v: &str, l: &str| {
            Term::Lit(v.to_string(), "http://ex/dt".into(), Some(l.to_string()))
        };
        vec![
            // A one-byte part, so the prefix is one digit.
            [Term::List(vec![]), iri(""), var("")],
            [iri("http://ex/a"), iri("http://ex/p"), var("y")],
            // Parts whose encodings straddle 9/10 and 99/100 bytes, where the number of
            // digits in the length prefix changes.
            [iri(&"x".repeat(6)), iri(&"y".repeat(7)), iri(&"z".repeat(8))],
            [iri(&"x".repeat(95)), iri(&"y".repeat(96)), iri(&"z".repeat(97))],
            [iri(&"x".repeat(9995)), iri("http://ex/p"), var("y")],
            // The characters `quoted` escapes, which change a part's length.
            [iri(r#"a"b\c"#), lit(r#"q"\"#, r#"d"t"#), lang(r#""#, r#"e"n"#)],
            // Every compound arm, nested.
            [
                Term::List(vec![iri("http://ex/a"), Term::List(vec![var("m"), lit("1", "int")])]),
                Term::Triple(Box::new([var("s"), iri("http://ex/p"), Term::List(vec![])])),
                Term::Formula(vec![
                    [var("x"), iri("http://ex/q"), iri("http://ex/z")],
                    [Term::Blank("b0".into()), iri("http://ex/r"), var("x")],
                ]),
            ],
            [Term::Formula(vec![]), Term::Blank("b1".into()), lang("hi", "en-GB")],
        ]
    }

    /// The framing is BYTE-IDENTICAL to the `term_key(t)` behind `k.len().to_string()`
    /// that `goal_key` and `formula_canonical_key` were written as before they were made to
    /// reuse one pre-sized buffer and to write the length's digits straight into the
    /// output. The reference here IS that arithmetic, spelled out, so the two are compared
    /// rather than the new one being trusted — and a fold is only as stable as these bytes,
    /// so a drift would move every `__bw<n>.` name the engine mints.
    #[test]
    fn the_framing_is_byte_identical_to_the_arithmetic_it_replaced() {
        let reference_goal = |g: &[Term; 3]| {
            let mut out = String::new();
            for t in g {
                let k = term_key(t);
                out.push_str(&k.len().to_string());
                out.push(':');
                out.push_str(&k);
            }
            out
        };
        let corpus = framing_corpus();
        for g in &corpus {
            assert_eq!(goal_key(g), reference_goal(g), "goal_key framing moved");
        }
        // And the formula key, which frames each ROW behind its own length in turn.
        let reference_formula = |ts: &[[Term; 3]]| {
            let mut out = String::from("F");
            for row in ts {
                let k = reference_goal(row);
                out.push_str(&k.len().to_string());
                out.push(':');
                out.push_str(&k);
            }
            out
        };
        for n in [0usize, 1, 2, corpus.len()] {
            let ts = &corpus[..n];
            assert_eq!(
                formula_canonical_key(ts),
                reference_formula(ts),
                "formula_canonical_key framing moved at {n} rows"
            );
        }
    }

    /// `push_len` writes the decimal digits `usize::to_string` wrote, at the boundaries
    /// where the digit count changes and at the extremes.
    #[test]
    fn push_len_writes_the_decimal_digits_to_string_wrote() {
        let mut cases: Vec<usize> = vec![0, 1, 9, 10, 11, 99, 100, 101, 999, 1000, usize::MAX];
        cases.push(usize::MAX - 1);
        for n in cases {
            let mut got = String::new();
            push_len(n, &mut got);
            assert_eq!(got, n.to_string(), "push_len({n})");
        }
    }

    /// A nested closure's scope salt is a value, not a hash of a memory layout: its fold is
    /// pinned to a CONSTANT here, the way the FNV vectors above are, so a change that makes
    /// it depend on the target's pointer width (as `n3::formula_key`'s `FxHasher` does)
    /// cannot pass. The names a `log:conclusion` closure mints carry this salt, so the whole
    /// native-vs-`wasm32` guarantee rests on it.
    #[test]
    fn the_nested_closure_salt_is_a_pinned_width_independent_constant() {
        let iri = |s: &str| Term::Iri(s.to_string());
        let ts = vec![
            [iri("http://ex/a"), iri("http://ex/p"), iri("http://ex/b")],
            [iri("http://ex/b"), iri("http://ex/p"), Term::Var("y".into())],
        ];
        let canon = formula_canonical_key(&ts);
        assert_eq!(
            canon,
            concat!(
                r#"F51:14:I"http://ex/a"14:I"http://ex/p"14:I"http://ex/b""#,
                r#"40:14:I"http://ex/b"14:I"http://ex/p"4:V"y""#
            )
        );
        assert_eq!(fnv1a64(&canon), 0xffca_1a3f_df5f_9f49);
        // The rows are read in ORDER, and a formula is an ordered vector of rows to the
        // engine, so swapping two rows is a different formula and a different salt.
        let mut swapped = ts.clone();
        swapped.swap(0, 1);
        assert_ne!(formula_canonical_key(&swapped), canon);
        // And every row is read, not just the first.
        assert_ne!(formula_canonical_key(&ts[..1]), canon);
    }

    #[test]
    fn writes_each_term_kind() {
        assert_eq!(rendered(&Term::Iri("http://ex/a".into())), "<http://ex/a>");
        assert_eq!(rendered(&Term::Blank("b0".into())), "_:b0");
        assert_eq!(rendered(&Term::Var("x".into())), "?x");
        assert_eq!(rendered(&Term::Lit("hi".into(), XSD_STRING.into(), None)), "\"hi\"");
        assert_eq!(
            rendered(&Term::Lit("1".into(), "http://ex/d".into(), None)),
            "\"1\"^^<http://ex/d>"
        );
        let tagged = Term::Lit("hi".into(), LANG_STRING.into(), Some("en".into()));
        assert_eq!(rendered(&tagged), "\"hi\"@en");
        // Shapes the parser would normalize are refused, not written (GH #6701 round 8).
        let mut out = String::new();
        for odd in [
            Term::Lit("hi".into(), XSD_STRING.into(), Some("en".into())), // tag + non-langString
            Term::Lit("hi".into(), LANG_STRING.into(), Some("EN".into())), // uppercase tag
            Term::Lit("hi".into(), LANG_STRING.into(), Some("e n".into())), // invalid tag
            Term::Iri("http://www.w3.org/1999/02/22-rdf-syntax-ns#nil".into()), // reads as `()`
            Term::Iri("http://ex/a b".into()), // the IRIREF grammar rejects it
        ] {
            assert!(write_term(&odd, &mut out).is_err(), "{odd:?}");
        }
        assert_eq!(out, "");
        assert_eq!(rendered(&Term::List(vec![Term::Var("x".into())])), "( ?x )");
        // The empty formula IS the literal `true` to the parser, so it has no exact form.
        assert!(write_term(&Term::Formula(vec![]), &mut String::new()).is_err());
        assert_eq!(display_lossy(&Term::Formula(vec![])), "{ }");
    }

    #[test]
    fn quotes_escapes() {
        let t = Term::Lit("a\"b\\c\nd\re\tf".into(), XSD_STRING.into(), None);
        assert_eq!(rendered(&t), "\"a\\\"b\\\\c\\nd\\re\\tf\"");
    }

    #[test]
    fn recognises_only_well_formed_premise_blank_names() {
        assert_eq!(premise_blank_label("__bn.0.x"), Some("x"));
        assert_eq!(premise_blank_label("__bn.12.a.b"), Some("a.b")); // `_:a.b` is a legal label
        assert_eq!(premise_blank_label("__bn.x.y"), None); // no digits
        assert_eq!(premise_blank_label("__bn.0"), None); // no separator
        assert_eq!(premise_blank_label("x"), None);
        // The underscore spelling is a LEGAL source variable, not the parser's rewrite:
        // decoding it would turn `?__bn0_x` into `_:x` (GH #5372 review round 1).
        assert_eq!(premise_blank_label("__bn0_x"), None);
    }

    #[test]
    fn var_iris_grounds_nested_formulae_and_keeps_blanks() {
        // A quoted formula's `?y` is the SAME rule variable (N3 quantifies `?y` in the
        // outermost formula), so the grounded form must carry no `?` at any depth.
        let inner = Term::Formula(vec![[
            Term::Var("y".into()),
            Term::Iri("http://ex/p".into()),
            Term::Var("y".into()),
        ]]);
        let ground = rendered(&rule_term(&inner, RuleVars::VarIris, &HashMap::new()));
        assert!(!ground.contains('?'), "{ground}");
        assert_eq!(ground, format!("{{ <{VAR_NS}y> <http://ex/p> <{VAR_NS}y> . }}"));
        // `RuleVars::N3` leaves the formula exactly as parsed.
        assert_eq!(rendered(&rule_term(&inner, RuleVars::N3, &HashMap::new())), rendered(&inner));
        // A rewritten premise blank goes back to `_:x` in BOTH styles.
        for style in [RuleVars::N3, RuleVars::VarIris] {
            let t = rule_term(&Term::Var("__bn.3.x".into()), style, &HashMap::new());
            assert_eq!(rendered(&t), "_:x");
        }
        assert_eq!(
            rendered(&rule_term(&Term::Var("z".into()), RuleVars::VarIris, &HashMap::new())),
            "<http://www.w3.org/2000/10/swap/var#z>"
        );
    }

    fn universal_formula() -> Term {
        Term::Formula(vec![[
            Term::Var("__ua.http://ex/x".to_string()),
            Term::Iri("http://ex/q".into()),
            Term::Var("x".into()),
        ]])
    }

    /// A universal is written as its own IRI under ONE document-level `@forAll`, so it can
    /// never merge with a source variable and re-parses to the same term (GH #6701).
    #[test]
    fn a_universal_is_written_under_a_document_declaration() {
        let k = Term::Iri("http://ex/k".into());
        let f = [k.clone(), k.clone(), universal_formula()];
        let doc = serialize_facts(std::iter::once(&f)).expect("exact");
        assert_eq!(doc, "@forAll <http://ex/x> .\n<http://ex/k> <http://ex/k> { <http://ex/x> <http://ex/q> ?x . } .\n");
        let back = super::super::parser::parse(&doc).expect("re-parses");
        assert_eq!(back.facts[0], f);
    }

    /// A lone term has no document to declare a universal in, and a declaration would
    /// capture a plain mention of the IRI in its unit: the exact writers refuse both. The
    /// display writer names the universal collision-free against every variable of the
    /// unit — here `?x` and `?x_2` are taken.
    #[test]
    fn an_undeclarable_universal_is_refused_and_only_displayed() {
        let x = Term::Var("__ua.http://ex/x".to_string());
        let both = Term::Formula(vec![
            [x.clone(), Term::Iri("http://ex/x".into()), Term::Var("x".into())],
            [Term::Var("x_2".into()), Term::Iri("http://ex/q".into()), x.clone()],
        ]);
        let mut out = String::new();
        assert!(write_term(&both, &mut out).is_err());
        assert!(write_term(&x, &mut out).is_err());
        assert!(write_term(&universal_formula(), &mut out).is_err(), "no document to declare it in");
        assert!(write_term(&Term::Var("a.b".into()), &mut out).is_err(), "unspellable");
        assert_eq!(out, "", "a refused write writes nothing");
        let k = Term::Iri("http://ex/k".into());
        let captured = [k.clone(), k.clone(), both.clone()];
        assert!(matches!(serialize_facts(std::iter::once(&captured)), Err(NotRepresentable::UnrepresentableScope(_))));
        assert_eq!(display_lossy(&both), "{ ?x_3 <http://ex/x> ?x . ?x_2 <http://ex/q> ?x_3 . }");
        assert_eq!(display_lossy(&x), "?x");
        // Freshened backward-rule copies keep their provenance.
        assert_eq!(
            universal_iri("__bw3.__bw0.__ua.http://ex/x"),
            Some("http://ex/x")
        );
        assert_eq!(universal_iri("__bw3_x"), None);
        assert_eq!(
            display_lossy(&Term::Var("__bw0.__ua.http://ex/x".into())),
            display_lossy(&x)
        );
        // … but no exact writer writes a copy: its only spelling reads back as the universal.
        let copy = [
            k.clone(),
            k.clone(),
            Term::Formula(vec![[
                Term::Var("__bw0.__ua.http://ex/x".into()),
                k.clone(),
                k.clone(),
            ]]),
        ];
        assert!(matches!(
            serialize_facts(std::iter::once(&copy)),
            Err(NotRepresentable::Unspellable(_))
        ));
    }

    /// GH #6701 review round 9: the re-parse comparison is a BIJECTION, never by name —
    /// variables one-to-one across the unit, blank nodes one-to-one within each formula.
    #[test]
    fn the_reparse_check_is_a_bijection() {
        let v = |s: &str| Term::Var(s.into());
        let b = |s: &str| Term::Blank(s.into());
        let k = Term::Iri("http://ex/k".into());
        let f = |rows: Vec<[Term; 3]>| Term::Formula(rows);
        let (ua, c0) = (v("__ua.http://ex/x"), v("__bw0.__ua.http://ex/x"));
        // A universal and its copy read back as ONE variable: a merge, refused.
        let e = same_terms(&[f(vec![[ua.clone(), k.clone(), c0.clone()]])], &[f(vec![[ua.clone(), k.clone(), ua.clone()]])]);
        assert!(matches!(e, Err(NotRepresentable::MergesVariables(_))));
        // A lone copy reading back as the universal changes its name: refused too (round 13).
        assert!(same_terms(&[f(vec![[c0.clone(), k.clone(), k.clone()]])], &[f(vec![[ua.clone(), k.clone(), k.clone()]])]).is_err());
        // A universal never becomes a plain variable, nor another IRI's universal.
        assert!(same_terms(std::slice::from_ref(&ua), &[v("x")]).is_err());
        assert!(same_terms(std::slice::from_ref(&ua), &[v("__ua.http://ex/y")]).is_err());
        // Two variables never split from one, nor merge.
        assert!(same_terms(&[v("a"), v("a")], &[v("p"), v("q")]).is_err());
        assert!(same_terms(&[v("a"), v("b")], &[v("p"), v("p")]).is_err());
        // Blank nodes: one-to-one within a formula …
        let two = f(vec![[b("a"), k.clone(), b("b")]]);
        assert!(same_terms(std::slice::from_ref(&two), &[f(vec![[b("c"), k.clone(), b("c")]])]).is_err());
        assert!(same_terms(std::slice::from_ref(&two), &[f(vec![[b("c"), k.clone(), b("d")]])]).is_ok());
        // … and scoped to it: each formula pairs its own blanks.
        let a1 = f(vec![[b("a"), k.clone(), k.clone()]]);
        assert!(same_terms(&[a1.clone(), a1.clone()], &[f(vec![[b("x"), k.clone(), k.clone()]]), f(vec![[b("y"), k.clone(), k.clone()]])]).is_ok());
    }

    /// Triple terms and lists are compared like formulae: by the pairing, not by name.
    #[test]
    fn the_reparse_check_pairs_names_inside_lists_and_triple_terms() {
        let k = Term::Iri("http://ex/k".into());
        let list = |a: &Term, b: &Term| Term::List(vec![a.clone(), k.clone(), b.clone()]);
        let triple = |a: &Term, b: &Term| Term::Triple(Box::new([a.clone(), k.clone(), b.clone()]));
        type Named = fn(&str) -> Term;
        for name in [(|s| Term::Var(s.into())) as Named, |s| Term::Blank(s.into())] {
            let (a, b, c, d) = (name("a"), name("b"), name("c"), name("d"));
            for of in [&list as &dyn Fn(&Term, &Term) -> Term, &triple] {
                assert!(same_terms(&[of(&a, &b)], &[of(&c, &d)]).is_ok());
                assert!(same_terms(&[of(&a, &a)], &[of(&c, &c)]).is_ok());
                assert!(same_terms(&[of(&a, &b)], &[of(&c, &c)]).is_err());
                assert!(same_terms(&[of(&a, &a)], &[of(&c, &d)]).is_err());
                assert!(same_terms(&[of(&a, &b), a.clone()], &[of(&c, &d), d.clone()]).is_err());
            }
            assert!(same_terms(&[list(&a, &b)], &[triple(&a, &b)]).is_err());
        }
    }

    /// A refusal names the term that reads back as another one, with its parts where the
    /// two look the same in N3.
    #[test]
    fn a_refusal_names_the_term_that_changes() {
        let k = Term::Iri("http://ex/k".into());
        let lit = |v: &str, dt: &str, tag: Option<&str>| Term::Lit(v.into(), dt.into(), tag.map(Into::into));
        let refusal = |want: Term, got: Term| {
            same_terms(&[k.clone(), want, k.clone()], &[k.clone(), got, k.clone()]).unwrap_err().to_string()
        };
        let why = refusal(lit("a", XSD_STRING, None), lit("b", XSD_STRING, None));
        assert!(why.contains("the term `\"a\"` re-parses as `\"b\"` ("), "{why}");
        let why = refusal(lit("a", XSD_STRING, Some("en")), lit("a", LANG_STRING, Some("en")));
        assert!(why.contains("the term `\"a\"@en` (Lit("), "{why}");
        assert!(why.contains("re-parses as `\"a\"@en` (Lit("), "{why}");
        let why = same_terms(std::slice::from_ref(&k), &[k.clone(), k.clone()]).unwrap_err();
        let why = why.to_string();
        assert!(why.contains("re-parses as 2 terms, not 1"), "{why}");
    }

    #[test]
    fn only_a_short_decimal_distance_names_a_formula_universal() {
        for (name, parts) in [
            ("__uf.0.http://ex/u", Some((0, "http://ex/u"))),
            ("__uf.7.u.v", Some((7, "u.v"))),
            ("__uf.120.u", Some((120, "u"))),
            ("__uf.123456789.u", Some((123_456_789, "u"))),
            ("__uf.1234567890.u", None),
            ("__uf..u", None),
            ("__uf.1a.u", None),
            ("__uf.+1.u", None),
            ("__uf.1", None),
            ("__up.1.u", None),
        ] {
            assert_eq!(formula_universal(name), parts, "{name}");
        }
    }

    /// A formula declares the universals that are mentioned at its own distance, whatever
    /// holds the mention.
    #[test]
    fn a_formula_declares_what_its_lists_triple_terms_and_formulae_mention() {
        let u = |n: usize, name: &str| Term::Var(format!("__uf.{n}.http://ex/{name}"));
        let k = Term::Iri("http://ex/k".into());
        let row = |o: Term| [k.clone(), k.clone(), o];
        let rows = vec![
            row(Term::List(vec![k.clone(), u(0, "l"), u(1, "outside")])),
            row(Term::Triple(Box::new(row(u(0, "t"))))),
            row(Term::Formula(vec![row(u(1, "f")), row(u(0, "inner"))])),
        ];
        let own: Vec<&str> = own_formula_universals(&rows).into_iter().collect();
        assert_eq!(own, ["http://ex/f", "http://ex/l", "http://ex/t"]);
        // Each comes back from the text as the same universal.
        let fact = row(Term::Formula(vec![rows[1].clone(), rows[2].clone()]));
        let doc = serialize_facts(std::iter::once(&fact)).expect("exact");
        let back = super::super::parser::parse(&doc).expect("re-parses");
        assert_eq!(back.facts, [fact], "{doc}");
    }

    /// Every mention is checked against the declarations it would be read under.
    #[test]
    fn a_mention_that_would_change_its_scope_is_a_problem() {
        let v = |s: &str| Term::Var(format!("{s}http://ex/u"));
        let (own, outer, document) = (v("__uf.0."), v("__uf.1."), v("__ua."));
        let (u, k) = (Term::Iri("http://ex/u".into()), Term::Iri("http://ex/k".into()));
        let row = |o: &Term| [k.clone(), k.clone(), o.clone()];
        let f = |os: &[&Term]| Term::Formula(os.iter().map(|o| row(o)).collect());
        let problem = |t: &Term| formula_scope_problem(t, &mut Vec::new());
        type Holder<'a> = &'a dyn Fn(&Term) -> Term;
        let holders: [Holder; 4] = [
            &|t| t.clone(),
            &|t| Term::List(vec![k.clone(), t.clone()]),
            &|t| Term::Triple(Box::new(row(t))),
            &|t| Term::Triple(Box::new(row(&Term::List(vec![t.clone()])))),
        ];
        for hold in holders {
            for (t, why) in [
                (f(&[&own, &hold(&u)]), "would capture a plain mention of <http://ex/u>"),
                (f(&[&own, &hold(&document)]), "would be shadowed by a formula's own"),
                (f(&[&own, &f(&[&own, &hold(&outer)])]), "would be shadowed by an inner formula's own"),
                (hold(&own), "belongs to a formula that is not part of this output"),
                (f(&[&hold(&outer)]), "belongs to a formula that is not part of this output"),
            ] {
                let found = problem(&t).unwrap_or_else(|| panic!("no problem in {t:?}"));
                assert!(found.contains(why), "{t:?}: {found}");
            }
            for t in [
                f(&[&own, &hold(&own)]),
                f(&[&own, &f(&[&hold(&outer)])]),
                f(&[&hold(&document), &f(&[&hold(&document)])]),
                f(&[&hold(&u)]),
                hold(&document),
            ] {
                assert_eq!(problem(&t), None, "{t:?}");
            }
        }
    }

    #[test]
    fn each_universal_without_a_place_is_listed_once() {
        let v = |s: &str| Term::Var(s.into());
        let (x, y) = ("__ua.http://ex/x", "__ua.http://ex/y");
        let list = Term::List(vec![v(x), v("__bw3.__ua.http://ex/x"), v(y), v("plain")]);
        let listed = |outer: &[&str], terms: &[&Term]| -> Vec<(String, bool)> {
            let outer = outer.iter().map(|s| s.to_string()).collect();
            let unplaced = Unit::unplaced(terms, &outer);
            unplaced.into_iter().map(|u| (u.1, matches!(u.2, Unplaced::Captured))).collect()
        };
        let named = |s: &str, captured| (format!("http://ex/{s}"), captured);
        assert_eq!(listed(&[], &[&list]), [named("x", false), named("y", false)]);
        assert_eq!(listed(&[x], &[&list]), [named("y", false)]);
        let plain = Term::Iri("http://ex/x".into());
        assert_eq!(listed(&[x, y], &[&list, &plain]), [named("x", true)]);
        assert_eq!(display_lossy(&list), "( ?x ?x ?y ?plain )");
    }

    /// A document declares a universal after the last plain mention of its IRI. Two
    /// statements that each need to come first have no order.
    #[test]
    fn statements_that_each_need_to_come_first_are_refused() {
        let u = |s: &str| Term::Var(format!("__ua.http://ex/{s}"));
        let i = |s: &str| Term::Iri(format!("http://ex/{s}"));
        let x_then_y = [u("y"), i("k"), i("x")];
        let y_then_x = [u("x"), i("k"), i("y")];
        let other = [i("a"), i("b"), i("c")];
        let write = |facts: &[&[Term; 3]]| {
            let (run, mut doc) = (super::super::Truncation::top_level(), String::new());
            write_document(facts, &[], RuleVars::N3, &run, &mut doc).map(|()| doc)
        };
        let error = write(&[&other, &x_then_y, &y_then_x]).unwrap_err().to_string();
        assert!(error.contains("form a cycle across units"), "{error}");
        assert!(error.contains("<http://ex/k>"), "names a statement of the cycle: {error}");
        let doc = write(&[&x_then_y, &other, &[i("a"), i("k"), i("y")]]).expect("exact");
        let last = doc.lines().last().unwrap();
        assert_eq!(last, "<http://ex/y> <http://ex/k> <http://ex/x> .", "{doc}");
    }

    /// Grounding a rule's variables gives each its own `var:` IRI, also inside a list.
    #[test]
    fn var_iris_ground_lists_without_merging_names() {
        let v = |s: &str| Term::Var(s.into());
        let k = Term::Iri("http://ex/k".into());
        let list = Term::List(vec![v("x"), v("__ua.http://ex/x"), v("x_2"), k.clone()]);
        for holder in [
            list.clone(),
            Term::Triple(Box::new([k.clone(), k.clone(), list.clone()])),
            Term::Formula(vec![[k.clone(), k.clone(), list.clone()]]),
        ] {
            let rule = Rule {
                premise: vec![[k.clone(), k.clone(), holder]],
                conclusion: vec![[k.clone(), k.clone(), v("__ua.http://ex/x")]],
            };
            let names = ground_names(&rule);
            assert_eq!(names.into_iter().collect::<Vec<_>>(), [("__ua.http://ex/x".into(), "x_3".into())]);
            let mut out = String::new();
            write_rule(&rule, RuleKind::Forward, RuleVars::VarIris, &mut out).expect("exact");
            assert!(!out.contains('?'), "{out}");
            let ground = format!("( <{VAR_NS}x> <{VAR_NS}x_3> <{VAR_NS}x_2> <http://ex/k> )");
            assert!(out.contains(&ground), "{out}");
        }
    }

    /// The one character the parser can decode into an IRI but not read raw is `\`.
    #[test]
    fn iris_are_iriref_escaped() {
        assert_eq!(rendered(&Term::Iri("http://ex/a\\b".into())), "<http://ex/a\\u005Cb>");
        let dt = Term::Lit("1".into(), "http://ex/d\\t".into(), None);
        assert_eq!(rendered(&dt), "\"1\"^^<http://ex/d\\u005Ct>");
    }

    #[test]
    fn term_cmp_is_a_total_order_agreeing_with_term_equality() {
        // GH #6844: the canonical sorts (`ListExpander`'s cell numbering, a `log:conclusion`
        // formula's rows) are only canonical if this comparator is a TOTAL order whose
        // `Equal` is exactly `Term`'s own equality — otherwise two distinct terms could tie
        // and a sort would fall back to the input's traversal order.
        let i = |n: &str| Term::Iri(n.to_string());
        let corpus = vec![
            i("http://ex/a"),
            i("http://ex/ab"),
            i("http://ex/b"),
            Term::Lit("1".into(), "http://ex/d".into(), None),
            Term::Lit("1".into(), "http://ex/d".into(), Some("en".into())),
            Term::Lit("1".into(), "http://ex/e".into(), None),
            Term::Lit("2".into(), "http://ex/d".into(), None),
            Term::Blank("b0".into()),
            Term::Blank("b1".into()),
            Term::Var("x".into()),
            Term::List(vec![]),
            Term::List(vec![i("http://ex/a")]),
            Term::List(vec![i("http://ex/a"), i("http://ex/b")]),
            Term::List(vec![i("http://ex/b")]),
            Term::Triple(Box::new([i("http://ex/a"), i("http://ex/b"), i("http://ex/c")])),
            Term::Triple(Box::new([i("http://ex/a"), i("http://ex/b"), i("http://ex/d")])),
            // Formulae over the same terms with different row counts, and two formulae of
            // one row count differing only in their last row.
            Term::Formula(vec![[i("http://ex/a"), i("http://ex/b"), i("http://ex/c")]]),
            Term::Formula(vec![
                [i("http://ex/a"), i("http://ex/b"), i("http://ex/c")],
                [i("http://ex/a"), i("http://ex/b"), i("http://ex/c")],
            ]),
            Term::Formula(vec![
                [i("http://ex/a"), i("http://ex/b"), i("http://ex/c")],
                [i("http://ex/a"), i("http://ex/b"), i("http://ex/d")],
            ]),
        ];
        for a in &corpus {
            for b in &corpus {
                let o = term_cmp(a, b);
                assert_eq!(
                    o == std::cmp::Ordering::Equal,
                    a == b,
                    "`Equal` must mean equal: {a:?} vs {b:?}"
                );
                assert_eq!(o.reverse(), term_cmp(b, a), "antisymmetry: {a:?} vs {b:?}");
                // Agrees with the injective key encoding on `Equal`, which is what makes a
                // sorted order as reproducible as the terms' own identity.
                assert_eq!(
                    o == std::cmp::Ordering::Equal,
                    term_key(a) == term_key(b),
                    "keys disagree: {a:?} vs {b:?}"
                );
            }
        }
        // Transitivity, over every triple of the corpus.
        for a in &corpus {
            for b in &corpus {
                for c in &corpus {
                    if term_cmp(a, b).is_lt() && term_cmp(b, c).is_lt() {
                        assert!(term_cmp(a, c).is_lt(), "transitivity: {a:?} {b:?} {c:?}");
                    }
                }
            }
        }
        // A shorter sequence sorts before a longer one that extends it, and the variant
        // decides before any field.
        assert!(term_cmp(&corpus[10], &corpus[11]).is_lt(), "() < (:a)");
        assert!(term_cmp(&corpus[11], &corpus[12]).is_lt(), "(:a) < (:a :b)");
        assert!(term_cmp(&i("http://ex/zzz"), &Term::Blank("a".into())).is_lt(), "IRI < blank");
        // `row_cmp` orders on subject, then predicate, then object.
        let row = |s: &str, o: &str| [i(s), i("http://ex/p"), i(o)];
        assert!(row_cmp(&row("http://ex/a", "http://ex/z"), &row("http://ex/b", "http://ex/a")).is_lt());
        assert!(row_cmp(&row("http://ex/a", "http://ex/a"), &row("http://ex/a", "http://ex/b")).is_lt());
        assert_eq!(row_cmp(&row("http://ex/a", "http://ex/a"), &row("http://ex/a", "http://ex/a")), std::cmp::Ordering::Equal);
    }
}
