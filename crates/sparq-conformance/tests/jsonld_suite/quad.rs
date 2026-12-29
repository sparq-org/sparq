//! Shared by the conformance oracle and the temporary Graph measurement build.
use sparq_jsonld::{from_rdf::RdfQuad, JsonLdError};

pub(crate) fn as_ox_quad(q: RdfQuad) -> Result<oxrdf::Quad, JsonLdError> {
    use sparq_jsonld::from_rdf::RdfTerm;
    fn term(t: RdfTerm) -> oxrdf::Term {
        match t {
            RdfTerm::Iri(iri) => oxrdf::NamedNode::new_unchecked(iri).into(),
            RdfTerm::BlankNode(id) => oxrdf::BlankNode::new_unchecked(id).into(),
            RdfTerm::Literal {
                lexical,
                datatype,
                language,
            } => {
                if let Some(lang) = language {
                    oxrdf::Literal::new_language_tagged_literal_unchecked(lexical, lang).into()
                } else if let Some(datatype) = datatype {
                    oxrdf::Literal::new_typed_literal(
                        lexical,
                        oxrdf::NamedNode::new_unchecked(datatype),
                    )
                    .into()
                } else {
                    oxrdf::Literal::new_simple_literal(lexical).into()
                }
            }
        }
    }
    let subject = match term(q.subject) {
        oxrdf::Term::NamedNode(n) => oxrdf::NamedOrBlankNode::NamedNode(n),
        oxrdf::Term::BlankNode(b) => oxrdf::NamedOrBlankNode::BlankNode(b),
        _ => unreachable!(),
    };
    let oxrdf::Term::NamedNode(predicate) = term(q.predicate) else {
        return Err(sparq_jsonld::JsonLdError::with_detail(
            sparq_jsonld::JsonLdErrorCode::LoadingDocumentFailed,
            "generalized RDF has no oxrdf dataset representation",
        ));
    };
    let graph = match q.graph.map(term) {
        None => oxrdf::GraphName::DefaultGraph,
        Some(oxrdf::Term::NamedNode(n)) => oxrdf::GraphName::NamedNode(n),
        Some(oxrdf::Term::BlankNode(b)) => oxrdf::GraphName::BlankNode(b),
        _ => unreachable!(),
    };
    Ok(oxrdf::Quad::new(subject, predicate, term(q.object), graph))
}
