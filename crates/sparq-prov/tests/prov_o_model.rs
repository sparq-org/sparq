//! Every record keeps to the domains and ranges of PROV-O (<https://www.w3.org/TR/prov-o/>).
//! A property on the wrong kind of node gives that node a second type, and PROV allows
//! nothing to be an activity and an entity at once.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use oxrdf::{NamedNode, Term, Triple};
use sparq_core::Graph;
use sparq_prov::{derive_construct, derive_update, ProvConfig};

const PROV: &str = "http://www.w3.org/ns/prov#";
const RDF_TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";

/// The properties sparq writes, with the class PROV-O gives their subject and their object.
const PROPERTIES: [(&str, &str, Option<&str>); 12] = [
    ("agent", "Association", Some("Agent")),
    ("endedAtTime", "Activity", None),
    ("generatedAtTime", "Entity", None),
    ("hadPlan", "Association", Some("Plan")),
    ("qualifiedAssociation", "Activity", Some("Association")),
    ("startedAtTime", "Activity", None),
    ("used", "Activity", Some("Entity")),
    ("value", "Entity", None),
    ("wasAssociatedWith", "Activity", Some("Agent")),
    ("wasDerivedFrom", "Entity", Some("Entity")),
    ("wasGeneratedBy", "Entity", Some("Activity")),
    ("wasInvalidatedBy", "Entity", Some("Activity")),
];

/// The PROV classes of each node: the stated ones, and those that its properties imply.
fn classes(record: &[Triple]) -> BTreeMap<String, BTreeSet<&'static str>> {
    let mut out: BTreeMap<String, BTreeSet<&'static str>> = BTreeMap::new();
    for triple in record {
        if triple.predicate.as_str() == RDF_TYPE {
            let Term::NamedNode(class) = &triple.object else {
                panic!("a class is an IRI: {triple}");
            };
            let class = class.as_str().strip_prefix(PROV).expect("a PROV class");
            // Take the name from the record, so that a misspelled class is found too.
            let known = ["Activity", "Entity", "Association", "Plan", "Agent"]
                .into_iter()
                .find(|known| *known == class)
                .unwrap_or_else(|| panic!("unknown class in {triple}"));
            out.entry(triple.subject.to_string())
                .or_default()
                .insert(known);
            continue;
        }
        let Some(name) = triple.predicate.as_str().strip_prefix(PROV) else {
            assert_eq!(
                triple.predicate.as_str(),
                "http://www.w3.org/2000/01/rdf-schema#label"
            );
            continue;
        };
        let (_, domain, range) = PROPERTIES
            .iter()
            .find(|(property, ..)| *property == name)
            .unwrap_or_else(|| panic!("prov:{name} is missing from the table of this test"));
        out.entry(triple.subject.to_string())
            .or_default()
            .insert(domain);
        match range {
            Some(range) => out
                .entry(triple.object.to_string())
                .or_default()
                .insert(range),
            None => {
                assert!(matches!(triple.object, Term::Literal(_)), "{triple}");
                continue;
            }
        };
        assert!(!matches!(triple.object, Term::Literal(_)), "{triple}");
    }
    for classes in out.values_mut() {
        if classes.contains("Plan") {
            classes.insert("Entity");
        }
    }
    out
}

#[track_caller]
fn assert_keeps_to_prov_o(record: &[Triple]) -> BTreeMap<String, BTreeSet<&'static str>> {
    let classes = classes(record);
    for (node, of) in &classes {
        assert!(
            !(of.contains("Activity") && of.contains("Entity")),
            "{node} is an activity and an entity: {of:?}"
        );
        assert!(
            !of.contains("Association") || of.len() == 1,
            "{node} is an association and more: {of:?}"
        );
    }
    classes
}

fn clock() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_700_000_000)
}

fn config() -> ProvConfig {
    ProvConfig {
        clock,
        agent: Some(NamedNode::new_unchecked("http://ex/service")),
        ..ProvConfig::with_inputs([NamedNode::new_unchecked("http://ex/source")])
    }
}

fn data() -> Graph {
    Graph::load_str("<http://ex/a> <http://ex/age> 30 .", "turtle").unwrap()
}

#[test]
fn a_construct_record_keeps_to_prov_o() {
    let query = "CONSTRUCT { ?s <http://ex/years> ?o } WHERE { ?s <http://ex/age> ?o }";
    let derivation = derive_construct(&data(), query, config()).unwrap();
    let classes = assert_keeps_to_prov_o(&derivation.prov_graph());
    assert!(classes[&derivation.activity().to_string()].contains("Activity"));
    assert!(classes[&derivation.entity().to_string()].contains("Entity"));
    assert!(classes["<http://ex/source>"].contains("Entity"));
    assert!(classes["<http://ex/service>"].contains("Agent"));
}

#[test]
fn an_update_record_keeps_to_prov_o() {
    let update = "DELETE { ?s <http://ex/age> ?o } INSERT { ?s <http://ex/years> ?o } \
                  WHERE { ?s <http://ex/age> ?o }";
    let derivation = derive_update(&mut data(), update, config()).unwrap();
    let record = derivation.prov_graph();
    let classes = assert_keeps_to_prov_o(&record);
    assert!(classes[&derivation.activity().to_string()].contains("Activity"));
    let invalidated = record
        .iter()
        .find(|triple| triple.predicate.as_str() == format!("{PROV}wasInvalidatedBy"))
        .expect("one deleted triple");
    assert!(classes[&invalidated.subject.to_string()].contains("Entity"));
}

#[cfg(feature = "reason")]
#[test]
fn a_proof_record_keeps_to_prov_o() {
    use sparq_prov::{prov_from_proof, ProvProofConfig};

    let mut dict = sparq_core::dict::Dict::default();
    let [rex, dog, animal, being, a, sub] = [
        "http://ex/rex",
        "http://ex/Dog",
        "http://ex/Animal",
        "http://ex/Being",
        RDF_TYPE,
        "http://www.w3.org/2000/01/rdf-schema#subClassOf",
    ]
    .map(|iri| dict.intern_iri(iri));
    let facts = [[rex, a, dog], [dog, sub, animal], [animal, sub, being]];
    let graph = sparq_reason::MaterializedGraph::new(&mut dict, &facts);
    let proof = graph.why(&dict, [rex, a, being]).expect("rex is a being");
    let record = prov_from_proof(
        &proof,
        &ProvProofConfig {
            agent: Some(NamedNode::new_unchecked("http://ex/reasoner")),
            ..ProvProofConfig::with_clock(clock)
        },
    );
    assert_keeps_to_prov_o(&record);

    // The time stands once on each fact that a rule generated, and nowhere else.
    let subjects = |property: &str| -> Vec<String> {
        let mut subjects: Vec<String> = record
            .iter()
            .filter(|triple| triple.predicate.as_str() == format!("{PROV}{property}"))
            .map(|triple| triple.subject.to_string())
            .collect();
        subjects.sort();
        subjects
    };
    assert!(!subjects("generatedAtTime").is_empty());
    assert_eq!(subjects("generatedAtTime"), subjects("wasGeneratedBy"));
}
