//! Minimal RDF plumbing for the harness: parse a test file into triples with a
//! `file://` base IRI, and query the resulting triple soup manifest-style.

use oxrdf::{NamedOrBlankNode, Quad, Term, Triple};
use std::path::{Path, PathBuf};

/// The `file://` IRI of a (test-suite) file — the base against which every
/// relative IRI in manifests, data files and queries is resolved, so that
/// graph names referenced from queries line up with the loaded graph data.
pub fn file_iri(path: &Path) -> String {
    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let mut iri = String::from("file://");
    for &b in abs.to_string_lossy().as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'.' | b'_' | b'~') {
            iri.push(b as char);
        } else {
            iri.push_str(&format!("%{b:02X}"));
        }
    }
    iri
}

/// Map a manifest-local test IRI to its published directory, preserving explicit IRIs.
pub(crate) fn published_iri(id: &str, directory: &Path, base: &str) -> String {
    let local = format!("{}/", file_iri(directory));
    match id.strip_prefix(&local) {
        Some(relative) => format!("{base}{relative}"),
        None => id.to_owned(),
    }
}

/// Inverse of [`file_iri`].
pub fn iri_to_path(iri: &str) -> Option<PathBuf> {
    let p = iri.strip_prefix("file://")?;
    let p = p.split(['#', '?']).next().unwrap_or(p).as_bytes();
    let mut out = Vec::with_capacity(p.len());
    let mut bytes = p.iter().copied();
    while let Some(b) = bytes.next() {
        if b == b'%' {
            let hex = [bytes.next()?, bytes.next()?];
            out.push(u8::from_str_radix(std::str::from_utf8(&hex).ok()?, 16).ok()?);
        } else {
            out.push(b);
        }
    }
    String::from_utf8(out).ok().map(PathBuf::from)
}

/// Parses an RDF document (Turtle / N-Triples by default, RDF/XML for `.rdf`)
/// into triples, resolving relative IRIs against the file's own location.
pub fn parse_file(path: &Path) -> Result<Vec<Triple>, String> {
    let text = std::fs::read(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let base = file_iri(path);
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    let mut triples = Vec::new();
    if ext == "rdf" {
        let parser = oxrdfxml::RdfXmlParser::new()
            .with_base_iri(&base)
            .map_err(|e| e.to_string())?;
        for t in parser.for_slice(&text) {
            triples.push(t.map_err(|e| format!("{}: {e}", path.display()))?);
        }
    } else {
        // Turtle is a superset of N-Triples, so `.ttl` and `.nt` both go here.
        let parser = oxttl::TurtleParser::new()
            .with_base_iri(&base)
            .map_err(|e| e.to_string())?;
        for t in parser.for_slice(&text) {
            triples.push(t.map_err(|e| format!("{}: {e}", path.display()))?);
        }
    }
    Ok(triples)
}

/// Parses an RDF document into QUADS: TriG (`.trig`) and N-Quads (`.nq`) keep
/// their named graphs; everything [`parse_file`] handles lands in the default
/// graph. Relative IRIs resolve against the file's own location.
pub fn parse_file_quads(path: &Path) -> Result<Vec<Quad>, String> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    if !matches!(ext, "trig" | "nq") {
        return Ok(parse_file(path)?
            .into_iter()
            .map(|t| {
                Quad::new(
                    t.subject,
                    t.predicate,
                    t.object,
                    oxrdf::GraphName::DefaultGraph,
                )
            })
            .collect());
    }
    let text = std::fs::read(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let mut quads = Vec::new();
    if ext == "nq" {
        for q in oxttl::NQuadsParser::new().for_slice(&text) {
            quads.push(q.map_err(|e| format!("{}: {e}", path.display()))?);
        }
    } else {
        let parser = oxttl::TriGParser::new()
            .with_base_iri(file_iri(path))
            .map_err(|e| e.to_string())?;
        for q in parser.for_slice(&text) {
            quads.push(q.map_err(|e| format!("{}: {e}", path.display()))?);
        }
    }
    Ok(quads)
}

/// A parsed manifest / expected-result document with the lookups the harness needs.
pub struct MiniGraph {
    pub triples: Vec<Triple>,
}

impl MiniGraph {
    pub fn load(path: &Path) -> Result<Self, String> {
        let mut triples = parse_file(path)?;
        let mut seen = std::collections::HashSet::new();
        triples.retain(|t| seen.insert(t.clone()));
        Ok(Self { triples })
    }

    pub fn objects<'a>(&'a self, s: &NamedOrBlankNode, p: &str) -> Vec<&'a Term> {
        self.triples
            .iter()
            .filter(|t| &t.subject == s && t.predicate.as_str() == p)
            .map(|t| &t.object)
            .collect()
    }

    pub fn object<'a>(&'a self, s: &NamedOrBlankNode, p: &str) -> Option<&'a Term> {
        self.objects(s, p).into_iter().next()
    }

    /// The lexical form of a literal object, if present.
    pub fn str_object(&self, s: &NamedOrBlankNode, p: &str) -> Option<String> {
        match self.object(s, p) {
            Some(Term::Literal(l)) => Some(l.value().to_string()),
            _ => None,
        }
    }

    pub fn subjects_with_type(&self, type_iri: &str) -> Vec<NamedOrBlankNode> {
        self.triples
            .iter()
            .filter(|t| {
                t.predicate.as_str() == "http://www.w3.org/1999/02/22-rdf-syntax-ns#type"
                    && matches!(&t.object, Term::NamedNode(n) if n.as_str() == type_iri)
            })
            .map(|t| t.subject.clone())
            .collect()
    }

    /// All `rdf:type` IRIs of a node.
    pub fn types_of(&self, s: &NamedOrBlankNode) -> Vec<String> {
        self.objects(s, "http://www.w3.org/1999/02/22-rdf-syntax-ns#type")
            .into_iter()
            .filter_map(|t| match t {
                Term::NamedNode(n) => Some(n.as_str().to_string()),
                _ => None,
            })
            .collect()
    }

    /// Walks an `rdf:first`/`rdf:rest` list starting at `head`.
    /// Incomplete lists return their readable prefix; report runners should use
    /// `checked_list` so a broken manifest cannot appear complete.
    pub fn list(&self, head: &Term) -> Vec<Term> {
        const FIRST: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#first";
        const REST: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#rest";
        const NIL: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#nil";
        let mut out = Vec::new();
        let mut cur = head.clone();
        loop {
            let node = match &cur {
                Term::NamedNode(n) if n.as_str() == NIL => break,
                Term::NamedNode(n) => NamedOrBlankNode::NamedNode(n.clone()),
                Term::BlankNode(b) => NamedOrBlankNode::BlankNode(b.clone()),
                _ => break,
            };
            match self.object(&node, FIRST) {
                Some(f) => out.push(f.clone()),
                None => break,
            }
            match self.object(&node, REST) {
                Some(r) => cur = r.clone(),
                None => break,
            }
        }
        out
    }

    /// Read a complete, unambiguous RDF list or reject the manifest.
    pub(crate) fn checked_list(&self, head: &Term) -> Result<Vec<Term>, String> {
        const FIRST: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#first";
        const REST: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#rest";
        const NIL: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#nil";
        let mut out = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let mut cur = head.clone();
        loop {
            if matches!(&cur, Term::NamedNode(n) if n.as_str() == NIL) {
                return Ok(out);
            }
            let node = as_node(&cur).ok_or("RDF list cell is not a resource")?;
            if !seen.insert(node.clone()) {
                return Err("cyclic RDF list".into());
            }
            let mut first = self.objects(&node, FIRST);
            let mut rest = self.objects(&node, REST);
            // Repeated identical triples still describe one RDF graph edge.
            first.dedup();
            rest.dedup();
            if first.len() != 1 || rest.len() != 1 {
                return Err("RDF list cell must have one rdf:first and one rdf:rest".into());
            }
            out.push(first[0].clone());
            cur = rest[0].clone();
        }
    }
}

/// Converts a term reference usable as a manifest node, or `None` for literals.
pub fn as_node(t: &Term) -> Option<NamedOrBlankNode> {
    match t {
        Term::NamedNode(n) => Some(NamedOrBlankNode::NamedNode(n.clone())),
        Term::BlankNode(b) => Some(NamedOrBlankNode::BlankNode(b.clone())),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_document_paths_round_trip_without_fragments() {
        let path = Path::new("/tmp/dir #1/100%?.ttl");
        let iri = file_iri(path);
        assert_eq!(iri, "file:///tmp/dir%20%231/100%25%3F.ttl");
        assert_eq!(iri_to_path(&format!("{iri}#test")).as_deref(), Some(path));
        assert!(file_iri(Path::new("a.ttl")).starts_with("file:///"));
    }

    #[test]
    fn checked_lists_never_return_a_partial_prefix() {
        let head = Term::NamedNode(oxrdf::NamedNode::new("https://example.test/#head").unwrap());
        for (body, valid) in [
            ("<#head> rdf:first <#a>; rdf:rest rdf:nil .", true),
            ("<#head> rdf:first <#a>, <#a>; rdf:rest rdf:nil .", true),
            ("<#head> rdf:first <#a>; rdf:rest <#tail> .", false),
            ("<#head> rdf:first <#a>; rdf:rest false .", false),
            ("<#head> rdf:first <#a>; rdf:rest <#head> .", false),
            ("<#head> rdf:first <#a>, <#b>; rdf:rest rdf:nil .", false),
            ("<#head> rdf:first <#a>; rdf:rest rdf:nil, <#tail> .", false),
        ] {
            let text =
                format!("@prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> . {body}");
            let graph = MiniGraph {
                triples: oxttl::TurtleParser::new()
                    .with_base_iri("https://example.test/")
                    .unwrap()
                    .for_slice(text.as_bytes())
                    .collect::<Result<_, _>>()
                    .unwrap(),
            };
            let result = graph.checked_list(&head);
            assert_eq!(result.is_ok(), valid, "{body}: {result:?}");
            if valid {
                assert_eq!(result.unwrap().len(), 1);
            }
        }
    }

    #[test]
    fn datasets_keep_named_graphs_and_their_syntax() {
        let f = crate::syntax_suite::tests::Fixture::new();
        for (name, doc) in [
            ("data.trig", "GRAPH <urn:g> { <urn:s> <urn:p> <urn:o> . }"),
            ("data.nq", "<urn:s> <urn:p> <urn:o> <urn:g> ."),
        ] {
            let quads = parse_file_quads(&f.write(name, doc)).unwrap();
            assert_eq!(quads.len(), 1);
            assert_eq!(quads[0].graph_name.to_string(), "<urn:g>");
        }
        let path = f.write("data.ttl", "<s> <p> <o> .");
        let quads = parse_file_quads(&path).unwrap();
        assert!(quads[0].graph_name.is_default_graph());
        assert_eq!(
            quads[0].object.to_string(),
            format!("<{}>", file_iri(&f.0.join("o")))
        );
    }

    #[test]
    fn list_walks_named_and_blank_cells_and_stops_at_nil() {
        let f = crate::syntax_suite::tests::Fixture::new();
        let path = f.write(
            "list.ttl",
            "@prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#>.
            <urn:head> rdf:first <urn:a>; rdf:rest (<urn:b>).
            rdf:nil rdf:first <urn:extra>.",
        );
        let graph = MiniGraph::load(&path).unwrap();
        let iri = |s| Term::NamedNode(oxrdf::NamedNode::new(s).unwrap());
        assert_eq!(graph.list(&iri("urn:head")), [iri("urn:a"), iri("urn:b")]);
    }
}
