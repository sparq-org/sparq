//! Random EL ontologies, classified here and by the OWL 2 DL reasoner of `sparq-reason-dl`.
//!
//! The two share no code beyond the RDF parser: one derives subsumptions by completion rules, the
//! other looks for countermodels. What the classifier derives must be entailed in every feature
//! state. When it reports that it left nothing out, it must derive all that is entailed.

use sparq_core::dict::{Id, TermParts};
use sparq_core::Graph;
use sparq_reason_dl::owl2dl::{self, Budget, Consistency, Reasoner};
use sparq_reason_el::Classifier;

/// SplitMix64: a fixed seed keeps a failure reproducible, and the crate has no `rand` dependency.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) % n as u64) as usize
    }
}

const CLASSES: usize = 6;
const PROPERTIES: usize = 4;

fn class(rng: &mut Rng, depth: usize) -> String {
    let p = rng.below(PROPERTIES);
    match rng.below(if depth == 0 { 7 } else { 20 }) {
        0..=6 => format!(":C{}", rng.below(CLASSES)),
        7..=14 => {
            let filler = if rng.below(5) == 0 {
                "owl:Thing".into()
            } else {
                class(rng, depth - 1)
            };
            format!("[ a owl:Restriction ; owl:onProperty :p{p} ; owl:someValuesFrom {filler} ]")
        }
        15 => format!("[ a owl:Restriction ; owl:onProperty :p{p} ; owl:hasSelf true ]"),
        _ => {
            let (a, b) = (class(rng, depth - 1), class(rng, depth - 1));
            format!("[ a owl:Class ; owl:intersectionOf ( {a} {b} ) ]")
        }
    }
}

fn axiom(rng: &mut Rng) -> String {
    let p = rng.below(PROPERTIES);
    let above = p + rng.below(PROPERTIES - p);
    let named = rng.below(CLASSES);
    match rng.below(40) {
        0..=15 => format!("{} rdfs:subClassOf {} .", class(rng, 2), class(rng, 2)),
        16..=21 => format!(":C{named} owl:equivalentClass {} .", class(rng, 2)),
        22 => format!(":C{named} owl:disjointWith {} .", class(rng, 0)),
        23 => format!("[ a owl:AllDisjointClasses ; owl:members ( :C{named} :C1 :C2 :C3 ) ] ."),
        24..=26 => format!(":p{p} rdfs:subPropertyOf :p{above} ."),
        27 => format!(":p{p} owl:equivalentProperty :p{above} ."),
        // The chain of :p{above} ends in it, starts with it, or uses properties below it only,
        // so that the property hierarchy is regular.
        28 => format!(":p{above} owl:propertyChainAxiom ( :p{p} :p{above} ) ."),
        29 => format!(":p{above} owl:propertyChainAxiom ( :p{above} :p{p} ) ."),
        30 => format!(
            ":p{} owl:propertyChainAxiom ( :p{p} :p{p} :p0 ) .",
            PROPERTIES - 1
        ),
        31 => format!(":p{p} a owl:TransitiveProperty ."),
        32..=34 => format!(":p{p} rdfs:domain {} .", class(rng, 1)),
        35..=37 => format!(":p{p} rdfs:range {} .", class(rng, 1)),
        38 => format!(":p{p} a owl:ReflexiveProperty ."),
        _ => format!(":p{p} a owl:FunctionalProperty ."),
    }
}

#[test]
fn random_ontologies_have_the_class_hierarchy_the_dl_reasoner_finds() {
    let (mut complete, mut entailed, mut left_out) = (0, 0, 0);
    for seed in 0..800 {
        let mut rng = Rng(seed);
        let mut ttl = String::from(
            "@prefix : <http://ex/> . @prefix owl: <http://www.w3.org/2002/07/owl#> .
             @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .\n",
        );
        for i in 0..CLASSES {
            // A class in no axiom would have no place in the hierarchy.
            ttl += &format!(":C{i} a owl:Class ; rdfs:subClassOf owl:Thing .\n");
        }
        (0..PROPERTIES).for_each(|i| ttl += &format!(":p{i} a owl:ObjectProperty .\n"));
        for _ in 0..4 + rng.below(8) {
            ttl += &axiom(&mut rng);
            ttl.push('\n');
        }

        let (dict, triples) = Graph::parse_to_triples(&ttl, "turtle").expect("parse");
        let ontology = owl2dl::extract(&dict, &triples).expect("an OWL 2 ontology");
        // Out of OWL 2 DL: a composed property under owl:hasSelf or owl:FunctionalProperty.
        let Ok(dl) = Reasoner::new(&dict, &ontology, Budget::default()) else {
            continue;
        };
        let el = Classifier::classify(&dict, &triples);
        let report = el.report();
        #[cfg(feature = "rbox")]
        let all_applied = report.skipped_axioms == 0 && !report.rbox_non_regular;
        #[cfg(not(feature = "rbox"))]
        let all_applied = report.skipped_axioms == 0;

        let consistent = match dl.consistency() {
            Consistency::Consistent => true,
            Consistency::Inconsistent => false,
            Consistency::Unknown(_) => continue,
        };
        assert!(
            consistent || report.thing_unsatisfiable || !all_applied,
            "seed {seed}\n{ttl}"
        );
        assert!(
            !consistent || !report.thing_unsatisfiable,
            "seed {seed}\n{ttl}"
        );
        if !consistent {
            continue;
        }
        let iri = |id: Id| match dict.term_parts(id) {
            TermParts::Iri { prefix, suffix } => format!("{prefix}{suffix}"),
            _ => unreachable!("a class"),
        };
        let classes: Vec<Id> = (0..CLASSES)
            .map(|i| oxrdf::NamedNode::new_unchecked(format!("http://ex/C{i}")))
            .map(|c| dict.lookup(&c.into()))
            .collect();
        for &sub in &classes {
            let empty = el.unsatisfiable_classes().contains(&sub);
            let Some(satisfiable) = dl.is_satisfiable(&iri(sub)) else {
                continue;
            };
            assert!(
                !empty || !satisfiable,
                "seed {seed}: {} is satisfiable\n{ttl}",
                iri(sub)
            );
            assert!(
                empty || satisfiable || !all_applied,
                "seed {seed}: {}\n{ttl}",
                iri(sub)
            );
            for &sup in classes.iter().filter(|&&sup| satisfiable && sup != sub) {
                let Some(want) = dl.is_subclass_of(&iri(sub), &iri(sup)) else {
                    continue;
                };
                let got = el.is_subclass_of(sub, sup);
                let pair = format!("seed {seed}: {} ⊑ {}\n{ttl}", iri(sub), iri(sup));
                assert!(want || !got, "not entailed, {pair}");
                assert!(got || !want || !all_applied, "missing, {pair}");
                entailed += usize::from(want && got);
            }
        }
        complete += usize::from(all_applied);
        left_out += usize::from(!all_applied);
    }
    // The comparison has to be about something in both directions.
    assert!(
        complete > 100 && left_out > 20 && entailed > 500,
        "{complete} {left_out} {entailed}"
    );
}
