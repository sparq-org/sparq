// Native resource/identity regressions; these are not guest proof evidence.
use oxrdf::{BlankNode, GraphName, NamedNode, Quad, Term};
use sha2::Sha256;
use sparq_canon::{
    canonicalize_nquads_bounded, canonicalize_quads_bounded_with, issue_quads_bounded_ordered_with,
    issue_quads_bounded_with, CanonError, CanonicalizationLimits,
};

fn limits() -> CanonicalizationLimits {
    CanonicalizationLimits {
        max_quads: 64,
        max_input_bytes: 16_384,
        max_output_bytes: 20_480,
        max_hndq_calls: 128,
        max_permutation_steps: 20_000,
    }
}

fn edge(from: &str, predicate: &str, to: &str) -> Quad {
    Quad::new(
        BlankNode::new(from).unwrap(),
        NamedNode::new(format!("http://ex/{predicate}")).unwrap(),
        BlankNode::new(to).unwrap(),
        GraphName::DefaultGraph,
    )
}

#[test]
fn bounded_nquads_counts_parser_results_before_reading_the_suffix() {
    let cap = CanonicalizationLimits {
        max_quads: 1,
        ..limits()
    };
    let line = "<urn:s> <urn:p> <urn:o> .\n";
    let malformed = "not a quad";
    assert_eq!(canonicalize_nquads_bounded(line, &cap).unwrap(), line);
    assert!(matches!(
        canonicalize_nquads_bounded(malformed, &cap),
        Err(CanonError::Bridge(_))
    ));
    let oversized = format!("{line}{line}{malformed}");
    assert!(matches!(
        canonicalize_nquads_bounded(&oversized, &cap),
        Err(CanonError::Canonicalization(message)) if message == "canonical input quad capacity"
    ));
}

#[test]
fn bounded_nquads_sorts_appendix_a_lines() {
    let input = concat!(
        "<urn:s> <urn:p> \"a\" .\n",
        "<urn:s> <urn:p> \"\u{FFFE}\"^^<urn:datatype> <urn:graph> .\n",
        "<urn:s> <urn:p> \"\u{FFFF}\"@en .\n",
    );
    let expected = include_str!("fixtures/appendix-a-literals.nq");
    assert_eq!(
        canonicalize_nquads_bounded(input, &limits()).unwrap(),
        expected
    );
    let quads = sparq_canon::parse_nquads(input).unwrap();
    for cap in [Some(&limits()), None] {
        assert_eq!(
            sparq_canon::canonicalize_quads_appendix_a_with::<sha2::Sha384>(&quads, cap).unwrap(),
            expected
        );
    }
    let cap = CanonicalizationLimits {
        max_quads: 1,
        ..limits()
    };
    assert!(sparq_canon::canonicalize_quads_appendix_a_with::<Sha256>(&quads, Some(&cap)).is_err());
    assert_eq!(
        canonicalize_quads_bounded_with::<Sha256>(&quads, &limits()).unwrap(),
        input
    );
    assert_eq!(sparq_canon::canonicalize_nquads(input).unwrap(), input);
}

#[test]
fn bounded_canonicalization_and_issuer_match_standard_output_under_relabeling() {
    let graph = vec![edge("a", "p", "b"), edge("b", "p", "a")];
    let renamed = vec![edge("second", "p", "first"), edge("first", "p", "second")];
    let expected = sparq_canon::canonicalize_quads_with::<Sha256>(&graph).unwrap();
    for input in [graph, renamed] {
        assert_eq!(
            canonicalize_quads_bounded_with::<Sha256>(&input, &limits()).unwrap(),
            expected
        );
        assert_eq!(
            issue_quads_bounded_with::<Sha256>(&input, &limits()).unwrap(),
            sparq_canon::issue_quads_with::<Sha256>(&input).unwrap()
        );
        assert_eq!(
            issue_quads_bounded_ordered_with::<Sha256>(&input, &limits()).unwrap(),
            sparq_canon::issue_quads_with::<Sha256>(&input)
                .unwrap()
                .into_iter()
                .collect()
        );
    }
}

#[test]
fn each_capacity_rejects_and_hndq_limit_reaches_the_library() {
    let graph = vec![edge("a", "p", "b"), edge("b", "p", "a")];
    for (field, expected) in [
        (0, "input quad capacity"),
        (1, "input byte capacity"),
        (2, "output capacity"),
        (3, "permutation capacity"),
    ] {
        let mut cap = limits();
        match field {
            0 => cap.max_quads = 1,
            1 => cap.max_input_bytes = 1,
            2 => cap.max_output_bytes = 1,
            _ => cap.max_permutation_steps = 1,
        }
        assert!(canonicalize_quads_bounded_with::<Sha256>(&graph, &cap)
            .unwrap_err()
            .to_string()
            .contains(expected));
        assert!(issue_quads_bounded_with::<Sha256>(&graph, &cap).is_err());
        assert!(issue_quads_bounded_ordered_with::<Sha256>(&graph, &cap).is_err());
    }
    let mut cap = limits();
    cap.max_hndq_calls = 0;
    let error = canonicalize_quads_bounded_with::<Sha256>(&graph, &cap).unwrap_err();
    assert!(error.to_string().contains("Hash N-degree Quads"), "{error}");
}

#[test]
fn high_degree_with_unique_first_degree_hashes_needs_no_permutations() {
    let graph: Vec<_> = (0..30).map(|i| edge("a", &format!("p{i}"), "b")).collect();
    let mut cap = limits();
    cap.max_hndq_calls = 0;
    cap.max_permutation_steps = 0;
    assert_eq!(
        canonicalize_quads_bounded_with::<Sha256>(&graph, &cap).unwrap(),
        sparq_canon::canonicalize_quads_with::<Sha256>(&graph).unwrap()
    );
    assert_eq!(
        issue_quads_bounded_with::<Sha256>(&graph, &cap).unwrap(),
        sparq_canon::issue_quads_with::<Sha256>(&graph).unwrap()
    );
    assert_eq!(
        issue_quads_bounded_ordered_with::<Sha256>(&graph, &cap).unwrap(),
        sparq_canon::issue_quads_with::<Sha256>(&graph)
            .unwrap()
            .into_iter()
            .collect()
    );
}

#[test]
fn permutation_budget_is_shared_across_calls_and_counts_skipped_candidates() {
    let graph: Vec<_> = (0..5)
        .flat_map(|a| {
            (0..5)
                .filter(move |b| a != *b)
                .map(move |b| edge(&format!("n{a}"), "p", &format!("n{b}")))
        })
        .collect();
    let mut cap = limits();
    cap.max_hndq_calls = usize::MAX;
    cap.max_permutation_steps = 8;
    for result in [
        canonicalize_quads_bounded_with::<Sha256>(&graph, &cap).map(|_| ()),
        issue_quads_bounded_with::<Sha256>(&graph, &cap).map(|_| ()),
        sparq_canon::issue_quads_appendix_a_bounded_with::<Sha256>(&graph, &cap).map(|_| ()),
        issue_quads_bounded_ordered_with::<Sha256>(&graph, &cap).map(|_| ()),
    ] {
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("permutation capacity"));
    }
    cap.max_permutation_steps = 20_000;
    assert_eq!(
        canonicalize_quads_bounded_with::<Sha256>(&graph, &cap).unwrap(),
        sparq_canon::canonicalize_quads_with::<Sha256>(&graph).unwrap()
    );
    let labels = issue_quads_bounded_ordered_with::<Sha256>(&graph, &cap).unwrap();
    assert_eq!(
        labels.keys().cloned().collect::<Vec<_>>(),
        ["n0", "n1", "n2", "n3", "n4"]
    );
    // Every bijection gives the same canonical form for this complete graph.
    let mut issued: Vec<_> = labels.values().cloned().collect();
    issued.sort();
    assert_eq!(issued, ["c14n0", "c14n1", "c14n2", "c14n3", "c14n4"]);
}

#[test]
fn repeated_related_occurrences_are_counted_before_permutations() {
    let repeated: Vec<_> = (0..8).map(|i| edge("a", &format!("p{i}"), "b")).collect();
    let repeated_positions: Vec<_> = (0..4)
        .map(|i| {
            Quad::new(
                BlankNode::new("a").unwrap(),
                NamedNode::new(format!("http://ex/p{i}")).unwrap(),
                BlankNode::new("a").unwrap(),
                BlankNode::new("b").unwrap(),
            )
        })
        .collect();
    let mut many = limits();
    many.max_hndq_calls = usize::MAX;
    let high_degree: Vec<_> = (0..30).map(|i| edge("a", &format!("p{i}"), "b")).collect();
    let mut large = many;
    large.max_hndq_calls = 1;
    large.max_permutation_steps = usize::MAX;
    // Repeated positions affect input/output accounting, while the work budget
    // counts candidates actually visited after first-degree hashing.
    for (graph, cap) in [
        (repeated, limits()),
        (repeated_positions, limits()),
        (vec![edge("a", "p", "b")], many),
        (high_degree, large),
    ] {
        assert_eq!(
            canonicalize_quads_bounded_with::<Sha256>(&graph, &cap).unwrap(),
            sparq_canon::canonicalize_quads_with::<Sha256>(&graph).unwrap()
        );
        let labels = sparq_canon::issue_quads_with::<Sha256>(&graph).unwrap();
        assert_eq!(
            issue_quads_bounded_with::<Sha256>(&graph, &cap).unwrap(),
            labels
        );
        assert_eq!(
            issue_quads_bounded_ordered_with::<Sha256>(&graph, &cap).unwrap(),
            labels.into_iter().collect()
        );
    }
}

#[test]
fn input_and_output_bounds_apply_without_any_blank_nodes() {
    let graph = vec![Quad::new(
        NamedNode::new("http://ex/s").unwrap(),
        NamedNode::new("http://ex/p").unwrap(),
        Term::Literal(oxrdf::Literal::new_simple_literal("x".repeat(200))),
        GraphName::DefaultGraph,
    )];
    let mut cap = limits();
    cap.max_input_bytes = 100;
    assert!(canonicalize_quads_bounded_with::<Sha256>(&graph, &cap).is_err());
    cap.max_input_bytes = 1000;
    cap.max_output_bytes = 100;
    assert!(canonicalize_quads_bounded_with::<Sha256>(&graph, &cap).is_err());
    cap.max_output_bytes = 1000;
    cap.max_hndq_calls = 0;
    cap.max_permutation_steps = 0;
    assert!(canonicalize_quads_bounded_with::<Sha256>(&graph, &cap).is_ok());
}

#[path = "../../../zk/sparql-evaluator/methods/guest-canon/src/profile.rs"]
mod guest_canon_profile;

#[test]
fn guest_profile_enforces_quad_capacity_before_rdfc() {
    let cap = guest_canon_profile::limits();
    for count in [64, 65] {
        let graph: Vec<_> = (0..count)
            .map(|i| {
                Quad::new(
                    NamedNode::new(format!("urn:s:{i}")).unwrap(),
                    NamedNode::new("urn:p").unwrap(),
                    NamedNode::new("urn:o").unwrap(),
                    GraphName::DefaultGraph,
                )
            })
            .collect();
        let canonical = canonicalize_quads_bounded_with::<Sha256>(&graph, &cap);
        let issued = issue_quads_bounded_ordered_with::<Sha256>(&graph, &cap);
        if count == 64 {
            assert!(canonical.is_ok(), "{canonical:?}");
            assert!(issued.is_ok(), "{issued:?}");
            assert_eq!(
                canonical.unwrap(),
                sparq_canon::canonicalize_quads_with::<Sha256>(&graph).unwrap()
            );
            assert!(issued.unwrap().is_empty());
        } else {
            for result in [canonical.map(|_| ()), issued.map(|_| ())] {
                assert!(
                    matches!(result, Err(error) if error.to_string().contains("input quad capacity"))
                );
            }
        }
    }
}

#[test]
fn guest_negative_fixture_rejects_before_rdfc() {
    let graph =
        sparq_canon::parse_nquads(include_str!("rdf-canon-testdata/rdfc10/test074-in.nq")).unwrap();
    let cap = guest_canon_profile::limits();
    for result in [
        canonicalize_quads_bounded_with::<Sha256>(&graph, &cap).map(|_| ()),
        issue_quads_bounded_with::<Sha256>(&graph, &cap).map(|_| ()),
        sparq_canon::issue_quads_appendix_a_bounded_with::<Sha256>(&graph, &cap).map(|_| ()),
        issue_quads_bounded_ordered_with::<Sha256>(&graph, &cap).map(|_| ()),
    ] {
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("input quad capacity"));
    }
}

#[test]
fn guest_profile_admits_the_largest_positive_fixture() {
    let graph =
        sparq_canon::parse_nquads(include_str!("rdf-canon-testdata/rdfc10/test060-in.nq")).unwrap();
    let cap = guest_canon_profile::limits();
    assert_eq!(
        canonicalize_quads_bounded_with::<Sha256>(&graph, &cap).unwrap(),
        include_str!("rdf-canon-testdata/rdfc10/test060-rdfc10.nq")
    );
    assert!(issue_quads_bounded_ordered_with::<Sha256>(&graph, &cap).is_ok());
}

#[test]
fn guest_negative_fixture_without_quad_cap_stops_at_the_work_budget() {
    let graph =
        sparq_canon::parse_nquads(include_str!("rdf-canon-testdata/rdfc10/test074-in.nq")).unwrap();
    let cap = CanonicalizationLimits {
        max_quads: 100_000,
        ..guest_canon_profile::limits()
    };
    assert!(graph.len() <= cap.max_quads);
    for result in [
        canonicalize_quads_bounded_with::<Sha256>(&graph, &cap).map(|_| ()),
        issue_quads_bounded_with::<Sha256>(&graph, &cap).map(|_| ()),
        sparq_canon::issue_quads_appendix_a_bounded_with::<Sha256>(&graph, &cap).map(|_| ()),
        issue_quads_bounded_ordered_with::<Sha256>(&graph, &cap).map(|_| ()),
    ] {
        let message = result.unwrap_err().to_string();
        assert!(
            message.contains("Hash N-degree Quads") || message.contains("permutation capacity"),
            "{message}"
        );
        assert!(!message.contains("input"), "{message}");
    }
}

#[test]
fn bounded_appendix_a_labels_preserve_signature_encoding() {
    let quads =
        sparq_canon::parse_nquads("_:x <urn:p> \"1\" .\n_:y <urn:p> \"\u{ffff}\" .\n").unwrap();
    let labels =
        sparq_canon::issue_quads_appendix_a_bounded_with::<Sha256>(&quads, &limits()).unwrap();
    assert_eq!(labels["x"], "c14n0");
    assert_eq!(labels["y"], "c14n1");
}

/// Each limit is the largest size that is accepted.
#[test]
fn a_dataset_may_be_as_large_as_the_limits() {
    let line = "<urn:s> <urn:p> <urn:o> .\n";
    let document = format!("{line}<urn:s> <urn:p> <urn:o> <urn:g> .\n");
    let quads = sparq_canon::parse_nquads(&document).unwrap();
    let exact = CanonicalizationLimits {
        max_quads: 2,
        max_input_bytes: document.len(),
        max_output_bytes: document.len(),
        max_hndq_calls: 0,
        max_permutation_steps: 0,
    };
    let results = |cap: &CanonicalizationLimits| {
        [
            canonicalize_nquads_bounded(&document, cap),
            canonicalize_quads_bounded_with::<Sha256>(&quads, cap),
        ]
        .map(|result| result.map_err(|error| error.to_string()))
    };
    assert_eq!(
        results(&exact),
        [Ok(document.clone()), Ok(document.clone())]
    );
    for (cap, message) in [
        (
            CanonicalizationLimits {
                max_quads: 1,
                ..exact
            },
            "input quad capacity",
        ),
        (
            CanonicalizationLimits {
                max_input_bytes: document.len() - 1,
                ..exact
            },
            "input byte capacity",
        ),
        (
            CanonicalizationLimits {
                max_output_bytes: document.len() - 1,
                ..exact
            },
            "output capacity",
        ),
    ] {
        for result in results(&cap) {
            assert!(
                result.as_ref().is_err_and(|error| error.contains(message)),
                "{result:?}"
            );
        }
    }

    // What the parser skips counts too.
    let padded = format!("{}{line}", "\n".repeat(document.len()));
    let error = canonicalize_nquads_bounded(&padded, &exact).unwrap_err();
    assert!(error.to_string().contains("input byte capacity"), "{error}");
}

/// The output limit has to leave room for a canonical label at each place where a blank node
/// stands: subject, object and graph name.
#[test]
fn every_blank_node_needs_room_for_its_label() {
    let document = "_:a <urn:p> _:b _:c .\n_:a <urn:q> _:b .\n";
    let quads = sparq_canon::parse_nquads(document).unwrap();
    let mut cap = limits();
    cap.max_output_bytes = document.len() + 5 * "c14n0".len();
    assert_eq!(
        issue_quads_bounded_with::<Sha256>(&quads, &cap)
            .unwrap()
            .len(),
        3
    );
    cap.max_output_bytes -= 1;
    let error = issue_quads_bounded_with::<Sha256>(&quads, &cap).unwrap_err();
    assert!(error.to_string().contains("output capacity"), "{error}");
}

/// Two nodes that point at each other: each one leads to the other, which makes four calls.
/// In a call, the other node is related in two ways, each with one order.
#[test]
fn the_work_limits_are_the_work_of_a_ring_of_two() {
    let graph = [edge("a", "p", "b"), edge("b", "p", "a")];
    let accepted = |calls, permutations| {
        let cap = CanonicalizationLimits {
            max_hndq_calls: calls,
            max_permutation_steps: permutations,
            ..limits()
        };
        canonicalize_quads_bounded_with::<Sha256>(&graph, &cap).is_ok()
    };
    assert!(accepted(4, 8));
    assert!(!accepted(3, 8));
    assert!(!accepted(4, 7));
}
