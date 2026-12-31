//! Full-text search in `query`, `query-mmap` and `tabular --query`: the `text:` predicates of
//! `sparq-text`, with the opt-in `text` feature.

#[cfg(feature = "text")]
use sparq_core::Graph;
#[cfg(feature = "text")]
use sparq_engine::PreparedQuery;

/// Says on stderr why the `text:` patterns of a query find nothing, where it has any.
#[cfg(any(not(feature = "text"), feature = "ql"))]
pub(crate) fn note(sparql: &str, why: &str) {
    if sparql.contains("http://sparq.dev/text#") {
        eprintln!("note: this query does not search in texts: {why}");
    }
}

/// Replaces the `text:` patterns of a query by what they find in `g`. The second value is the
/// new query as text. A query without such a pattern comes back as it is, and no index is made.
#[cfg(feature = "text")]
pub(crate) fn search(g: &Graph, prepared: PreparedQuery, sparql: &str) -> (PreparedQuery, String) {
    if !sparq_text::uses_text(prepared.query()) {
        return (prepared, sparql.to_owned());
    }
    let start = std::time::Instant::now();
    let index = sparq_text::DatasetIndex::build(g);
    eprintln!("indexed the texts in {:.3}s", start.elapsed().as_secs_f64());
    let query = sparq_text::rewrite_query(prepared.query().clone(), g, &index)
        .unwrap_or_else(|e| crate::die_query(e));
    // The labels are not part of the algebra.
    let versions = prepared.versions().iter();
    let labels: String = versions.map(|v| format!("VERSION \"{v}\"\n")).collect();
    let text = format!("{labels}{query}");
    (prepared.with_query(query), text)
}
