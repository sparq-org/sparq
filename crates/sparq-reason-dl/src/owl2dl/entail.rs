//! Direct-Semantics entailment between two OWL 2 ontologies, by refutation on the
//! [`Reasoner`].
//!
//! `O ⊨ α` holds exactly when `O` together with the negation of `α` has no model. Each
//! conclusion axiom becomes one or more sets of axioms, each the negation of one component
//! of it; the axiom is entailed when every set is inconsistent with the premise, and not
//! entailed when one is consistent with it.
//!
//! - The witnesses of a negated universal statement (an element of `C ⊓ ¬D`, a pair related
//!   by `P` but not by `Q`) are fresh **anonymous** individuals: a key applies to named
//!   individuals only, so a named witness could be merged by one.
//! - A blank node of the conclusion is an existential variable. Each connected group of them
//!   that forms a tree is rolled up into one class expression: entailed when a named
//!   neighbour has a successor in it, or, without a named neighbour, when some element is in
//!   it (`⊤ ⊑ ¬C` has no model). Other shapes have no such expression and give no verdict.
//! - `SubDataPropertyOf` and `DisjointDataProperties` have no negation in the axiom language
//!   (it would name a literal of any datatype). They are entailed when the premise says so or
//!   leaves a property empty, not entailed when some literal of the premise is a
//!   counterexample, and undecided otherwise.
//! - `HasKey` and `DatatypeDefinition` are entailed only when the premise states them (or is
//!   inconsistent).
//!
//! Annotations and declarations have no logical meaning and are not compared.

use super::datatypes::{DatatypeMap, ValueError};
use super::dl_profile::{
    check_dl, collect_axiom, for_each_class_in_axiom, for_each_literal_in_axiom, ViolationKind,
};
use super::extract::{extract, ExtractError, MAX_DEPTH};
use super::model::{
    Axiom, AxiomRecord, ClassExpression as C, DataRange, EntityKind, Individual, Literal,
    ObjectProperty, Ontology,
};
use super::reasoner::{Budget, Consistency, Reasoner, UnknownReason};
use super::vocab::{Vocab, OWL, RDF, RDFS, XSD};
use oxrdf::{BlankNode, Term};
use rustc_hash::{FxHashMap, FxHashSet};
use sparq_core::dict::{Dict, Id, NO_ID};
use std::collections::BTreeSet;

/// The three-valued entailment answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Entailment {
    /// Every model of the premise is a model of the conclusion.
    Entailed,
    /// Some model of the premise is not a model of the conclusion.
    NotEntailed,
    /// No verdict.
    Unknown(EntailmentUnknown),
}

/// Why no entailment verdict was given.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum EntailmentUnknown {
    /// The premise is not an OWL 2 ontology the RDF mapping reads.
    Premise(ExtractError),
    /// The conclusion is not an OWL 2 ontology the RDF mapping reads. Triple indices past the
    /// end of the conclusion stand for declarations taken over from the premise.
    Conclusion(ExtractError),
    /// The reasoner gave no verdict for a refutation. Source triples index the premise; none
    /// are given for a construct of the conclusion.
    Reasoner(UnknownReason),
    /// One of the graphs has no reliable reading as an OWL 2 ontology (its message): it uses
    /// reserved vocabulary as an entity, puns an IRI illegally, or uses an undeclared property.
    Misread(String),
    /// The conclusion contains something no refutation here expresses.
    Unencoded(&'static str),
}

/// Why the reading of `onto` cannot support a verdict that depends on all of it: triples read
/// as annotations for want of a declaration may have been meant as axioms.
pub(crate) fn incomplete(onto: &Ontology) -> Option<String> {
    onto.notes.first().map(|n| n.message.clone())
}

/// Why the reading of `onto` cannot support any verdict: an axiom may not mean what it says.
pub(crate) fn misread(dict: &Dict, onto: &Ontology) -> Option<String> {
    check_dl(dict, onto)
        .violations
        .into_iter()
        .find(|v| {
            !v.annotation_only
                && matches!(
                    v.kind,
                    ViolationKind::ReservedVocabulary | ViolationKind::IllegalPunning
                )
        })
        .map(|v| v.message)
}

/// Whether the ontology in `premise` entails the one in `conclusion` under the Direct
/// Semantics (both graphs over `dict`, which only gains fresh blank nodes and vocabulary).
///
/// An IRI the premise uses or declares as a property or datatype need not be declared again
/// in the conclusion. The budget applies to each refutation separately. An empty conclusion
/// is entailed by every ontology.
#[must_use]
pub fn entails(
    dict: &mut Dict,
    premise: &[[Id; 3]],
    conclusion: &[[Id; 3]],
    budget: Budget,
) -> Entailment {
    match decide(dict, premise, conclusion, budget) {
        Ok(true) => Entailment::Entailed,
        Ok(false) => Entailment::NotEntailed,
        Err(reason) => Entailment::Unknown(reason),
    }
}

fn decide(
    dict: &mut Dict,
    premise: &[[Id; 3]],
    conclusion: &[[Id; 3]],
    budget: Budget,
) -> Result<bool, EntailmentUnknown> {
    use EntailmentUnknown as U;
    let onto = extract(dict, premise).map_err(U::Premise)?;
    if let Some(why) = misread(dict, &onto) {
        return Err(U::Misread(why));
    }
    let mut graph = conclusion.to_vec();
    graph.extend(declarations(dict, &onto, conclusion));
    let concl = extract(dict, &graph).map_err(U::Conclusion)?;
    if let Some(why) = misread(dict, &concl).or_else(|| incomplete(&concl)) {
        return Err(U::Misread(why));
    }
    if !concl.imports.is_empty() {
        return Err(U::Unencoded("owl:imports in the conclusion"));
    }

    let (claims, mut unknown) = claims(&concl);
    let r = Refuter::new(dict, &onto, &claims, budget);
    for claim in &claims {
        match r.claim(claim) {
            Ok(true) => {}
            // One conjunct that fails settles the whole conclusion.
            Ok(false) => return Ok(false),
            Err(e) => {
                unknown.get_or_insert(e);
            }
        }
    }
    match unknown {
        None => Ok(true),
        // An inconsistent premise entails even what no refutation expresses.
        Some(_) if r.sat(Vec::new()) == Ok(false) => Ok(true),
        Some(e) => Err(e),
    }
}

/// Declarations of the entities of `premise` that `conclusion` mentions, as triples: the kinds
/// the RDF mapping needs to read a use of them.
fn declarations(dict: &mut Dict, premise: &Ontology, conclusion: &[[Id; 3]]) -> Vec<[Id; 3]> {
    use EntityKind as K;
    let mentioned: FxHashSet<Id> = conclusion.iter().flatten().copied().collect();
    let v = Vocab::intern(dict);
    let builtin = [
        v.top_object_property,
        v.bottom_object_property,
        v.top_data_property,
        v.bottom_data_property,
    ];
    let mut kinds = BTreeSet::new();
    for rec in &premise.axioms {
        let mut add = |id: Id, kind: K| {
            if mentioned.contains(&id) && !builtin.contains(&id) {
                kinds.insert((id, kind));
            }
        };
        match rec.axiom {
            Axiom::Declaration(kind, id) => add(id, kind),
            ref ax => collect_axiom(ax, &mut add),
        }
    }
    let rdf_type = dict.intern_iri(&format!("{RDF}type"));
    let mut out = Vec::new();
    for &(id, kind) in &kinds {
        let class = match kind {
            // Told apart from the property only by a declaration.
            K::Class
                if kinds.contains(&(id, K::ObjectProperty))
                    || kinds.contains(&(id, K::DataProperty)) =>
            {
                format!("{OWL}Class")
            }
            K::ObjectProperty => format!("{OWL}ObjectProperty"),
            K::DataProperty => format!("{OWL}DatatypeProperty"),
            K::Datatype
                if super::vocab::iri_of(dict, id)
                    .is_some_and(|iri| DatatypeMap::Owl2.builtin(&iri).is_none()) =>
            {
                format!("{RDFS}Datatype")
            }
            _ => continue,
        };
        out.push([id, rdf_type, dict.intern_iri(&class)]);
    }
    out
}

/// One statement of the conclusion, free of blank nodes.
enum Claim {
    /// An axiom.
    Axiom(Axiom),
    /// Some element is in the class.
    Inhabited(C),
}

/// What the conclusion says of one blank node.
#[derive(Default)]
struct Node {
    /// The classes it is in, assertions to and from named individuals included.
    types: Vec<C>,
    /// `P(a, x)` assertions from (or by `P⁻` to) a named individual `a`.
    anchors: Vec<(ObjectProperty, Individual)>,
    /// `P(x, y)` edges to other blank nodes, with the index of the edge.
    edges: Vec<(ObjectProperty, Id, usize)>,
}

/// Splits the conclusion into claims, its blank nodes rolled up. The second part says what
/// could not be expressed, if anything: the claims are then only part of the conclusion.
fn claims(concl: &Ontology) -> (Vec<Claim>, Option<EntailmentUnknown>) {
    use Individual::{Anonymous, Named};
    let mut claims = Vec::new();
    let mut unknown = None;
    let mut refuse = |what| {
        unknown.get_or_insert(EntailmentUnknown::Unencoded(what));
    };
    let mut nodes: FxHashMap<Id, Node> = FxHashMap::default();
    let mut order: Vec<Id> = Vec::new();
    let mut edges = 0;
    for rec in concl.logical_axioms() {
        let ax = &rec.axiom;
        let mut nested = false;
        for_each_class_in_axiom(ax, &mut |c| {
            nested |= match c {
                C::OneOf(is) => is.iter().any(|i| matches!(i, Anonymous(_))),
                C::HasValue(_, i) => matches!(i, Anonymous(_)),
                _ => false,
            };
        });
        if nested {
            refuse("a blank node inside a class expression of the conclusion");
            continue;
        }
        let mut anonymous = |i: Individual| match i {
            Named(_) => None,
            Anonymous(x) => {
                if !nodes.contains_key(&x) {
                    order.push(x);
                }
                nodes.entry(x).or_default();
                Some(x)
            }
        };
        let (x, class) = match ax {
            Axiom::ClassAssertion(c, i) => (anonymous(*i), c.clone()),
            Axiom::DataPropertyAssertion(d, i, l) => {
                (anonymous(*i), C::DataHasValue(*d, l.clone()))
            }
            Axiom::NegativeDataPropertyAssertion(d, i, l) => {
                (anonymous(*i), not(C::DataHasValue(*d, l.clone())))
            }
            Axiom::ObjectPropertyAssertion(p, a, b)
            | Axiom::NegativeObjectPropertyAssertion(p, a, b) => {
                let positive = matches!(ax, Axiom::ObjectPropertyAssertion(..));
                let (x, y) = (anonymous(*a), anonymous(*b));
                let class = match (x, y) {
                    (Some(x), Some(y)) if x == y => C::HasSelf(*p),
                    (Some(x), Some(y)) if positive => {
                        for (from, p, to) in [(x, *p, y), (y, p.inverse(), x)] {
                            nodes.entry(from).or_default().edges.push((p, to, edges));
                        }
                        edges += 1;
                        continue;
                    }
                    (Some(_), Some(_)) => {
                        refuse("a negative assertion between blank nodes of the conclusion");
                        continue;
                    }
                    (None, Some(y)) if positive => {
                        nodes.entry(y).or_default().anchors.push((*p, *a));
                        continue;
                    }
                    (Some(x), None) if positive => {
                        nodes.entry(x).or_default().anchors.push((p.inverse(), *b));
                        continue;
                    }
                    (None, Some(_)) => C::HasValue(p.inverse(), *a),
                    _ => C::HasValue(*p, *b),
                };
                (x.or(y), if positive { class } else { not(class) })
            }
            Axiom::SameIndividual(is) | Axiom::DifferentIndividuals(is)
                if is.iter().any(|i| matches!(i, Anonymous(_))) =>
            {
                refuse("(in)equality of a blank node of the conclusion");
                continue;
            }
            _ => (None, C::Thing),
        };
        match x {
            Some(x) => nodes.entry(x).or_default().types.push(class),
            None => claims.push(Claim::Axiom(ax.clone())),
        }
    }

    let mut done: FxHashSet<Id> = FxHashSet::default();
    for start in order {
        if done.contains(&start) {
            continue;
        }
        let mut group = vec![start];
        done.insert(start);
        let mut degree = 0;
        let mut at = 0;
        while let Some(x) = group.get(at) {
            at += 1;
            let next = &nodes[x].edges;
            degree += next.len();
            group.extend(next.iter().filter(|e| done.insert(e.1)).map(|e| e.1));
        }
        // A connected graph is a tree when it has one edge less than nodes.
        if degree / 2 + 1 != group.len() {
            refuse("a cycle of blank nodes in the conclusion");
            continue;
        }
        let named = group.iter().copied().find(|x| !nodes[x].anchors.is_empty());
        let anchor = named.map(|x| {
            let node = nodes.get_mut(&x).expect("a node of the group");
            node.anchors.remove(0)
        });
        let Some(class) = rolled(&nodes, named.unwrap_or(start), None, 0) else {
            refuse("a deep tree of blank nodes in the conclusion");
            continue;
        };
        claims.push(match anchor {
            Some((p, a)) => {
                let class = C::SomeValuesFrom(p, Box::new(class));
                Claim::Axiom(Axiom::ClassAssertion(class, a))
            }
            None => Claim::Inhabited(class),
        });
    }
    (claims, unknown)
}

/// The class of the elements that can stand for the blank node `x`, reached over the edge
/// `via`. `None` when it nests deeper than the classes the extractor reads.
fn rolled(nodes: &FxHashMap<Id, Node>, x: Id, via: Option<usize>, depth: usize) -> Option<C> {
    if depth > MAX_DEPTH {
        return None;
    }
    let node = &nodes[&x];
    let mut parts = node.types.clone();
    parts.extend((node.anchors.iter()).map(|(p, a)| C::HasValue(p.inverse(), *a)));
    for &(p, y, edge) in node.edges.iter().filter(|e| via != Some(e.2)) {
        let class = rolled(nodes, y, Some(edge), depth + 1)?;
        parts.push(C::SomeValuesFrom(p, Box::new(class)));
    }
    Some(conjunction(parts))
}

fn conjunction(mut cs: Vec<C>) -> C {
    match cs.len() {
        0 => C::Thing,
        1 => cs.remove(0),
        _ => C::IntersectionOf(cs),
    }
}

fn not(c: C) -> C {
    C::ComplementOf(Box::new(c))
}

struct Refuter<'a> {
    dict: &'a Dict,
    premise: &'a Ontology,
    /// Set when a model of `premise` may not be a model of the graph it was read from.
    incomplete: Option<String>,
    stated: FxHashSet<&'a Axiom>,
    budget: Budget,
    /// Individuals that occur nowhere in the premise or the conclusion.
    fresh: Vec<Individual>,
    /// Literals to try as counterexamples for data property axioms.
    literals: Vec<Literal>,
    /// The named individuals of a premise with keys: a key would also apply to a new one.
    keyed: Option<FxHashSet<Id>>,
}

impl<'a> Refuter<'a> {
    fn new(
        dict: &'a mut Dict,
        premise: &'a Ontology,
        claims: &[Claim],
        budget: Budget,
    ) -> Refuter<'a> {
        let longest = claims.iter().map(|c| match c {
            Claim::Axiom(Axiom::SubObjectPropertyOf(chain, _)) => chain.len() + 1,
            _ => 3,
        });
        let mut fresh = Vec::new();
        let mut i = 0;
        for _ in 0..longest.max().unwrap_or(0) {
            // Skip labels already in the dictionary: they may be in either graph.
            loop {
                let label = format!("entails-witness-{i}");
                i += 1;
                if dict.lookup(&Term::BlankNode(BlankNode::new_unchecked(&label))) == NO_ID {
                    fresh.push(Individual::Anonymous(dict.intern_blank(&label)));
                    break;
                }
            }
        }
        let mut literals = vec![Literal {
            lexical: "entails-witness".into(),
            datatype: format!("{XSD}string"),
            lang: None,
        }];
        for rec in premise.logical_axioms() {
            for_each_literal_in_axiom(&rec.axiom, &mut |l| {
                if literals.len() < MAX_LITERALS && !literals.contains(l) {
                    literals.push(l.clone());
                }
            });
        }
        let has_key = |r: &AxiomRecord| matches!(r.axiom, Axiom::HasKey(..));
        let keyed = premise.logical_axioms().any(has_key).then(|| {
            let mut names = FxHashSet::default();
            for rec in premise.logical_axioms() {
                names.extend(individuals(&rec.axiom));
            }
            names
        });
        Refuter {
            dict,
            premise,
            incomplete: incomplete(premise),
            stated: premise.logical_axioms().map(|r| &r.axiom).collect(),
            budget,
            fresh,
            literals,
            keyed,
        }
    }

    /// Whether the premise and `extra` have a common model.
    fn sat(&self, extra: Vec<Axiom>) -> Result<bool, EntailmentUnknown> {
        let mut onto = self.premise.clone();
        onto.axioms
            .extend(extra.into_iter().map(|axiom| AxiomRecord {
                axiom,
                source: Vec::new(),
            }));
        let consistency = Reasoner::new(self.dict, &onto, self.budget).map(|r| r.consistency());
        match (consistency, &self.incomplete) {
            (Ok(Consistency::Inconsistent), _) => Ok(false),
            (Ok(Consistency::Consistent), None) => Ok(true),
            (Ok(Consistency::Consistent), Some(why)) => {
                Err(EntailmentUnknown::Misread(why.clone()))
            }
            (Ok(Consistency::Unknown(why)) | Err(why), _) => Err(EntailmentUnknown::Reasoner(why)),
        }
    }

    /// Whether every one of these negations is refuted.
    fn refuted(&self, negations: Vec<Vec<Axiom>>) -> Result<bool, EntailmentUnknown> {
        let mut unknown = None;
        for negation in negations {
            match self.sat(negation) {
                Ok(true) => return Ok(false),
                Ok(false) => {}
                Err(e) => {
                    unknown.get_or_insert(e);
                }
            }
        }
        unknown.map_or(Ok(true), Err)
    }

    fn claim(&self, claim: &Claim) -> Result<bool, EntailmentUnknown> {
        let ax = match claim {
            Claim::Axiom(ax) if self.stated.contains(ax) => return Ok(true),
            Claim::Axiom(ax) => ax.clone(),
            // Entailed when its negation, an axiom, is refuted.
            Claim::Inhabited(c) => Axiom::SubClassOf(C::Thing, not(c.clone())),
        };
        let mut ill_typed = false;
        for_each_literal_in_axiom(&ax, &mut |l| {
            ill_typed |= DatatypeMap::Owl2.parse_value(&l.lexical, &l.datatype, l.lang.as_deref())
                == Err(ValueError::IllTyped);
        });
        if ill_typed {
            // It has no value, so the reasoner would call any ontology with it inconsistent,
            // a negation too.
            return Err(EntailmentUnknown::Unencoded(
                "an ill-typed literal in the conclusion",
            ));
        }
        if let Some(names) = &self.keyed {
            if individuals(&ax).iter().any(|i| !names.contains(i)) {
                return Err(EntailmentUnknown::Unencoded(
                    "an individual the premise does not name, under a key",
                ));
            }
        }
        match (claim, ax) {
            (Claim::Inhabited(_), ax) => self.refuted(vec![vec![ax]]),
            (_, Axiom::SubDataPropertyOf(d, e)) => self.sub_data(d, e),
            (_, Axiom::EquivalentDataProperties(ds)) => all((0..ds.len()).map(|i| {
                let next = ds[(i + 1) % ds.len()];
                self.sub_data(ds[i], next)
            })),
            (_, Axiom::DisjointDataProperties(ds)) => all(pairs(&ds)
                .into_iter()
                .map(|(d, e)| self.disjoint_data(d, e))),
            (_, ax) => self.refuted(self.negations(&ax)?),
        }
    }

    /// The negation of `ax`: `ax` holds in an interpretation unless one of these sets of
    /// axioms does, for some choice of the fresh individuals.
    fn negations(&self, ax: &Axiom) -> Result<Vec<Vec<Axiom>>, EntailmentUnknown> {
        use Axiom as A;
        let f = &self.fresh;
        let is = |c: C, a: Individual| A::ClassAssertion(c, a);
        let holds = |p: ObjectProperty, a, b| A::ObjectPropertyAssertion(p, a, b);
        let fails = |p: ObjectProperty, a, b| A::NegativeObjectPropertyAssertion(p, a, b);
        let both = |c: &C, d: &C| vec![is(C::IntersectionOf(vec![c.clone(), d.clone()]), f[0])];
        let outside = |c: &C, d: &C| both(c, &not(d.clone()));
        let included = |p, q| vec![holds(p, f[0], f[1]), fails(q, f[0], f[1])];
        Ok(match ax {
            A::SubClassOf(c, d) => vec![outside(c, d)],
            A::EquivalentClasses(cs) => (cyclic(cs).into_iter())
                .map(|(c, d)| outside(c, d))
                .collect(),
            A::DisjointClasses(cs) => (pairs(cs).iter()).map(|(c, d)| both(c, d)).collect(),
            A::DisjointUnion(c, cs) => {
                let (c, union) = (C::Class(*c), C::UnionOf(cs.clone()));
                let mut out = vec![outside(&c, &union), outside(&union, &c)];
                out.extend(pairs(cs).iter().map(|(c, d)| both(c, d)));
                out
            }
            A::SubObjectPropertyOf(chain, sup) => {
                let mut path: Vec<Axiom> = (chain.iter().enumerate())
                    .map(|(i, &p)| holds(p, f[i], f[i + 1]))
                    .collect();
                path.push(fails(*sup, f[0], f[chain.len()]));
                vec![path]
            }
            A::EquivalentObjectProperties(ps) => (cyclic(ps).into_iter())
                .map(|(&p, &q)| included(p, q))
                .collect(),
            A::DisjointObjectProperties(ps) => (pairs(ps).into_iter())
                .map(|(p, q)| vec![holds(p, f[0], f[1]), holds(q, f[0], f[1])])
                .collect(),
            A::InverseObjectProperties(p, q) => {
                vec![included(*p, q.inverse()), included(q.inverse(), *p)]
            }
            A::ObjectPropertyDomain(p, c) => {
                vec![vec![holds(*p, f[0], f[1]), is(not(c.clone()), f[0])]]
            }
            A::ObjectPropertyRange(p, c) => {
                vec![vec![holds(*p, f[0], f[1]), is(not(c.clone()), f[1])]]
            }
            A::FunctionalObjectProperty(p) | A::InverseFunctionalObjectProperty(p) => {
                let p = match ax {
                    A::FunctionalObjectProperty(_) => *p,
                    _ => p.inverse(),
                };
                vec![vec![
                    holds(p, f[0], f[1]),
                    holds(p, f[0], f[2]),
                    A::DifferentIndividuals(vec![f[1], f[2]]),
                ]]
            }
            A::ReflexiveObjectProperty(p) => vec![vec![fails(*p, f[0], f[0])]],
            A::IrreflexiveObjectProperty(p) => vec![vec![holds(*p, f[0], f[0])]],
            A::SymmetricObjectProperty(p) => vec![included(*p, p.inverse())],
            A::AsymmetricObjectProperty(p) => {
                vec![vec![holds(*p, f[0], f[1]), holds(*p, f[1], f[0])]]
            }
            A::TransitiveObjectProperty(p) => vec![vec![
                holds(*p, f[0], f[1]),
                holds(*p, f[1], f[2]),
                fails(*p, f[0], f[2]),
            ]],
            A::DataPropertyDomain(d, c) => vec![outside(&some_data(*d), c)],
            A::DataPropertyRange(d, r) => {
                let other = DataRange::ComplementOf(Box::new(r.clone()));
                vec![vec![is(C::DataSomeValuesFrom(*d, other), f[0])]]
            }
            A::FunctionalDataProperty(d) => {
                let two = C::DataMinCardinality(2, *d, DataRange::TopLiteral);
                vec![vec![is(two, f[0])]]
            }
            A::SameIndividual(is) => (is.windows(2))
                .map(|w| vec![A::DifferentIndividuals(w.to_vec())])
                .collect(),
            A::DifferentIndividuals(is) => (pairs(is).into_iter())
                .map(|(a, b)| vec![A::SameIndividual(vec![a, b])])
                .collect(),
            A::ClassAssertion(c, a) => vec![vec![is(not(c.clone()), *a)]],
            A::ObjectPropertyAssertion(p, a, b) => vec![vec![fails(*p, *a, *b)]],
            A::NegativeObjectPropertyAssertion(p, a, b) => vec![vec![holds(*p, *a, *b)]],
            A::DataPropertyAssertion(d, a, l) => {
                vec![vec![A::NegativeDataPropertyAssertion(*d, *a, l.clone())]]
            }
            A::NegativeDataPropertyAssertion(d, a, l) => {
                vec![vec![A::DataPropertyAssertion(*d, *a, l.clone())]]
            }
            A::HasKey(..) => return Err(EntailmentUnknown::Unencoded("HasKey")),
            A::DatatypeDefinition(..) => {
                return Err(EntailmentUnknown::Unencoded("DatatypeDefinition"))
            }
            // Decided on their own.
            A::SubDataPropertyOf(..)
            | A::EquivalentDataProperties(_)
            | A::DisjointDataProperties(_) => {
                return Err(EntailmentUnknown::Unencoded("a data property axiom"))
            }
            // No logical meaning.
            A::Declaration(..)
            | A::AnnotationAssertion(..)
            | A::SubAnnotationPropertyOf(..)
            | A::AnnotationPropertyDomain(..)
            | A::AnnotationPropertyRange(..) => Vec::new(),
        })
    }

    /// Whether every value of `d` is one of `e`.
    fn sub_data(&self, d: Id, e: Id) -> Result<bool, EntailmentUnknown> {
        let x = self.fresh[0];
        let v = Vocab::intern(self.dict);
        if e == v.top_data_property || self.above(d).contains(&e) {
            return Ok(true);
        }
        self.data_axiom(vec![some_data(d)], "SubDataPropertyOf", |l| {
            vec![
                Axiom::DataPropertyAssertion(d, x, l.clone()),
                Axiom::NegativeDataPropertyAssertion(e, x, l.clone()),
            ]
        })
    }

    /// Whether `d` and `e` share no value.
    fn disjoint_data(&self, d: Id, e: Id) -> Result<bool, EntailmentUnknown> {
        let x = self.fresh[0];
        let (above_d, above_e) = (self.above(d), self.above(e));
        let stated = self.stated.iter().any(|ax| match ax {
            Axiom::DisjointDataProperties(ds) => pairs(ds).iter().any(|(p, q)| {
                (above_d.contains(p) && above_e.contains(q))
                    || (above_d.contains(q) && above_e.contains(p))
            }),
            _ => false,
        });
        if stated {
            return Ok(true);
        }
        let shared = vec![some_data(d), some_data(e)];
        self.data_axiom(shared, "DisjointDataProperties", |l| {
            vec![
                Axiom::DataPropertyAssertion(d, x, l.clone()),
                Axiom::DataPropertyAssertion(e, x, l.clone()),
            ]
        })
    }

    /// A data property axiom that holds when no element is in all of `needed`, and fails when
    /// some literal has a model with its `counterexample`.
    fn data_axiom(
        &self,
        needed: Vec<C>,
        name: &'static str,
        counterexample: impl Fn(&Literal) -> Vec<Axiom>,
    ) -> Result<bool, EntailmentUnknown> {
        let used = Axiom::ClassAssertion(conjunction(needed), self.fresh[0]);
        if !self.sat(vec![used])? {
            return Ok(true);
        }
        let found = |l| self.sat(counterexample(l)) == Ok(true);
        if self.literals.iter().any(found) {
            return Ok(false);
        }
        Err(EntailmentUnknown::Unencoded(name))
    }

    /// `d` and the data properties the premise puts above it.
    fn above(&self, d: Id) -> FxHashSet<Id> {
        let mut above: FxHashSet<Id> = [d].into_iter().collect();
        let mut work = vec![d];
        while let Some(d) = work.pop() {
            for ax in &self.stated {
                let next: &[Id] = match ax {
                    Axiom::SubDataPropertyOf(a, b) if *a == d => std::slice::from_ref(b),
                    Axiom::EquivalentDataProperties(ds) if ds.contains(&d) => ds,
                    _ => continue,
                };
                work.extend(next.iter().filter(|&&n| above.insert(n)));
            }
        }
        above
    }
}

/// How many literals are tried as a counterexample.
const MAX_LITERALS: usize = 8;

fn some_data(d: Id) -> C {
    C::DataSomeValuesFrom(d, DataRange::TopLiteral)
}

/// `Ok(false)` if any answer is, else the first error, else `Ok(true)`.
fn all(
    answers: impl Iterator<Item = Result<bool, EntailmentUnknown>>,
) -> Result<bool, EntailmentUnknown> {
    let mut unknown = None;
    for answer in answers {
        match answer {
            Ok(true) => {}
            Ok(false) => return Ok(false),
            Err(e) => {
                unknown.get_or_insert(e);
            }
        }
    }
    unknown.map_or(Ok(true), Err)
}

/// Every pair of operands.
fn pairs<T: Clone>(xs: &[T]) -> Vec<(T, T)> {
    let tails = (0..xs.len()).map(|i| (&xs[i], &xs[i + 1..]));
    tails
        .flat_map(|(x, rest)| rest.iter().map(move |y| (x.clone(), y.clone())))
        .collect()
}

/// Each operand with the next, the last with the first: all are equal when each is below its
/// neighbour.
fn cyclic<T>(xs: &[T]) -> Vec<(&T, &T)> {
    (0..xs.len())
        .map(|i| (&xs[i], &xs[(i + 1) % xs.len()]))
        .collect()
}

/// The named individuals of an axiom.
fn individuals(ax: &Axiom) -> Vec<Id> {
    let mut out = Vec::new();
    collect_axiom(ax, &mut |id, kind| {
        if kind == EntityKind::NamedIndividual {
            out.push(id);
        }
    });
    out
}
