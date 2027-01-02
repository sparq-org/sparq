//! W3C test-manifest parsing: walks `mf:include` trees and `mf:entries` lists,
//! extracting `mf:QueryEvaluationTest` / `mf:UpdateEvaluationTest` entries with
//! their `qt:`/`ut:` action descriptions, plus the four
//! `mf:{Positive,Negative}[Update]SyntaxTest*` kinds (action = the bare file).

use crate::rdf::{as_node, iri_to_path, MiniGraph};
use oxrdf::{NamedOrBlankNode, Term};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

pub const MF: &str = "http://www.w3.org/2001/sw/DataAccess/tests/test-manifest#";
pub const QT: &str = "http://www.w3.org/2001/sw/DataAccess/tests/test-query#";
pub const UT: &str = "http://www.w3.org/2009/sparql/tests/test-update#";
pub const DAWGT: &str = "http://www.w3.org/2001/sw/DataAccess/tests/test-dawg#";
const RDFS_LABEL: &str = "http://www.w3.org/2000/01/rdf-schema#label";

#[derive(Debug, Clone, PartialEq)]
pub enum EntryKind {
    QueryEval,
    UpdateEval,
    /// `mf:PositiveSyntaxTest*` / `mf:PositiveUpdateSyntaxTest*` — the document
    /// must parse. `update` selects `parse_update` over `parse_query`.
    PositiveSyntax {
        update: bool,
    },
    /// `mf:NegativeSyntaxTest*` / `mf:NegativeUpdateSyntaxTest*` — the document
    /// must be REJECTED by the parser.
    NegativeSyntax {
        update: bool,
    },
    /// Protocol / CSV-format / … tests — out of scope for this runner.
    Other(String),
}

/// One named graph in a test dataset: `(graph IRI, data file)`.
pub type GraphData = (String, PathBuf);

#[derive(Debug, Clone, Default)]
pub struct QueryAction {
    pub query: Option<PathBuf>,
    pub data: Vec<PathBuf>,
    pub graph_data: Vec<GraphData>,
    /// `sd:entailmentRegime` / `qt:serviceData` present — feature the SPARQL
    /// evaluation runner skips (the inference runner handles regimes it knows).
    pub unsupported_feature: Option<String>,
    /// The `sd:entailmentRegime` IRIs of the action (e.g. `ent:RDFS`), when
    /// present — consumed by the entailment-regime runner in `inference`.
    pub entailment_regimes: Vec<String>,
    /// sq-kuvu3 (epic sq-pbz04) — the `sd:EntailmentProfile` IRIs of
    /// the action (e.g. `pr:QL`), when present. A test lists every OWL 2 profile
    /// its expected answers are sanctioned under; the EXPERIMENTAL OWL 2 QL
    /// query-rewriting arm (`inference::sparql_entail`, behind the opt-in
    /// `ql-experimental` feature) selects the `pr:QL`-tagged cases and reports
    /// what the `sparq-reason-ql` rewriter genuinely computes — as
    /// experimental/OutOfScope, never a graduated conformance pass.
    pub entailment_profiles: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct UpdateState {
    pub data: Vec<PathBuf>,
    pub graph_data: Vec<GraphData>,
}

#[derive(Debug, Clone)]
pub struct TestEntry {
    /// The entry IRI (test id).
    pub id: String,
    pub name: String,
    /// Leaf-manifest directory relative to the suites root, e.g. `sparql11/aggregates`.
    pub suite: String,
    pub kind: EntryKind,
    pub withdrawn: bool,
    pub action: QueryAction,
    /// Query tests: expected-result file.
    pub result_file: Option<PathBuf>,
    /// Update tests: `ut:request` plus pre/post dataset states.
    pub update_request: Option<PathBuf>,
    pub update_pre: UpdateState,
    pub update_post: UpdateState,
}

/// Recursively loads a manifest (following `mf:include`) and appends its test
/// entries. `suite_root` is the directory suite labels are made relative to.
pub fn collect(
    manifest_path: &Path,
    suite_root: &Path,
    out: &mut Vec<TestEntry>,
) -> Result<(), String> {
    let root = suite_root.canonicalize().map_err(|e| e.to_string())?;
    let mut entries = Vec::new();
    for (path, graph) in documents(manifest_path)? {
        collect_file(&path, &graph, &root, &mut entries)?;
    }
    let mut ids: HashSet<String> = out.iter().map(|e| e.id.clone()).collect();
    out.extend(entries.into_iter().filter(|e| ids.insert(e.id.clone())));
    Ok(())
}

/// Load each included document once, keeping blank node labels local.
pub(crate) fn documents(path: &Path) -> Result<Vec<(PathBuf, MiniGraph)>, String> {
    let mut seen = HashSet::new();
    let mut stack = vec![path.to_path_buf()];
    let mut docs = Vec::new();
    while let Some(path) = stack.pop() {
        let path = path
            .canonicalize()
            .map_err(|e| format!("{}: {e}", path.display()))?;
        if !seen.insert(path.clone()) {
            continue;
        }
        let g = MiniGraph::load(&path)?;
        let mut children = Vec::new();
        for t in &g.triples {
            if t.predicate.as_str() != format!("{MF}include") {
                continue;
            }
            match &t.object {
                Term::NamedNode(n) if n.as_str().starts_with("file:") => {
                    children.push(local_file(&t.object)?)
                }
                head => {
                    for item in g.checked_list(head)? {
                        children.push(local_file(&item)?);
                    }
                }
            }
        }
        stack.extend(children.into_iter().rev());
        docs.push((path, g));
    }
    Ok(docs)
}

fn collect_file(
    manifest_path: &Path,
    g: &MiniGraph,
    suite_root: &Path,
    out: &mut Vec<TestEntry>,
) -> Result<(), String> {
    let manifests = g.subjects_with_type(&format!("{MF}Manifest"));
    if manifests.is_empty() {
        return Err(format!("{} has no mf:Manifest", manifest_path.display()));
    }
    let suite = manifest_path
        .parent()
        .and_then(|d| d.strip_prefix(suite_root).ok())
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| manifest_path.display().to_string());

    for m in &manifests {
        for head in g.objects(m, &format!("{MF}entries")) {
            for item in g.checked_list(head)? {
                let node = as_node(&item).ok_or("manifest entry is not a resource")?;
                out.push(parse_entry(g, &node, &suite)?);
            }
        }
    }
    Ok(())
}

fn local_file(term: &Term) -> Result<PathBuf, String> {
    if let Term::NamedNode(n) = term {
        if let Some(path) = iri_to_path(n.as_str()) {
            return Ok(path);
        }
    }
    Err(format!("expected a local document, got {term}"))
}

fn parse_entry(g: &MiniGraph, node: &NamedOrBlankNode, suite: &str) -> Result<TestEntry, String> {
    let id = match node {
        NamedOrBlankNode::NamedNode(n) => n.as_str().to_string(),
        NamedOrBlankNode::BlankNode(b) => format!("_:{}", b.as_str()),
    };
    let types = g.types_of(node);
    // Local names of the entry's mf: types, version suffix stripped — the suites
    // use mf:PositiveSyntaxTest (1.0/1.2) and mf:PositiveSyntaxTest11 (1.1) etc.
    // for the same test shape.
    let local = |t: &String| -> Option<String> {
        t.strip_prefix(MF)
            .map(|n| n.trim_end_matches(|c: char| c.is_ascii_digit()).to_string())
    };
    let has = |name: &str| types.iter().filter_map(local).any(|n| n == name);
    let kind = if has("QueryEvaluationTest") {
        EntryKind::QueryEval
    } else if has("UpdateEvaluationTest") {
        EntryKind::UpdateEval
    } else if has("PositiveSyntaxTest") {
        EntryKind::PositiveSyntax { update: false }
    } else if has("NegativeSyntaxTest") {
        EntryKind::NegativeSyntax { update: false }
    } else if has("PositiveUpdateSyntaxTest") {
        EntryKind::PositiveSyntax { update: true }
    } else if has("NegativeUpdateSyntaxTest") {
        EntryKind::NegativeSyntax { update: true }
    } else {
        EntryKind::Other(
            types
                .first()
                .map(|t| t.rsplit(['#', '/']).next().unwrap_or(t).to_string())
                .unwrap_or_else(|| "untyped".into()),
        )
    };
    let name = g
        .str_object(node, &format!("{MF}name"))
        .unwrap_or_else(|| id.clone());
    let withdrawn = matches!(
        g.object(node, &format!("{DAWGT}approval")),
        Some(Term::NamedNode(n)) if n.as_str() == format!("{DAWGT}Withdrawn")
    );

    let mut entry = TestEntry {
        id,
        name,
        suite: suite.to_string(),
        kind,
        withdrawn,
        action: QueryAction::default(),
        result_file: None,
        update_request: None,
        update_pre: UpdateState::default(),
        update_post: UpdateState::default(),
    };

    if let Some(action_t) = g.object(node, &format!("{MF}action")) {
        if let Some(action) = as_node(action_t) {
            if entry.kind == EntryKind::UpdateEval {
                if let Some(request) = g.object(&action, &format!("{UT}request")) {
                    entry.update_request = Some(local_file(request)?);
                }
                entry.update_pre = parse_state(g, &action, UT)?;
            } else if !matches!(entry.kind, EntryKind::Other(_)) {
                entry.action = parse_query_action(g, &action, action_t)?;
            }
        }
    }
    let result = g.object(node, &format!("{MF}result"));
    if entry.kind == EntryKind::UpdateEval && !withdrawn {
        let state = result
            .and_then(as_node)
            .ok_or_else(|| format!("{id}: missing update result", id = entry.id))?;
        entry.update_post = parse_state(g, &state, UT)?;
    } else if let Some(Term::NamedNode(n)) = result {
        entry.result_file = iri_to_path(n.as_str());
    }
    Ok(entry)
}

fn parse_query_action(
    g: &MiniGraph,
    action: &NamedOrBlankNode,
    action_term: &Term,
) -> Result<QueryAction, String> {
    let state = parse_state(g, action, QT)?;
    let mut qa = QueryAction {
        data: state.data,
        graph_data: state.graph_data,
        ..Default::default()
    };
    match g.object(action, &format!("{QT}query")) {
        Some(query) => qa.query = Some(local_file(query)?),
        None => {
            if let Term::NamedNode(n) = action_term {
                qa.query = iri_to_path(n.as_str());
            }
        }
    }
    for (pred, feat) in [
        (
            "http://www.w3.org/ns/sparql-service-description#entailmentRegime",
            "entailment regime",
        ),
        (&format!("{QT}serviceData") as &str, "SERVICE / federation"),
    ] {
        if g.object(action, pred).is_some() {
            qa.unsupported_feature = Some(feat.to_string());
        }
    }
    for (property, values) in [
        ("entailmentRegime", &mut qa.entailment_regimes),
        ("EntailmentProfile", &mut qa.entailment_profiles),
    ] {
        let predicate = format!("http://www.w3.org/ns/sparql-service-description#{property}");
        for term in g.objects(action, &predicate) {
            if let Term::NamedNode(n) = term {
                values.push(n.as_str().to_string());
            } else {
                for item in g.checked_list(term)? {
                    let Term::NamedNode(n) = item else {
                        return Err(format!("{property} must contain IRIs"));
                    };
                    values.push(n.into_string());
                }
            }
        }
    }
    Ok(qa)
}

fn parse_state(g: &MiniGraph, node: &NamedOrBlankNode, ns: &str) -> Result<UpdateState, String> {
    let mut st = UpdateState::default();
    for d in g.objects(node, &format!("{ns}data")) {
        st.data.push(local_file(d)?);
    }
    for gd in g.objects(node, &format!("{ns}graphData")) {
        let graph = as_node(gd).ok_or("invalid graphData")?;
        if let Some(file) = g.object(&graph, &format!("{ns}graph")) {
            let label = g
                .str_object(&graph, RDFS_LABEL)
                .ok_or("missing graph label")?;
            st.graph_data.push((label, local_file(file)?));
        } else if let Term::NamedNode(n) = gd {
            st.graph_data
                .push((n.as_str().to_string(), local_file(gd)?));
        } else {
            return Err("missing graph document".into());
        }
    }
    Ok(st)
}
