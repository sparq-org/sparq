//! [OWL 2 Profiles](https://www.w3.org/TR/owl2-profiles/) §§2–4 and Appendix 6.
//!
//! Each grammar walks the extracted syntax, including operands of rejected constructs.
//! Only the bounded expression trees recurse. EL's additional range rule uses the
//! explicit subproperty axioms in the axiom closure, without running a reasoner.

use super::datatypes::{builtin, Builtin};
use super::dl_profile::{canonical_class, sources_of, DlProfileReport, Unchecked, ViolationKind};
use super::model::{
    AnnotationSubject, AnnotationValue, Axiom, ClassExpression, DataRange, EntityKind, Individual,
    Literal, ObjectProperty, Ontology,
};
use super::vocab::{iri_of, render_term, Vocab};
use rustc_hash::FxHashMap;
use sparq_core::dict::{Dict, Id};
use std::collections::VecDeque;
use std::sync::Arc;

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
    /// An explanation naming the construct.
    pub message: String,
    /// Source triples shared by violations of the same axiom. A chain range
    /// violation cites the chain and the first source index of the range axiom.
    pub source: Arc<[usize]>,
}

/// Membership of one profile, including the OWL 2 DL prerequisites.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProfileCheck {
    /// Definite violations, even if another rule could not be checked.
    /// EL reports at most one missing range per chain axiom.
    pub violations: Vec<ProfileViolation>,
    /// Outstanding checks inherited from [`super::check_dl`].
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

/// Check OWL 2 EL, QL and RL on the full structural model. Supply the report from
/// [`super::check_dl`] for the same dictionary and ontology. No imports are loaded.
#[must_use]
pub fn check_profiles(dict: &Dict, onto: &Ontology, dl: &DlProfileReport) -> ProfileReport {
    let v = Vocab::intern(dict);
    // Several DL violations may cite the same long axiom.
    let mut sources = FxHashMap::default();
    let base = ProfileCheck {
        violations: dl
            .violations
            .iter()
            .map(|violation| ProfileViolation {
                kind: ProfileViolationKind::Dl(violation.kind),
                message: violation.message.clone(),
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
        check_chain_ranges(dict, onto, &mut report.el);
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

struct Visitor<'a> {
    dict: &'a Dict,
    v: &'a Vocab,
    report: &'a mut ProfileReport,
    source: &'a [usize],
    shared: Option<Arc<[usize]>>,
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
        }
    }

    fn rule(&mut self, allowed: [bool; 3], kind: Kind, message: impl FnOnce() -> String) {
        if allowed == ALL {
            return;
        }
        // A large axiom can have a violation at every node. Copy its source only once.
        let source = self.shared.get_or_insert_with(|| Arc::from(self.source));
        let message = message();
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

    fn axiom(&mut self, axiom: &Axiom) {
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
        self.rule(allowed, Kind::Axiom, || format!("{name} is not allowed"));
    }

    fn classes(&mut self, cs: &[ClassExpression], pos: Position) {
        for c in cs {
            self.class(c, pos);
        }
    }

    fn class(&mut self, c: &ClassExpression, pos: Position) {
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
        self.rule(allowed, Kind::ClassExpression, || {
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
    fn sub_filler(&mut self, filler: &ClassExpression) {
        if !matches!(filler, ClassExpression::Thing) {
            self.class(filler, Position::Sub);
        }
    }

    fn range(&mut self, r: &DataRange) {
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
                return self.rule(NONE, Kind::DataRange, || {
                    let names: Vec<_> = facets.iter().map(|(f, _)| render_term(dict, *f)).collect();
                    format!(
                        "DatatypeRestriction with facets {} is not allowed",
                        names.join(", ")
                    )
                });
            }
        };
        self.rule(allowed, Kind::DataRange, || {
            format!("{name} is not an allowed data range")
        });
    }

    fn datatype(&mut self, id: Id, defining: bool) {
        let iri = iri_of(self.dict, id).unwrap_or_default();
        // A declaration or DatatypeDefinition can introduce a fresh name. The range
        // productions (§§2.2.4, 3.2.4, 4.2.4) require predefined datatypes.
        let dt = builtin(&iri);
        if !defining || dt.is_some() {
            self.rule(datatypes(dt), Kind::Datatype, || {
                format!("Datatype <{iri}> is not supported")
            });
        }
    }

    fn literal(&mut self, l: &Literal) {
        // The RDF parser represents stringLiteralWithLanguage as rdf:langString.
        let dt = builtin(&l.datatype);
        if dt == Some(Builtin::LangString) && l.lang.is_some() {
            return;
        }
        self.rule(datatypes(dt), Kind::Datatype, || {
            format!("Literal datatype <{}> is not supported", l.datatype)
        });
    }

    fn annotation_value(&mut self, value: &AnnotationValue) {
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
            self.rule(RL, Kind::AnonymousIndividual, || {
                format!(
                    "AnonymousIndividual {} is not allowed",
                    render_term(dict, id)
                )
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
            self.rule(QL_RL, Kind::InverseProperty, || {
                format!("ObjectInverseOf({}) is not allowed", render_term(dict, id))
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
            self.rule(EL_QL, Kind::BuiltinProperty, || {
                format!("Built-in property {} is not allowed", render_term(dict, p))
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

// One bit per chain. Follow only explicit, single-property inclusions (§2.2.6)
// upwards from its head or last property. New bits re-open a node even in a cycle.
fn ancestors(
    supers: &FxHashMap<Id, Vec<Id>>,
    starts: impl Iterator<Item = Id>,
) -> FxHashMap<Id, u64> {
    let mut reached = FxHashMap::default();
    let mut work = VecDeque::new();
    for (i, p) in starts.enumerate() {
        let mask = reached.entry(p).or_insert(0);
        if *mask == 0 {
            work.push_back(p);
        }
        *mask |= 1u64 << i;
    }
    while let Some(p) = work.pop_front() {
        let bits = reached[&p];
        if let Some(parents) = supers.get(&p) {
            for &parent in parents {
                let mask = reached.entry(parent).or_default();
                if bits & !*mask != 0 {
                    *mask |= bits;
                    work.push_back(parent);
                }
            }
        }
    }
    reached
}

fn check_chain_ranges(dict: &Dict, onto: &Ontology, el: &mut ProfileCheck) {
    use ObjectProperty::Named;
    let mut supers: FxHashMap<Id, Vec<Id>> = FxHashMap::default();
    let mut chains = Vec::new();
    for rec in &onto.axioms {
        if let Axiom::SubObjectPropertyOf(chain, Named(head)) = &rec.axiom {
            if let [Named(sub)] = chain.as_slice() {
                supers.entry(*sub).or_default().push(*head);
            } else if let [_, .., Named(last)] = chain.as_slice() {
                chains.push((*head, *last, rec));
            }
        }
    }
    if chains.is_empty() {
        return;
    }
    // Keep axiom order for witnesses, but compare ranges by structural equivalence.
    let mut classes = FxHashMap::default();
    let mut ranges = Vec::new();
    for (i, rec) in onto.axioms.iter().enumerate() {
        if let Axiom::ObjectPropertyRange(Named(p), c) = &rec.axiom {
            let next = classes.len();
            let class = *classes.entry(canonical_class(c)).or_insert(next);
            ranges.push((*p, class, i, c));
        }
    }
    if ranges.is_empty() {
        return;
    }

    // Within a batch, each set of chains fits in one word. A class is
    // supplied if any of its range axioms is reachable from the last property.
    for batch in chains.chunks(u64::BITS as usize) {
        let heads = ancestors(&supers, batch.iter().map(|&(head, _, _)| head));
        let lasts = ancestors(&supers, batch.iter().map(|&(_, last, _)| last));
        let mut supplied = vec![0; classes.len()];
        for &(p, class, _, _) in &ranges {
            if let Some(bits) = lasts.get(&p) {
                supplied[class] |= bits;
            }
        }

        let mut first = [None; u64::BITS as usize];
        let mut reported = 0;
        for &(p, class, i, c) in &ranges {
            let Some(&required) = heads.get(&p) else {
                continue;
            };
            let mut missing = required & !supplied[class] & !reported;
            reported |= missing;
            while missing != 0 {
                first[missing.trailing_zeros() as usize] = Some((p, i, c));
                missing &= missing - 1;
            }
            if reported.count_ones() as usize == batch.len() {
                break;
            }
        }
        for (&(head, last, chain), found) in batch.iter().zip(first) {
            let Some((carrier, i, class)) = found else {
                continue;
            };
            let range = if let ClassExpression::Class(id) = class {
                render_term(dict, *id)
            } else if class == &ClassExpression::Thing {
                "owl:Thing".into()
            } else if class == &ClassExpression::Nothing {
                "owl:Nothing".into()
            } else {
                format!("the class expression in axiom {i}")
            };
            // A single large range can be cited by every chain. Identify it by
            // axiom index and one source triple instead of repeating its tree.
            let mut source = sources_of(&[chain]);
            if let Some(&at) = onto.axioms[i].source.first() {
                if let Err(pos) = source.binary_search(&at) {
                    source.insert(pos, at);
                }
            }
            el.violations.push(ProfileViolation {
                kind: Kind::ChainRange,
                message: format!(
                    "ObjectPropertyChain for {} ends in {}, which lacks the range {range} \
                     imposed by ObjectPropertyRange on {} (§2.2.6)",
                    render_term(dict, head),
                    render_term(dict, last),
                    render_term(dict, carrier)
                ),
                source: source.into(),
            });
        }
    }
}
