//! [OWL 2 Profiles](https://www.w3.org/TR/owl2-profiles/) §§2–4 and Appendix 6.
//!
//! Each grammar walks the extracted syntax, including operands of rejected constructs.
//! Only the bounded expression trees recurse. EL's additional range rule uses the
//! explicit subproperty axioms in the axiom closure, without running a reasoner.

use super::datatypes::{builtin, Builtin};
use super::dl_profile::{DlProfileReport, Unchecked, ViolationKind};
use super::model::{
    AnnotationSubject, AnnotationValue, Axiom, ClassExpression, DataRange, EntityKind, Individual,
    Literal, ObjectProperty, Ontology,
};
use super::vocab::Vocab;
use rustc_hash::{FxHashMap, FxHashSet};
use sparq_core::dict::{Dict, Id, TermParts, NO_ID};
use std::sync::Arc;

mod chain;

/// The rule behind one profile violation.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum ProfileViolationKind {
    /// An OWL 2 DL prerequisite, with its original diagnostic kind.
    Dl(ViolationKind),
    /// An excluded axiom or property chain.
    Axiom,
    /// A class constructor, operand or cardinality outside the production for its position.
    ClassExpression,
    /// An excluded data range, including a restriction by facets.
    DataRange,
    /// An unsupported datatype in a range, declaration or literal.
    Datatype,
    /// An inverse property expression in EL.
    InverseProperty,
    /// A top or bottom object or data property in RL.
    BuiltinProperty,
    /// An anonymous individual in EL or QL.
    AnonymousIndividual,
    /// The last property lacks a range required by EL §2.2.6. Report only the
    /// first missing range in axiom order for each chain axiom.
    ChainRange,
}

/// One definite violation, with indices into the triples passed to [`super::extract()`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProfileViolation {
    /// The rejected construct or global rule.
    pub kind: ProfileViolationKind,
    /// Shared explanation. An ellipsis marks shortened text. The source
    /// indices still identify the original terms.
    pub message: Arc<str>,
    /// Source triples shared by violations of the same axiom. A chain range
    /// violation cites the chain and the first source index of the range axiom.
    pub source: Arc<[usize]>,
}

/// Membership of one profile, including the OWL 2 DL prerequisites.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProfileCheck {
    /// Definite violations, even if another rule could not be checked.
    /// Each grammar finding is reported once per construct and entity per axiom.
    /// EL reports at most one missing range per chain axiom.
    pub violations: Vec<ProfileViolation>,
    /// Outstanding DL checks and any unfinished EL range check.
    pub unchecked: Vec<Unchecked>,
}

impl ProfileCheck {
    /// `Some(false)` for any violation, `None` for an otherwise incomplete check,
    /// and `Some(true)` only for confirmed membership.
    #[must_use]
    pub fn verdict(&self) -> Option<bool> {
        if !self.violations.is_empty() {
            Some(false)
        } else if self.unchecked.is_empty() {
            Some(true)
        } else {
            None
        }
    }
}

/// The three independent results of [`check_profiles`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProfileReport {
    /// OWL 2 EL (§2), with the first missing range per chain in axiom order.
    pub el: ProfileCheck,
    /// OWL 2 QL (§3).
    pub ql: ProfileCheck,
    /// OWL 2 RL (§4).
    pub rl: ProfileCheck,
}

/// Maximum edge and range visits in the batched EL range check.
pub const EL_CHAIN_RANGE_BUDGET: usize = 300_000_000;

/// Check OWL 2 EL, QL and RL on the full structural model. Supply the report from
/// [`super::check_dl`] for the same dictionary and ontology. No imports are loaded.
///
/// Each profile reports a given grammar violation once per axiom, construct
/// and entity. Shared messages abbreviate long terms with an ellipsis. Use
/// [`ProfileViolation::source`] to look up the full text.
///
/// EL §2.2.6 follows only simple SubObjectPropertyOf axioms. It does not
/// follow `owl:equivalentProperty`. After collapsing cycles, each batch of
/// up to 64 distinct chain endpoint pairs costs one visit per component edge
/// and two per range axiom. On exhausting [`EL_CHAIN_RANGE_BUDGET`], EL
/// retains completed violations and adds an [`Unchecked`] entry. Its verdict
/// is then `None` unless a violation already establishes `Some(false)`.
#[must_use]
pub fn check_profiles(dict: &Dict, onto: &Ontology, dl: &DlProfileReport) -> ProfileReport {
    let v = Vocab::intern(dict);
    // Several DL violations may cite the same long axiom.
    let mut sources = FxHashMap::default();
    let mut seen = FxHashSet::default();
    let base = ProfileCheck {
        violations: dl
            .violations
            .iter()
            .filter(|v| seen.insert((v.kind, v.message.as_str(), v.source.as_slice())))
            .map(|violation| ProfileViolation {
                kind: ProfileViolationKind::Dl(violation.kind),
                message: dl_message(&violation.message),
                source: Arc::clone(
                    sources
                        .entry(violation.source.as_slice())
                        .or_insert_with(|| Arc::from(violation.source.as_slice())),
                ),
            })
            .collect(),
        unchecked: dl.unchecked.clone(),
    };
    let mut report = ProfileReport {
        el: base.clone(),
        ql: base.clone(),
        rl: base,
    };
    for rec in &onto.axioms {
        Visitor::new(dict, &v, &mut report, &rec.source).axiom(&rec.axiom);
    }
    for ann in &onto.annotations {
        Visitor::new(dict, &v, &mut report, &ann.source).annotation_value(&ann.value);
    }
    // An import could supply a missing range or subproperty axiom.
    if onto.imports.is_empty() {
        chain::check_chain_ranges(dict, onto, &mut report.el, EL_CHAIN_RANGE_BUDGET);
    }
    report
}

use ProfileViolationKind as Kind;

// The order of the three columns below follows Appendix 6 (EL, QL, RL).
const ALL: [bool; 3] = [true, true, true];
const NONE: [bool; 3] = [false, false, false];
const EL: [bool; 3] = [true, false, false];
const RL: [bool; 3] = [false, false, true];
const EL_QL: [bool; 3] = [true, true, false];
const EL_RL: [bool; 3] = [true, false, true];
const QL_RL: [bool; 3] = [false, true, true];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Position {
    Sub,
    Super,
    Equivalent,
    Assertion,
}

// Clip before formatting. In particular a dictionary prefix may itself be
// large and shared by many otherwise small axioms.
fn shorten(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_owned();
    }
    let mut end = limit - '…'.len_utf8();
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &text[..end])
}

const TERM_LIMIT: usize = 128;

// The DL check supplies formatted text. Keep both ends so that an IRI
// at the beginning cannot crowd out the explanation that follows it.
fn dl_message(text: &str) -> Arc<str> {
    if text.len() <= 2 * TERM_LIMIT {
        return text.into();
    }
    let mut start = text.len() - TERM_LIMIT;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    format!("{}{}", shorten(text, TERM_LIMIT), &text[start..]).into()
}

fn term(dict: &Dict, id: Id) -> String {
    match dict.term_parts(id) {
        TermParts::Iri { prefix, suffix } => {
            let mut name: String = prefix
                .chars()
                .chain(suffix.chars())
                .take(TERM_LIMIT)
                .collect();
            if name.len() < prefix.len() + suffix.len() {
                name.push('…');
            }
            format!("<{}>", shorten(&name, TERM_LIMIT))
        }
        TermParts::Blank(label) => format!("_:{}", shorten(label, TERM_LIMIT)),
        TermParts::Lit { value, .. } => shorten(value, TERM_LIMIT),
        TermParts::Triple(_) => "triple term".into(),
    }
}

struct Visitor<'a> {
    dict: &'a Dict,
    v: &'a Vocab,
    report: &'a mut ProfileReport,
    source: &'a [usize],
    shared: Option<Arc<[usize]>>,
    seen: FxHashMap<(Kind, &'a str, Id), [bool; 3]>,
}

impl<'a> Visitor<'a> {
    fn new(
        dict: &'a Dict,
        v: &'a Vocab,
        report: &'a mut ProfileReport,
        source: &'a [usize],
    ) -> Self {
        Self {
            dict,
            v,
            report,
            source,
            shared: None,
            seen: FxHashMap::default(),
        }
    }

    fn rule(
        &mut self,
        mut allowed: [bool; 3],
        kind: Kind,
        construct: &'a str,
        entity: Id,
        message: impl FnOnce() -> String,
    ) {
        if allowed == ALL {
            return;
        }
        // Key on identity, never on shortened text. The same constructor
        // can be allowed in one position and forbidden in another.
        let seen = self.seen.entry((kind, construct, entity)).or_default();
        for (skip, reported) in allowed.iter_mut().zip(seen) {
            *skip |= *reported;
            *reported |= !*skip;
        }
        if allowed == ALL {
            return;
        }
        // A large axiom can have a violation at every node. Copy its source only once.
        let source = self.shared.get_or_insert_with(|| Arc::from(self.source));
        let message: Arc<str> = message().into();
        let ProfileReport { el, ql, rl } = self.report;
        for (check, ok) in [el, ql, rl].into_iter().zip(allowed) {
            if !ok {
                check.violations.push(ProfileViolation {
                    kind,
                    message: message.clone(),
                    source: source.clone(),
                });
            }
        }
    }

    fn axiom(&mut self, axiom: &'a Axiom) {
        use Axiom as A;
        use Position::*;
        let (name, allowed) = match axiom {
            A::Declaration(kind, id) => {
                match kind {
                    EntityKind::Datatype => self.datatype(*id, true),
                    EntityKind::ObjectProperty | EntityKind::DataProperty => self.property(*id),
                    EntityKind::Class
                    | EntityKind::NamedIndividual
                    | EntityKind::AnnotationProperty => {}
                }
                return;
            }
            A::SubClassOf(sub, sup) => {
                self.class(sub, Sub);
                return self.class(sup, Super);
            }
            A::EquivalentClasses(cs) => return self.classes(cs, Equivalent),
            A::DisjointClasses(cs) => return self.classes(cs, Sub),
            A::DisjointUnion(_, cs) => {
                self.classes(cs, Sub);
                ("DisjointUnion", NONE)
            }
            A::SubObjectPropertyOf(chain, sup) => {
                self.objects(chain);
                self.object(*sup);
                if chain.len() == 1 {
                    return;
                }
                ("SubObjectPropertyOf(ObjectPropertyChain)", EL_RL)
            }
            A::EquivalentObjectProperties(ps) => return self.objects(ps),
            A::DisjointObjectProperties(ps) => {
                self.objects(ps);
                ("DisjointObjectProperties", QL_RL)
            }
            A::InverseObjectProperties(p, q) => {
                self.objects(&[*p, *q]);
                ("InverseObjectProperties", QL_RL)
            }
            A::ObjectPropertyDomain(p, c) | A::ObjectPropertyRange(p, c) => {
                self.object(*p);
                return self.class(c, Super);
            }
            A::FunctionalObjectProperty(p) => {
                self.object(*p);
                ("FunctionalObjectProperty", RL)
            }
            A::InverseFunctionalObjectProperty(p) => {
                self.object(*p);
                ("InverseFunctionalObjectProperty", RL)
            }
            A::ReflexiveObjectProperty(p) => {
                self.object(*p);
                ("ReflexiveObjectProperty", EL_QL)
            }
            // The QL productions (§§3.2.5, 6.2) omit this despite the overview in §3.1.
            A::IrreflexiveObjectProperty(p) => {
                self.object(*p);
                ("IrreflexiveObjectProperty", RL)
            }
            A::SymmetricObjectProperty(p) => {
                self.object(*p);
                ("SymmetricObjectProperty", QL_RL)
            }
            A::AsymmetricObjectProperty(p) => {
                self.object(*p);
                ("AsymmetricObjectProperty", QL_RL)
            }
            A::TransitiveObjectProperty(p) => {
                self.object(*p);
                ("TransitiveObjectProperty", EL_RL)
            }
            A::SubDataPropertyOf(p, q) => return self.properties(&[*p, *q]),
            A::EquivalentDataProperties(ps) => return self.properties(ps),
            A::DisjointDataProperties(ps) => {
                self.properties(ps);
                ("DisjointDataProperties", QL_RL)
            }
            A::DataPropertyDomain(p, c) => {
                self.property(*p);
                return self.class(c, Super);
            }
            A::DataPropertyRange(p, r) => {
                self.property(*p);
                return self.range(r);
            }
            A::FunctionalDataProperty(p) => {
                self.property(*p);
                ("FunctionalDataProperty", EL_RL)
            }
            A::DatatypeDefinition(id, r) => {
                self.datatype(*id, true);
                return self.range(r);
            }
            A::HasKey(c, ops, dps) => {
                self.class(c, Sub);
                self.objects(ops);
                self.properties(dps);
                ("HasKey", EL_RL)
            }
            A::SameIndividual(is) => {
                self.individuals(is);
                ("SameIndividual", EL_RL)
            }
            A::DifferentIndividuals(is) => return self.individuals(is),
            A::ClassAssertion(c, i) => {
                self.individual(*i);
                return self.class(c, Assertion);
            }
            A::ObjectPropertyAssertion(p, a, b) | A::NegativeObjectPropertyAssertion(p, a, b) => {
                self.object(*p);
                self.individuals(&[*a, *b]);
                if matches!(axiom, A::ObjectPropertyAssertion(..)) {
                    return;
                }
                ("NegativeObjectPropertyAssertion", EL_RL)
            }
            A::DataPropertyAssertion(p, a, l) | A::NegativeDataPropertyAssertion(p, a, l) => {
                self.property(*p);
                self.individual(*a);
                self.literal(l);
                if matches!(axiom, A::DataPropertyAssertion(..)) {
                    return;
                }
                ("NegativeDataPropertyAssertion", EL_RL)
            }
            A::AnnotationAssertion(_, subject, value) => {
                if let AnnotationSubject::Anonymous(i) = subject {
                    self.individual(Individual::Anonymous(*i));
                }
                return self.annotation_value(value);
            }
            A::SubAnnotationPropertyOf(..)
            | A::AnnotationPropertyDomain(..)
            | A::AnnotationPropertyRange(..) => return,
        };
        self.rule(allowed, Kind::Axiom, name, NO_ID, || {
            format!("{name} is not allowed")
        });
    }

    fn classes(&mut self, cs: &'a [ClassExpression], pos: Position) {
        for c in cs {
            self.class(c, pos);
        }
    }

    fn class(&mut self, c: &'a ClassExpression, pos: Position) {
        use ClassExpression as C;
        use Position::*;
        // QL equivalents use subClassExpression and assertions require Class.
        // RL equivalents have their own production and assertions use superClassExpression.
        let ql_sub = matches!(pos, Sub | Equivalent);
        let rl_super = matches!(pos, Super | Assertion);
        let (name, allowed) = match c {
            // The subject of an inline class definition retains its IRI.
            C::Class(id) if *id != self.v.thing => return,
            C::Class(_) | C::Thing => ("owl:Thing", EL_QL),
            C::Nothing => return,
            C::IntersectionOf(cs) => {
                self.classes(cs, pos);
                ("ObjectIntersectionOf", [true, pos == Super, true])
            }
            C::UnionOf(cs) => {
                self.classes(cs, Sub);
                ("ObjectUnionOf", [false, false, pos == Sub])
            }
            C::ComplementOf(inner) => {
                self.class(inner, Sub);
                ("ObjectComplementOf", [false, pos == Super, rl_super])
            }
            C::OneOf(is) => {
                self.individuals(is);
                ("ObjectOneOf", [singleton(is), false, pos == Sub])
            }
            C::SomeValuesFrom(p, filler) => {
                self.object(*p);
                let top = matches!(**filler, C::Thing);
                let atomic = matches!(**filler, C::Class(_) | C::Thing | C::Nothing);
                self.sub_filler(filler);
                let ql = (ql_sub && top) || (pos == Super && atomic);
                ("ObjectSomeValuesFrom", [true, ql, pos == Sub])
            }
            C::AllValuesFrom(p, filler) => {
                self.object(*p);
                self.class(filler, Super);
                ("ObjectAllValuesFrom", [false, false, rl_super])
            }
            C::HasValue(p, i) => {
                self.object(*p);
                self.individual(*i);
                ("ObjectHasValue", EL_RL)
            }
            C::HasSelf(p) => {
                self.object(*p);
                ("ObjectHasSelf", EL)
            }
            C::MinCardinality(_, p, filler) | C::ExactCardinality(_, p, filler) => {
                self.object(*p);
                self.sub_filler(filler);
                let name = if matches!(c, C::MinCardinality(..)) {
                    "ObjectMinCardinality"
                } else {
                    "ObjectExactCardinality"
                };
                (name, NONE)
            }
            C::MaxCardinality(n, p, filler) => {
                self.object(*p);
                self.sub_filler(filler);
                ("ObjectMaxCardinality", [false, false, rl_super && *n <= 1])
            }
            C::DataSomeValuesFrom(p, r) => {
                self.property(*p);
                self.range(r);
                ("DataSomeValuesFrom", [true, pos != Assertion, pos == Sub])
            }
            C::DataAllValuesFrom(p, r) => {
                self.property(*p);
                self.range(r);
                ("DataAllValuesFrom", [false, false, rl_super])
            }
            C::DataHasValue(p, l) => {
                self.property(*p);
                self.literal(l);
                ("DataHasValue", EL_RL)
            }
            C::DataMinCardinality(_, p, r) | C::DataExactCardinality(_, p, r) => {
                self.property(*p);
                self.range(r);
                let name = if matches!(c, C::DataMinCardinality(..)) {
                    "DataMinCardinality"
                } else {
                    "DataExactCardinality"
                };
                (name, NONE)
            }
            C::DataMaxCardinality(n, p, r) => {
                self.property(*p);
                self.range(r);
                ("DataMaxCardinality", [false, false, rl_super && *n <= 1])
            }
        };
        self.rule(allowed, Kind::ClassExpression, name, NO_ID, || {
            let context = match pos {
                Sub => "a subclass expression",
                Super => "a superclass expression",
                Equivalent => "EquivalentClasses",
                Assertion => "ClassAssertion",
            };
            format!("{name} with these operands is not allowed in {context}")
        });
    }

    // RL admits a direct owl:Thing filler on SomeValuesFrom and MaxCardinality.
    // It also stands for an omitted filler on every unqualified cardinality.
    fn sub_filler(&mut self, filler: &'a ClassExpression) {
        if !matches!(filler, ClassExpression::Thing) {
            self.class(filler, Position::Sub);
        }
    }

    fn range(&mut self, r: &'a DataRange) {
        use DataRange as D;
        let (name, allowed) = match r {
            D::TopLiteral => return,
            D::Datatype(id) => return self.datatype(*id, false),
            D::IntersectionOf(rs) | D::UnionOf(rs) => {
                for child in rs {
                    self.range(child);
                }
                if matches!(r, D::IntersectionOf(_)) {
                    return;
                }
                ("DataUnionOf", NONE)
            }
            D::ComplementOf(inner) => {
                self.range(inner);
                ("DataComplementOf", NONE)
            }
            D::OneOf(ls) => {
                for l in ls {
                    self.literal(l);
                }
                ("DataOneOf", [singleton(ls), false, false])
            }
            D::Restriction(id, facets) => {
                self.datatype(*id, false);
                for (_, value) in facets {
                    self.literal(value);
                }
                let dict = self.dict;
                for &(facet, _) in facets {
                    self.rule(NONE, Kind::DataRange, "DatatypeRestriction", facet, || {
                        format!(
                            "DatatypeRestriction with facet {} is not allowed",
                            term(dict, facet)
                        )
                    });
                }
                if !facets.is_empty() {
                    return;
                }
                ("DatatypeRestriction", NONE)
            }
        };
        self.rule(allowed, Kind::DataRange, name, NO_ID, || {
            format!("{name} is not an allowed data range")
        });
    }

    fn datatype(&mut self, id: Id, defining: bool) {
        // Classify the full IRI independently of the diagnostic. All OWL
        // datatype map entries fit in this buffer, even with a split prefix.
        let mut buf = [0; 128];
        let dt = if let TermParts::Iri { prefix, suffix } = self.dict.term_parts(id) {
            let len = prefix.len() + suffix.len();
            buf.get_mut(..len).and_then(|bytes| {
                bytes[..prefix.len()].copy_from_slice(prefix.as_bytes());
                bytes[prefix.len()..].copy_from_slice(suffix.as_bytes());
                builtin(std::str::from_utf8(bytes).ok()?)
            })
        } else {
            None
        };
        // Only a declaration or DatatypeDefinition can introduce a fresh name.
        if !defining || dt.is_some() {
            let dict = self.dict;
            self.rule(datatypes(dt), Kind::Datatype, "Datatype", id, || {
                format!("Datatype {} is not supported", term(dict, id))
            });
        }
    }

    fn literal(&mut self, l: &'a Literal) {
        // The RDF parser represents stringLiteralWithLanguage as rdf:langString.
        let dt = builtin(&l.datatype);
        if dt == Some(Builtin::LangString) && l.lang.is_some() {
            return;
        }
        self.rule(datatypes(dt), Kind::Datatype, &l.datatype, NO_ID, || {
            format!(
                "Literal datatype <{}> is not supported",
                shorten(&l.datatype, TERM_LIMIT)
            )
        });
    }

    fn annotation_value(&mut self, value: &'a AnnotationValue) {
        match value {
            AnnotationValue::Anonymous(i) => self.individual(Individual::Anonymous(*i)),
            AnnotationValue::Literal(l) => self.literal(l),
            AnnotationValue::Iri(_) => {}
        }
    }

    fn individuals(&mut self, is: &[Individual]) {
        for &i in is {
            self.individual(i);
        }
    }

    fn individual(&mut self, i: Individual) {
        if let Individual::Anonymous(id) = i {
            let dict = self.dict;
            self.rule(RL, Kind::AnonymousIndividual, "", id, || {
                format!("AnonymousIndividual {} is not allowed", term(dict, id))
            });
        }
    }

    fn objects(&mut self, ps: &[ObjectProperty]) {
        for &p in ps {
            self.object(p);
        }
    }

    fn object(&mut self, p: ObjectProperty) {
        if let ObjectProperty::Inverse(id) = p {
            let dict = self.dict;
            self.rule(QL_RL, Kind::InverseProperty, "", id, || {
                format!("ObjectInverseOf({}) is not allowed", term(dict, id))
            });
        }
        self.property(p.named());
    }

    fn properties(&mut self, ps: &[Id]) {
        for &p in ps {
            self.property(p);
        }
    }

    fn property(&mut self, p: Id) {
        let v = self.v;
        if [
            v.top_object_property,
            v.bottom_object_property,
            v.top_data_property,
            v.bottom_data_property,
        ]
        .contains(&p)
        {
            let dict = self.dict;
            self.rule(EL_QL, Kind::BuiltinProperty, "", p, || {
                format!("Built-in property {} is not allowed", term(dict, p))
            });
        }
    }
}

// Enumerations are sets under structural equivalence (Structural Specification §2.1).
fn singleton<T: PartialEq>(xs: &[T]) -> bool {
    xs.first()
        .is_some_and(|first| xs.iter().all(|x| x == first))
}

// §§2.2.1, 3.2.1 and 4.2.1. The optional extended map never changes the profiles.
fn datatypes(dt: Option<Builtin>) -> [bool; 3] {
    use Builtin::*;
    match dt {
        Some(
            PlainLiteral | XmlLiteral | RdfsLiteral | Decimal | Integer | NonNegativeInteger
            | String | NormalizedString | Token | Name | NcName | NmToken | HexBinary
            | Base64Binary | AnyUri | DateTime | DateTimeStamp,
        ) => ALL,
        Some(OwlReal | OwlRational) => EL_QL,
        Some(
            NonPositiveInteger | PositiveInteger | NegativeInteger | Long | Int | Short | Byte
            | UnsignedLong | UnsignedInt | UnsignedShort | UnsignedByte | Double | Float | Language
            | Boolean,
        ) => RL,
        Some(LangString | Date | Time | GYear | GYearMonth | Duration) | None => NONE,
    }
}

#[cfg(test)]
mod chain_tests {
    use super::{chain::check_chain_ranges, ProfileCheck};
    use crate::owl2dl::extract;
    use sparq_core::Graph;
    use std::fmt::Write;

    fn run(body: &str, budget: usize) -> ProfileCheck {
        let ttl = format!(
            "@prefix : <http://ex/> .
             @prefix owl: <http://www.w3.org/2002/07/owl#> .
             @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
             :a a owl:ObjectProperty . :A a owl:Class . {body}"
        );
        let (dict, triples) = Graph::parse_to_triples(&ttl, "turtle").unwrap();
        let onto = extract(&dict, &triples).unwrap();
        let mut el = ProfileCheck {
            violations: vec![],
            unchecked: vec![],
        };
        check_chain_ranges(&dict, &onto, &mut el, budget);
        el
    }

    #[test]
    fn scattered_heads_cost_one_edge_sweep_per_batch() {
        let mut body = String::from(":h129 a owl:ObjectProperty ; rdfs:range :A .");
        for i in 0..129 {
            writeln!(
                body,
                ":h{i} a owl:ObjectProperty ; rdfs:subPropertyOf :h{} .",
                i + 1
            )
            .unwrap();
        }
        for i in 0..129 {
            writeln!(
                body,
                ":h{} owl:propertyChainAxiom (:a :a) .",
                (i * 71) % 129
            )
            .unwrap();
        }
        let cost = 129 + 2;
        let partial = run(&body, 2 * cost);
        assert_eq!(partial.verdict(), Some(false));
        assert_eq!(partial.violations.len(), 128);
        assert_eq!(partial.unchecked.len(), 1);
        assert!(partial.unchecked[0].rule.contains("§2.2.6"));
        let complete = run(&body, 3 * cost);
        assert!(complete.unchecked.is_empty());
        assert_eq!(complete.violations.len(), 129);
        assert_eq!(&complete.violations[..128], partial.violations);

        body.push_str(":a rdfs:range :A .");
        let all = 3 * (129 + 4);
        let short = run(&body, all - 1);
        assert_eq!(short.verdict(), None);
        assert_eq!(short.unchecked.len(), 1);
        assert_eq!(run(&body, all).verdict(), Some(true));
    }

    #[test]
    fn cycles_and_repeated_pairs_share_work_but_keep_every_chain() {
        let mut body = String::from(
            ":h0 rdfs:subPropertyOf :h1 . :h1 rdfs:subPropertyOf :h2 .
             :h2 rdfs:subPropertyOf :h0 ; rdfs:range :A .
             :h1 rdfs:subPropertyOf :irrelevant . :irrelevant rdfs:subPropertyOf :end .",
        );
        for i in 0..130 {
            writeln!(body, ":h{} owl:propertyChainAxiom (:p{i} :a) .", i % 3).unwrap();
        }
        // One component and one pair, no useful edges, two range visits.
        let result = run(&body, 2);
        assert!(result.unchecked.is_empty());
        assert_eq!(result.violations.len(), 130);
        for (i, v) in result.violations.iter().enumerate() {
            assert!(v.message.contains(&format!("for <http://ex/h{}>", i % 3)));
            assert!(v.message.contains("on <http://ex/h2>"));
        }
        body.push_str(":a rdfs:subPropertyOf :h0 .");
        assert_eq!(run(&body, 3).verdict(), Some(true));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Text up to the limit stays, longer text is cut between two characters.
    #[test]
    fn long_text_is_cut_at_the_limit() {
        for (unit, n) in [("a", 1), ("é", 2), ("漢", 3), ("😀", 4)] {
            for bytes in 100..160 {
                let text = unit.repeat(bytes / n);
                let short = shorten(&text, TERM_LIMIT);
                if text.len() <= TERM_LIMIT {
                    assert_eq!(short, text);
                    continue;
                }
                let kept = short.strip_suffix('…').expect("a mark");
                assert!(text.starts_with(kept));
                assert!(
                    short.len() <= TERM_LIMIT && short.len() + n > TERM_LIMIT,
                    "{short}"
                );
            }
            for bytes in [200, 255, 256, 257, 258, 259, 260, 300, 400] {
                // An ASCII start moves the cut against the characters.
                for start in ["", "x", "xy", "xyz"] {
                    let text = format!("{start}{}", unit.repeat((bytes - start.len()) / n));
                    let short = dl_message(&text);
                    if text.len() <= 2 * TERM_LIMIT {
                        assert_eq!(*short, text);
                        continue;
                    }
                    let (head, tail) = short.split_once('…').expect("a mark");
                    assert!(text.starts_with(head) && text.ends_with(tail));
                    for part in [head.len() + '…'.len_utf8(), tail.len()] {
                        assert!(part <= TERM_LIMIT && part + n > TERM_LIMIT, "{short}");
                    }
                }
            }
        }
    }
}
