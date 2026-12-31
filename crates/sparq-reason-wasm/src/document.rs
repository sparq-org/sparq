//! Reading an RDF document so that every method of [`Reasoner`](crate::Reasoner) gives its blank
//! nodes the same names.

use std::collections::{HashMap, HashSet};

use oxrdf::{BlankNode, NamedOrBlankNode, Term, Triple};
use sparq_core::dict::{Dict, Id};
use sparq_core::Graph;

/// [`Graph::parse_to_triples`] with steady names for blank nodes that have none in the document,
/// such as `[ … ]` and the cells of a list: `_:anon1`, `_:anon2`, … in document order.
///
/// The parser draws a new name for these each time. The methods of `Reasoner` each read the
/// document anew, so `why()` could not find a triple that `entailed()` had printed.
pub(crate) fn parse(data: &str, format: &str) -> Result<(Dict, Vec<[Id; 3]>), String> {
    let (dict, triples) = Graph::parse_to_triples(data, format)?;
    // Turtle and TriG have no other way to write a blank node without a name.
    if !data.contains(['[', '(']) {
        return Ok((dict, triples));
    }
    let mut names = Names {
        written: labels(data),
        given: HashMap::new(),
        last: 0,
    };
    let mut renamed = Dict::new();
    let mut ids: HashMap<Id, Id> = HashMap::new();
    let triples = triples
        .into_iter()
        .map(|triple| {
            triple.map(|id| {
                *ids.entry(id)
                    .or_insert_with(|| renamed.intern(&names.term(dict.term(id))))
            })
        })
        .collect();
    Ok((renamed, triples))
}

/// The blank node labels that `data` may contain: what follows each `_:`. A `_:` in a string or a
/// comment adds a label that names nothing, which does no harm.
fn labels(data: &str) -> HashSet<&str> {
    data.match_indices("_:")
        .map(|(at, _)| {
            let rest = &data[at + 2..];
            let end = rest
                .find(|c: char| c.is_ascii() && !c.is_ascii_alphanumeric() && !"_-.".contains(c))
                .unwrap_or(rest.len());
            rest[..end].trim_end_matches('.')
        })
        .collect()
}

struct Names<'a> {
    written: HashSet<&'a str>,
    given: HashMap<BlankNode, BlankNode>,
    last: usize,
}

impl Names<'_> {
    fn blank(&mut self, node: BlankNode) -> BlankNode {
        if self.written.contains(node.as_str()) {
            return node;
        }
        if let Some(name) = self.given.get(&node) {
            return name.clone();
        }
        let name = loop {
            self.last += 1;
            let label = format!("anon{}", self.last);
            if !self.written.contains(label.as_str()) {
                break BlankNode::new_unchecked(label);
            }
        };
        self.given.insert(node, name.clone());
        name
    }

    fn term(&mut self, term: Term) -> Term {
        match term {
            Term::BlankNode(node) => self.blank(node).into(),
            Term::Triple(triple) => {
                let Triple {
                    subject,
                    predicate,
                    object,
                } = *triple;
                let subject = match subject {
                    NamedOrBlankNode::BlankNode(node) => self.blank(node).into(),
                    named => named,
                };
                Triple {
                    subject,
                    predicate,
                    object: self.term(object),
                }
                .into()
            }
            other => other,
        }
    }
}
