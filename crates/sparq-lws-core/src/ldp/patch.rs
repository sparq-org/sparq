// AUTHORED-BY Claude Opus 4.8
//! The Solid **N3 Patch** (`text/n3`) and the supported subset of SPARQL Update, applied to the
//! triples of one resource.
//!
//! What an N3 Patch may look like and what its `solid:where` means live in [`sparq_n3_patch`],
//! which `sparq-server` uses too (<https://solidproject.org/TR/protocol#n3-patch>). This module maps
//! its outcomes to this server's errors: a document that is not one valid patch is a `422`, and a
//! patch that does not fit the resource (no variable mapping or several, or a delete of an absent
//! triple) is a `409`. Applying the changes is done here.

use std::collections::{HashMap, HashSet};

use oxrdf::{NamedOrBlankNode, Term, Triple};
use sparq_n3_patch::{Changes, PatchError, ResolveError};
pub use sparq_n3_patch::{N3Patch, PatTerm, PatTriple};

use crate::error::ServerError;

/// Parse a `text/n3` Solid N3 Patch document, resolving relative IRIs against `base_iri`.
pub fn parse_n3_patch(body: &[u8], base_iri: &str) -> Result<N3Patch, ServerError> {
    sparq_n3_patch::parse(body, Some(base_iri)).map_err(|e| match e {
        PatchError::BaseIri(_) => ServerError::BadRequest(e.to_string()),
        _ => ServerError::UnprocessablePatch(e.to_string()),
    })
}

/// The most work a patch's `solid:where` may be, in the steps of [`N3Patch::resolve`]. Its first
/// condition reads the whole resource, and each later one may again for every candidate so far.
const MAX_STEPS: usize = 2_000_000;

/// The concrete triples `patch` deletes from and inserts into `graph`.
fn resolve(patch: &N3Patch, graph: &HashSet<&Triple>) -> Result<Changes, ServerError> {
    patch.resolve(graph, MAX_STEPS).map_err(|e| match e {
        ResolveError::Conflict(conflict) => ServerError::Conflict(conflict.to_string()),
        ResolveError::Invalid(rule) => ServerError::UnprocessablePatch(rule.into()),
        ResolveError::TooMuchWork => {
            ServerError::UnprocessablePatch("the solid:where clause takes too much work to solve".into())
        }
        ResolveError::Graph(never) => match never {},
    })
}

/// The N-Triples text an unconditional, insert-only `patch` appends to a Turtle document: one
/// statement a line. Appending it, on a line of its own, to a well-formed Turtle document gives a
/// well-formed document whose graph is the union, without parsing what is stored: every blank
/// node the patch inserts (a SPARQL `INSERT DATA` may hold them, triple terms included) is given
/// a fresh random label, so none can meet a label the document uses. `None` for any other patch.
pub fn appended_ntriples(patch: &N3Patch) -> Option<Result<String, ServerError>> {
    if !patch.conditions.is_empty() || !patch.deletes.is_empty() {
        return None;
    }
    Some(resolve(patch, &HashSet::new()).map(|changes| {
        let mut fresh = HashMap::new();
        let mut text = String::new();
        for t in changes.inserts {
            text.push_str(&relabeled(&t, &mut fresh).to_string());
            text.push_str(" .\n");
        }
        text
    }))
}

/// `t` with each blank node in it, triple terms included, replaced by the fresh one `fresh` holds
/// for its label (made on first use).
fn relabeled(t: &Triple, fresh: &mut HashMap<oxrdf::BlankNode, oxrdf::BlankNode>) -> Triple {
    let subject = match &t.subject {
        NamedOrBlankNode::BlankNode(b) => {
            NamedOrBlankNode::BlankNode(fresh.entry(b.clone()).or_default().clone())
        }
        other => other.clone(),
    };
    let object = match &t.object {
        Term::BlankNode(b) => Term::BlankNode(fresh.entry(b.clone()).or_default().clone()),
        Term::Triple(inner) => Term::Triple(Box::new(relabeled(inner, fresh))),
        other => other.clone(),
    };
    Triple::new(subject, t.predicate.clone(), object)
}

/// Apply a parsed patch to the target's existing triples, returning the new triple set.
///
/// The result keeps the order of the triples that stay and appends the new ones, with no triple
/// twice, so inserting a triple the target has changes nothing.
pub fn apply_patch(existing: &[Triple], patch: &N3Patch) -> Result<Vec<Triple>, ServerError> {
    let mut graph = HashSet::with_capacity(existing.len() + patch.inserts.len());
    let mut result: Vec<&Triple> = Vec::with_capacity(existing.len() + patch.inserts.len());
    result.extend(existing.iter().filter(|t| graph.insert(*t)));
    let changes = resolve(patch, &graph)?;
    if !changes.deletes.is_empty() {
        for t in &changes.deletes {
            graph.remove(t);
        }
        result.retain(|t| graph.contains(t));
    }
    result.extend(changes.inserts.iter().filter(|t| graph.insert(t)));
    Ok(result.into_iter().cloned().collect())
}

/// The PATCH document language, selected from the request `Content-Type`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PatchKind {
    /// `text/n3` — the Solid N3 Patch (insert/delete + `solid:where`).
    N3,
    /// `application/sparql-update` — the SPARQL 1.1 Update language. We support the **`INSERT DATA` /
    /// `DELETE DATA`** subset (concrete triples, no `WHERE` solver), which is what the Solid Protocol
    /// containment scenarios use; a templated `DELETE/INSERT … WHERE` is rejected (422) until the
    /// solver lands.
    SparqlUpdate,
}

/// Classify a PATCH `Content-Type` into a supported [`PatchKind`].
///
/// An ABSENT Content-Type is a 400 Bad Request (`content-type-reject` — a write MUST declare its
/// type); a PRESENT-but-unsupported type is a 415. The two Solid PATCH media types are `text/n3` and
/// `application/sparql-update`.
pub fn classify_patch_media_type(content_type: Option<&str>) -> Result<PatchKind, ServerError> {
    let raw =
        content_type.ok_or_else(|| ServerError::BadRequest("missing PATCH content-type".into()))?;
    let essence = raw
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    match essence.as_str() {
        "text/n3" => Ok(PatchKind::N3),
        "application/sparql-update" => Ok(PatchKind::SparqlUpdate),
        other => Err(ServerError::UnsupportedMediaType(other.to_string())),
    }
}

/// Parse the supported `application/sparql-update` subset (`INSERT DATA { … }` / `DELETE DATA { … }`)
/// into the same [`N3Patch`] shape the N3 engine applies.
///
/// Only the **concrete-data** forms are supported: `INSERT DATA { triples }` and
/// `DELETE DATA { triples }` (each optional, both may appear). The inner group is a set of ground
/// triples in Turtle syntax, so it is parsed with the vetted `oxttl` Turtle parser (the house rule —
/// never hand-parse RDF), resolving relative IRIs against `base_iri`. A templated
/// `DELETE/INSERT … WHERE`, a `WITH`/`USING`, or any graph-management verb is **rejected (422)** — the
/// `WHERE` solver is not wired for SPARQL-Update yet, and silently ignoring it would mis-apply the
/// patch. The braces are extracted by depth-tracked scanning (no nested groups in `… DATA`).
pub fn parse_sparql_update(body: &[u8], base_iri: &str) -> Result<N3Patch, ServerError> {
    let text = std::str::from_utf8(body)
        .map_err(|_| ServerError::UnprocessablePatch("SPARQL-Update must be UTF-8".into()))?;

    let mut inserts: Vec<PatTriple> = Vec::new();
    let mut deletes: Vec<PatTriple> = Vec::new();
    let mut fresh = HashMap::new();
    let mut saw_any = false;
    // Collected SPARQL prologue declarations, translated to Turtle so the `oxttl` parser of each DATA
    // group sees the prefixes. A SPARQL `PREFIX p: <iri>` becomes Turtle `@prefix p: <iri> .`; a
    // SPARQL `BASE <iri>` becomes `@base <iri> .`.
    let mut prologue = String::new();
    // Scan the body case-insensitively for `INSERT DATA` / `DELETE DATA`, parsing each `{ … }` block.
    // Anything that is not one of these two concrete-data verbs (e.g. a bare `DELETE`/`INSERT` with a
    // WHERE, `WITH`, `LOAD`, `CLEAR`, …) is unsupported and fails closed. `to_ascii_lowercase` only
    // remaps ASCII A–Z, so `lower` shares byte indices with `text` (slicing stays in sync).
    let lower = text.to_ascii_lowercase();
    let mut cursor = 0usize;
    while cursor < text.len() {
        // Skip whitespace, then an OPTIONAL `;` operation separator (SPARQL 1.1 Update separates
        // operations with `;`, e.g. `DELETE DATA { … } ; INSERT DATA { … }`, and permits a trailing
        // `;`). We accept and skip it between supported INSERT DATA / DELETE DATA operations — applied
        // in order via the shared engine — and re-skip whitespace after it. (Without this, a standard
        // semicolon-separated multi-op patch hit the unsupported-verb branch and 422'd.)
        let lo = &lower[cursor..];
        let ws = lo.len() - lo.trim_start().len();
        cursor += ws;
        let lo = &lower[cursor..];
        if let Some(rest) = lo.strip_prefix(';') {
            cursor += lo.len() - rest.len(); // advance past the ';'
            let lo = &lower[cursor..];
            let ws = lo.len() - lo.trim_start().len();
            cursor += ws;
        }
        let lo = &lower[cursor..];
        if lo.is_empty() {
            break;
        }
        // SPARQL `PREFIX p: <iri>` / `BASE <iri>` declarations: consume to end of line and translate
        // to a Turtle `@prefix`/`@base … .` for the DATA-group parser. A `@`-prefixed Turtle-style
        // prologue (`@prefix … .`) is also accepted and copied through verbatim.
        if lo.starts_with("prefix")
            || lo.starts_with("base")
            || lo.starts_with("@prefix")
            || lo.starts_with("@base")
        {
            let nl = text[cursor..].find('\n').unwrap_or(text.len() - cursor);
            let line = text[cursor..cursor + nl].trim();
            if line.starts_with('@') {
                // Already Turtle-shaped; keep as-is (ensure it terminates with a '.').
                let stmt = line.trim_end_matches('.').trim();
                prologue.push_str(stmt);
                prologue.push_str(" .\n");
            } else {
                // SPARQL prologue → Turtle directive (lower-cased keyword).
                let mut parts = line.splitn(2, char::is_whitespace);
                let kw = parts.next().unwrap_or("").to_ascii_lowercase();
                let body = parts
                    .next()
                    .unwrap_or("")
                    .trim()
                    .trim_end_matches('.')
                    .trim();
                prologue.push('@');
                prologue.push_str(&kw);
                prologue.push(' ');
                prologue.push_str(body);
                prologue.push_str(" .\n");
            }
            cursor += nl;
            continue;
        }
        let kind = if lo.starts_with("insert data") {
            cursor += "insert data".len();
            Some(false)
        } else if lo.starts_with("delete data") {
            cursor += "delete data".len();
            Some(true)
        } else {
            None
        };
        let Some(is_delete) = kind else {
            // An unsupported verb (templated INSERT/DELETE with WHERE, WITH, LOAD, CLEAR, …).
            return Err(ServerError::UnprocessablePatch(
                "only INSERT DATA / DELETE DATA SPARQL-Update is supported".into(),
            ));
        };
        // Find the `{ … }` group.
        let after = &text[cursor..];
        let open = after.find('{').ok_or_else(|| {
            ServerError::UnprocessablePatch("SPARQL-Update DATA block missing '{'".into())
        })?;
        let group_start = cursor + open + 1;
        // DATA blocks contain no nested groups; the matching close is the next '}'.
        let close_rel = text[group_start..].find('}').ok_or_else(|| {
            ServerError::UnprocessablePatch("SPARQL-Update DATA block missing '}'".into())
        })?;
        let group = &text[group_start..group_start + close_rel];
        // Parse the group as Turtle WITH the collected prologue prepended (so prefixed names resolve).
        let with_prologue = format!("{prologue}{group}");
        let triples = parse_to_concrete_triples(
            &with_prologue,
            base_iri,
            (!is_delete).then_some(&mut fresh),
        )?;
        if is_delete {
            deletes.extend(triples);
        } else {
            inserts.extend(triples);
        }
        saw_any = true;
        cursor = group_start + close_rel + 1;
    }

    if !saw_any || (inserts.is_empty() && deletes.is_empty()) {
        return Err(ServerError::UnprocessablePatch(
            "SPARQL-Update must contain a non-empty INSERT DATA / DELETE DATA".into(),
        ));
    }

    Ok(N3Patch {
        conditions: Vec::new(),
        deletes,
        inserts,
    })
}

/// Parse a Turtle triple block into concrete (variable-free) [`PatTriple`]s, resolving relative IRIs
/// against `base_iri`. Used by the SPARQL-Update `INSERT/DELETE DATA` path. With `fresh`, each
/// blank node (triple terms included) becomes a new one, one per label across the request, so an
/// inserted blank node never merges with one the target document holds.
fn parse_to_concrete_triples(
    group: &str,
    base_iri: &str,
    mut fresh: Option<&mut HashMap<oxrdf::BlankNode, oxrdf::BlankNode>>,
) -> Result<Vec<PatTriple>, ServerError> {
    use oxttl::TurtleParser;
    let parser = TurtleParser::new()
        .with_base_iri(base_iri)
        .map_err(|e| ServerError::BadRequest(format!("invalid base IRI: {e}")))?;
    let mut out = Vec::new();
    for t in parser.for_slice(group.as_bytes()) {
        let t = t.map_err(|e| {
            ServerError::UnprocessablePatch(format!("invalid SPARQL-Update DATA triple: {e}"))
        })?;
        let t = match fresh.as_deref_mut() {
            Some(fresh) => relabeled(&t, fresh),
            None => t,
        };
        // A DATA block holds GROUND triples; every term is carried through as a concrete
        // [`PatTerm::Term`] (the apply engine treats these as ground, with the empty binding). The
        // containment scenarios use only IRIs/literals.
        out.push(PatTriple {
            subject: PatTerm::Term(Term::from(t.subject)),
            predicate: PatTerm::Term(Term::NamedNode(t.predicate)),
            object: PatTerm::Term(t.object),
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &str = "https://pod.example/alice/data";

    const PREFIXES: &str = "@prefix solid: <http://www.w3.org/ns/solid/terms#> .\n\
        @prefix foaf: <http://xmlns.com/foaf/0.1/> .\n";

    fn triple(s: &str, p: &str, o_literal: &str) -> Triple {
        Triple::new(
            oxrdf::NamedNode::new(s).unwrap(),
            oxrdf::NamedNode::new(p).unwrap(),
            oxrdf::Literal::new_simple_literal(o_literal),
        )
    }

    /// A triple whose object is a named node (for where-binding tests where vars bind to IRIs).
    fn triple_obj_iri(s: &str, p: &str, o: &str) -> Triple {
        Triple::new(
            oxrdf::NamedNode::new(s).unwrap(),
            oxrdf::NamedNode::new(p).unwrap(),
            oxrdf::NamedNode::new(o).unwrap(),
        )
    }

    /// Build a concrete (variable-free) triple pattern with a literal object, for the programmatic
    /// `N3Patch` construction tests below.
    fn concrete_pat_triple(s: &str, p: &str, o_literal: &str) -> PatTriple {
        PatTriple {
            subject: PatTerm::Term(Term::NamedNode(oxrdf::NamedNode::new(s).unwrap())),
            predicate: PatTerm::Term(Term::NamedNode(oxrdf::NamedNode::new(p).unwrap())),
            object: PatTerm::Term(Term::Literal(oxrdf::Literal::new_simple_literal(o_literal))),
        }
    }

    #[test]
    fn media_type_selects_n3_or_sparql_update() {
        assert_eq!(
            classify_patch_media_type(Some("text/n3")).unwrap(),
            PatchKind::N3
        );
        assert_eq!(
            classify_patch_media_type(Some("text/n3; charset=utf-8")).unwrap(),
            PatchKind::N3
        );
        // SPARQL-Update (INSERT/DELETE DATA subset) is now supported.
        assert_eq!(
            classify_patch_media_type(Some("application/sparql-update")).unwrap(),
            PatchKind::SparqlUpdate
        );
        // An unsupported PATCH type ⇒ 415, never a silent accept.
        assert_eq!(
            classify_patch_media_type(Some("application/json"))
                .unwrap_err()
                .status()
                .as_u16(),
            415
        );
        // An ABSENT Content-Type ⇒ 400 (content-type-reject), distinct from unsupported-415.
        assert_eq!(
            classify_patch_media_type(None)
                .unwrap_err()
                .status()
                .as_u16(),
            400
        );
    }

    #[test]
    fn sparql_update_insert_delete_data_parses_to_concrete_triples() {
        let doc = "PREFIX foaf: <http://xmlns.com/foaf/0.1/>\n\
            DELETE DATA { <#me> foaf:name \"Old\" . }\n\
            INSERT DATA { <#me> foaf:name \"New\" . }\n";
        let patch = parse_sparql_update(doc.as_bytes(), BASE).unwrap();
        assert!(patch.conditions.is_empty());
        assert_eq!(patch.deletes.len(), 1);
        assert_eq!(patch.inserts.len(), 1);
    }

    #[test]
    fn sparql_update_accepts_semicolon_separated_multi_op() {
        // Regression (roborev Medium): a standard `;`-separated multi-op patch must parse — the parser
        // previously 422'd on the `;` between DELETE DATA and INSERT DATA. Both ops apply, in order.
        let doc = "PREFIX foaf: <http://xmlns.com/foaf/0.1/>\n\
            DELETE DATA { <#me> foaf:name \"Old\" . } ; INSERT DATA { <#me> foaf:name \"New\" . }\n";
        let patch = parse_sparql_update(doc.as_bytes(), BASE).unwrap();
        assert!(patch.conditions.is_empty());
        assert_eq!(patch.deletes.len(), 1);
        assert_eq!(patch.inserts.len(), 1);

        // And it applies end-to-end through the shared engine: Old → New.
        let existing = vec![triple(
            "https://pod.example/alice/data#me",
            "http://xmlns.com/foaf/0.1/name",
            "Old",
        )];
        let result = apply_patch(&existing, &patch).unwrap();
        assert_eq!(
            result,
            vec![triple(
                "https://pod.example/alice/data#me",
                "http://xmlns.com/foaf/0.1/name",
                "New"
            )]
        );
    }

    #[test]
    fn sparql_update_accepts_trailing_semicolon() {
        // A trailing `;` after the last operation is also tolerated (SPARQL 1.1 permits it).
        let doc = "PREFIX foaf: <http://xmlns.com/foaf/0.1/>\n\
            INSERT DATA { <#me> foaf:name \"New\" . } ;\n";
        let patch = parse_sparql_update(doc.as_bytes(), BASE).unwrap();
        assert_eq!(patch.inserts.len(), 1);
        assert!(patch.deletes.is_empty());
    }

    #[test]
    fn sparql_update_rejects_templated_where() {
        // A templated `DELETE … WHERE` is not the supported DATA subset ⇒ 422 (never silently ignored).
        let doc = "DELETE { ?s ?p ?o } WHERE { ?s ?p ?o }";
        let err = parse_sparql_update(doc.as_bytes(), BASE).unwrap_err();
        assert_eq!(err.status().as_u16(), 422);
    }

    #[test]
    fn parses_insert_and_delete() {
        let doc = format!(
            "{PREFIXES}\
            _:patch a solid:InsertDeletePatch;\n\
              solid:deletes {{ <#me> foaf:name \"Old\" . }};\n\
              solid:inserts {{ <#me> foaf:name \"New\" . }}.\n"
        );
        let patch = parse_n3_patch(doc.as_bytes(), BASE).unwrap();
        assert_eq!(patch.deletes.len(), 1);
        assert_eq!(patch.inserts.len(), 1);
        assert!(patch.conditions.is_empty());
        // Apply it and confirm the concrete instantiation resolved <#me> against the base.
        let existing = vec![triple(
            "https://pod.example/alice/data#me",
            "http://xmlns.com/foaf/0.1/name",
            "Old",
        )];
        let result = apply_patch(&existing, &patch).unwrap();
        assert_eq!(
            result,
            vec![triple(
                "https://pod.example/alice/data#me",
                "http://xmlns.com/foaf/0.1/name",
                "New"
            )]
        );
    }

    #[test]
    fn insert_only_patch_is_valid() {
        let doc = format!(
            "{PREFIXES}\
            _:patch a solid:InsertDeletePatch; solid:inserts {{ <#me> foaf:name \"Alice\" . }}.\n"
        );
        let patch = parse_n3_patch(doc.as_bytes(), BASE).unwrap();
        assert!(patch.deletes.is_empty());
        assert_eq!(patch.inserts.len(), 1);
    }

    #[test]
    fn empty_patch_is_rejected() {
        let doc = format!("{PREFIXES}_:patch a solid:InsertDeletePatch.\n");
        let err = parse_n3_patch(doc.as_bytes(), BASE).unwrap_err();
        assert_eq!(err.status().as_u16(), 422);
    }

    // --- where-clause solver tests -------------------------------------------------------------

    /// A `where` matching exactly one solution drives a templated delete+insert (the happy path).
    #[test]
    fn where_single_binding_drives_delete_insert() {
        // The classic "rename" patch: bind ?name to the current value, delete it, insert the new one.
        let doc = format!(
            "{PREFIXES}\
            _:patch a solid:InsertDeletePatch; solid:where   {{ <#me> foaf:name ?name . }};\n\
              solid:deletes {{ <#me> foaf:name ?name . }};\n\
              solid:inserts {{ <#me> foaf:name \"New\" . }}.\n"
        );
        let patch = parse_n3_patch(doc.as_bytes(), BASE).unwrap();
        assert_eq!(patch.conditions.len(), 1);

        let existing = vec![triple(
            "https://pod.example/alice/data#me",
            "http://xmlns.com/foaf/0.1/name",
            "Old",
        )];
        let result = apply_patch(&existing, &patch).unwrap();
        assert_eq!(result.len(), 1);
        assert!(result.contains(&triple(
            "https://pod.example/alice/data#me",
            "http://xmlns.com/foaf/0.1/name",
            "New"
        )));
        assert!(!result.contains(&triple(
            "https://pod.example/alice/data#me",
            "http://xmlns.com/foaf/0.1/name",
            "Old"
        )));
    }

    /// A multi-pattern `where` conjunctively joins on a shared variable and binds it once.
    #[test]
    fn where_conjunctive_join_on_shared_var() {
        // where { <#me> foaf:knows ?p . ?p foaf:name ?n } — join ?p across two patterns.
        let doc = format!(
            "{PREFIXES}\
            _:patch a solid:InsertDeletePatch; solid:where {{ <#me> foaf:knows ?p . ?p foaf:name ?n . }};\n\
              solid:inserts {{ <#me> foaf:name ?n . }}.\n"
        );
        let patch = parse_n3_patch(doc.as_bytes(), BASE).unwrap();
        let existing = vec![
            triple_obj_iri(
                "https://pod.example/alice/data#me",
                "http://xmlns.com/foaf/0.1/knows",
                "https://pod.example/bob#me",
            ),
            triple(
                "https://pod.example/bob#me",
                "http://xmlns.com/foaf/0.1/name",
                "Bob",
            ),
        ];
        let result = apply_patch(&existing, &patch).unwrap();
        // ?n bound to "Bob" via the join ⇒ inserts <#me> foaf:name "Bob".
        assert!(result.contains(&triple(
            "https://pod.example/alice/data#me",
            "http://xmlns.com/foaf/0.1/name",
            "Bob"
        )));
    }

    /// Spec: a `where` with ZERO solutions ⇒ 409 Conflict (NOT a silent no-op).
    #[test]
    fn where_zero_solutions_is_409() {
        let doc = format!(
            "{PREFIXES}\
            _:patch a solid:InsertDeletePatch; solid:where   {{ <#me> foaf:name ?name . }};\n\
              solid:deletes {{ <#me> foaf:name ?name . }};\n\
              solid:inserts {{ <#me> foaf:name \"New\" . }}.\n"
        );
        let patch = parse_n3_patch(doc.as_bytes(), BASE).unwrap();
        // Target has NO foaf:name triple ⇒ the where can't be satisfied.
        let existing = vec![triple(
            "https://pod.example/alice/data#me",
            "http://xmlns.com/foaf/0.1/age",
            "30",
        )];
        let err = apply_patch(&existing, &patch).unwrap_err();
        assert_eq!(err.status().as_u16(), 409);
    }

    /// Spec: a `where` with MULTIPLE solutions ⇒ 409 Conflict (Solid N3 Patch requires exactly one
    /// mapping — it does NOT fan out per solution the way a SPARQL DELETE/INSERT WHERE would).
    #[test]
    fn where_multiple_solutions_is_409() {
        let doc = format!(
            "{PREFIXES}\
            _:patch a solid:InsertDeletePatch; solid:where   {{ <#me> foaf:name ?name . }};\n\
              solid:deletes {{ <#me> foaf:name ?name . }}.\n"
        );
        let patch = parse_n3_patch(doc.as_bytes(), BASE).unwrap();
        // Two foaf:name values ⇒ two distinct bindings of ?name ⇒ multiple solutions ⇒ 409.
        let existing = vec![
            triple(
                "https://pod.example/alice/data#me",
                "http://xmlns.com/foaf/0.1/name",
                "Alice",
            ),
            triple(
                "https://pod.example/alice/data#me",
                "http://xmlns.com/foaf/0.1/name",
                "Alicia",
            ),
        ];
        let err = apply_patch(&existing, &patch).unwrap_err();
        assert_eq!(err.status().as_u16(), 409);
    }

    /// A `where` that binds a variable used to FILTER which delete applies: only the matched triple
    /// is removed, the other foaf:name-on-a-different-subject triple survives.
    #[test]
    fn where_filters_which_delete_applies() {
        // where { ?s foaf:age "30" . ?s foaf:name ?n } — pins ?s to the person aged 30, then deletes
        // only THAT person's name. A second person's name (different subject) is untouched.
        let doc = format!(
            "{PREFIXES}\
            _:patch a solid:InsertDeletePatch; solid:where   {{ ?s foaf:age \"30\" . ?s foaf:name ?n . }};\n\
              solid:deletes {{ ?s foaf:name ?n . }}.\n"
        );
        let patch = parse_n3_patch(doc.as_bytes(), BASE).unwrap();
        let alice_name = triple(
            "https://pod.example/alice/data#alice",
            "http://xmlns.com/foaf/0.1/name",
            "Alice",
        );
        let bob_name = triple(
            "https://pod.example/alice/data#bob",
            "http://xmlns.com/foaf/0.1/name",
            "Bob",
        );
        let existing = vec![
            triple(
                "https://pod.example/alice/data#alice",
                "http://xmlns.com/foaf/0.1/age",
                "30",
            ),
            alice_name.clone(),
            bob_name.clone(),
        ];
        let result = apply_patch(&existing, &patch).unwrap();
        // Alice (aged 30) loses her name; Bob keeps his; Alice's age survives.
        assert!(!result.contains(&alice_name));
        assert!(result.contains(&bob_name));
        assert!(result.contains(&triple(
            "https://pod.example/alice/data#alice",
            "http://xmlns.com/foaf/0.1/age",
            "30"
        )));
    }

    /// Spec: a variable in inserts/deletes that does NOT occur in `where` is a static 422.
    #[test]
    fn unbound_template_variable_is_422() {
        let doc = format!(
            "{PREFIXES}\
            _:patch a solid:InsertDeletePatch; solid:where   {{ <#me> foaf:name ?name . }};\n\
              solid:inserts {{ <#me> foaf:nick ?missing . }}.\n"
        );
        let err = parse_n3_patch(doc.as_bytes(), BASE).unwrap_err();
        assert_eq!(err.status().as_u16(), 422);
    }

    /// A variable in inserts/deletes WITHOUT any `where` clause is unbound ⇒ 422 (was the old
    /// "variables in inserts/deletes are deferred" rejection; now it's the spec's unbound-var rule).
    #[test]
    fn variable_in_template_without_where_is_422() {
        let doc = format!(
            "{PREFIXES}\
            _:patch a solid:InsertDeletePatch; solid:inserts {{ ?s foaf:name \"x\" . }}.\n"
        );
        let err = parse_n3_patch(doc.as_bytes(), BASE).unwrap_err();
        assert_eq!(err.status().as_u16(), 422);
    }

    /// Spec: blank nodes are forbidden in the inserts/deletes templates (422).
    #[test]
    fn blank_node_in_template_is_422() {
        let doc = format!(
            "{PREFIXES}\
            _:patch a solid:InsertDeletePatch; solid:inserts {{ <#me> foaf:knows _:someone . }}.\n"
        );
        let err = parse_n3_patch(doc.as_bytes(), BASE).unwrap_err();
        assert_eq!(err.status().as_u16(), 422);
    }

    /// An EMPTY where { } constrains nothing; the patch must then be fully concrete and applies as
    /// an unconditional insert/delete.
    #[test]
    fn empty_where_is_unconditional() {
        let doc = format!(
            "{PREFIXES}\
            _:patch a solid:InsertDeletePatch; solid:where {{ }};\n\
              solid:inserts {{ <#me> foaf:name \"Alice\" . }}.\n"
        );
        let patch = parse_n3_patch(doc.as_bytes(), BASE).unwrap();
        assert!(patch.conditions.is_empty());
        let result = apply_patch(&[], &patch).unwrap();
        assert_eq!(result.len(), 1);
    }

    // --- where-clause blank-node-as-existential-variable tests --------------------------------

    /// A blank node in `where` is an EXISTENTIAL VARIABLE, not a concrete term: `_:x foaf:name ?n`
    /// must match a subject by its predicate/object and bind, exactly as `?x foaf:name ?n` would.
    /// (Regression: blank nodes were previously parsed as concrete `Term::BlankNode`, which only
    /// matched the parser-generated id and so never matched a real named subject ⇒ a spurious 409.)
    #[test]
    fn where_blank_node_is_existential_variable() {
        // where { _:x foaf:age "30" . _:x foaf:name ?n } — _:x is an existential that binds to the
        // subject; ?n captures that subject's name; insert it onto <#me>.
        let doc = format!(
            "{PREFIXES}\
            _:patch a solid:InsertDeletePatch; solid:where {{ _:x foaf:age \"30\" . _:x foaf:name ?n . }};\n\
              solid:inserts {{ <#me> foaf:name ?n . }}.\n"
        );
        let patch = parse_n3_patch(doc.as_bytes(), BASE).unwrap();
        // Both where patterns share the existential _:x.
        assert_eq!(patch.conditions.len(), 2);
        let existing = vec![
            triple(
                "https://pod.example/alice/data#alice",
                "http://xmlns.com/foaf/0.1/age",
                "30",
            ),
            triple(
                "https://pod.example/alice/data#alice",
                "http://xmlns.com/foaf/0.1/name",
                "Alice",
            ),
        ];
        let result = apply_patch(&existing, &patch).unwrap();
        // _:x bound to <#alice> (aged 30), ?n bound to "Alice" ⇒ inserts <#me> foaf:name "Alice".
        assert!(result.contains(&triple(
            "https://pod.example/alice/data#me",
            "http://xmlns.com/foaf/0.1/name",
            "Alice"
        )));
    }

    /// A repeated blank-node LABEL within ONE `where` formula is the SAME existential and must
    /// unify consistently — i.e. it joins two patterns, exactly like a shared `?var` would. Here
    /// `_:x` must be the SAME subject across both patterns; only the subject satisfying both binds.
    #[test]
    fn where_repeated_blank_label_unifies_as_join() {
        // where { _:x foaf:knows <#bob> . _:x foaf:name ?n } — the join via _:x pins the person who
        // knows Bob; ?n is their name. Only Alice both knows Bob AND has a name here.
        let doc = format!(
            "{PREFIXES}\
            _:patch a solid:InsertDeletePatch; solid:where {{ _:x foaf:knows <#bob> . _:x foaf:name ?n . }};\n\
              solid:inserts {{ <#out> foaf:name ?n . }}.\n"
        );
        let patch = parse_n3_patch(doc.as_bytes(), BASE).unwrap();
        let existing = vec![
            // Alice knows Bob and has a name ⇒ satisfies the _:x join.
            triple_obj_iri(
                "https://pod.example/alice/data#alice",
                "http://xmlns.com/foaf/0.1/knows",
                "https://pod.example/alice/data#bob",
            ),
            triple(
                "https://pod.example/alice/data#alice",
                "http://xmlns.com/foaf/0.1/name",
                "Alice",
            ),
            // Carol has a name but does NOT know Bob ⇒ must NOT bind _:x (else this would be a 2nd
            // solution and a 409). The repeated-_:x join must exclude her.
            triple(
                "https://pod.example/alice/data#carol",
                "http://xmlns.com/foaf/0.1/name",
                "Carol",
            ),
        ];
        let result = apply_patch(&existing, &patch).unwrap();
        // Exactly one solution: _:x = <#alice>, ?n = "Alice".
        assert!(result.contains(&triple(
            "https://pod.example/alice/data#out",
            "http://xmlns.com/foaf/0.1/name",
            "Alice"
        )));
        // Carol's name must NOT have leaked through (the join excluded her).
        assert!(!result.contains(&triple(
            "https://pod.example/alice/data#out",
            "http://xmlns.com/foaf/0.1/name",
            "Carol"
        )));
    }

    /// The spec-faithful exactly-one-solution → otherwise-409 rule holds for the blank-node-as-var
    /// case too: TWO distinct subjects satisfying the existential ⇒ multiple solutions ⇒ 409.
    #[test]
    fn where_blank_var_multiple_solutions_is_409() {
        let doc = format!(
            "{PREFIXES}\
            _:patch a solid:InsertDeletePatch; solid:where {{ _:x foaf:name ?n . }};\n\
              solid:inserts {{ <#out> foaf:name ?n . }}.\n"
        );
        let patch = parse_n3_patch(doc.as_bytes(), BASE).unwrap();
        // Two subjects each have a name ⇒ two distinct (_:x, ?n) bindings ⇒ 409.
        let existing = vec![
            triple(
                "https://pod.example/alice/data#alice",
                "http://xmlns.com/foaf/0.1/name",
                "Alice",
            ),
            triple(
                "https://pod.example/alice/data#bob",
                "http://xmlns.com/foaf/0.1/name",
                "Bob",
            ),
        ];
        let err = apply_patch(&existing, &patch).unwrap_err();
        assert_eq!(err.status().as_u16(), 409);
    }

    /// And ZERO solutions for the blank-node-as-var case is also a 409 (not a no-op).
    #[test]
    fn where_blank_var_zero_solutions_is_409() {
        let doc = format!(
            "{PREFIXES}\
            _:patch a solid:InsertDeletePatch; solid:where {{ _:x foaf:name ?n . }};\n\
              solid:inserts {{ <#out> foaf:name ?n . }}.\n"
        );
        let patch = parse_n3_patch(doc.as_bytes(), BASE).unwrap();
        // No triple has a foaf:name ⇒ the existential can't bind ⇒ 409.
        let existing = vec![triple(
            "https://pod.example/alice/data#alice",
            "http://xmlns.com/foaf/0.1/age",
            "30",
        )];
        let err = apply_patch(&existing, &patch).unwrap_err();
        assert_eq!(err.status().as_u16(), 409);
    }

    /// A `where`-blank `_:x` and a SPARQL variable `?x` of the SAME spelling must NOT alias — they
    /// live in disjoint binding-key namespaces. Here `?x` and `_:x` bind to DIFFERENT subjects, so
    /// if they aliased the patch would spuriously 409 (clash) instead of yielding one solution.
    #[test]
    fn where_blank_and_named_var_same_spelling_do_not_alias() {
        // where { ?x foaf:knows _:x . _:x foaf:name ?n } — ?x is alice, _:x is bob; the spellings
        // collide but the namespaces don't, so this has exactly one solution.
        let doc = format!(
            "{PREFIXES}\
            _:patch a solid:InsertDeletePatch; solid:where {{ ?x foaf:knows _:x . _:x foaf:name ?n . }};\n\
              solid:inserts {{ <#out> foaf:name ?n . }}.\n"
        );
        let patch = parse_n3_patch(doc.as_bytes(), BASE).unwrap();
        let existing = vec![
            triple_obj_iri(
                "https://pod.example/alice/data#alice",
                "http://xmlns.com/foaf/0.1/knows",
                "https://pod.example/alice/data#bob",
            ),
            triple(
                "https://pod.example/alice/data#bob",
                "http://xmlns.com/foaf/0.1/name",
                "Bob",
            ),
        ];
        let result = apply_patch(&existing, &patch).unwrap();
        // ?x = <#alice>, _:x = <#bob>, ?n = "Bob" — one solution, no spurious clash.
        assert!(result.contains(&triple(
            "https://pod.example/alice/data#out",
            "http://xmlns.com/foaf/0.1/name",
            "Bob"
        )));
    }

    /// Blank nodes remain FORBIDDEN (422) in the inserts/deletes templates — the existential rule
    /// applies ONLY to `where`. (Guards against the fix accidentally relaxing the template rule.)
    #[test]
    fn blank_node_in_delete_template_is_422() {
        let doc = format!(
            "{PREFIXES}\
            _:patch a solid:InsertDeletePatch; solid:where   {{ <#me> foaf:name ?n . }};\n\
              solid:deletes {{ <#me> foaf:knows _:someone . }}.\n"
        );
        let err = parse_n3_patch(doc.as_bytes(), BASE).unwrap_err();
        assert_eq!(err.status().as_u16(), 422);
    }

    #[test]
    fn malformed_n3_is_rejected() {
        let err = parse_n3_patch(b"this is not n3 <<<", BASE).unwrap_err();
        // Either 422 (unprocessable patch parse) — never a silent accept.
        assert_eq!(err.status().as_u16(), 422);
    }

    #[test]
    fn apply_inserts_and_deletes() {
        let existing = vec![
            triple(
                "https://pod.example/alice/data#me",
                "http://xmlns.com/foaf/0.1/name",
                "Old",
            ),
            triple(
                "https://pod.example/alice/data#me",
                "http://xmlns.com/foaf/0.1/age",
                "30",
            ),
        ];
        let patch = N3Patch {
            conditions: vec![],
            deletes: vec![concrete_pat_triple(
                "https://pod.example/alice/data#me",
                "http://xmlns.com/foaf/0.1/name",
                "Old",
            )],
            inserts: vec![concrete_pat_triple(
                "https://pod.example/alice/data#me",
                "http://xmlns.com/foaf/0.1/name",
                "New",
            )],
        };
        let result = apply_patch(&existing, &patch).unwrap();
        assert_eq!(result.len(), 2);
        assert!(result.contains(&triple(
            "https://pod.example/alice/data#me",
            "http://xmlns.com/foaf/0.1/name",
            "New"
        )));
        assert!(!result.contains(&triple(
            "https://pod.example/alice/data#me",
            "http://xmlns.com/foaf/0.1/name",
            "Old"
        )));
    }

    #[test]
    fn deleting_an_absent_triple_is_a_conflict() {
        let existing = vec![triple(
            "https://pod.example/alice/data#me",
            "http://xmlns.com/foaf/0.1/name",
            "Alice",
        )];
        let patch = N3Patch {
            conditions: vec![],
            deletes: vec![concrete_pat_triple(
                "https://pod.example/alice/data#me",
                "http://xmlns.com/foaf/0.1/name",
                "NotThere",
            )],
            inserts: vec![],
        };
        let err = apply_patch(&existing, &patch).unwrap_err();
        assert_eq!(err.status().as_u16(), 409);
    }

    #[test]
    fn apply_is_idempotent_for_inserts() {
        let existing = vec![triple(
            "https://pod.example/alice/data#me",
            "http://xmlns.com/foaf/0.1/name",
            "Alice",
        )];
        let patch = N3Patch {
            conditions: vec![],
            deletes: vec![],
            inserts: vec![concrete_pat_triple(
                "https://pod.example/alice/data#me",
                "http://xmlns.com/foaf/0.1/name",
                "Alice",
            )],
        };
        // Inserting an existing triple is a no-op (set union), not a duplicate.
        let result = apply_patch(&existing, &patch).unwrap();
        assert_eq!(result.len(), 1);
    }

    /// The appended text joins the stored document's graph: the union, whatever prefixes, base
    /// and final comment the document has.
    #[test]
    fn an_appended_insert_is_the_union() {
        use crate::ldp::content::{parse_to_triples, RdfFormat};
        let base = "https://pod.example/doc";
        let stored = "@prefix ex: <https://e.example/> .\n@base <https://other.example/> .\n\
<#a> ex:p \"x\"@en . # no newline after this comment";
        let patch = parse_n3_patch(
            b"@prefix solid: <http://www.w3.org/ns/solid/terms#> .\n\
_:p a solid:InsertDeletePatch; solid:inserts { <#b> <https://e.example/q> \"v\\n\" , 3 . }.",
            base,
        )
        .unwrap();
        let text = appended_ntriples(&patch).unwrap().unwrap();
        let mut body = stored.as_bytes().to_vec();
        body.push(b'\n');
        body.extend_from_slice(text.as_bytes());
        let mut got = parse_to_triples(RdfFormat::Turtle, &body, base).unwrap();
        let mut want = parse_to_triples(RdfFormat::Turtle, stored.as_bytes(), base).unwrap();
        want.extend(apply_patch(&[], &patch).unwrap());
        let key = |t: &Triple| t.to_string();
        got.sort_by_key(key);
        want.sort_by_key(key);
        assert_eq!(got, want);
        // A blank node an INSERT DATA holds stays apart from one the document labels alike.
        let stored = "_:b1 <https://e.example/p> \"old\" .";
        let patch_b = parse_sparql_update(
            b"INSERT DATA { _:b1 <https://e.example/p> \"new\" . }",
            base,
        )
        .unwrap();
        let text = appended_ntriples(&patch_b).unwrap().unwrap();
        assert!(!text.contains("_:b1 "), "{text}");
        let body = format!("{stored}\n{text}");
        let got = parse_to_triples(RdfFormat::Turtle, body.as_bytes(), base).unwrap();
        assert_eq!(got.len(), 2);
        assert_ne!(got[0].subject, got[1].subject);
        // N-Triples and N-Quads documents take the same lines, into the default graph.
        for stored in [
            "<https://e.example/a> <https://e.example/p> \"x\" .",
            "<https://e.example/a> <https://e.example/p> \"x\" <https://e.example/g> .",
        ] {
            let body = format!("{stored}\n{text}");
            let quads: Vec<_> = oxttl::NQuadsParser::new()
                .for_slice(body.as_bytes())
                .collect::<Result<_, _>>()
                .unwrap();
            assert_eq!(quads.len(), 2, "{body}");
            assert!(quads[1].graph_name.is_default_graph());
            if !stored.contains("/g>") {
                let triples: Vec<_> = oxttl::NTriplesParser::new()
                    .for_slice(body.as_bytes())
                    .collect::<Result<_, _>>()
                    .unwrap();
                assert_eq!(triples.len(), 2, "{body}");
            }
        }
        // A reader's patch inserts them fresh too, one node per label across the request.
        let two = parse_sparql_update(
            b"INSERT DATA { _:b1 <https://e.example/p> \"a\" . } ; \
              INSERT DATA { _:b1 <https://e.example/p> \"b\" . }",
            base,
        )
        .unwrap();
        let stored_b1 = Triple::new(
            oxrdf::BlankNode::new("b1").unwrap(),
            oxrdf::NamedNode::new("https://e.example/p").unwrap(),
            oxrdf::Literal::new_simple_literal("old"),
        );
        let got = apply_patch(std::slice::from_ref(&stored_b1), &two).unwrap();
        assert_eq!(got.len(), 3);
        assert_eq!(got[1].subject, got[2].subject);
        assert_ne!(got[0].subject, got[1].subject);
        // Inside a triple term too, one label stays one fresh node.
        let b1 = oxrdf::BlankNode::new("b1").unwrap();
        let p = oxrdf::NamedNode::new("https://e.example/p").unwrap();
        let inner = Triple::new(b1.clone(), p.clone(), Term::from(b1.clone()));
        let outer = Triple::new(b1.clone(), p, Term::Triple(Box::new(inner)));
        let got = relabeled(&outer, &mut HashMap::new());
        let Term::Triple(got_inner) = &got.object else {
            panic!("{got}")
        };
        assert!(!got.to_string().contains("_:b1 "), "{got}");
        assert_eq!(got.subject, got_inner.subject);
        assert_eq!(Term::from(got.subject.clone()), got_inner.object);
        let deleting = N3Patch {
            deletes: patch.inserts.clone(),
            ..patch
        };
        assert!(appended_ntriples(&deleting).is_none());
    }
}
