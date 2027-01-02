//! Shared test helpers: fixture loading + RDF graph isomorphism (bnode
//! relabelling allowed, RDF 1.2 triple terms handled recursively) — a port
//! of rdf-shuttle's conformance `iso.js` (backtracking with ground-signature
//! pruning; fine for the small, automorphism-free fixture graphs).

// Shared by several integration-test binaries; each uses a subset, so the
// others see the rest as dead code.
#![allow(dead_code)]

use oxrdf::{NamedOrBlankNode, Term, Triple};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

pub const BASE: &str = "urn:x-base:default";

/// The first and the last character of each class in the grammar, and their neighbours.
pub const EDGES: &str = "\0\u{1} !\"#$%&'()*+,-./09:;<=>?@AZ[\\]^_`az{|}~\u{7f}\u{a0}\u{b7}\u{bf}\u{c0}\u{d6}\u{d7}\u{d8}\u{f6}\u{f7}\u{f8}\u{2ff}\u{300}\u{36f}\u{370}\u{37d}\u{37e}\u{37f}\u{1fff}\u{2000}\u{200b}\u{200c}\u{200d}\u{200e}\u{203e}\u{203f}\u{2040}\u{2041}\u{206f}\u{2070}\u{218f}\u{2190}\u{2bff}\u{2c00}\u{2fef}\u{2ff0}\u{3000}\u{3001}\u{d7ff}\u{e000}\u{f8ff}\u{f900}\u{fdcf}\u{fdd0}\u{fdef}\u{fdf0}\u{fffd}\u{fffe}\u{ffff}\u{10000}\u{effff}\u{f0000}";

/// `sparq-wasm` compiles this file too, hence the path through the crate directory.
pub fn fixture_dir(sub: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../sparq-shaclc/tests/fixtures")
        .join(sub)
}

/// Sorted fixture stems (`*.shaclc`) in a fixtures subdirectory.
pub fn fixture_names(sub: &str) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(fixture_dir(sub))
        .expect("fixtures dir")
        .filter_map(|e| {
            let n = e.ok()?.file_name().into_string().ok()?;
            Some(n.strip_suffix(".shaclc")?.to_string())
        })
        .collect();
    names.sort();
    names
}

pub fn read_fixture(sub: &str, name: &str, ext: &str) -> String {
    let path = fixture_dir(sub).join(format!("{name}.{ext}"));
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

/// Parses a `.ttl` oracle with oxttl (the independent reference parser).
pub fn ttl_oracle(sub: &str, name: &str) -> Vec<Triple> {
    let ttl = read_fixture(sub, name, "ttl");
    oxttl::TurtleParser::new()
        .with_base_iri(BASE)
        .expect("base")
        .for_reader(ttl.as_bytes())
        .map(|r| r.unwrap_or_else(|e| panic!("{sub}/{name}.ttl oracle parse: {e}")))
        .collect()
}

fn term_key(t: &Term, bmap: Option<&BTreeMap<String, String>>) -> String {
    match t {
        Term::NamedNode(n) => format!("<{}>", n.as_str()),
        Term::Literal(l) => format!(
            "\"{}\"@{}--{}^^{}",
            l.value(),
            l.language().unwrap_or(""),
            l.direction().map(|d| format!("{d:?}")).unwrap_or_default(),
            l.datatype().as_str()
        ),
        Term::BlankNode(b) => match bmap {
            Some(m) => match m.get(b.as_str()) {
                Some(v) => format!("_:{v}"),
                None => "_:?".to_string(),
            },
            None => "_:?".to_string(),
        },
        Term::Triple(q) => format!(
            "<<({} <{}> {})>>",
            term_key(&subj(q), bmap),
            q.predicate.as_str(),
            term_key(&q.object, bmap)
        ),
    }
}

fn subj(t: &Triple) -> Term {
    match &t.subject {
        NamedOrBlankNode::NamedNode(n) => Term::NamedNode(n.clone()),
        NamedOrBlankNode::BlankNode(b) => Term::BlankNode(b.clone()),
    }
}

fn triple_key(t: &Triple, bmap: Option<&BTreeMap<String, String>>) -> String {
    format!("{} <{}> {}", term_key(&subj(t), bmap), t.predicate.as_str(), term_key(&t.object, bmap))
}

fn collect_bnodes_term(t: &Term, out: &mut BTreeSet<String>) {
    match t {
        Term::BlankNode(b) => {
            out.insert(b.as_str().to_string());
        }
        Term::Triple(q) => {
            collect_bnodes_term(&subj(q), out);
            collect_bnodes_term(&q.object, out);
        }
        _ => {}
    }
}

fn bnodes_of(triples: &[Triple]) -> Vec<String> {
    let mut out = BTreeSet::new();
    for t in triples {
        collect_bnodes_term(&subj(t), &mut out);
        collect_bnodes_term(&t.object, &mut out);
    }
    out.into_iter().collect()
}

/// Ground signature of a bnode: sorted multiset of its triple shapes with
/// every bnode wildcarded.
fn signature(triples: &[Triple], b: &str) -> String {
    let mut parts: Vec<String> = Vec::new();
    for t in triples {
        let mut ids = BTreeSet::new();
        collect_bnodes_term(&subj(t), &mut ids);
        collect_bnodes_term(&t.object, &mut ids);
        if ids.contains(b) {
            parts.push(triple_key(t, None));
        }
    }
    parts.sort();
    parts.join("\n")
}

fn same_multiset(a: &[Triple], b: &[Triple], ma: Option<&BTreeMap<String, String>>, mb: Option<&BTreeMap<String, String>>) -> bool {
    let mut ka: Vec<String> = a.iter().map(|t| triple_key(t, ma)).collect();
    let mut kb: Vec<String> = b.iter().map(|t| triple_key(t, mb)).collect();
    ka.sort();
    kb.sort();
    ka == kb
}

/// RDF graph isomorphism (bnode bijection) between two triple lists.
pub fn is_isomorphic(a: &[Triple], b: &[Triple]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let ba = bnodes_of(a);
    let bb = bnodes_of(b);
    if ba.len() != bb.len() {
        return false;
    }
    if ba.is_empty() {
        return same_multiset(a, b, None, None);
    }
    let mut cands: Vec<(String, Vec<String>)> = Vec::new();
    for x in &ba {
        let sx = signature(a, x);
        let c: Vec<String> = bb.iter().filter(|y| signature(b, y) == sx).cloned().collect();
        if c.is_empty() {
            return false;
        }
        cands.push((x.clone(), c));
    }
    cands.sort_by_key(|(_, c)| c.len());
    let id_b: BTreeMap<String, String> = bb.iter().map(|x| (x.clone(), x.clone())).collect();
    fn try_assign(
        i: usize,
        cands: &[(String, Vec<String>)],
        used: &mut BTreeSet<String>,
        mapping: &mut BTreeMap<String, String>,
        a: &[Triple],
        b: &[Triple],
        id_b: &BTreeMap<String, String>,
    ) -> bool {
        if i == cands.len() {
            return same_multiset(a, b, Some(mapping), Some(id_b));
        }
        let (x, cs) = &cands[i];
        for y in cs {
            if used.contains(y) {
                continue;
            }
            used.insert(y.clone());
            mapping.insert(x.clone(), y.clone());
            if try_assign(i + 1, cands, used, mapping, a, b, id_b) {
                return true;
            }
            used.remove(y);
            mapping.remove(x);
        }
        false
    }
    let mut used = BTreeSet::new();
    let mut mapping = BTreeMap::new();
    try_assign(0, &cands, &mut used, &mut mapping, a, b, &id_b)
}

/// Pretty triple list for assertion messages.
pub fn dump(triples: &[Triple]) -> String {
    let mut lines: Vec<String> = triples.iter().map(|t| triple_key(t, None)).collect();
    lines.sort();
    lines.join("\n")
}

/// One line per IRI-subject triple, blank objects spelled out recursively. Equal
/// lines and equal triple counts mean isomorphic when, as in a written document,
/// each blank node is the object of one triple; the search in `common` is
/// exponential on the repeated blanks random graphs contain.
pub fn descriptions(triples: &[Triple]) -> Vec<String> {
    fn describe(subject: &NamedOrBlankNode, triples: &[Triple]) -> Vec<String> {
        let mut lines: Vec<String> = triples
            .iter()
            .filter(|t| t.subject == *subject)
            .map(|t| match &t.object {
                Term::BlankNode(b) => {
                    format!(
                        "{} [{}]",
                        t.predicate,
                        describe(&b.clone().into(), triples).join(" ; ")
                    )
                }
                o => format!("{} {o}", t.predicate),
            })
            .collect();
        lines.sort();
        lines
    }
    let subjects: std::collections::BTreeSet<String> = triples
        .iter()
        .filter(|t| t.subject.is_named_node())
        .map(|t| t.subject.to_string())
        .collect();
    subjects
        .iter()
        .map(|s| {
            let node = triples
                .iter()
                .find(|t| t.subject.to_string() == *s)
                .expect("subject")
                .subject
                .clone();
            format!("{s} {}", describe(&node, triples).join(" ; "))
        })
        .collect()
}

/// The quoted words of a grammar's productions, comments left out.
pub fn keywords(grammar: &str) -> BTreeSet<String> {
    let code: String = grammar
        .split("/*")
        .map(|part| part.split_once("*/").map_or(part, |(_, code)| code))
        .collect();
    code.lines()
        .flat_map(|line| {
            line.split("//")
                .next()
                .unwrap_or("")
                .split('\'')
                .skip(1)
                .step_by(2)
        })
        .filter(|w| w.len() > 1 || *w == "a")
        .filter(|w| w.chars().all(|c| c.is_ascii_alphabetic()))
        .map(String::from)
        .collect()
}
