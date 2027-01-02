//! One resource's index record, read in place from its own graph.
//!
//! Each lookup answers like the query of the same name in [`sparql`], for which the reader of the
//! HTTP backend is the reference (`read_plan_tests`), without parsing, planning and running one:
//! every request asks for several records, and a query for the records of a whole storage.

use std::sync::LazyLock;

use oxrdf::{NamedNode, Term};
use sparq_core::dict::NO_ID;
use sparq_core::Graph;

use super::super::sparq::{ResourceMeta, SparqError};
use super::super::{sparql, timestamp};
use super::{engine_err, term_value};

/// The reserved terms of a record.
struct Terms {
    record: String,
    content_type: String,
    blob_key: String,
    etag: String,
    modified: String,
    append_seq: String,
}

static TERMS: LazyLock<Terms> = LazyLock::new(|| Terms {
    record: sparql::s_record(),
    content_type: sparql::p_content_type(),
    blob_key: sparql::p_blob_key(),
    etag: sparql::p_etag(),
    modified: sparql::p_modified(),
    append_seq: sparql::p_append_seq(),
});

/// The graph name of `resource`. What is no IRI is refused, as a query naming it would be.
pub(super) fn name(resource: &str) -> Result<Term, SparqError> {
    let invalid = |_| SparqError::from(sparql::BuildError::InvalidIri);
    Ok(NamedNode::new(resource).map_err(invalid)?.into())
}

/// A resource's own graph, which holds its record.
struct Record<'a>(&'a Graph);

/// The record in the graph `name`; `None` when there is no such graph.
fn record<'a>(graph: &'a Graph, name: &Term, read: &str) -> Result<Option<Record<'a>>, SparqError> {
    let found = graph.try_named_graph(name);
    Ok(found
        .map_err(|e| engine_err(read, e.to_string()))?
        .map(Record))
}

impl Record<'_> {
    /// The pattern of the record's triples with `predicate`, unless the graph has no such term.
    fn pattern(&self, predicate: &str) -> Option<[Option<sparq_core::dict::Id>; 3]> {
        let id = |iri: &str| Some(self.0.dict().lookup_iri(iri)).filter(|id| *id != NO_ID);
        Some([Some(id(&TERMS.record)?), Some(id(predicate)?), None])
    }

    /// The values of `predicate`, `None` for one that no record holds. A record has one at most;
    /// what else the graph holds is read like the rows of a query.
    fn values(&self, predicate: &str) -> Vec<Option<String>> {
        let Some(pattern) = self.pattern(predicate) else {
            return Vec::new();
        };
        let scan = self.0.store().scan(&pattern);
        let value = |row| {
            let [_, _, value] = scan.to_spo(row);
            term_value(Some(&self.0.dict().term(value)))
        };
        scan.rows.iter().map(value).collect()
    }

    /// The first value of a field that every record has. One that no record holds is an error: left
    /// out, it would hide a resource, or the access rules nearest to one.
    fn required(
        &self,
        predicate: &str,
        read: &str,
        field: &str,
    ) -> Result<Option<String>, SparqError> {
        let values: Option<Vec<String>> = self.values(predicate).into_iter().collect();
        let missing = || SparqError::Backend(format!("fatal: {read} row missing {field}"));
        Ok(values.ok_or_else(missing)?.into_iter().next())
    }

    fn meta(&self, read: &str) -> Result<Option<ResourceMeta>, SparqError> {
        let fields = [
            self.required(&TERMS.content_type, read, "contentType"),
            self.required(&TERMS.blob_key, read, "blobKey"),
            self.required(&TERMS.etag, read, "etag"),
        ];
        // Without one of them there is no record, whatever the others hold.
        if fields.iter().any(|field| matches!(field, Ok(None))) {
            return Ok(None);
        }
        let [content_type, blob_key, etag] =
            fields.map(|field| field.map(Option::unwrap_or_default));
        let append_seq: Result<Vec<u64>, _> = (self.values(&TERMS.append_seq).iter().flatten())
            .map(|value| value.parse())
            .collect();
        Ok(Some(ResourceMeta {
            content_type: content_type?,
            blob_key: blob_key?,
            etag: etag?,
            // Absent or unreadable is `None`, which never makes a spurious 304.
            last_modified: (self.values(&TERMS.modified).into_iter().next().flatten())
                .and_then(|value| timestamp::from_xsd_datetime(&value)),
            append_seq: append_seq
                .map_err(|_| SparqError::Backend("invalid append sequence".into()))?
                .first()
                .copied()
                .unwrap_or(0),
        }))
    }
}

/// The metadata of the resource `name`, or `None` when it is not indexed.
pub(super) fn meta(
    graph: &Graph,
    name: &Term,
    read: &str,
) -> Result<Option<ResourceMeta>, SparqError> {
    record(graph, name, read)?.map_or(Ok(None), |record| record.meta(read))
}

/// Whether the resource `name` is indexed.
pub(super) fn exists(graph: &Graph, name: &Term) -> Result<bool, SparqError> {
    let record = record(graph, name, "exists")?;
    Ok(record.is_some_and(|record| !record.values(&TERMS.content_type).is_empty()))
}

/// The members of the container `name`, or `None` when there are more than `max_rows` of them or
/// their IRIs take more than `max_bytes`. The index counts them before any is read, so a listing
/// that is too long is refused unread.
pub(super) fn children(
    graph: &Graph,
    name: &Term,
    max_rows: usize,
    max_bytes: usize,
) -> Result<Option<Vec<String>>, SparqError> {
    let Some(record) = record(graph, name, "list_children")? else {
        return Ok(Some(Vec::new()));
    };
    let Some(pattern) = record.pattern(sparql::LDP_CONTAINS) else {
        return Ok(Some(Vec::new()));
    };
    let store = record.0.store();
    if store.estimate(&pattern) > max_rows {
        return Ok(None);
    }
    let scan = store.scan(&pattern);
    let mut children = Vec::with_capacity(scan.rows.len());
    let mut bytes = 0usize;
    for row in scan.rows.iter() {
        let [_, _, member] = scan.to_spo(row);
        // Anything but an IRI is a malformed index. To skip it would shorten the listing, on
        // which the refusal to delete a container with members depends.
        let Term::NamedNode(child) = record.0.dict().term(member) else {
            return Err(SparqError::Backend(
                "fatal: a containment member is not an IRI".into(),
            ));
        };
        bytes = bytes.saturating_add(child.as_str().len());
        if bytes > max_bytes {
            return Ok(None);
        }
        children.push(child.into_string());
    }
    Ok(Some(children))
}
