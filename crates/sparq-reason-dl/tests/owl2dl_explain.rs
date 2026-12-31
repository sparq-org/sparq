//! What the reasoner says about its answers: the direct part of the inferred class hierarchy
//! and minimal justifications, compared with a simple search on random ontologies.

use oxrdf::{NamedNode, Term};
use sparq_core::dict::{Dict, Id};
use sparq_core::Graph;
use sparq_reason_dl::owl2dl::{
    check, extract, justify, Budget, Consistency, DatatypeMap, DlReport, Justification, Ontology,
};
use std::collections::BTreeSet;

const PRE: &str = r#"
    @prefix : <http://ex/> .
    @prefix owl: <http://www.w3.org/2002/07/owl#> .
    @prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .
    @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
    @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
"#;

fn read(body: &str) -> (Dict, Vec<[Id; 3]>, Ontology, DlReport) {
    let (dict, triples) = Graph::parse_to_triples(&format!("{PRE}{body}"), "turtle").unwrap();
    let onto = extract(&dict, &triples).unwrap_or_else(|e| panic!("{body}: {e}"));
    let report = check(&dict, &onto, Budget::default());
    (dict, triples, onto, report)
}

fn ex(dict: &Dict, name: &str) -> Id {
    dict.lookup(&Term::NamedNode(NamedNode::new_unchecked(format!(
        "http://ex/{name}"
    ))))
}

/// A small generator (SplitMix64), so that every run sees the same ontologies.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((z ^ (z >> 31)) % n as u64) as usize
    }
}

/// `closed[a][b]` when there is a path of at least zero edges from `a` to `b`.
fn closure(n: usize, edges: &[(usize, usize)]) -> Vec<Vec<bool>> {
    let mut m = vec![vec![false; n]; n];
    for (i, row) in m.iter_mut().enumerate() {
        row[i] = true;
    }
    for &(a, b) in edges {
        m[a][b] = true;
    }
    for k in 0..n {
        for i in 0..n {
            for j in 0..n {
                m[i][j] |= m[i][k] && m[k][j];
            }
        }
    }
    m
}

/// Random hierarchies over named classes. Some subclass axioms name their superclass, others
/// hide it in an intersection, so the reasoner has to find it.
#[test]
fn direct_inferred_pairs_are_the_covers_that_nobody_wrote() {
    let (mut covers, mut equal) = (0, 0);
    for seed in 0..60 {
        let mut rng = Rng(seed);
        let n = 3 + rng.below(6);
        let (mut told, mut all, mut body) = (vec![], vec![], String::new());
        for i in 0..n {
            body += &format!(":C{i} a owl:Class .\n");
        }
        for _ in 0..n + rng.below(n) {
            let [a, b, c] = [0; 3].map(|_| rng.below(n));
            if a == b || a == c || b == c {
                continue;
            }
            match rng.below(5) {
                0 | 1 => {
                    body += &format!(":C{a} rdfs:subClassOf :C{b} .\n");
                    told.push((a, b));
                    all.push((a, b));
                }
                2 | 3 => {
                    body += &format!(
                        ":C{a} rdfs:subClassOf [ a owl:Class ; owl:intersectionOf ( :C{b} :C{c} ) ] .\n"
                    );
                    all.extend([(a, b), (a, c)]);
                }
                _ => {
                    body += &format!(":C{a} owl:equivalentClass :C{b} .\n");
                    told.extend([(a, b), (b, a)]);
                    all.extend([(a, b), (b, a)]);
                }
            }
        }
        let (dict, _, onto, report) = read(&body);
        let found = report.classification.expect("a consistent ontology");
        let (all, told) = (closure(n, &all), closure(n, &told));
        let below = |a: usize, b: usize| all[a][b] && !all[b][a];
        let ids: Vec<Id> = (0..n).map(|i| ex(&dict, &format!("C{i}"))).collect();
        let (mut subsumptions, mut expected) = (vec![], vec![]);
        for a in 0..n {
            for b in (0..n).filter(|&b| a != b && all[a][b]) {
                subsumptions.push((ids[a], ids[b]));
                equal += usize::from(all[b][a]);
                let cover = below(a, b) && !(0..n).any(|c| below(a, c) && below(c, b));
                if cover && !told[a][b] {
                    covers += 1;
                    expected.push((ids[a], ids[b]));
                }
            }
        }
        subsumptions.sort_unstable();
        expected.sort_unstable();
        assert_eq!(found.subsumptions, subsumptions, "{body}");
        assert_eq!(found.direct_inferred(&dict, &onto), expected, "{body}");
    }
    assert!(covers > 50 && equal > 50, "{covers} covers, {equal} equal");
}

/// `owl:Thing` and `owl:Nothing` are classes like others in the asserted hierarchy.
#[test]
fn direct_inferred_reads_through_the_built_in_classes() {
    let pairs = |body: &str| {
        let decls = ":A a owl:Class . :B a owl:Class . :C a owl:Class .";
        let (dict, _, onto, report) = read(&format!("{decls} {body}"));
        let found = report.classification.expect("a consistent ontology");
        let name = |id| dict.term(id).to_string().replace("http://ex/", "");
        found
            .direct_inferred(&dict, &onto)
            .into_iter()
            .map(|(a, b)| format!("{} {}", name(a), name(b)))
            .collect::<Vec<_>>()
    };
    // A ⊑ ⊤ ⊑ B is written down, B is above everything, and C ⊑ B is not.
    assert!(
        pairs(":A rdfs:subClassOf owl:Thing . owl:Thing rdfs:subClassOf :B .")
            .iter()
            .all(|p| p == "<C> <B>")
    );
    assert_eq!(
        pairs("owl:Thing rdfs:subClassOf :B ."),
        ["<A> <B>", "<C> <B>"]
    );
    assert_eq!(
        pairs(":B owl:equivalentClass owl:Thing . :C rdfs:subClassOf owl:Thing ."),
        ["<A> <B>"]
    );
    // An equivalence of three classes is one axiom for each pair of them in RDF.
    assert_eq!(
        pairs(":A owl:equivalentClass :C . :C rdfs:subClassOf [ a owl:Class ; owl:intersectionOf ( :B owl:Thing ) ] ."),
        ["<A> <B>", "<C> <B>"]
    );
    assert_eq!(
        pairs(":A rdfs:subClassOf [ a owl:Class ; owl:intersectionOf ( :B owl:Thing ) ] , :C . :C rdfs:subClassOf :B ."),
        [] as [&str; 0]
    );
}

/// The subclass and disjointness axioms of a justification, as pairs of class numbers.
fn axioms(proof: &Justification) -> BTreeSet<(bool, usize, usize)> {
    proof
        .triples
        .iter()
        .map(|line| {
            let parts: Vec<_> = line.split(' ').collect();
            let number = |t: &str| {
                t.trim_matches(|c: char| !c.is_ascii_digit())
                    .parse()
                    .unwrap()
            };
            let disjoint = parts[1].ends_with("disjointWith>");
            assert!(disjoint || parts[1].ends_with("subClassOf>"), "{line}");
            (disjoint, number(parts[0]), number(parts[2]))
        })
        .collect()
}

/// Whether `class` has no instance, by following the axioms.
fn empty(n: usize, axioms: &BTreeSet<(bool, usize, usize)>, class: usize) -> bool {
    let edges: Vec<_> = axioms.iter().filter(|a| !a.0).map(|a| (a.1, a.2)).collect();
    let up = closure(n, &edges);
    axioms
        .iter()
        .any(|&(disjoint, a, b)| disjoint && up[class][a] && up[class][b])
}

/// Random subclass and disjointness axioms: every justification proves its class empty, and
/// no axiom of it can go.
#[test]
fn justifications_are_minimal() {
    let mut sizes = BTreeSet::new();
    for seed in 0..40 {
        let mut rng = Rng(1_000 + seed);
        let n = 4 + rng.below(8);
        let mut written = BTreeSet::new();
        for _ in 0..2 * n {
            let (a, b) = (rng.below(n), rng.below(n));
            if a < b {
                written.insert((rng.below(4) == 0, a, b));
            }
        }
        let mut body = String::new();
        for i in 0..n {
            body += &format!(":C{i} a owl:Class .\n");
        }
        for (disjoint, a, b) in &written {
            let p = if *disjoint {
                "owl:disjointWith"
            } else {
                "rdfs:subClassOf"
            };
            body += &format!(":C{a} {p} :C{b} .\n");
        }
        let (dict, triples, onto, report) = read(&body);
        let unsat: Vec<usize> = (0..n).filter(|&c| empty(n, &written, c)).collect();
        let mut ids: Vec<Id> = unsat.iter().map(|c| ex(&dict, &format!("C{c}"))).collect();
        ids.sort_unstable();
        assert_eq!(
            report.classification.as_ref().unwrap().unsatisfiable,
            ids,
            "{body}"
        );
        for checks in [0, 1, 5, 12, 25, 400] {
            let budget = Budget::default();
            let map = DatatypeMap::Owl2;
            let found = justify(&dict, &triples, &onto, &report, budget, map, checks);
            assert_eq!(found.inconsistency, None, "{body}");
            for (id, proof) in &found.unsatisfiable {
                let class = unsat.iter().find(|c| ex(&dict, &format!("C{c}")) == *id);
                let class = *class.expect("an unsatisfiable class");
                let used = axioms(proof);
                assert!(proof.declarations.is_empty(), "{proof:?}");
                assert!(used.is_subset(&written), "{proof:?} of {body}");
                assert!(empty(n, &used, class), "{proof:?} of {body}");
                for a in &used {
                    let mut less = used.clone();
                    less.remove(a);
                    assert!(!empty(n, &less, class), "{a:?} of {proof:?} of {body}");
                }
                sizes.insert(used.len());
            }
            // Enough checks explain every class, and in the order of their names.
            if checks == 400 {
                let mut names: Vec<_> = unsat.iter().map(|c| format!("C{c}")).collect();
                names.sort();
                let order: Vec<Id> = names.iter().map(|name| ex(&dict, name)).collect();
                let got: Vec<Id> = found.unsatisfiable.iter().map(|u| u.0).collect();
                assert_eq!(got, order, "{body}");
            }
            assert!(checks > 0 || found.unsatisfiable.is_empty());
        }
    }
    assert!(sizes.len() >= 3, "{sizes:?}");
}

/// Every kind of declaration that a replay needs, and none for what is built in.
#[test]
fn justifications_declare_what_a_replay_cannot_infer() {
    let explain = |body: &str| {
        let (dict, triples, onto, report) = read(body);
        assert_eq!(report.consistency, Consistency::Inconsistent, "{body}");
        let budget = Budget::default();
        let found = justify(
            &dict,
            &triples,
            &onto,
            &report,
            budget,
            DatatypeMap::Owl2,
            64,
        );
        assert!(found.unsatisfiable.is_empty());
        let proof = found.inconsistency.unwrap_or_else(|| panic!("{body}"));
        let mut lines: Vec<_> = proof
            .declarations
            .iter()
            .map(|l| {
                l.replace("http://ex/", "")
                    .replace("http://www.w3.org/1999/02/22-rdf-syntax-ns#", "")
                    .replace("http://www.w3.org/2000/01/rdf-schema#", "")
                    .replace("http://www.w3.org/2002/07/owl#", "")
            })
            .collect();
        lines.sort();
        (lines, proof.triples.len())
    };
    let none: Vec<String> = vec![];
    // Classes need no declaration, unused axioms are left out.
    let (lines, triples) =
        explain(":A a owl:Class . :B a owl:Class ; owl:disjointWith :A . :a a :A , :B . :b a :A .");
    assert_eq!((lines, triples), (none.clone(), 3));
    // A class that is a property too.
    let (lines, triples) = explain(
        ":p a owl:ObjectProperty , owl:Class ; rdfs:range owl:Nothing . :a a :p ; :p :a .
         :d a owl:DatatypeProperty .",
    );
    assert_eq!(
        (lines, triples),
        (vec!["<p> <type> <ObjectProperty> .".to_owned()], 2)
    );
    let (lines, _) = explain(
        ":p a owl:ObjectProperty , owl:Class ; rdfs:domain :p . :p rdfs:subClassOf owl:Nothing .
         :a a owl:NamedIndividual ; :p :a .",
    );
    assert_eq!(
        lines,
        ["<p> <type> <Class> .", "<p> <type> <ObjectProperty> ."]
    );
    let (lines, _) = explain(
        ":d a owl:DatatypeProperty , owl:Class ; rdfs:domain :d . :d rdfs:subClassOf owl:Nothing .
         :a a owl:NamedIndividual ; :d 1 .",
    );
    assert_eq!(
        lines,
        ["<d> <type> <Class> .", "<d> <type> <DatatypeProperty> ."]
    );
    // A datatype of the ontology, and one of the datatype map.
    let (lines, _) = explain(
        ":d a owl:DatatypeProperty ; rdfs:range :T . :T a rdfs:Datatype ;
         owl:equivalentClass [ a rdfs:Datatype ; owl:oneOf ( 1 ) ] . :a :d 2 .",
    );
    assert_eq!(
        lines,
        ["<T> <type> <Datatype> .", "<d> <type> <DatatypeProperty> ."]
    );
    let (lines, _) = explain(
        ":d a owl:DatatypeProperty ; rdfs:range xsd:string . :a a owl:NamedIndividual ; :d 2 .",
    );
    assert_eq!(lines, ["<d> <type> <DatatypeProperty> ."]);
    // The built-in properties.
    for property in ["owl:bottomObjectProperty :a", "owl:bottomDataProperty 1"] {
        let (lines, triples) = explain(&format!(":a a owl:NamedIndividual ; {property} ."));
        assert_eq!((lines, triples), (none.clone(), 1), "{property}");
    }
    let (lines, _) = explain(
        ":a a [ a owl:Restriction ; owl:onProperty owl:topObjectProperty ; owl:allValuesFrom owl:Nothing ] .",
    );
    assert_eq!(lines, none);
}
