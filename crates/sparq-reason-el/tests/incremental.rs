// sq-clsv6 (Phase E5, `incremental`): the acceptance oracle for incremental
// classification under TBox edits — "the incremental result matches a full re-classification
// (ELK-differential) on an edited-TBox fixture".
//
// ORACLE NOTE (inherited verbatim from tests/differential.rs, sq-evb1): the bead asks for a
// differential check vs ELK (Java, Apache-2.0). Making ELK a CI/build dependency (a JVM + the ELK
// jar, fetched over the network) is fragile and pushes a heavy non-Rust toolchain onto the gate, so
// the oracle here is EL ontologies whose complete subsumption closure is HAND-DERIVED from the
// Baader–Brandt–Lutz / ELK CR1–CR5 calculus (the same rules ELK implements) and asserted
// exhaustively: every expected subsumption present AND no spurious one. Each fixture is small
// enough to verify by hand.
//
// Two obligations are checked, and the SECOND is the load-bearing one:
//
//  1. ELK-differential: after each edit the hierarchy equals the hand-derived closure of the
//     edited TBox.
//  2. FULL-RECLASSIFICATION EQUALITY: after each edit the hierarchy equals
//     `Classifier::classify` over the SAME post-edit triple set — the property that makes the
//     incremental path safe to use at all. It is asserted after EVERY edit of every fixture here,
//     including the randomized edit sequences, together with the disposition, so a bug in the
//     repair cannot hide behind a full rebuild.
//
// GATING: the whole file is `#![cfg(feature = "incremental")]` — `IncrementalClassifier` only
// EXISTS under the feature, so the default `cargo test --all-targets` build (which passes NO
// features) compiles this file to nothing, exactly like tests/par_differential.rs under `par`.
// The feature-matrix `sparq-reason-el (incremental …)` legs are what actually RUN it.

#![cfg(feature = "incremental")]

use oxrdf::{NamedNode, Term as OTerm};
use sparq_core::dict::{Dict, Id};
use sparq_core::Graph;
use sparq_reason_el::{Classifier, EditDisposition, FullReason, IncrementalClassifier};

const PRE: &str = r#"
    @prefix : <http://ex/> .
    @prefix owl: <http://www.w3.org/2002/07/owl#> .
    @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
"#;

fn iri(dict: &Dict, frag: &str) -> Id {
    dict.lookup(&OTerm::NamedNode(NamedNode::new_unchecked(format!(
        "http://ex/{frag}"
    ))))
}

fn vocab(dict: &Dict, iri_str: &str) -> Id {
    dict.lookup(&OTerm::NamedNode(NamedNode::new_unchecked(
        iri_str.to_string(),
    )))
}

fn sub_class_of(dict: &Dict) -> Id {
    vocab(dict, "http://www.w3.org/2000/01/rdf-schema#subClassOf")
}

fn parse(ttl: &str) -> (Dict, Vec<[Id; 3]>) {
    Graph::parse_to_triples(ttl, "turtle").expect("parse")
}

/// The hand-derived (ELK-calculus) closure oracle from `tests/differential.rs`: asserts the
/// named-class subsumption relation of `h` EXACTLY equals `expected` over `classes`.
fn assert_closure(
    dict: &Dict,
    h: &sparq_reason_el::ClassHierarchy,
    classes: &[&str],
    expected: &[(&str, &str)],
    ctx: &str,
) {
    let exp: std::collections::HashSet<(&str, &str)> = expected.iter().copied().collect();
    for &sub in classes {
        for &sup in classes {
            if sub == sup {
                continue;
            }
            let got = h.is_subclass_of(iri(dict, sub), iri(dict, sup));
            let want = exp.contains(&(sub, sup));
            assert_eq!(got, want, "[{ctx}] {sub} ⊑ {sup}: got {got}, want {want}");
        }
    }
}

/// Obligation 2: the incremental classifier's hierarchy equals a FULL re-classification of its own
/// current triple set — the whole safety property, asserted after every edit.
fn assert_matches_full_reclassification(dict: &Dict, inc: &IncrementalClassifier, ctx: &str) {
    let got = inc.hierarchy();
    let want = Classifier::classify(dict, inc.triples());

    // Compare the WHOLE named-class relation over every class the dict knows, not a chosen subset:
    // a spurious subsumption between two classes a fixture forgot to list would otherwise slip
    // through. Concept ids come from the dict, so iterating dict ids covers both hierarchies.
    for id in 0..dict.len() as u32 {
        let g = got.super_classes(id);
        let w = want.super_classes(id);
        let (mut g, mut w) = (g.to_vec(), w.to_vec());
        g.sort_unstable();
        w.sort_unstable();
        assert_eq!(g, w, "[{ctx}] super-classes of dict id {id} diverged");
    }
    let (mut gu, mut wu) = (
        got.unsatisfiable_classes().to_vec(),
        want.unsatisfiable_classes().to_vec(),
    );
    gu.sort_unstable();
    wu.sort_unstable();
    assert_eq!(gu, wu, "[{ctx}] unsatisfiable classes diverged");
    assert_eq!(
        got.report().thing_unsatisfiable,
        want.report().thing_unsatisfiable,
        "[{ctx}] the global ⊤ ⊑ ⊥ verdict diverged"
    );
    // `skipped_axioms` is an ENTAILMENT-honesty counter (how many axioms were not applied), so it
    // must agree too — the incremental path accumulates each class-axiom triple's verdict exactly
    // once over the graph's lifetime. (`named_classes` is the live index size and is documented NOT
    // to agree; see `IncrementalReport::report`.)
    assert_eq!(
        got.report().skipped_axioms,
        want.report().skipped_axioms,
        "[{ctx}] skipped_axioms diverged"
    );
    #[cfg(feature = "rbox")]
    assert_eq!(
        got.report().rbox_non_regular,
        want.report().rbox_non_regular,
        "[{ctx}] rbox_non_regular diverged"
    );
}

// ---------------------------------------------------------------------------------------------
// 1. The acceptance fixture: an edited TBox, classified incrementally, vs the ELK-derived closure.
// ---------------------------------------------------------------------------------------------

#[test]
fn elk_differential_across_an_edited_tbox() {
    // The spike's CR4 chain, GROWN one axiom at a time. Final TBox:
    //   A ⊑ ∃r.B,  B ⊑ C,  ∃r.C ⊑ D,  D ⊑ E
    // Closure (CR1–CR4): B⊑C; A⊑D (CR4 through the r-successor); A⊑E, D⊑E (CR1).
    let ttl = format!(
        "{PRE}
         :A rdfs:subClassOf [ owl:onProperty :r ; owl:someValuesFrom :B ] .
         :B rdfs:subClassOf :C .
         [ owl:onProperty :r ; owl:someValuesFrom :C ] rdfs:subClassOf :D .
         :D rdfs:subClassOf :E ."
    );
    let (dict, all) = parse(&ttl);
    let classes = ["A", "B", "C", "D", "E"];
    let sub = sub_class_of(&dict);
    let b_sub_c = [iri(&dict, "B"), sub, iri(&dict, "C")];
    let d_sub_e = [iri(&dict, "D"), sub, iri(&dict, "E")];

    // Start from the TBox WITHOUT `B ⊑ C` and WITHOUT `D ⊑ E`. Then CR4 cannot fire (nothing puts
    // C into S(B)), so the only closure edge is... none at all.
    let start: Vec<[Id; 3]> = all
        .iter()
        .copied()
        .filter(|t| *t != b_sub_c && *t != d_sub_e)
        .collect();
    let mut inc = IncrementalClassifier::new(&dict, &start);
    assert_closure(&dict, &inc.hierarchy(), &classes, &[], "step 0");
    assert_matches_full_reclassification(&dict, &inc, "step 0");

    // Edit 1: add `B ⊑ C`. This UNLOCKS the CR4 traversal — A ⊑ D appears without D ⊑ E existing.
    let r1 = inc.apply_edits(&dict, &[b_sub_c], &[]);
    assert_eq!(
        r1.disposition,
        EditDisposition::Incremental,
        "adding a class axiom is a monotone extension"
    );
    assert_eq!(r1.added_triples, 1);
    assert!(
        r1.reseeded_memberships > 0,
        "the delta must re-queue the retained memberships its trigger keys occur in"
    );
    assert_closure(
        &dict,
        &inc.hierarchy(),
        &classes,
        &[("B", "C"), ("A", "D")],
        "step 1",
    );
    assert_matches_full_reclassification(&dict, &inc, "step 1");

    // Edit 2: add `D ⊑ E`. CR1 must now thread it onto the DERIVED A ⊑ D from the previous edit —
    // i.e. the fold has to reason over a subsumption that was itself incrementally derived.
    let r2 = inc.apply_edits(&dict, &[d_sub_e], &[]);
    assert_eq!(r2.disposition, EditDisposition::Incremental);
    assert_closure(
        &dict,
        &inc.hierarchy(),
        &classes,
        &[("B", "C"), ("A", "D"), ("A", "E"), ("D", "E")],
        "step 2",
    );
    assert_matches_full_reclassification(&dict, &inc, "step 2");

    // Edit 3: RETRACT `B ⊑ C`. A ⊑ D must DISAPPEAR, and A ⊑ E with it. Only three rows can rest on
    // the axiom: B's, A's through its r-link to B, and that of the name for ∃r.B through its own.
    let r3 = inc.apply_edits(&dict, &[], &[b_sub_c]);
    assert_eq!(r3.disposition, EditDisposition::Incremental);
    assert_eq!(
        (r3.removed_triples, r3.removed_axioms, r3.added_axioms),
        (1, 1, 0)
    );
    assert_eq!(r3.reset_concepts, 3);
    assert_closure(
        &dict,
        &inc.hierarchy(),
        &classes,
        &[("D", "E")],
        "step 3 (retracted)",
    );
    assert_matches_full_reclassification(&dict, &inc, "step 3 (retracted)");

    // Edit 4: put it back. The rebuilt state must fold a further addition just like a fresh one.
    let r4 = inc.apply_edits(&dict, &[b_sub_c], &[]);
    assert_eq!(r4.disposition, EditDisposition::Incremental);
    assert_closure(
        &dict,
        &inc.hierarchy(),
        &classes,
        &[("B", "C"), ("A", "D"), ("A", "E"), ("D", "E")],
        "step 4 (restored)",
    );
    assert_matches_full_reclassification(&dict, &inc, "step 4 (restored)");
}

#[test]
fn elk_differential_for_a_brand_new_restriction_node() {
    // An edit that adds a WHOLE class expression, not just an axiom between named classes:
    //   pre:   X ⊑ P,  ∃r.P ⊑ Q
    //   edit:  X ⊑ ∃r.X            (a fresh restriction bnode + its two structural triples)
    //   closure after: X ⊑ Q (CR3 makes the link (X,X) ∈ R(r), CR4 fires on P ∈ S(X)).
    let ttl = format!(
        "{PRE}
         :X rdfs:subClassOf :P .
         [ owl:onProperty :r ; owl:someValuesFrom :P ] rdfs:subClassOf :Q .
         :X rdfs:subClassOf [ owl:onProperty :r ; owl:someValuesFrom :X ] ."
    );
    let (dict, all) = parse(&ttl);
    let classes = ["X", "P", "Q"];

    // The edit is "every triple mentioning the SECOND restriction bnode", i.e. the one whose
    // someValuesFrom filler is :X. Identify it structurally rather than by bnode label.
    let svf = vocab(&dict, "http://www.w3.org/2002/07/owl#someValuesFrom");
    let x = iri(&dict, "X");
    let node = all
        .iter()
        .find(|t| t[1] == svf && t[2] == x)
        .expect("the X-filled restriction node")[0];
    let edit: Vec<[Id; 3]> = all
        .iter()
        .copied()
        .filter(|t| t[0] == node || t[2] == node)
        .collect();
    assert_eq!(
        edit.len(),
        3,
        "onProperty + someValuesFrom + the X ⊑ node axiom"
    );
    let start: Vec<[Id; 3]> = all.iter().copied().filter(|t| !edit.contains(t)).collect();

    let mut inc = IncrementalClassifier::new(&dict, &start);
    assert_closure(&dict, &inc.hierarchy(), &classes, &[("X", "P")], "pre");
    assert_matches_full_reclassification(&dict, &inc, "pre");
    let pre_named = inc.hierarchy().report().named_classes;

    let r = inc.apply_edits(&dict, &edit, &[]);
    assert_eq!(
        r.disposition,
        EditDisposition::Incremental,
        "a fresh class-expression node is delta-local"
    );
    // `IncrementalReport::report`'s documented contract for `named_classes`: the LIVE concept-index
    // size, not the pre-edit snapshot. The edit mints a fresh normalization name for the new
    // restriction node, so the count must have grown — and it must be the live index size, which
    // `hierarchy()` reports too.
    assert!(
        r.report.named_classes > pre_named,
        "the fresh restriction node mints a concept, so the live index must grow \
         (pre {}, post {})",
        pre_named,
        r.report.named_classes
    );
    assert_eq!(
        inc.hierarchy().report().named_classes,
        r.report.named_classes,
        "the hierarchy must carry the same live count the edit reported"
    );
    assert_closure(
        &dict,
        &inc.hierarchy(),
        &classes,
        &[("X", "P"), ("X", "Q")],
        "post",
    );
    assert_matches_full_reclassification(&dict, &inc, "post");
}

#[test]
fn repeated_structural_additions_keep_the_concept_index_flat() {
    // Distinct RDF nodes encode the same expressions, so every batch is a real delta
    // rather than a duplicate-triple NoOp. Cover nested RHS restrictions/conjunctions,
    // LHS restrictions, and both nested and intermediate LHS conjunction names.
    let batches: Vec<String> = (0..5)
        .map(|i| {
            format!(
                ":X rdfs:subClassOf :P, :Q, :R, _:exists{i}, _:rhs{i} .
             _:rhs{i} owl:onProperty :r ; owl:someValuesFrom _:inner{i} .
             _:inner{i} owl:onProperty :s ; owl:someValuesFrom _:and{i} .
             _:and{i} owl:intersectionOf (:P :Q) .
             _:lhs{i} owl:intersectionOf (_:nested{i} _:exists{i} :Q) ;
                      rdfs:subClassOf :D .
             _:nested{i} owl:intersectionOf (:P :Q :R) .
             _:exists{i} owl:onProperty :r ; owl:someValuesFrom :P ."
            )
        })
        .collect();
    let (dict, all) = parse(&format!("{PRE}{}", batches.join("\n")));
    // Give each batch its structural list cells too, using the connected components
    // of anonymous nodes. Named classes/properties are shared, never traversed.
    let mut edits = Vec::new();
    for i in 0..batches.len() {
        let root = dict.lookup(&OTerm::BlankNode(
            oxrdf::BlankNode::new(format!("rhs{i}")).expect("blank node"),
        ));
        let lhs = dict.lookup(&OTerm::BlankNode(
            oxrdf::BlankNode::new(format!("lhs{i}")).expect("blank node"),
        ));
        let mut nodes = std::collections::HashSet::from([root, lhs]);
        loop {
            let before = nodes.len();
            for &[s, _, o] in &all {
                if nodes.contains(&s) && matches!(dict.term(o), OTerm::BlankNode(_)) {
                    nodes.insert(o);
                }
            }
            if nodes.len() == before {
                break;
            }
        }
        edits.push(
            all.iter()
                .copied()
                .filter(|t| {
                    nodes.contains(&t[0])
                        || nodes.contains(&t[2])
                        || (t[0] == iri(&dict, "X")
                            && matches!(dict.term(t[2]), OTerm::NamedNode(_)))
                })
                .collect::<Vec<_>>(),
        );
    }
    let mut inc = IncrementalClassifier::new(&dict, &edits[0]);
    let initial = inc.hierarchy().report().named_classes;
    let mut counts = vec![initial];
    for edit in &edits[1..] {
        let report = inc.apply_edits(&dict, edit, &[]);
        assert_eq!(report.disposition, EditDisposition::Incremental);
        assert!(report.added_triples > 0);
        counts.push(report.report.named_classes);
        assert_eq!(
            inc.hierarchy().report().named_classes,
            report.report.named_classes
        );
        assert_closure(
            &dict,
            &inc.hierarchy(),
            &["X", "P", "Q", "R", "D"],
            &[("X", "P"), ("X", "Q"), ("X", "R"), ("X", "D")],
            "repeat",
        );
        assert_matches_full_reclassification(&dict, &inc, "repeat");
    }
    eprintln!("repeated-add concept/index counts: {counts:?}");
    assert_eq!(
        counts,
        vec![initial; batches.len()],
        "equivalent structure grew the index"
    );
}

#[test]
fn elk_differential_for_an_incrementally_derived_clash() {
    // Unsatisfiability must appear incrementally too: A ⊓ B ⊑ ⊥ via owl:disjointWith, reached only
    // after the second membership axiom lands.
    let ttl = format!(
        "{PRE}
         :A owl:disjointWith :B .
         :Z rdfs:subClassOf :A .
         :Z rdfs:subClassOf :B ."
    );
    let (dict, all) = parse(&ttl);
    let sub = sub_class_of(&dict);
    let z_sub_b = [iri(&dict, "Z"), sub, iri(&dict, "B")];
    let start: Vec<[Id; 3]> = all.iter().copied().filter(|t| *t != z_sub_b).collect();

    let mut inc = IncrementalClassifier::new(&dict, &start);
    assert!(
        inc.hierarchy().unsatisfiable_classes().is_empty(),
        "Z ⊑ A alone is satisfiable"
    );

    let r = inc.apply_edits(&dict, &[z_sub_b], &[]);
    assert_eq!(r.disposition, EditDisposition::Incremental);
    assert!(
        inc.hierarchy()
            .unsatisfiable_classes()
            .contains(&iri(&dict, "Z")),
        "Z ⊑ A ⊓ B ⊑ ⊥ must be derived by the incremental fold"
    );
    assert_matches_full_reclassification(&dict, &inc, "clash");
}

// ---------------------------------------------------------------------------------------------
// 2. Disposition discipline: every non-monotone edit shape falls back, and SAYS it fell back.
// ---------------------------------------------------------------------------------------------

#[test]
fn re_adding_a_present_triple_is_a_no_op() {
    let ttl = format!("{PRE} :A rdfs:subClassOf :B . :B rdfs:subClassOf :C .");
    let (dict, all) = parse(&ttl);
    let mut inc = IncrementalClassifier::new(&dict, &all);
    let before = inc.triples().len();

    let r = inc.apply_edits(&dict, &[all[0]], &[]);
    assert_eq!(r.disposition, EditDisposition::NoOp);
    assert_eq!((r.added_triples, r.removed_triples), (0, 0));
    assert_eq!(r.added_axioms, 0, "a no-op must not duplicate the axiom");
    assert_eq!(inc.triples().len(), before, "the graph is unchanged");
    assert_matches_full_reclassification(&dict, &inc, "no-op");
}

#[test]
fn removing_an_absent_triple_is_a_no_op() {
    let ttl = format!("{PRE} :A rdfs:subClassOf :B . :C rdfs:subClassOf :D .");
    let (dict, all) = parse(&ttl);
    let absent = [iri(&dict, "A"), sub_class_of(&dict), iri(&dict, "D")];
    let start: Vec<[Id; 3]> = all.to_vec();
    let mut inc = IncrementalClassifier::new(&dict, &start);

    let r = inc.apply_edits(&dict, &[], &[absent]);
    assert_eq!(r.disposition, EditDisposition::NoOp);
    assert_eq!(r.removed_triples, 0);
    assert_matches_full_reclassification(&dict, &inc, "absent removal");
}

#[test]
fn removing_and_re_adding_the_same_triple_nets_to_a_no_op() {
    // "remove then add" leaves the triple present, so the NET effect is nothing — and in
    // particular it must not be reported as a retraction (which would force a needless rebuild).
    let ttl = format!("{PRE} :A rdfs:subClassOf :B . :B rdfs:subClassOf :C .");
    let (dict, all) = parse(&ttl);
    let mut inc = IncrementalClassifier::new(&dict, &all);

    let r = inc.apply_edits(&dict, &[all[0]], &[all[0]]);
    assert_eq!(r.disposition, EditDisposition::NoOp);
    assert_eq!(inc.triples().len(), all.len());
    assert_matches_full_reclassification(&dict, &inc, "net no-op");
}

#[test]
fn mutating_a_live_restriction_node_replaces_its_axioms() {
    // A second `owl:someValuesFrom` on a restriction node that is ALREADY in the graph changes what
    // the enclosing axiom means: folding it in as an addition would keep the old axiom.
    let ttl = format!(
        "{PRE}
         :A rdfs:subClassOf [ owl:onProperty :r ; owl:someValuesFrom :B ] .
         :B rdfs:subClassOf :C ."
    );
    let (dict, all) = parse(&ttl);
    let svf = vocab(&dict, "http://www.w3.org/2002/07/owl#someValuesFrom");
    let node = all.iter().find(|t| t[1] == svf).expect("restriction")[0];
    let mut inc = IncrementalClassifier::new(&dict, &all);

    let r = inc.apply_edits(&dict, &[[node, svf, iri(&dict, "C")]], &[]);
    assert_eq!(r.disposition, EditDisposition::Incremental);
    assert!(r.removed_axioms > 0, "the axiom's old reading is dropped");
    assert_matches_full_reclassification(&dict, &inc, "mutated node");
}

#[test]
fn giving_structure_to_an_object_only_node_replaces_its_axioms() {
    // The subtle one: `_:b` occurs ONLY as the object of `:A rdfs:subClassOf _:b`, so it currently
    // decodes as an opaque class atom. Adding `_:b owl:onProperty :r` turns that existing axiom
    // into a restriction — it CHANGES the axiom, so "not a subject yet" is not good enough and the
    // check must reject it on "not mentioned anywhere yet".
    let ttl = format!(
        "{PRE}
         :A rdfs:subClassOf _:b .
         :Q rdfs:subClassOf [ owl:onProperty :r ; owl:someValuesFrom :R ] ."
    );
    let (dict, all) = parse(&ttl);
    let sub = sub_class_of(&dict);
    let node = all
        .iter()
        .find(|t| t[0] == iri(&dict, "A") && t[1] == sub)
        .expect("A ⊑ _:b")[2];
    let on_prop = vocab(&dict, "http://www.w3.org/2002/07/owl#onProperty");
    let mut inc = IncrementalClassifier::new(&dict, &all);

    let r = inc.apply_edits(&dict, &[[node, on_prop, iri(&dict, "r")]], &[]);
    assert_eq!(r.disposition, EditDisposition::Incremental);
    assert!(
        r.removed_axioms > 0,
        "an object-only node is still a live node"
    );
    assert_matches_full_reclassification(&dict, &inc, "object-only node");
}

#[test]
fn an_rbox_axiom_falls_back() {
    // A role inclusion changes the role automaton EVERY existing link is closed under. Without
    // `rbox` it is not applied at all, so the edit changes nothing.
    for axiom in [
        "rdfs:subPropertyOf :alsoBrandNew",
        "owl:equivalentProperty :alsoBrandNew",
        "owl:propertyChainAxiom ( :r :alsoBrandNew )",
        "a owl:TransitiveProperty",
    ] {
        a_role_axiom_falls_back(axiom);
    }
}

fn a_role_axiom_falls_back(axiom: &str) {
    // The RBox triple is parsed WITH the fixture (so its vocabulary is interned in the dict, as the
    // API requires of any edit) and then held back out of the starting graph.
    let ttl = format!(
        "{PRE}
         :A rdfs:subClassOf [ owl:onProperty :r ; owl:someValuesFrom :B ] .
         :brandNewProp {axiom} ."
    );
    let (dict, all) = parse(&ttl);
    let new = iri(&dict, "brandNewProp");
    let rbox_triple = *all.iter().find(|t| t[0] == new).expect("the role axiom");
    let start: Vec<[Id; 3]> = all.iter().copied().filter(|t| *t != rbox_triple).collect();
    let mut inc = IncrementalClassifier::new(&dict, &start);

    let expected = if cfg!(feature = "rbox") {
        EditDisposition::Full(FullReason::RoleAxiom)
    } else {
        EditDisposition::Incremental
    };
    for (added, removed) in [(vec![rbox_triple], vec![]), (vec![], vec![rbox_triple])] {
        let r = inc.apply_edits(&dict, &added, &removed);
        assert_eq!(r.disposition, expected);
        assert_matches_full_reclassification(&dict, &inc, "rbox edit");
    }
}

#[cfg(feature = "rbox")]
#[test]
fn editing_the_list_of_a_property_chain_falls_back() {
    // r ∘ s ⊑ t derives A ⊑ D. The chain is cut without touching an RBox predicate: only a list
    // cell goes. A list cell of a class expression is an ordinary retraction.
    let (dict, all) = parse(&format!(
        "{PRE}
         :t owl:propertyChainAxiom ( :r :s ) .
         :A rdfs:subClassOf [ owl:onProperty :r ; owl:someValuesFrom :B ] .
         :B rdfs:subClassOf [ owl:onProperty :s ; owl:someValuesFrom :C ] .
         [ owl:onProperty :t ; owl:someValuesFrom :C ] rdfs:subClassOf :D .
         :E rdfs:subClassOf [ owl:intersectionOf ( :A :B ) ] ."
    ));
    let first = vocab(&dict, "http://www.w3.org/1999/02/22-rdf-syntax-ns#first");
    let cell = |member: &str| {
        let m = iri(&dict, member);
        *all.iter()
            .find(|t| t[1] == first && t[2] == m)
            .expect("list cell")
    };
    let (a, d) = (iri(&dict, "A"), iri(&dict, "D"));
    let mut inc = IncrementalClassifier::new(&dict, &all);
    assert!(inc.hierarchy().is_subclass_of(a, d));

    let r = inc.apply_edits(&dict, &[], &[cell("s")]);
    assert_eq!(r.disposition, EditDisposition::Full(FullReason::RoleAxiom));
    assert!(!inc.hierarchy().is_subclass_of(a, d));
    assert_matches_full_reclassification(&dict, &inc, "cut chain");

    let r = inc.apply_edits(&dict, &[], &[cell("A")]);
    assert_eq!(r.disposition, EditDisposition::Incremental);
    assert_matches_full_reclassification(&dict, &inc, "cut intersection");
}

#[test]
fn a_class_the_graph_no_longer_mentions_is_forgotten_until_it_returns() {
    // ⊤ ⊑ Top gives EVERY class of the graph a superclass, so a leftover class would show.
    let (dict, all) = parse(&format!(
        "{PRE} owl:Thing rdfs:subClassOf :Top . :A rdfs:subClassOf :B . :C rdfs:subClassOf :B ."
    ));
    let a = iri(&dict, "A");
    let edit: Vec<[Id; 3]> = all.iter().copied().filter(|t| t[0] == a).collect();
    let mut inc = IncrementalClassifier::new(&dict, &all);
    assert_eq!(inc.hierarchy().super_classes(a).len(), 2);
    for _ in 0..2 {
        assert!(inc
            .apply_edits(&dict, &[], &edit)
            .disposition
            .is_incremental());
        assert!(inc.hierarchy().super_classes(a).is_empty());
        assert_matches_full_reclassification(&dict, &inc, "A gone");
        assert!(inc
            .apply_edits(&dict, &edit, &[])
            .disposition
            .is_incremental());
        assert_eq!(inc.hierarchy().super_classes(a).len(), 2);
        assert_matches_full_reclassification(&dict, &inc, "A back");
    }
}

#[test]
fn a_replaced_ontology_does_not_leave_its_concepts_behind_forever() {
    // Each step replaces the whole graph by one over new classes. The index is rebuilt now and
    // then instead of keeping every class the classifier has ever seen.
    let (dict, all) = parse(&(0..4000).fold(PRE.to_string(), |ttl, i| {
        ttl + &format!(":A{i} rdfs:subClassOf :B{i} .\n")
    }));
    let mut steps = all.chunks(100);
    let mut last = steps.next().expect("a first step");
    let mut inc = IncrementalClassifier::new(&dict, last);
    let (mut compactions, mut peak) = (0, 0);
    for step in steps {
        let r = inc.apply_edits(&dict, step, last);
        compactions += usize::from(r.disposition == EditDisposition::Full(FullReason::Compaction));
        peak = peak.max(r.report.named_classes);
        last = step;
    }
    assert!(compactions > 0);
    assert!(peak < 2000, "{peak} concepts for a graph of 200 classes");
    assert_matches_full_reclassification(&dict, &inc, "after the last step");
}

#[test]
fn a_non_el_axiom_added_incrementally_is_counted_as_a_skip() {
    // Honest incompleteness must survive the fold: an `owl:unionOf` axiom added by an edit lands in
    // `skipped_axioms` exactly as a from-scratch extraction would count it, and derives nothing.
    let ttl = format!(
        "{PRE}
         :E rdfs:subClassOf :F .
         [ owl:unionOf ( :A :B ) ] rdfs:subClassOf :C ."
    );
    let (dict, all) = parse(&ttl);
    let union_of = vocab(&dict, "http://www.w3.org/2002/07/owl#unionOf");
    let node = all.iter().find(|t| t[1] == union_of).expect("unionOf")[0];
    let edit: Vec<[Id; 3]> = all
        .iter()
        .copied()
        .filter(|t| t[0] == node || t[2] == node)
        .collect();
    let start: Vec<[Id; 3]> = all.iter().copied().filter(|t| !edit.contains(t)).collect();

    let mut inc = IncrementalClassifier::new(&dict, &start);
    assert_eq!(inc.hierarchy().report().skipped_axioms, 0);

    let r = inc.apply_edits(&dict, &edit, &[]);
    assert_eq!(r.disposition, EditDisposition::Incremental);
    assert_eq!(
        r.report.skipped_axioms, 1,
        "the unionOf axiom must be counted as skipped, not misapplied"
    );
    assert!(
        !inc.hierarchy()
            .is_subclass_of(iri(&dict, "A"), iri(&dict, "C")),
        "a skipped axiom must fabricate no subsumption"
    );
    assert_matches_full_reclassification(&dict, &inc, "non-EL addition");
}

#[test]
fn edit_disposition_is_incremental_reports_only_the_fold() {
    assert!(EditDisposition::Incremental.is_incremental());
    assert!(!EditDisposition::NoOp.is_incremental());
    for reason in [
        FullReason::RoleAxiom,
        FullReason::ConcreteDomain,
        FullReason::Compaction,
    ] {
        assert!(
            !EditDisposition::Full(reason).is_incremental(),
            "{reason:?} is a full re-classification"
        );
    }
}

#[test]
fn triples_returns_the_live_graph() {
    let ttl = format!("{PRE} :A rdfs:subClassOf :B . :B rdfs:subClassOf :C . :C rdfs:subClassOf :D .");
    let (dict, all) = parse(&ttl);
    let sub = sub_class_of(&dict);
    let c_sub_d = [iri(&dict, "C"), sub, iri(&dict, "D")];
    let start: Vec<[Id; 3]> = all.iter().copied().filter(|t| *t != c_sub_d).collect();

    let mut inc = IncrementalClassifier::new(&dict, &start);
    assert_eq!(inc.triples().len(), start.len());
    assert!(!inc.triples().contains(&c_sub_d));

    inc.apply_edits(&dict, &[c_sub_d], &[]);
    assert!(inc.triples().contains(&c_sub_d), "the addition is live");
    assert_eq!(inc.triples().len(), start.len() + 1);

    inc.apply_edits(&dict, &[], &[c_sub_d]);
    assert!(!inc.triples().contains(&c_sub_d), "the retraction is live");
    assert_eq!(inc.triples().len(), start.len());
}

#[cfg(feature = "cdomain")]
#[test]
fn a_concrete_domain_graph_always_takes_the_full_path() {
    // The `cdomain` datatype concepts are minted by a whole-graph pre-pass whose node → concept map
    // the delta path cannot reconstruct, so such a graph is excluded from the fold OUTRIGHT — and
    // the fallback still has to produce the right answer.
    let ttl = format!(
        "{PRE}
         @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
         :Adult rdfs:subClassOf
           [ owl:onProperty :age ;
             owl:someValuesFrom
               [ owl:onDatatype xsd:integer ;
                 owl:withRestrictions ( [ xsd:minInclusive 18 ] ) ] ] .
         :G rdfs:subClassOf :H .
         :H rdfs:subClassOf :I ."
    );
    let (dict, all) = parse(&ttl);
    let sub = sub_class_of(&dict);
    let h_sub_i = [iri(&dict, "H"), sub, iri(&dict, "I")];
    let start: Vec<[Id; 3]> = all.iter().copied().filter(|t| *t != h_sub_i).collect();

    let mut inc = IncrementalClassifier::new(&dict, &start);
    let r = inc.apply_edits(&dict, &[h_sub_i], &[]);
    assert_eq!(
        r.disposition,
        EditDisposition::Full(FullReason::ConcreteDomain)
    );
    assert!(inc
        .hierarchy()
        .is_subclass_of(iri(&dict, "G"), iri(&dict, "I")));
    assert_matches_full_reclassification(&dict, &inc, "cdomain graph");
}

#[test]
fn a_new_self_restriction_reads_the_self_links_already_derived() {
    // `∃r.Self` is minted by the edit, but the links that put it into S(·) predate it: here
    // {a} ⊑ ∃r.{a}, so {a} ⊑ ∃r.Self ⊑ D and E ⊑ {a} ⊑ D.
    let mut cases = vec![(
        "[ owl:oneOf ( :a ) ] rdfs:subClassOf [ owl:onProperty :r ; owl:hasValue :a ] .
         :E rdfs:subClassOf [ owl:oneOf ( :a ) ] .",
        "[ owl:onProperty :r ; owl:hasSelf true ] rdfs:subClassOf :D .",
    )];
    // E ⊑ ∃r.Self and r ⊑ s give E ⊑ ∃s.Self ⊑ D.
    if cfg!(feature = "rbox") {
        cases.push((
            ":r rdfs:subPropertyOf :q . :q rdfs:subPropertyOf :s .
             :E rdfs:subClassOf [ owl:onProperty :r ; owl:hasSelf true ] .",
            "[ owl:onProperty :s ; owl:hasSelf true ] rdfs:subClassOf :D .",
        ));
    }
    for (base, edit) in cases {
        let (dict, all) = parse(&format!("{PRE}{base}{edit}"));
        let (start, added) = all.split_at(parse(&format!("{PRE}{base}")).1.len());
        let mut inc = IncrementalClassifier::new(&dict, start);
        let r = inc.apply_edits(&dict, added, &[]);
        assert!(r.disposition.is_incremental(), "{:?}", r.disposition);
        assert!(inc.hierarchy().is_subclass_of(iri(&dict, "E"), iri(&dict, "D")), "{base}");
        assert_matches_full_reclassification(&dict, &inc, base);
    }
}

// ---------------------------------------------------------------------------------------------
// 3. Randomized edit sequences: the fold has to survive orders no fixture author thought of.
// ---------------------------------------------------------------------------------------------

/// A deterministic 64-bit LCG — the crate has no `rand` dependency and a fixed seed keeps a failure
/// reproducible (the whole point of a differential stress test).
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 11
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

/// A TBox mixing every default-fragment shape (named inclusions, conjunctions, existentials on both
/// sides of ⊑, a nominal `hasValue`, a `hasSelf`, a disjointness clash, an equivalence, and a
/// non-EL `unionOf` skip) so a randomized edit stream exercises all of CR1–CR6 + CR-Self.
fn stress_tbox() -> String {
    format!(
        "{PRE}
         @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
         :A1 rdfs:subClassOf :A2 . :A2 rdfs:subClassOf :A3 . :A3 rdfs:subClassOf :A4 .
         :A4 rdfs:subClassOf :A5 . :A5 rdfs:subClassOf :A6 .
         :B1 rdfs:subClassOf [ owl:onProperty :r ; owl:someValuesFrom :A2 ] .
         [ owl:onProperty :r ; owl:someValuesFrom :A4 ] rdfs:subClassOf :B2 .
         :B2 rdfs:subClassOf [ owl:onProperty :s ; owl:someValuesFrom :B3 ] .
         [ owl:onProperty :s ; owl:someValuesFrom :B3 ] rdfs:subClassOf :B4 .
         :C1 rdfs:subClassOf [ owl:intersectionOf ( :A1 :B1 ) ] .
         [ owl:intersectionOf ( :A2 :B2 ) ] rdfs:subClassOf :C2 .
         :C3 owl:equivalentClass [ owl:intersectionOf ( :A3 :B3 ) ] .
         :D1 rdfs:subClassOf [ owl:onProperty :r ; owl:hasValue :ind ] .
         [ owl:onProperty :r ; owl:hasValue :ind ] rdfs:subClassOf :D2 .
         :E1 rdfs:subClassOf [ a owl:Restriction ; owl:onProperty :t ; owl:hasSelf \"true\"^^xsd:boolean ] .
         [ a owl:Restriction ; owl:onProperty :t ; owl:hasSelf \"true\"^^xsd:boolean ] rdfs:subClassOf :E2 .
         :F1 owl:disjointWith :F2 .
         :F3 rdfs:subClassOf :F1 . :F3 rdfs:subClassOf :F2 .
         [ owl:unionOf ( :A1 :B1 ) ] rdfs:subClassOf :G1 .
         :r rdfs:domain :A6 ; rdfs:range [ owl:onProperty :s ; owl:someValuesFrom :B1 ] .
         :s rdfs:range :A1 . :t rdfs:range :E3 ; a owl:FunctionalProperty .
         [ a owl:AllDisjointClasses ; owl:members ( :F1 :C1 :E1 ) ] ."
    )
}

/// Groups the graph into EDIT UNITS: a top-level class axiom (or a domain, a range, or the type of
/// a property or of an `owl:AllDisjointClasses` node) plus, transitively, every triple whose
/// subject is a bnode only that axiom reaches. Editing whole units is what a real ontology editor
/// does (you add or delete an axiom, not half a restriction). The triple-at-a-time streams split
/// units across edits.
fn edit_units(dict: &Dict, triples: &[[Id; 3]]) -> Vec<Vec<[Id; 3]>> {
    let sub = sub_class_of(dict);
    let equiv = vocab(dict, "http://www.w3.org/2002/07/owl#equivalentClass");
    let disjoint = vocab(dict, "http://www.w3.org/2002/07/owl#disjointWith");
    let domain = vocab(dict, "http://www.w3.org/2000/01/rdf-schema#domain");
    let range = vocab(dict, "http://www.w3.org/2000/01/rdf-schema#range");
    let ty = vocab(dict, "http://www.w3.org/1999/02/22-rdf-syntax-ns#type");
    let transitive = vocab(dict, "http://www.w3.org/2002/07/owl#TransitiveProperty");
    let is_axiom = |[_, p, o]: [Id; 3]| {
        [sub, equiv, disjoint, domain, range].contains(&p) || (p == ty && o != transitive)
    };

    // Anonymous (blank-node) structure is owned by the axiom that references it.
    let anon = |id: Id| {
        !sparq_core::dict::is_inline(id)
            && matches!(
                dict.term_parts(id),
                sparq_core::dict::TermParts::Blank(_)
            )
    };
    let mut units = Vec::new();
    for &t in triples {
        if !is_axiom(t) {
            continue;
        }
        let mut unit = vec![t];
        let mut frontier: Vec<Id> = [t[0], t[2]].into_iter().filter(|&i| anon(i)).collect();
        let mut seen: std::collections::HashSet<Id> = frontier.iter().copied().collect();
        while let Some(node) = frontier.pop() {
            for &u in triples {
                if u[0] != node || is_axiom(u) {
                    continue;
                }
                unit.push(u);
                if anon(u[2]) && seen.insert(u[2]) {
                    frontier.push(u[2]);
                }
            }
        }
        units.push(unit);
    }
    units
}

#[test]
fn randomized_addition_streams_match_full_reclassification() {
    let (dict, all) = parse(&stress_tbox());
    let units = edit_units(&dict, &all);
    assert!(units.len() >= 15, "the stress TBox must have real breadth");

    for seed in 0..12u64 {
        let mut order: Vec<usize> = (0..units.len()).collect();
        let mut rng = Lcg(0x5eed_0000 + seed);
        for i in (1..order.len()).rev() {
            order.swap(i, rng.below(i + 1));
        }

        let mut inc = IncrementalClassifier::new(&dict, &[]);
        let mut folds = 0usize;
        for (step, &u) in order.iter().enumerate() {
            let r = inc.apply_edits(&dict, &units[u], &[]);
            if r.disposition.is_incremental() {
                folds += 1;
            }
            assert_whole_unit_edit_is_incremental(&r);
            assert_matches_full_reclassification(&dict, &inc, &format!("seed {seed} step {step}"));
        }
        // The whole graph must have been rebuilt by the stream, and the stream must actually have
        // EXERCISED the fold (otherwise this test would silently only cover the fallback).
        assert_eq!(inc.triples().len(), all.len(), "seed {seed}: every unit applied");
        assert!(folds > 0, "seed {seed}: the incremental path was never taken");
    }
}

/// Adding or retracting whole class axioms is either a genuine no-op (a unit whose triples another
/// unit already carried) or incremental — never a full re-classification.
fn assert_whole_unit_edit_is_incremental(r: &sparq_reason_el::IncrementalReport) {
    assert!(
        matches!(
            r.disposition,
            EditDisposition::Incremental | EditDisposition::NoOp
        ),
        "a class-axiom edit must be incremental or a no-op, got {:?}",
        r.disposition
    );
}

#[test]
fn randomized_add_and_retract_streams_match_full_reclassification() {
    // Mixed streams: each step either adds a missing unit or retracts a present one, all of it on
    // the live saturation.
    let (dict, all) = parse(&stress_tbox());
    let units = edit_units(&dict, &all);

    for seed in 0..8u64 {
        let mut rng = Lcg(0xdead_0000 + seed);
        let mut inc = IncrementalClassifier::new(&dict, &all);
        let mut applied: Vec<bool> = vec![true; units.len()];
        for step in 0..24 {
            let u = rng.below(units.len());
            let r = if applied[u] {
                applied[u] = false;
                inc.apply_edits(&dict, &[], &units[u])
            } else {
                applied[u] = true;
                inc.apply_edits(&dict, &units[u], &[])
            };
            assert_whole_unit_edit_is_incremental(&r);
            assert_matches_full_reclassification(&dict, &inc, &format!("seed {seed} step {step}"));
        }
    }
}

#[test]
fn randomized_triple_at_a_time_streams_match_full_reclassification() {
    // The form of obligation 2 that does not depend on the author guessing the right edit
    // granularity: add, then remove, ONE triple at a time in random order, which routinely splits a
    // class expression across edits and so changes what existing axioms mean.
    let (dict, all) = parse(&stress_tbox());

    for seed in 0..10u64 {
        let mut order: Vec<usize> = (0..all.len()).collect();
        let mut rng = Lcg(0xfeed_0000 + seed);
        for i in (1..order.len()).rev() {
            order.swap(i, rng.below(i + 1));
        }

        let mut inc = IncrementalClassifier::new(&dict, &[]);
        for (step, &t) in order.iter().enumerate() {
            inc.apply_edits(&dict, &[all[t]], &[]);
            assert_matches_full_reclassification(
                &dict,
                &inc,
                &format!("triple stream seed {seed} step {step}"),
            );
        }
        assert_eq!(inc.triples().len(), all.len(), "seed {seed}: whole graph rebuilt");
        for (step, &t) in order.iter().rev().enumerate() {
            inc.apply_edits(&dict, &[], &[all[t]]);
            assert_matches_full_reclassification(
                &dict,
                &inc,
                &format!("triple removal seed {seed} step {step}"),
            );
        }
        assert!(inc.triples().is_empty());
    }
}

/// A random class expression over six classes, two roles and two individuals, as Turtle.
fn random_class(rng: &mut Lcg, depth: usize) -> String {
    let role = ["r", "s"][rng.below(2)];
    let ind = ["a", "b"][rng.below(2)];
    match rng.below(if depth == 0 { 7 } else { 14 }) {
        0..=4 => format!(":C{}", rng.below(6)),
        5 => format!("[ owl:oneOf ( :{ind} ) ]"),
        6 if rng.below(3) == 0 => ["owl:Thing", "owl:Nothing"][rng.below(2)].to_string(),
        6 => format!("[ owl:onProperty :{role} ; owl:hasSelf true ]"),
        7..=10 => {
            let filler = random_class(rng, depth - 1);
            format!("[ owl:onProperty :{role} ; owl:someValuesFrom {filler} ]")
        }
        11 => format!("[ owl:onProperty :{role} ; owl:hasValue :{ind} ]"),
        _ => {
            let (a, b) = (random_class(rng, depth - 1), random_class(rng, depth - 1));
            format!("[ owl:intersectionOf ( {a} {b} ) ]")
        }
    }
}

#[test]
fn dropping_the_last_self_restriction_undoes_what_it_let_through() {
    // ∃r.Self gives :X a self-link that no rule draws once nothing mentions ∃r.Self.
    let (dict, all) = parse(&format!(
        "{PRE} :N owl:equivalentClass [ owl:oneOf ( :a ) ] .
         :N rdfs:subClassOf [ owl:onProperty :r ; owl:hasValue :a ] .
         :X rdfs:subClassOf :N .
         [ owl:onProperty :r ; owl:someValuesFrom :X ] rdfs:subClassOf :D .
         :P rdfs:subClassOf [ owl:onProperty :r ; owl:hasSelf true ] ."
    ));
    let p = iri(&dict, "P");
    let edit: Vec<_> = all.iter().copied().filter(|t| t[0] == p).collect();
    let mut inc = IncrementalClassifier::new(&dict, &all);
    let r = inc.apply_edits(&dict, &[], &edit);
    assert!(r.disposition.is_incremental());
    assert_matches_full_reclassification(&dict, &inc, "retracted");
    inc.apply_edits(&dict, &edit, &[]);
    assert_matches_full_reclassification(&dict, &inc, "returned");
}

#[test]
fn completing_and_breaking_a_list_applies_and_drops_its_axiom() {
    // A list that owns an intersection and one that owns a property chain, both cut before the last
    // rdf:rest. Each edit makes both lists well-formed or malformed again.
    let (dict, all) = parse(&format!(
        "{PRE} @prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .
         _:e owl:intersectionOf _:l ; rdfs:subClassOf :D .
         _:l rdf:first :A ; rdf:rest _:m . _:m rdf:first :B , :Z ; rdf:rest rdf:nil .
         :X rdfs:subClassOf :A , :B .
         :t owl:propertyChainAxiom _:c .
         _:c rdf:first :r ; rdf:rest _:d . _:d rdf:first :s , :Z ; rdf:rest rdf:nil .
         :Y rdfs:subClassOf [ owl:onProperty :r ; owl:someValuesFrom :X ] .
         :X rdfs:subClassOf [ owl:onProperty :s ; owl:someValuesFrom :A ] .
         [ owl:onProperty :t ; owl:someValuesFrom :A ] rdfs:subClassOf :F ."
    ));
    let rdf = |name: &str| {
        vocab(
            &dict,
            &format!("http://www.w3.org/1999/02/22-rdf-syntax-ns#{name}"),
        )
    };
    let having = |p: Id, o: Id| -> Vec<[Id; 3]> {
        all.iter()
            .copied()
            .filter(|t| t[1] == p && t[2] == o)
            .collect()
    };
    let ends = having(rdf("rest"), rdf("nil"));
    let second_firsts = having(rdf("first"), iri(&dict, "Z"));
    assert_eq!((ends.len(), second_firsts.len()), (2, 2));
    let start: Vec<[Id; 3]> = all
        .iter()
        .copied()
        .filter(|t| !ends.contains(t) && !second_firsts.contains(t))
        .collect();

    let mut inc = IncrementalClassifier::new(&dict, &start);
    let check = |inc: &IncrementalClassifier, intact: bool, ctx: &str| {
        let h = inc.hierarchy();
        let below = |a, b| h.is_subclass_of(iri(&dict, a), iri(&dict, b));
        assert_eq!(below("X", "D"), intact, "{ctx}");
        assert_eq!(below("Y", "F"), intact && cfg!(feature = "rbox"), "{ctx}");
        assert_matches_full_reclassification(&dict, inc, ctx);
    };
    check(&inc, false, "cut");
    // An unrelated repair keeps counting the malformed lists.
    let told = [iri(&dict, "X"), sub_class_of(&dict), iri(&dict, "B")];
    for (added, removed) in [(&[][..], &[told][..]), (&[told], &[])] {
        assert!(inc
            .apply_edits(&dict, added, removed)
            .disposition
            .is_incremental());
        check(&inc, false, "unrelated edit");
    }
    inc.apply_edits(&dict, &ends, &[]);
    check(&inc, true, "completed");
    inc.apply_edits(&dict, &second_firsts, &[]);
    check(&inc, false, "second rdf:first added");
    inc.apply_edits(&dict, &[], &second_firsts);
    check(&inc, true, "second rdf:first retracted");
    inc.apply_edits(&dict, &[], &ends);
    check(&inc, false, "cut again");
}

#[test]
fn random_tboxes_survive_every_order_of_retraction() {
    // Small dense TBoxes, so that nominal merges, self-loops, clashes and (under `rbox`) composed
    // links feed each other. Axioms are retracted one or two at a time, some of them return.
    let mut derived_lost = 0;
    for seed in 0..400u64 {
        let mut rng = Lcg(0x4116_0000 + seed);
        let mut ttl = format!(
            "{PRE} :r rdfs:subPropertyOf :s . :s a owl:TransitiveProperty .
             :r owl:propertyChainAxiom ( :s :r :s ) .\n"
        );
        for _ in 0..rng.below(4) {
            let (class, p) = (random_class(&mut rng, 1), ["r", "s"][rng.below(2)]);
            ttl += &match rng.below(8) {
                0..=2 => format!(":{p} rdfs:domain {class} .\n"),
                3 | 4 => format!(":{p} rdfs:range {class} .\n"),
                5 => format!("[ a owl:AllDisjointClasses ; owl:members ( {class} :C1 :C2 ) ] .\n"),
                6 => format!(":{p} a owl:ReflexiveProperty .\n"),
                _ => format!(":t a owl:FunctionalProperty . {class} rdfs:subClassOf [ owl:onProperty :t ; owl:someValuesFrom :C0 ] .\n"),
            };
        }
        for _ in 0..12 {
            let (a, b) = (random_class(&mut rng, 2), random_class(&mut rng, 2));
            let p = match rng.below(12) {
                0 => "owl:disjointWith",
                1 | 2 => "owl:equivalentClass",
                _ => "rdfs:subClassOf",
            };
            ttl += &format!("{a} {p} {b} .\n");
        }
        let (dict, all) = parse(&ttl);
        let units = edit_units(&dict, &all);
        let mut inc = IncrementalClassifier::new(&dict, &all);
        let mut present: Vec<usize> = (0..units.len()).collect();
        let mut gone: Vec<usize> = Vec::new();
        for step in 0.. {
            if present.is_empty() {
                break;
            }
            let mut removed = Vec::new();
            for _ in 0..(1 + rng.below(2)).min(present.len()) {
                removed.push(present.swap_remove(rng.below(present.len())));
            }
            let returned = if !gone.is_empty() && rng.below(3) == 0 {
                vec![gone.swap_remove(rng.below(gone.len()))]
            } else {
                vec![]
            };
            let triples = |us: &[usize]| -> Vec<[Id; 3]> {
                us.iter().flat_map(|&u| units[u].iter().copied()).collect()
            };
            // Two units can share a triple; what stays must not be removed.
            let kept = triples(&present);
            let mut drop = triples(&removed);
            drop.retain(|t| !kept.contains(t));
            let r = inc.apply_edits(&dict, &triples(&returned), &drop);
            assert_whole_unit_edit_is_incremental(&r);
            assert_matches_full_reclassification(
                &dict,
                &inc,
                &format!("seed {seed} step {step} of\n{ttl}"),
            );
            derived_lost += r.reset_concepts;
            present.extend(returned);
            gone.extend(removed);
        }
    }
    assert!(
        derived_lost > 0,
        "no retraction ever reached a derived subsumption"
    );
}

#[test]
fn edit_report_tracks_clashes_even_on_no_op() {
    let (dict, all) = parse(&format!(
        "{PRE} :A rdfs:subClassOf owl:Nothing . owl:Thing rdfs:subClassOf :A ."
    ));
    let mut inc = IncrementalClassifier::new(&dict, &all[..1]);
    for (added, removed) in [
        (&[][..], &[][..]),
        (&all[1..], &[]),
        (&[], &all[1..]),
        (&[], &all),
    ] {
        let edit = inc.apply_edits(&dict, added, removed);
        assert_eq!(edit.report, inc.hierarchy().report());
    }
}

#[test]
fn initial_triples_keep_first_occurrences_only() {
    let (dict, all) = parse(&format!(
        "{PRE} :A rdfs:subClassOf :B . :B rdfs:subClassOf :C ."
    ));
    let mut inc = IncrementalClassifier::new(&dict, &[all[1], all[0], all[1]]);
    assert_eq!(inc.triples(), &[all[1], all[0]]);
    let edit = inc.apply_edits(&dict, &[], &[all[1], all[1]]);
    assert_eq!(edit.removed_triples, 1);
    assert_eq!(inc.triples(), &all[..1]);
}
