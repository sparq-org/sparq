use std::collections::BTreeSet;

use oxrdf::{NamedOrBlankNode, Term};
use sparq_lws_core::ldp::content::{parse_to_triples, RdfFormat};

pub(super) fn solid_members(parent: &str, body: &[u8]) -> BTreeSet<String> {
    parse_to_triples(RdfFormat::Turtle, body, parent)
        .unwrap()
        .into_iter()
        .filter(|t| t.predicate.as_str() == "http://www.w3.org/ns/ldp#contains")
        .map(|t| {
            assert!(
                matches!(&t.subject, NamedOrBlankNode::NamedNode(n) if n.as_str() == parent),
                "containment subject {} does not match {parent}",
                t.subject
            );
            match t.object {
                Term::NamedNode(n) => n.into_string(),
                other => panic!("containment member is not an IRI: {other}"),
            }
        })
        .collect()
}
