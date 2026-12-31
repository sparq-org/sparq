//! The answer of a pod to the queries of the mirror.

use oxrdf::{BlankNode, NamedNode, NamedOrBlankNode, Term};
use sparq_core::percent;
use sparq_fedclient::parse_srj;
use std::collections::{BTreeMap, HashSet};

pub(crate) type Triple = [Term; 3];

/// The resources of a pod that the reader may read.
#[derive(Debug, Default)]
pub(crate) struct View {
    pub(crate) resources: BTreeMap<NamedNode, HashSet<Triple>>,
    pub(crate) rows: usize,
}

impl View {
    /// Reads the solutions of `?g ?s ?p ?o`, where a resource without triples has only `?g`.
    /// Each resource must lie in `storage`: a pod can't speak for another one.
    pub(crate) fn parse(body: &str, storage: &str) -> Result<View, String> {
        let table = parse_srj(body)?;
        let column = |name: &str| {
            let found = table.vars.iter().position(|v| v == name);
            found.ok_or_else(|| format!("the answer has no variable ?{name}"))
        };
        let columns = [column("g")?, column("s")?, column("p")?, column("o")?];
        let mut view = View {
            rows: table.rows.len(),
            ..View::default()
        };
        for mut row in table.rows {
            let [name, triple @ ..] = columns.map(|i| row[i].take());
            let name = match name {
                Some(Term::NamedNode(name)) if holds(storage, name.as_str()) => name,
                Some(name) => return Err(format!("{name} is not a resource of {storage}")),
                None => return Err("a solution has no graph".into()),
            };
            let triples = view.resources.entry(name).or_default();
            match triple {
                [Some(s), Some(p), Some(o)]
                    if !matches!(s, Term::Literal(_)) && matches!(p, Term::NamedNode(_)) =>
                {
                    triples.insert([s, p, o]);
                }
                [None, None, None] => {}
                _ => return Err("a solution is no triple".into()),
            }
        }
        Ok(view)
    }
}

/// Whether `name` is an IRI below `storage`, also after a server resolved it.
fn holds(storage: &str, name: &str) -> bool {
    let Some(path) = name.strip_prefix(storage) else {
        return false;
    };
    let path = path.split(['?', '#']).next().unwrap_or_default();
    !percent::decode(path, false)
        .split(['/', '\\'])
        .any(|segment| matches!(segment, "." | ".."))
}

/// `triples` with `number` in the name of each blank node, because the names of two resources
/// have nothing to do with each other.
pub(crate) fn relabel(triples: &HashSet<Triple>, number: usize) -> HashSet<Triple> {
    let label = |triple: &Triple| triple.each_ref().map(|term| label(term, number));
    triples.iter().map(label).collect()
}

fn label(term: &Term, number: usize) -> Term {
    let blank = |b: &BlankNode| BlankNode::new_unchecked(format!("r{number}x{}", b.as_str()));
    match term {
        Term::BlankNode(b) => blank(b).into(),
        Term::Triple(t) => {
            let mut t = t.clone();
            if let NamedOrBlankNode::BlankNode(b) = &t.subject {
                t.subject = blank(b).into();
            }
            t.object = label(&t.object, number);
            Term::Triple(t)
        }
        term => term.clone(),
    }
}
