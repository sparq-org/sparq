//! sq-bif.9: focused isolated cases for `sparq-canon`'s PUBLIC API.
//!
//! The manifest-driven `tests/rdf_canon_suite.rs` already drives the FULL 86-entry W3C
//! RDFC-1.0 suite (eval + issued-id map + negative poison-graph), so this crate's test
//! BREADTH is strong. This file adds the two pin-point cases the bead calls out, which the
//! suite exercises only implicitly:
//!
//! 1. **Blank-node-isomorphism equivalence** — two graphs that differ ONLY in their
//!    (lexical) blank-node labels and triple order must canonicalize to BYTE-IDENTICAL
//!    output; a graph that is NOT isomorphic must canonicalize differently. The suite
//!    proves isomorphism transitively across its vectors; this pins the core property
//!    directly with a hand-built pair.
//! 2. **Refused input and edge paths.** We pin (a) the RDF-1.2 triple-term
//!    rejection on BOTH the quad (`canonicalize`) and the single-graph
//!    (`canonicalize_triples`) entry points (they reject via different code paths), (b)
//!    that the `CanonError` `Display` is non-empty and distinct per variant, (c) that
//!    datatyped / language-tagged literals come back unchanged, and (d) that quads built
//!    with oxrdf's unchecked constructors are refused when a name in them is malformed.

use oxrdf::{BlankNode, GraphName, Literal, NamedNode, NamedOrBlankNode, Quad, Term, Triple};
use sparq_canon::{
    canonicalize, canonicalize_quads_appendix_a_with, canonicalize_triples, issued_identifiers,
    CanonError, CanonicalGraph,
};

fn iri(s: &str) -> NamedNode {
    NamedNode::new(s).unwrap()
}

fn bnode(label: &str) -> NamedOrBlankNode {
    NamedOrBlankNode::BlankNode(BlankNode::new(label).unwrap())
}

// ---------------------------------------------------------------------------
// 1. Blank-node-isomorphism equivalence.
// ---------------------------------------------------------------------------

/// Builds a 2-triple, 2-blank-node "diamond" graph parameterized by the input blank-node
/// labels and triple order. Shape (independent of labels):
///   `_:x  <p>  _:y`
///   `_:y  <q>  "v"`
fn linked_bnode_graph(x: &str, y: &str, swap_order: bool) -> CanonicalGraph {
    let t1 = Triple::new(
        bnode(x),
        iri("http://ex/p"),
        Term::BlankNode(BlankNode::new(y).unwrap()),
    );
    let t2 = Triple::new(
        bnode(y),
        iri("http://ex/q"),
        Term::Literal(Literal::new_simple_literal("v")),
    );
    let triples = if swap_order {
        vec![t2, t1]
    } else {
        vec![t1, t2]
    };
    canonicalize_triples(&triples).expect("canonicalize")
}

/// Two graphs that differ ONLY in blank-node labels (`zzz/aaa` vs `p/q`) and triple order
/// must produce byte-identical canonical N-Quads — that IS the RDFC-1.0 guarantee. Distinct
/// from the inline `src` unit test in that it also asserts the canonical labels are the
/// fully-relabelled `c14n` form and the line count, so a regression that, e.g., stopped
/// relabelling is caught here too.
#[test]
fn isomorphic_graphs_under_different_bnode_labels_canonicalize_identically() {
    let a = linked_bnode_graph("zzz", "aaa", false);
    let b = linked_bnode_graph("p", "q", true);

    assert_eq!(a.lines.len(), 2, "two triples -> two canonical lines");
    assert_eq!(
        a.lines, b.lines,
        "isomorphic graphs (relabelled bnodes + permuted order) must be byte-identical"
    );
    // Every blank node was relabelled to the canonical c14n form; NO input label leaks.
    let joined = a.to_nquads();
    assert!(
        joined.contains("_:c14n"),
        "canonical form must use c14n labels: {joined}"
    );
    for leaked in ["zzz", "aaa", "_:p", "_:q"] {
        assert!(
            !joined.contains(leaked),
            "input bnode label {leaked} leaked into canonical form: {joined}"
        );
    }
}

/// The negative side: a graph that is NOT isomorphic to the above (the literal differs)
/// must canonicalize DIFFERENTLY. Without this, a degenerate "always return the same
/// string" implementation would pass the positive test; this pins that canonicalization
/// actually discriminates non-isomorphic graphs.
#[test]
fn non_isomorphic_graphs_canonicalize_differently() {
    let a = linked_bnode_graph("zzz", "aaa", false);
    // Same shape but a different literal value -> not isomorphic.
    let t1 = Triple::new(
        bnode("m"),
        iri("http://ex/p"),
        Term::BlankNode(BlankNode::new("n").unwrap()),
    );
    let t2 = Triple::new(
        bnode("n"),
        iri("http://ex/q"),
        Term::Literal(Literal::new_simple_literal("DIFFERENT")),
    );
    let c = canonicalize_triples(&[t1, t2]).unwrap();
    assert_ne!(
        a.lines, c.lines,
        "graphs differing in a literal must NOT share a canonical form"
    );
}

/// Two blank nodes that are structurally INDISTINGUISHABLE (both are subjects of the same
/// triple shape pointing at the same IRI) must each still receive a distinct, stable c14n
/// label, and the issued-identifier map must be a bijection onto `{c14n0, c14n1}`. This is
/// the "twins" case RDFC-1.0's n-degree hashing exists to disambiguate.
#[test]
fn structurally_symmetric_bnodes_get_distinct_stable_canonical_labels() {
    let q1 = Quad::new(
        bnode("aaa"),
        iri("http://ex/p"),
        Term::NamedNode(iri("http://ex/o")),
        GraphName::DefaultGraph,
    );
    let q2 = Quad::new(
        bnode("bbb"),
        iri("http://ex/p"),
        Term::NamedNode(iri("http://ex/o")),
        GraphName::DefaultGraph,
    );
    let map = issued_identifiers(&[q1, q2]).unwrap();
    assert_eq!(map.len(), 2, "two distinct input bnodes -> two issued ids");
    let mut issued: Vec<&str> = map.values().map(String::as_str).collect();
    issued.sort_unstable();
    assert_eq!(
        issued,
        vec!["c14n0", "c14n1"],
        "issued ids must be the canonical c14n0/c14n1 set: {map:?}"
    );
}

// ---------------------------------------------------------------------------
// 2. Refused input and edge paths.
// ---------------------------------------------------------------------------

/// The RDF-1.2 triple-term rejection on the QUAD entry point (`canonicalize`). This is a
/// DISTINCT code path from the single-graph `canonicalize_triples` rejection (validated by
/// the inline unit test): `rdf11` inspects `q.object` directly, whereas
/// `canonicalize_triples` pre-scans with `contains_triple_term`. Both must fail closed.
#[test]
fn quad_with_triple_term_object_is_rejected() {
    let inner = Triple::new(
        NamedOrBlankNode::NamedNode(iri("http://ex/s")),
        iri("http://ex/p"),
        Term::Literal(Literal::new_simple_literal("v")),
    );
    let q = Quad::new(
        NamedOrBlankNode::NamedNode(iri("http://ex/s")),
        iri("http://ex/p"),
        Term::Triple(Box::new(inner)),
        GraphName::DefaultGraph,
    );
    assert!(
        matches!(canonicalize(&[q]), Err(CanonError::TripleTerm)),
        "a quad with a triple-term object must be rejected (RDFC-1.0 data model)"
    );
}

/// `CanonError`'s `Display` must be non-empty and DISTINCT per variant (so a fail-closed
/// caller surfaces a meaningful message, and the variants are not accidentally collapsed
/// to one string).
#[test]
fn canon_error_display_is_distinct_and_nonempty_per_variant() {
    let tt = CanonError::TripleTerm.to_string();
    let br = CanonError::Bridge("parse boom".into()).to_string();
    let cz = CanonError::Canonicalization("hndq limit".into()).to_string();
    let nb = CanonError::NestedBlankNode.to_string();
    let td = CanonError::TripleTermDepthExceeded.to_string();

    for (label, msg) in [
        ("TripleTerm", &tt),
        ("Bridge", &br),
        ("Canonicalization", &cz),
        ("NestedBlankNode", &nb),
        ("TripleTermDepthExceeded", &td),
    ] {
        assert!(!msg.is_empty(), "{label} Display must be non-empty");
    }
    assert_ne!(nb, td, "the two ungated profile-guard variants must differ");
    assert_ne!(tt, td);
    // The wrapped detail must be carried through, and the three messages must differ.
    assert!(
        br.contains("parse boom"),
        "Bridge must carry its detail: {br}"
    );
    assert!(
        cz.contains("hndq limit"),
        "Canon must carry its detail: {cz}"
    );
    assert_ne!(tt, br);
    assert_ne!(tt, cz);
    assert_ne!(br, cz);
}

/// A language-tagged literal and a datatyped literal must keep their tag and datatype. Pin
/// that the canonical output still carries both, and that the literal object is preserved
/// byte-for-byte in the re-parsed canonical triple.
#[test]
fn language_tag_and_datatype_are_preserved() {
    let lang = Literal::new_language_tagged_literal("chat", "fr").unwrap();
    let typed = Literal::new_typed_literal("42", iri("http://www.w3.org/2001/XMLSchema#integer"));
    let t_lang = Triple::new(
        NamedOrBlankNode::NamedNode(iri("http://ex/s")),
        iri("http://ex/says"),
        Term::Literal(lang.clone()),
    );
    let t_typed = Triple::new(
        NamedOrBlankNode::NamedNode(iri("http://ex/s")),
        iri("http://ex/count"),
        Term::Literal(typed.clone()),
    );

    let c = canonicalize_triples(&[t_lang, t_typed]).unwrap();
    let doc = c.to_nquads();
    assert!(doc.contains("@fr"), "language tag must survive: {doc}");
    assert!(
        doc.contains("XMLSchema#integer"),
        "datatype IRI must survive: {doc}"
    );
    // The re-parsed canonical triples must carry back the EXACT literal terms.
    let objects: Vec<Term> = c.triples.iter().map(|t| t.object.clone()).collect();
    assert!(
        objects.contains(&Term::Literal(lang)),
        "language-tagged literal not preserved in canonical triple: {objects:?}"
    );
    assert!(
        objects.contains(&Term::Literal(typed)),
        "datatyped literal not preserved in canonical triple: {objects:?}"
    );
}

/// Edge case: the empty dataset canonicalizes to the empty document (no error, no spurious
/// lines). A trivial-but-real boundary the suite's non-empty vectors never hit.
#[test]
fn empty_dataset_canonicalizes_to_empty_document() {
    assert_eq!(canonicalize(&[]).unwrap(), "");
    let c = canonicalize_triples(&[]).unwrap();
    assert!(c.lines.is_empty());
    assert!(c.triples.is_empty());
    assert_eq!(c.to_nquads(), "");
}

/// The unchecked constructors of oxrdf take any text. A name that N-Quads cannot carry is
/// refused in every position, because written as text it could read as another dataset.
#[test]
fn malformed_names_are_refused() {
    let bad_iri = || NamedNode::new_unchecked("http://ex/a> <http://ex/b");
    let escaped_iri = || NamedNode::new_unchecked("http://ex/\\u0041");
    let bad_label = || BlankNode::new_unchecked("a b");
    let good = Quad::new(
        iri("http://ex/s"),
        iri("http://ex/p"),
        iri("http://ex/o"),
        iri("http://ex/g"),
    );
    assert!(canonicalize(std::slice::from_ref(&good)).is_ok());
    let cases = [
        (
            "subject IRI",
            Quad {
                subject: bad_iri().into(),
                ..good.clone()
            },
        ),
        (
            "subject IRI with an escape",
            Quad {
                subject: escaped_iri().into(),
                ..good.clone()
            },
        ),
        (
            "subject label",
            Quad {
                subject: bad_label().into(),
                ..good.clone()
            },
        ),
        (
            "predicate",
            Quad {
                predicate: bad_iri(),
                ..good.clone()
            },
        ),
        (
            "object IRI",
            Quad {
                object: bad_iri().into(),
                ..good.clone()
            },
        ),
        (
            "object label",
            Quad {
                object: bad_label().into(),
                ..good.clone()
            },
        ),
        (
            "datatype",
            Quad {
                object: Literal::new_typed_literal("v", bad_iri()).into(),
                ..good.clone()
            },
        ),
        (
            "language tag",
            Quad {
                object: Literal::new_language_tagged_literal_unchecked("v", "e n").into(),
                ..good.clone()
            },
        ),
        (
            "graph IRI",
            Quad {
                graph_name: bad_iri().into(),
                ..good.clone()
            },
        ),
        (
            "graph label",
            Quad {
                graph_name: bad_label().into(),
                ..good.clone()
            },
        ),
    ];
    for (place, quad) in cases {
        let dataset = [good.clone(), quad];
        for refused in [
            canonicalize(&dataset).err(),
            issued_identifiers(&dataset).err(),
            canonicalize_quads_appendix_a_with::<sha2::Sha256>(&dataset, None).err(),
        ] {
            assert!(
                matches!(refused, Some(CanonError::Bridge(_))),
                "a malformed {place} gave {refused:?}"
            );
        }
    }
}

/// Language tags are compared without case, so an upper-case tag has the same canonical form.
#[test]
fn language_tags_are_written_in_lower_case() {
    let quad = |tag: &str| {
        Quad::new(
            iri("http://ex/s"),
            iri("http://ex/p"),
            Literal::new_language_tagged_literal_unchecked("Chat", tag),
            GraphName::DefaultGraph,
        )
    };
    let lower = canonicalize(&[quad("fr-be")]).unwrap();
    assert_eq!(lower, "<http://ex/s> <http://ex/p> \"Chat\"@fr-be .\n");
    assert_eq!(canonicalize(&[quad("fr-BE")]).unwrap(), lower);
    assert_eq!(
        canonicalize(&[quad("fr-be"), quad("FR-be")]).unwrap(),
        lower
    );
}

/// U+FFFE and U+FFFF stay as they are on the entry points that existing commitments use, and are
/// escaped by the Appendix A ones. All other escapes are the same in both.
#[test]
fn only_two_characters_differ_between_the_two_serializations() {
    let value = "\u{FFFE}a\"\\\n\u{FFFF}\u{FFFE}\u{1}\u{7F}é";
    let object = |literal: Literal| {
        [Quad::new(
            iri("http://ex/s"),
            iri("http://ex/p"),
            literal,
            GraphName::DefaultGraph,
        )]
    };
    let kept = "\u{FFFE}a\\\"\\\\\\n\u{FFFF}\u{FFFE}\\u0001\\u007Fé";
    let escaped = "\\uFFFEa\\\"\\\\\\n\\uFFFF\\uFFFE\\u0001\\u007Fé";
    for (literal, suffix) in [
        (Literal::new_simple_literal(value), ""),
        (
            Literal::new_language_tagged_literal(value, "en").unwrap(),
            "@en",
        ),
        (
            Literal::new_typed_literal(value, iri("http://ex/t")),
            "^^<http://ex/t>",
        ),
    ] {
        let dataset = object(literal);
        assert_eq!(
            canonicalize(&dataset).unwrap(),
            format!("<http://ex/s> <http://ex/p> \"{kept}\"{suffix} .\n")
        );
        assert_eq!(
            canonicalize_quads_appendix_a_with::<sha2::Sha256>(&dataset, None).unwrap(),
            format!("<http://ex/s> <http://ex/p> \"{escaped}\"{suffix} .\n")
        );
    }
}
