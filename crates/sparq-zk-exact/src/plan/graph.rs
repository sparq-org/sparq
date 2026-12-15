//! One graph, one bounded RDFC-1.0 representation, one closed JSON-LD subset.
use super::Select;
use crate::{Error, Result};
use oxrdf::{BlankNode, GraphName, Literal, NamedNode, NamedOrBlankNode, Quad, Term};
use serde_json::{json, Value};
use sha2::Sha256;
use sparq_canon::{
    canonicalize_quads_appendix_a_with, issue_quads_appendix_a_bounded_with, CanonicalizationLimits,
};

const LIMITS: CanonicalizationLimits = CanonicalizationLimits {
    max_quads: 256,
    max_input_bytes: 131072,
    max_output_bytes: 131072,
    max_hndq_calls: 4000,
    max_permutation_steps: 20000,
};
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Construct {
    nquads: String,
    triples: Vec<Quad>,
}
fn id(x: &Term) -> String {
    match x {
        Term::NamedNode(i) => i.as_str().into(),
        _ => x.to_string(),
    }
}
fn resource(s: &str) -> Result<NamedOrBlankNode> {
    if let Some(b) = s.strip_prefix("_:") {
        Ok(BlankNode::new(b).map_err(|_| Error::Encoding)?.into())
    } else {
        Ok(NamedNode::new(s).map_err(|_| Error::Encoding)?.into())
    }
}
fn canonical(q: &[Quad]) -> Result<String> {
    if q.is_empty() || q.iter().any(|t| t.graph_name != GraphName::DefaultGraph) {
        return Err(Error::Encoding);
    }
    canonicalize_quads_appendix_a_with::<Sha256>(q, Some(&LIMITS)).map_err(|_| Error::Capacity)
}
impl Construct {
    pub fn nquads(&self) -> &str {
        &self.nquads
    }
    pub fn len(&self) -> usize {
        self.triples.len()
    }
    pub fn is_empty(&self) -> bool {
        self.triples.is_empty()
    }
    pub fn from_nquads(s: &str) -> Result<Self> {
        if s.len() > LIMITS.max_input_bytes {
            return Err(Error::Capacity);
        }
        let triples = sparq_canon::parse_nquads(s).map_err(|_| Error::Encoding)?;
        if canonical(&triples)? != s {
            return Err(Error::Encoding);
        }
        Ok(Self {
            nquads: s.into(),
            triples,
        })
    }
    pub fn json(&self) -> Value {
        let nodes = self
            .triples
            .iter()
            .map(|q| {
                let value = match &q.object {
                    Term::Literal(l) => {
                        let mut v = json!({"@value":l.value()});
                        if let Some(lang) = l.language() {
                            v["@language"] = lang.into();
                        } else if l.datatype() != oxrdf::vocab::xsd::STRING {
                            v["@type"] = l.datatype().as_str().into();
                        }
                        v
                    }
                    t => json!({"@id":id(t)}),
                };
                json!({"@id":id(&q.subject.clone().into()),(q.predicate.as_str()):[value]})
            })
            .collect::<Vec<_>>();
        json!({"@graph":nodes})
    }
    pub(crate) fn read(v: &Value) -> Result<Self> {
        let nodes = v["@graph"].as_array().ok_or(Error::Encoding)?;
        if nodes.len() > LIMITS.max_quads {
            return Err(Error::Capacity);
        }
        let mut triples = vec![];
        for node in nodes {
            let subject = resource(node["@id"].as_str().ok_or(Error::Encoding)?)?;
            let (p, values) = node
                .as_object()
                .and_then(|m| m.iter().find(|(k, _)| *k != "@id"))
                .ok_or(Error::Encoding)?;
            let predicate = NamedNode::new(p).map_err(|_| Error::Encoding)?;
            let x = &values[0];
            let object = if let Some(s) = x["@id"].as_str() {
                Term::from(resource(s)?)
            } else {
                let s = x["@value"].as_str().ok_or(Error::Encoding)?;
                let literal = if let Some(lang) = x["@language"].as_str() {
                    Literal::new_language_tagged_literal(s, lang).map_err(|_| Error::Encoding)?
                } else if let Some(dt) = x["@type"].as_str() {
                    Literal::new_typed_literal(s, NamedNode::new(dt).map_err(|_| Error::Encoding)?)
                } else {
                    Literal::new_simple_literal(s)
                };
                literal.into()
            };
            triples.push(Quad::new(
                subject,
                predicate,
                object,
                GraphName::DefaultGraph,
            ));
        }
        let output = Self::from_nquads(&canonical(&triples)?)?;
        if output.json() != *v {
            return Err(Error::Encoding);
        }
        Ok(output)
    }
    pub(super) fn build(rows: Select) -> Result<(Self, Vec<BlankNode>)> {
        let mut triples = vec![];
        for row in rows.rows {
            let [Some(s), Some(Term::NamedNode(p)), Some(o)] = row.as_slice() else {
                return Err(Error::Encoding);
            };
            triples.push(Quad::new(
                resource(&id(s))?,
                p.clone(),
                o.clone(),
                GraphName::DefaultGraph,
            ));
        }
        let graph = Self::from_nquads(&canonical(&triples)?)?;
        let ids = issue_quads_appendix_a_bounded_with::<Sha256>(&triples, &LIMITS)
            .map_err(|_| Error::Capacity)?;
        let mut labels = vec![];
        for i in 0..ids.len() {
            let name = format!("c14n{i}");
            let (b, _) = ids
                .iter()
                .find(|(_, v)| **v == name)
                .ok_or(Error::Encoding)?;
            labels.push(BlankNode::new_unchecked(b));
        }
        Ok((graph, labels))
    }
    pub(super) fn rows(&self) -> Select {
        Select {
            variables: vec!["s".into(), "p".into(), "o".into()],
            rows: self
                .triples
                .iter()
                .map(|q| {
                    vec![
                        Some(q.subject.clone().into()),
                        Some(q.predicate.clone().into()),
                        Some(q.object.clone()),
                    ]
                })
                .collect(),
        }
    }
}
