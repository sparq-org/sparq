//! Reads the W3C credential properties a verifier checks from a credential graph.
//!
//! Use these on the triples whose proof verified. They look at one credential node, so a
//! credential embedded in the claims of another does not supply the outer one's issuer.

use oxrdf::{vocab::rdf, NamedOrBlankNode, Term, Triple};

/// The `https://www.w3.org/2018/credentials#` vocabulary of VC data model 1.1 and 2.0.
pub const VOCABULARY: &str = "https://www.w3.org/2018/credentials#";

/// The distinct nodes typed `VerifiableCredential`, in graph order.
pub fn roots(graph: &[Triple]) -> Vec<&NamedOrBlankNode> {
    let mut roots = Vec::new();
    for t in graph {
        let typed = t.predicate == rdf::TYPE
            && matches!(&t.object, Term::NamedNode(kind)
                if kind.as_str().strip_prefix(VOCABULARY) == Some("VerifiableCredential"));
        if typed && !roots.contains(&&t.subject) {
            roots.push(&t.subject);
        }
    }
    roots
}

/// The distinct values of the credentials-vocabulary property `name` on `subject`.
pub fn values<'a>(graph: &'a [Triple], subject: &NamedOrBlankNode, name: &str) -> Vec<&'a Term> {
    let mut values = Vec::new();
    for t in graph {
        if &t.subject == subject
            && t.predicate.as_str().strip_prefix(VOCABULARY) == Some(name)
            && !values.contains(&&t.object)
        {
            values.push(&t.object);
        }
    }
    values
}

/// The issuer IRI of the graph's one `VerifiableCredential` node.
///
/// `None` if the graph has no such node or several, or if that node does not name
/// exactly one issuer by IRI. Refuse the credential then if you rely on its issuer.
pub fn issuer(graph: &[Triple]) -> Option<&str> {
    let [root] = roots(graph)[..] else {
        return None;
    };
    match values(graph, root, "issuer")[..] {
        [Term::NamedNode(issuer)] => Some(issuer.as_str()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxrdf::NamedNode;

    fn triple(s: &str, p: &str, o: &str) -> Triple {
        let node = NamedNode::new_unchecked;
        Triple::new(node(s), node(p), node(o))
    }

    #[test]
    fn issuer_is_read_from_the_one_credential_node() {
        let kind = format!("{VOCABULARY}VerifiableCredential");
        let issuer_property = format!("{VOCABULARY}issuer");
        let mut graph = vec![
            triple("urn:claim", &issuer_property, "urn:other"),
            triple("urn:vc", rdf::TYPE.as_str(), &kind),
            // Neither another type nor another link to the class makes a credential.
            triple("urn:claim", rdf::TYPE.as_str(), "urn:Kind"),
            triple("urn:claim", "urn:about", &kind),
        ];
        assert_eq!(issuer(&graph), None);
        graph.push(triple("urn:vc", &issuer_property, "urn:issuer"));
        assert_eq!(issuer(&graph), Some("urn:issuer"));
        // Repeating a triple adds nothing to the graph.
        graph.push(graph[4].clone());
        assert_eq!(issuer(&graph), Some("urn:issuer"));
        let mut two = graph.clone();
        two.push(triple("urn:vc", &issuer_property, "urn:other"));
        assert_eq!(issuer(&two), None);
        graph.push(triple("urn:claim", rdf::TYPE.as_str(), &kind));
        assert_eq!(issuer(&graph), None);
    }
}
