//! Labels that RDFC-1.0 prescribes in places the W3C suite does not reach: a quad that
//! names one blank node twice, and more than ten blank nodes issued in one go.
//!
//! `fixtures/rdf-canonize-5.0.0.txt` holds random datasets and what the JavaScript package
//! `rdf-canonize` 5.0.0 makes of them (`canonize(quads, {algorithm: 'RDFC-1.0'})`), as
//! `input`, a line `==`, `output`, a line `%%`. The last fourteen consist of two or three
//! copies of one component, so that only Hash N-Degree Quads tells most nodes apart, also
//! by their place as a graph name.

use sha2::{Digest, Sha256};
use sparq_canon::{
    canonicalize_nquads, canonicalize_quads, canonicalize_quads_appendix_a_with, parse_nquads,
};

/// The canonical form of `input`, the same through every entry point.
fn canonical(input: &str) -> String {
    let quads = parse_nquads(input).unwrap();
    let canonical = canonicalize_quads(&quads).unwrap();
    assert_eq!(canonicalize_nquads(input).unwrap(), canonical);
    assert_eq!(
        canonicalize_quads_appendix_a_with::<Sha256>(&quads, None).unwrap(),
        canonical
    );
    #[cfg(feature = "rdf12-triple-terms")]
    assert_eq!(sparq_canon::canonicalize_rdf12(&quads).unwrap(), canonical);
    canonical
}

#[test]
fn labels_agree_with_rdf_canonize() {
    let fixture = include_str!("fixtures/rdf-canonize-5.0.0.txt");
    let mut datasets = 0;
    for dataset in fixture.split_terminator("%%\n") {
        let (input, expected) = dataset.split_once("==\n").unwrap();
        assert_eq!(canonical(input), expected, "input:\n{input}");
        datasets += 1;
    }
    assert_eq!(datasets, 54);
}

/// 4.4.3 (2.1) puts a quad into the map once for each blank node in it, so the hash of
/// 4.6.3 covers one line, also when the node is both the subject and the object.
#[test]
fn a_quad_counts_once_for_a_blank_node_that_it_names_twice() {
    let hash = |line: &str| Sha256::digest(format!("{line} .\n"));
    for (input, twice, once, canonical_twice, canonical_once) in [
        (
            "_:x <http://ex/p> _:x _:y .\n",
            "_:a <http://ex/p> _:a _:z",
            "_:z <http://ex/p> _:z _:a",
            "_:c14n0 <http://ex/p> _:c14n0 _:c14n1 .\n",
            "_:c14n1 <http://ex/p> _:c14n1 _:c14n0 .\n",
        ),
        (
            "_:x <http://ex/p> _:y _:x .\n",
            "_:a <http://ex/p> _:z _:a",
            "_:z <http://ex/p> _:a _:z",
            "_:c14n0 <http://ex/p> _:c14n1 _:c14n0 .\n",
            "_:c14n1 <http://ex/p> _:c14n0 _:c14n1 .\n",
        ),
        (
            "_:y <http://ex/p> _:x _:x .\n",
            "_:z <http://ex/p> _:a _:a",
            "_:a <http://ex/p> _:z _:z",
            "_:c14n1 <http://ex/p> _:c14n0 _:c14n0 .\n",
            "_:c14n0 <http://ex/p> _:c14n1 _:c14n1 .\n",
        ),
    ] {
        let expected = if hash(twice) < hash(once) {
            canonical_twice
        } else {
            canonical_once
        };
        assert_eq!(canonical(input), expected);
    }
}

/// 4.4.3 (5.3.1) issues canonical identifiers in the order of the temporary ones, in which
/// `b10` follows `b9`. Along a ring that order is the order of the nodes.
#[test]
fn a_ring_is_numbered_along_its_edges() {
    for nodes in [9, 10, 11, 12, 13] {
        let ring = |label: &str| {
            let mut lines: Vec<String> = (0..nodes)
                .map(|i| {
                    let next = (i + 1) % nodes;
                    format!("_:{label}{i} <http://ex/p> _:{label}{next} .\n")
                })
                .collect();
            lines.sort();
            lines.concat()
        };
        assert_eq!(canonical(&ring("x")), ring("c14n"), "{nodes} nodes");
    }
}

#[test]
fn a_repeated_quad_changes_nothing() {
    let once = "_:x <http://ex/p> _:y .\n_:z <http://ex/q> \"v\" .\n";
    let twice = format!("{once}{once}_:z <http://ex/q> \"v\" .\n");
    assert_eq!(canonical(&twice), canonical(once));
}

/// The two characters that the older entry points write as they are.
#[cfg(feature = "rdf12-triple-terms")]
#[test]
fn the_rdf12_profile_escapes_like_appendix_a() {
    let quads = parse_nquads("_:x <http://ex/p> \"\\uFFFE\\u0001\\uFFFF\" .\n").unwrap();
    let escaped = "_:c14n0 <http://ex/p> \"\\uFFFE\\u0001\\uFFFF\" .\n";
    assert_eq!(sparq_canon::canonicalize_rdf12(&quads).unwrap(), escaped);
    assert_eq!(
        canonicalize_quads_appendix_a_with::<Sha256>(&quads, None).unwrap(),
        escaped
    );
    assert_eq!(
        canonicalize_quads(&quads).unwrap(),
        "_:c14n0 <http://ex/p> \"\u{FFFE}\\u0001\u{FFFF}\" .\n"
    );
}
