//! Property axioms: what the graph says about properties, and which of it can matter.
//!
//! The classifier applies domains, ranges, reflexivity and, under `rbox`, the property hierarchy
//! and property chains. This module reads those axioms, hands a range down to the properties it
//! also holds for, and finds the axioms that are not applied but could change the class hierarchy,
//! so that [`crate::Report::skipped_axioms`] can count them.

use rustc_hash::{FxHashMap, FxHashSet};
use sparq_core::dict::{Dict, Id};

const OWL: &str = "http://www.w3.org/2002/07/owl#";
const RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
const RDFS: &str = "http://www.w3.org/2000/01/rdf-schema#";
const XSD: &str = "http://www.w3.org/2001/XMLSchema#";

/// Property characteristics that no EL completion rule covers.
const UNSUPPORTED: &[&str] = &[
    "FunctionalProperty",
    "InverseFunctionalProperty",
    "SymmetricProperty",
    "AsymmetricProperty",
    "IrreflexiveProperty",
];

/// The dict ids of the property vocabulary (`NO_ID` for a term the graph does not use).
pub(crate) struct PropertyVocab {
    ty: Id,
    pub sub_property_of: Id,
    pub equivalent_property: Id,
    pub chain_axiom: Id,
    pub transitive: Id,
    domain: Id,
    range: Id,
    reflexive: Id,
    inverse_of: Id,
    disjoint_with: Id,
    all_disjoint: Id,
    unsupported: FxHashSet<Id>,
    annotation: Id,
    data: Id,
    datatype: Id,
    literal: Id,
}

impl PropertyVocab {
    pub fn intern(dict: &Dict) -> PropertyVocab {
        use oxrdf::{NamedNode, Term};
        let look = |ns: &str, name: &str| {
            dict.lookup(&Term::NamedNode(NamedNode::new_unchecked(format!(
                "{ns}{name}"
            ))))
        };
        PropertyVocab {
            ty: look(RDF, "type"),
            sub_property_of: look(RDFS, "subPropertyOf"),
            equivalent_property: look(OWL, "equivalentProperty"),
            chain_axiom: look(OWL, "propertyChainAxiom"),
            transitive: look(OWL, "TransitiveProperty"),
            domain: look(RDFS, "domain"),
            range: look(RDFS, "range"),
            reflexive: look(OWL, "ReflexiveProperty"),
            inverse_of: look(OWL, "inverseOf"),
            disjoint_with: look(OWL, "propertyDisjointWith"),
            all_disjoint: look(OWL, "AllDisjointProperties"),
            unsupported: UNSUPPORTED.iter().map(|name| look(OWL, name)).collect(),
            annotation: look(OWL, "AnnotationProperty"),
            data: look(OWL, "DatatypeProperty"),
            datatype: look(RDFS, "Datatype"),
            literal: look(RDFS, "Literal"),
        }
    }
}

/// The property axioms of a graph, as dict ids.
#[derive(Default)]
pub(crate) struct PropertyAxioms {
    /// `(r, s)` for `r rdfs:subPropertyOf s`.
    sub: Vec<(Id, Id)>,
    /// `(r, s)` for `r owl:equivalentProperty s`.
    equivalent: Vec<(Id, Id)>,
    /// `(s, list head)` for each `owl:propertyChainAxiom` of `s`; a property can have several.
    pub chains: Vec<(Id, Id)>,
    pub transitive: Vec<Id>,
    domains: Vec<(Id, Id)>,
    ranges: Vec<(Id, Id)>,
    pub reflexive: Vec<Id>,
    /// The properties of an axiom that is never applied (the same one twice if it names only one).
    unsupported: Vec<(Id, Id)>,
    /// `owl:AllDisjointProperties` nodes.
    pub all_disjoint: Vec<Id>,
    annotation: FxHashSet<Id>,
    data: FxHashSet<Id>,
    /// Ranges known to be datatypes.
    datatypes: FxHashSet<Id>,
}

impl PropertyAxioms {
    /// Records the triple if it states something about a property.
    pub fn record(&mut self, dict: &Dict, v: &PropertyVocab, [s, p, o]: [Id; 3]) {
        if p == v.sub_property_of {
            self.sub.push((s, o));
        } else if p == v.equivalent_property {
            self.equivalent.push((s, o));
        } else if p == v.chain_axiom {
            self.chains.push((s, o));
        } else if p == v.domain {
            self.domains.push((s, o));
        } else if p == v.range {
            self.ranges.push((s, o));
            if is_builtin_datatype(dict, o) {
                self.datatypes.insert(o);
            }
        } else if p == v.inverse_of || p == v.disjoint_with {
            self.unsupported.push((s, o));
        } else if p == v.ty {
            if o == v.transitive {
                self.transitive.push(s);
            } else if o == v.reflexive {
                self.reflexive.push(s);
            } else if v.unsupported.contains(&o) {
                self.unsupported.push((s, s));
            } else if o == v.all_disjoint {
                self.all_disjoint.push(s);
            } else if o == v.annotation {
                self.annotation.insert(s);
            } else if o == v.data {
                self.data.insert(s);
            } else if o == v.datatype {
                self.datatypes.insert(s);
            }
        }
    }

    /// The domains to apply. A domain of an annotation property says nothing in OWL 2 DL.
    pub fn domains(&self) -> impl Iterator<Item = (Id, Id)> + '_ {
        let stated = self.domains.iter().copied();
        stated.filter(|(p, _)| !self.annotation.contains(p))
    }

    /// The ranges to apply, which are those of object properties.
    pub fn class_ranges(&self) -> impl Iterator<Item = (Id, Id)> + '_ {
        let stated = self.ranges.iter().copied();
        stated.filter(|&(p, d)| !self.annotation.contains(&p) && !self.is_data_range(p, d))
    }

    fn is_data_range(&self, p: Id, d: Id) -> bool {
        self.data.contains(&p) || self.datatypes.contains(&d)
    }

    /// Every `(r, s)` with `r ⊑ s` told by a property axiom, given the `chains` whose list is well
    /// formed. A chain of one property is an inclusion.
    #[cfg(feature = "rbox")]
    pub fn inclusions<'a>(
        &'a self,
        chains: &'a [(Vec<Id>, Id)],
    ) -> impl Iterator<Item = (Id, Id)> + 'a {
        let equivalent = self.equivalent.iter();
        let single = chains.iter().filter_map(|(chain, s)| match chain[..] {
            [r] => Some((r, *s)),
            _ => None,
        });
        let sub = self.sub.iter().copied();
        sub.chain(equivalent.flat_map(|&(r, s)| [(r, s), (s, r)]))
            .chain(single)
    }

    /// Hands every range `(p, d)` down to the properties below `p`, whose values lie in `d` too.
    #[cfg(feature = "rbox")]
    pub fn inherit<T: Copy + PartialEq>(
        &self,
        ranges: &mut FxHashMap<Id, Vec<T>>,
        chains: &[(Vec<Id>, Id)],
    ) {
        let mut below: FxHashMap<Id, Vec<Id>> = FxHashMap::default();
        for (r, s) in self.inclusions(chains) {
            below.entry(s).or_default().push(r);
        }
        let stated: Vec<(Id, Vec<T>)> = ranges.iter().map(|(&p, ds)| (p, ds.clone())).collect();
        for (p, ds) in stated {
            for r in reachable([p], &below) {
                let of_r = ranges.entry(r).or_default();
                for &d in &ds {
                    if !of_r.contains(&d) {
                        of_r.push(d);
                    }
                }
            }
        }
    }

    /// The properties some model may be forced to use: those in a class expression (`used`), the
    /// reflexive ones, and those a property axiom leads to from there. An axiom about any other
    /// property cannot change the class hierarchy, because a model can leave that property empty.
    pub fn live(&self, used: impl Iterator<Item = Id>, chains: &[(Vec<Id>, Id)]) -> FxHashSet<Id> {
        let mut leads_to: FxHashMap<Id, Vec<Id>> = FxHashMap::default();
        for &(r, s) in &self.sub {
            leads_to.entry(r).or_default().push(s);
        }
        for &(r, s) in self.equivalent.iter().chain(&self.unsupported) {
            leads_to.entry(r).or_default().push(s);
            leads_to.entry(s).or_default().push(r);
        }
        for (chain, s) in chains {
            for &r in chain {
                leads_to.entry(r).or_default().push(*s);
            }
        }
        reachable(used.chain(self.reflexive.iter().copied()), &leads_to)
    }

    /// How many axioms are left out that mention a `live` property, apart from domains and class
    /// ranges, which the caller applies, and from anything about property chains.
    pub fn unapplied(&self, v: &PropertyVocab, live: &dyn Fn(Id) -> bool) -> usize {
        // [`Self::live`] leads both ways along these pairs, so one side answers for both.
        let pair = |&&(r, _): &&(Id, Id)| live(r);
        // `rdfs:Literal` holds every data value.
        let data_ranges = self.ranges.iter().filter(|&&(p, d)| {
            d != v.literal && self.is_data_range(p, d) && !self.annotation.contains(&p) && live(p)
        });
        let unapplied = self.unsupported.iter().filter(pair).count() + data_ranges.count();
        #[cfg(not(feature = "rbox"))]
        let unapplied = unapplied
            + self.sub.iter().filter(pair).count()
            + self.equivalent.iter().filter(pair).count()
            + self.transitive.iter().filter(|&&r| live(r)).count();
        unapplied
    }
}

/// Everything reachable from `start` along `edges`, `start` included.
fn reachable(start: impl IntoIterator<Item = Id>, edges: &FxHashMap<Id, Vec<Id>>) -> FxHashSet<Id> {
    let mut stack: Vec<Id> = start.into_iter().collect();
    let mut seen: FxHashSet<Id> = FxHashSet::default();
    while let Some(id) = stack.pop() {
        if seen.insert(id) {
            stack.extend(edges.get(&id).into_iter().flatten());
        }
    }
    seen
}

/// Whether `id` is a datatype of the OWL 2 datatype map (or another one of its namespaces).
fn is_builtin_datatype(dict: &Dict, id: Id) -> bool {
    if sparq_core::dict::is_inline(id) {
        return false;
    }
    let sparq_core::dict::TermParts::Iri { prefix, suffix } = dict.term_parts(id) else {
        return false;
    };
    let iri = format!("{prefix}{suffix}");
    let local = |ns: &str, names: &[&str]| iri.strip_prefix(ns).is_some_and(|l| names.contains(&l));
    iri.starts_with(XSD)
        || local(RDFS, &["Literal"])
        || local(
            RDF,
            &[
                "PlainLiteral",
                "XMLLiteral",
                "HTML",
                "JSON",
                "langString",
                "dirLangString",
            ],
        )
        || local(OWL, &["real", "rational"])
}
