//! Query classification + dispatch onto the engine's public API.
//!
//! To implement the *protocol* correctly we must first know the query FORM —
//! SELECT / ASK / CONSTRUCT / DESCRIBE — because each maps to a different result media
//! type and HTTP shape. We therefore parse the query once here with `spargebra` (the
//! same parser the engine uses) to classify it, then:
//!
//! * **SELECT** — run on the engine, serialise via the requested results format.
//! * **ASK** — run on the engine's native `sparq_engine::ask` boolean path.
//! * **CONSTRUCT / DESCRIBE** — run on the engine's RDF-graph result path (T16,
//!   `sparq_engine::construct` / `sparq_engine::describe`), serialised as
//!   N-Triples / Turtle per content negotiation.

#[cfg(feature = "server")]
use spargebra::algebra::GraphTarget;
use spargebra::algebra::QueryDataset;
use spargebra::term::NamedNode;
#[cfg(feature = "server")]
use spargebra::term::{GraphName, GraphNamePattern};
use spargebra::{GraphUpdateOperation, Query, SparqlParser, Update};

/// The classified form of a parsed SPARQL query.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueryForm {
    Select,
    Ask,
    Construct,
    Describe,
}

/// Result of preparing a query for execution.
pub struct Prepared {
    pub form: QueryForm,
    /// The query string the engine runs (the engine re-parses internally and has a
    /// native entry point per form: `query*` / `ask*` / `construct*` / `describe*`).
    /// Retained for the CONSTRUCT / DESCRIBE / EXPLAIN string entry points (off the hot
    /// floor path) and for the dataset-override rewrite assertions in the unit tests.
    pub runnable: String,
    /// (sq-7d3dj.34.1) The query PARSED ONCE here, ready to hand to the engine's
    /// `*_prepared` entry points without a second parse. `prepare` already runs the full
    /// `spargebra` parse to classify the form and (when a protocol dataset override is present)
    /// rewrite the dataset clause; carrying the resulting algebra lets the SELECT / ASK floor
    /// path skip the engine's redundant re-parse of `runnable` — the per-request parse is paid
    /// exactly once instead of twice, for ARBITRARY novel queries (no cross-request cache).
    pub query: sparq_engine::PreparedQuery,
}

/// A failure classified for the HTTP layer.
#[derive(Debug)]
pub enum PrepareError {
    /// The query string did not parse — HTTP 400.
    Malformed(String),
    /// A SPARQL-Protocol `default-graph-uri` / `named-graph-uri` value was not a valid
    /// absolute IRI — HTTP 400 (the protocol parameter is caller input). sq-z33x.
    BadGraphUri(String),
}

/// sq-z33x: the SPARQL 1.1 Protocol §2.1.4 dataset-override carried OUT-OF-BAND on
/// the request (the repeated `default-graph-uri` / `named-graph-uri` parameters), as opposed
/// to an in-query `FROM` / `FROM NAMED` clause. Per the protocol, when this override is present
/// it DEFINES the RDF Dataset the query runs against — and if the query string ALSO carries a
/// `FROM` / `FROM NAMED` clause, "the SPARQL service must execute the query using the RDF Dataset
/// given in the protocol request" (the override REPLACES, it does not merge with, the in-query
/// clause). An empty override (both lists empty) is the no-op common case.
#[derive(Debug, Default, Clone)]
pub struct DatasetOverride {
    /// `default-graph-uri` values — the FROM (default-graph) sources of the active dataset.
    pub default: Vec<String>,
    /// `named-graph-uri` values — the FROM NAMED sources of the active dataset.
    pub named: Vec<String>,
}

impl DatasetOverride {
    /// True when no override was supplied (the request carried neither parameter): the query
    /// runs exactly as written, paying nothing for the override path.
    pub fn is_empty(&self) -> bool {
        self.default.is_empty() && self.named.is_empty()
    }

    /// Builds the `spargebra` [`QueryDataset`] this override denotes, validating each IRI.
    /// `named` is `Some` iff at least one `named-graph-uri` was given: a `default-graph-uri`-only
    /// override yields `FROM …` with NO named graphs (so `GRAPH ?g` enumerates nothing), and a
    /// `named-graph-uri`-only override yields `FROM NAMED …` with an EMPTY default graph — exactly
    /// the engine's dataset-clause semantics (`sparq_engine` `build_active`). sq-z33x.
    fn to_query_dataset(&self) -> Result<QueryDataset, PrepareError> {
        let default = self
            .default
            .iter()
            .map(|i| parse_graph_iri(i))
            .collect::<Result<Vec<_>, _>>()?;
        let named = if self.named.is_empty() {
            None
        } else {
            Some(
                self.named
                    .iter()
                    .map(|i| parse_graph_iri(i))
                    .collect::<Result<Vec<_>, _>>()?,
            )
        };
        Ok(QueryDataset { default, named })
    }
}

/// Parses a protocol graph-URI value into a validated absolute-IRI [`NamedNode`].
fn parse_graph_iri(iri: &str) -> Result<NamedNode, PrepareError> {
    NamedNode::new(iri.to_string())
        .map_err(|e| PrepareError::BadGraphUri(format!("invalid graph IRI '{iri}': {e}")))
}

/// Parses + classifies the query, leaving the query text unchanged. Use
/// [`prepare_with_dataset`] when a SPARQL-Protocol dataset override may be present.
///
/// Note on datasets / named graphs: the engine DOES support a full RDF dataset — a default
/// graph plus named graphs — so a `GRAPH <iri>` / `GRAPH ?g` pattern, a cross-graph join,
/// and an in-query `FROM` / `FROM NAMED` dataset clause all execute correctly (conformance
/// rounds 3–4; covered end-to-end over HTTP by `tests/named_graphs.rs`, sq-fh4z). The
/// *protocol-level* dataset OVERRIDE — the SPARQL-Protocol `default-graph-uri` /
/// `named-graph-uri` request parameters — is wired via [`prepare_with_dataset`] (sq-z33x).
pub fn prepare(sparql: &str) -> Result<Prepared, PrepareError> {
    prepare_with_dataset(sparql, &DatasetOverride::default())
}

/// Parses + classifies the query, applying any SPARQL 1.1 Protocol dataset override
/// (`default-graph-uri` / `named-graph-uri`) per §2.1.4.
///
/// When `over` is non-empty the parsed query's dataset clause is REPLACED with the dataset the
/// override denotes (the protocol mandates the protocol-supplied dataset wins over an in-query
/// `FROM` / `FROM NAMED`), and `runnable` is re-serialised from the rewritten algebra so the
/// engine — which re-parses `runnable` — sees the synthesized clause. When `over` is empty the
/// query is returned verbatim (the no-op common path: no rewrite, no re-serialisation).
/// sq-z33x.
pub fn prepare_with_dataset(
    sparql: &str,
    over: &DatasetOverride,
) -> Result<Prepared, PrepareError> {
    let request = prepare_parsed(ParsedQuery::parse(sparql), over)?;
    Ok(Prepared {
        form: request.form,
        runnable: request.runnable(),
        query: request.query,
    })
}

/// Keep the original text and its parse together for one request. POST
/// classification needs the syntax outcome before dataset selection.
pub(crate) struct ParsedQuery<'a> {
    pub(crate) text: &'a str,
    base: Option<&'a str>,
    result: Result<(Query, Vec<String>), sparq_engine::VersionedParseError>,
    /// Does the version come from outside the text?
    announced: bool,
}

#[cfg(all(test, feature = "server"))]
thread_local! {
    pub(crate) static RUNNABLE_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(crate) static QUERY_PARSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl<'a> ParsedQuery<'a> {
    pub(crate) fn parse(text: &'a str) -> Self {
        Self::parse_with(SparqlParser::new(), text, None)
    }

    /// Like [`parse`](Self::parse). A query without a BASE of its own gets `base`.
    #[cfg(feature = "server")]
    pub(crate) fn parse_at(text: &'a str, base: &'a str) -> Self {
        match SparqlParser::new().with_base_iri(base) {
            Ok(parser) => Self::parse_with(parser, text, Some(base)),
            Err(_) => Self::parse(text),
        }
    }

    fn parse_with(parser: SparqlParser, text: &'a str, base: Option<&'a str>) -> Self {
        #[cfg(all(test, feature = "server"))]
        QUERY_PARSES.set(QUERY_PARSES.get() + 1);
        Self {
            text,
            base,
            result: sparq_engine::parse_versioned_query(parser, text),
            announced: false,
        }
    }

    /// Puts the version that the request names in the place of the ones in the text, as the
    /// protocol wants it.
    #[cfg(feature = "server")]
    pub(crate) fn announce(mut self, version: Option<&str>) -> Self {
        if let (Some(version), Ok((_, versions))) = (version, &mut self.result) {
            if *versions != [version] {
                *versions = vec![version.to_owned()];
                self.announced = true;
            }
        }
        self
    }

    #[cfg(feature = "server")]
    pub(crate) fn syntax_rejected(&self) -> bool {
        self.result.as_ref().is_err_and(|e| e.is_syntax())
    }
}

/// A validated request. Only string-based engine calls need an owned query.
pub(crate) struct PreparedRequest<'a> {
    pub(crate) form: QueryForm,
    pub(crate) query: sparq_engine::PreparedQuery,
    original: Option<&'a str>,
    base: Option<&'a str>,
}

impl PreparedRequest<'_> {
    pub(crate) fn runnable(&self) -> String {
        #[cfg(all(test, feature = "server"))]
        RUNNABLE_BUILDS.set(RUNNABLE_BUILDS.get() + 1);
        if let Some(text) = self.original {
            return match self.base {
                Some(base) => format!("BASE <{base}> {text}"),
                None => text.to_owned(),
            };
        }

        sparq_engine::versioned_text(self.query.versions(), self.query.query())
    }
}

pub(crate) fn prepare_parsed<'a>(
    input: ParsedQuery<'a>,
    over: &DatasetOverride,
) -> Result<PreparedRequest<'a>, PrepareError> {
    let (mut parsed, version) = input
        .result
        .map_err(|e| PrepareError::Malformed(e.to_string()))?;
    let form = match parsed {
        Query::Select { .. } => QueryForm::Select,
        Query::Ask { .. } => QueryForm::Ask,
        Query::Construct { .. } => QueryForm::Construct,
        Query::Describe { .. } => QueryForm::Describe,
    };
    if !over.is_empty() {
        set_query_dataset(&mut parsed, over.to_query_dataset()?);
    }
    let original = (over.is_empty() && !input.announced).then_some(input.text);
    let query = sparq_engine::PreparedQuery::from_query_with_versions(parsed, version)
        .map_err(PrepareError::Malformed)?;
    Ok(PreparedRequest {
        form,
        query,
        original,
        base: input.base,
    })
}

/// Overwrites the dataset specification of a parsed query (every form carries the same
/// `Option<QueryDataset>` field). sq-z33x.
fn set_query_dataset(q: &mut Query, dataset: QueryDataset) {
    match q {
        Query::Select { dataset: d, .. }
        | Query::Construct { dataset: d, .. }
        | Query::Describe { dataset: d, .. }
        | Query::Ask { dataset: d, .. } => *d = Some(dataset),
    }
}

/// sq-z33x: the SPARQL 1.1 Protocol §2.2 UPDATE dataset override carried OUT-OF-BAND
/// (the repeated `using-graph-uri` / `using-named-graph-uri` parameters). Per the protocol these
/// re-scope the WHERE clause of every operation as if a `USING <g>` / `USING NAMED <g>` clause had
/// been written — BUT it is an error to supply them alongside an update that already carries an
/// in-string `USING` / `USING NAMED` / `WITH` clause (the override SUPPLEMENTS, it never overrides).
#[derive(Debug, Default, Clone)]
pub struct UsingOverride {
    /// `using-graph-uri` values — the default-graph (`USING <g>`) sources of the WHERE dataset.
    pub default: Vec<String>,
    /// `using-named-graph-uri` values — the `USING NAMED <g>` sources of the WHERE dataset.
    pub named: Vec<String>,
}

impl UsingOverride {
    /// True when no override was supplied (the common in-update / no-dataset case).
    pub fn is_empty(&self) -> bool {
        self.default.is_empty() && self.named.is_empty()
    }

    fn to_query_dataset(&self) -> Result<QueryDataset, UpdateDatasetError> {
        let map = |list: &[String]| {
            list.iter()
                .map(|i| {
                    NamedNode::new(i.to_string()).map_err(|e| {
                        UpdateDatasetError::BadGraphUri(format!("invalid graph IRI '{i}': {e}"))
                    })
                })
                .collect::<Result<Vec<_>, _>>()
        };
        // An empty list says that the WHERE clause sees no named graph, as after `USING <g>`.
        // `None` would mean `WITH <g>`, which leaves every named graph visible.
        Ok(QueryDataset { default: map(&self.default)?, named: Some(map(&self.named)?) })
    }
}

/// A failure applying the UPDATE dataset override — both map to an HTTP 400. sq-z33x.
#[derive(Debug)]
pub enum UpdateDatasetError {
    /// The update did not parse.
    Malformed(String),
    /// A `using-graph-uri` / `using-named-graph-uri` value was not a valid absolute IRI.
    BadGraphUri(String),
    /// The protocol `using-*` parameters were supplied alongside an update operation that already
    /// carries an in-string `USING` / `USING NAMED` / `WITH` clause — a protocol error (§2.2) — or an
    /// `ADD`, `COPY` or `MOVE`, which has no WHERE clause to re-scope.
    UsingConflict,
}

/// Applies a SPARQL 1.1 Protocol §2.2 UPDATE dataset override (`using-graph-uri` /
/// `using-named-graph-uri`) to an update string, returning the rewritten update the engine runs.
///
/// * No override → returns the update verbatim (the common path; no parse, no rewrite).
/// * Override present, but some operation already carries an in-string `USING`/`USING NAMED`/`WITH`
///   clause → [`UpdateDatasetError::UsingConflict`] (the protocol error; the HTTP layer answers 400).
/// * Override present and some operation is an `ADD`, `COPY` or `MOVE` → the same error. They have no
///   WHERE clause to re-scope. The parser writes them as an insert that reads the source graph, so
///   re-scoping that would copy nothing while `COPY` and `MOVE` still drop graphs.
/// * Otherwise the override's `USING`/`USING NAMED` dataset is injected into every `DeleteInsert`
///   operation (data-only operations — `INSERT DATA`, `LOAD`, `CLEAR`, … — have no WHERE clause to
///   re-scope and are left untouched), and the rewritten update is re-serialised for the engine,
///   with its `VERSION` announcements.
///
/// sq-z33x.
pub fn apply_update_dataset(
    update: &str,
    over: &UsingOverride,
) -> Result<String, UpdateDatasetError> {
    if over.is_empty() {
        return Ok(update.to_string());
    }
    let (mut parsed, versions): (Update, _) =
        sparq_engine::parse_versioned_update(SparqlParser::new(), update)
            .map_err(|e| UpdateDatasetError::Malformed(e.to_string()))?;
    // §2.2: it is an error to supply the protocol params when ANY operation already names its WHERE
    // dataset in-string (USING / USING NAMED / WITH — all encoded as `using: Some(..)`).
    if parsed.operations.iter().any(|op| {
        op.is_graph_copy()
            || matches!(
                op,
                GraphUpdateOperation::DeleteInsert { using: Some(_), .. }
            )
    }) {
        return Err(UpdateDatasetError::UsingConflict);
    }
    let dataset = over.to_query_dataset()?;
    for op in &mut parsed.operations {
        if let GraphUpdateOperation::DeleteInsert { using, .. } = op {
            *using = Some(dataset.clone());
        }
    }
    Ok(sparq_engine::versioned_text(&versions, &parsed))
}

/// `update` with the version that the request names in the place of the ones in the text.
#[cfg(feature = "server")]
pub(crate) fn announce_update(update: String, version: &str) -> Result<String, UpdateDatasetError> {
    let (parsed, versions) = sparq_engine::parse_versioned_update(SparqlParser::new(), &update)
        .map_err(|e| UpdateDatasetError::Malformed(e.to_string()))?;
    Ok(if versions.is_empty() {
        format!("VERSION \"{version}\" {update}")
    } else if versions == [version] {
        update
    } else {
        sparq_engine::versioned_text(&[version.to_owned()], &parsed)
    })
}

/// `update` with the graph `iri` in place of the default graph wherever it writes: in the data and
/// templates outside `GRAPH`, and for `LOAD`, `CLEAR DEFAULT` and `DROP DEFAULT`. What the `WHERE`
/// clauses read is left to [`apply_update_dataset`].
#[cfg(feature = "server")]
pub(crate) fn default_graph_to(update: &str, iri: &str) -> Result<String, UpdateDatasetError> {
    let (mut parsed, versions): (Update, _) =
        sparq_engine::parse_versioned_update(SparqlParser::new(), update)
            .map_err(|e| UpdateDatasetError::Malformed(e.to_string()))?;
    let graph = NamedNode::new(iri)
        .map_err(|e| UpdateDatasetError::BadGraphUri(format!("invalid graph IRI '{iri}': {e}")))?;
    let name = |to: &mut GraphName| {
        if *to == GraphName::DefaultGraph {
            *to = graph.clone().into();
        }
    };
    let pattern = |to: &mut GraphNamePattern| {
        if *to == GraphNamePattern::DefaultGraph {
            *to = graph.clone().into();
        }
    };
    for operation in &mut parsed.operations {
        match operation {
            GraphUpdateOperation::InsertData { data } => {
                data.iter_mut().for_each(|quad| name(&mut quad.graph_name));
            }
            GraphUpdateOperation::DeleteData { data } => {
                data.iter_mut().for_each(|quad| name(&mut quad.graph_name));
            }
            GraphUpdateOperation::DeleteInsert { delete, insert, .. } => {
                delete
                    .iter_mut()
                    .for_each(|quad| pattern(&mut quad.graph_name));
                insert
                    .iter_mut()
                    .for_each(|quad| pattern(&mut quad.graph_name));
            }
            GraphUpdateOperation::Load { destination, .. } => name(destination),
            // Emptying the default graph cannot fail, so neither may this if the graph is absent.
            GraphUpdateOperation::Clear {
                silent,
                graph: target,
            }
            | GraphUpdateOperation::Drop {
                silent,
                graph: target,
            } if *target == GraphTarget::DefaultGraph => {
                *silent = true;
                *target = GraphTarget::NamedNode(graph.clone());
            }
            _ => {}
        }
    }
    Ok(sparq_engine::versioned_text(&versions, &parsed))
}

#[cfg(test)]
mod tests {
    use super::*;
    use sparq_core::Graph;

    const DATA: &str = "@prefix ex: <http://ex/> . ex:a ex:p ex:b . ex:c ex:p ex:d .";

    fn g() -> Graph {
        Graph::load_str(DATA, "turtle").unwrap()
    }

    #[test]
    fn classifies_forms() {
        assert_eq!(
            prepare("SELECT * WHERE { ?s ?p ?o }").unwrap().form,
            QueryForm::Select
        );
        assert_eq!(prepare("ASK { ?s ?p ?o }").unwrap().form, QueryForm::Ask);
        assert_eq!(
            prepare("CONSTRUCT { ?s ?p ?o } WHERE { ?s ?p ?o }")
                .unwrap()
                .form,
            QueryForm::Construct
        );
        assert_eq!(
            prepare("DESCRIBE <http://ex/a>").unwrap().form,
            QueryForm::Describe
        );
    }

    #[test]
    fn malformed_is_error() {
        assert!(matches!(
            prepare("SELECT WHERE {"),
            Err(PrepareError::Malformed(_))
        ));
    }

    #[test]
    fn ask_runs_natively_on_engine_true_and_false() {
        // ASK with a matching pattern => true.
        let p = prepare("PREFIX ex: <http://ex/> ASK { ?s ex:p ?o }").unwrap();
        assert_eq!(p.form, QueryForm::Ask);
        assert!(sparq_engine::ask(&g(), &p.runnable).unwrap());

        // ASK with no match => false.
        let p = prepare("PREFIX ex: <http://ex/> ASK { ?s ex:nope ?o }").unwrap();
        assert!(!sparq_engine::ask(&g(), &p.runnable).unwrap());
    }

    #[test]
    fn construct_runs_natively_on_engine() {
        let p = prepare("PREFIX ex: <http://ex/> CONSTRUCT { ?s ex:q ?o } WHERE { ?s ex:p ?o }")
            .unwrap();
        assert_eq!(p.form, QueryForm::Construct);
        assert_eq!(sparq_engine::construct(&g(), &p.runnable).unwrap().len(), 2);

        let p = prepare("DESCRIBE <http://ex/a>").unwrap();
        assert_eq!(p.form, QueryForm::Describe);
        assert_eq!(sparq_engine::describe(&g(), &p.runnable).unwrap().len(), 1);
    }

    // ---------------------------------------------------------------------------
    // sq-z33x — SPARQL 1.1 Protocol §2.1.4 dataset override
    // ---------------------------------------------------------------------------

    #[test]
    fn empty_override_leaves_query_verbatim() {
        let q = "SELECT * WHERE { ?s ?p ?o }";
        let p = prepare_with_dataset(q, &DatasetOverride::default()).unwrap();
        assert_eq!(
            p.runnable, q,
            "an absent override must not rewrite the query"
        );
    }

    #[test]
    fn default_graph_uri_synthesizes_from_clause() {
        let over = DatasetOverride {
            default: vec!["http://ex/g".into()],
            named: vec![],
        };
        let p = prepare_with_dataset("SELECT * WHERE { ?s ?p ?o }", &over).unwrap();
        // The rewritten runnable carries a FROM clause and re-parses cleanly.
        assert!(
            p.runnable.contains("FROM <http://ex/g>"),
            "runnable: {}",
            p.runnable
        );
        assert!(
            !p.runnable.contains("FROM NAMED"),
            "default-only must not emit FROM NAMED"
        );
        assert!(SparqlParser::new().parse_query(&p.runnable).is_ok());
    }

    fn sequence_dataset() -> Graph {
        Graph::load_dataset(
            "<urn:a> <urn:p> <urn:b> <urn:g> .\n<urn:b> <urn:q> <urn:c> <urn:g> .",
            "nquads",
        )
        .unwrap()
    }

    #[test]
    fn dataset_overrides_preserve_sequences_in_construct() {
        let query = "CONSTRUCT { ?s <urn:answer> ?o } WHERE { ?s <urn:p>/<urn:q> ?o }";
        let data = sequence_dataset();
        let rewritten = prepare_with_dataset(
            query,
            &DatasetOverride { default: vec!["urn:g".into()], named: vec![] },
        )
        .unwrap();
        let triples = sparq_engine::construct(&data, &rewritten.runnable).unwrap();
        let expected = sparq_engine::construct(
            &data,
            "CONSTRUCT { <urn:a> <urn:answer> <urn:c> } WHERE {}",
        )
        .unwrap();
        assert_eq!(triples, expected);
    }

    #[test]
    fn dataset_overrides_preserve_sequences_in_update() {
        let update = "INSERT { ?s <urn:answer> ?o } WHERE { ?s <urn:p>/<urn:q> ?o }";
        let mut data = sequence_dataset();
        let rewritten = apply_update_dataset(
            update,
            &UsingOverride { default: vec!["urn:g".into()], named: vec![] },
        )
        .unwrap();
        sparq_engine::update_in_place(&mut data, &rewritten).unwrap();
        assert!(sparq_engine::ask(&data, "ASK { <urn:a> <urn:answer> <urn:c> }").unwrap());
    }

    #[test]
    fn named_graph_uri_synthesizes_from_named_clause() {
        let over = DatasetOverride {
            default: vec![],
            named: vec!["http://ex/g".into()],
        };
        let p = prepare_with_dataset("ASK { ?s ?p ?o }", &over).unwrap();
        assert!(
            p.runnable.contains("FROM NAMED <http://ex/g>"),
            "runnable: {}",
            p.runnable
        );
        assert!(SparqlParser::new().parse_query(&p.runnable).is_ok());
    }

    #[test]
    fn override_replaces_in_query_from_clause() {
        // Per §2.1.4 the protocol dataset REPLACES the in-query clause — the only FROM in the
        // rewritten query is the override's, never the original `FROM <http://ex/orig>`.
        let over = DatasetOverride {
            default: vec!["http://ex/over".into()],
            named: vec![],
        };
        let p = prepare_with_dataset("SELECT * FROM <http://ex/orig> WHERE { ?s ?p ?o }", &over)
            .unwrap();
        assert!(
            p.runnable.contains("FROM <http://ex/over>"),
            "runnable: {}",
            p.runnable
        );
        assert!(
            !p.runnable.contains("orig"),
            "in-query FROM must be replaced: {}",
            p.runnable
        );
    }

    #[test]
    fn bad_graph_uri_is_error() {
        let over = DatasetOverride {
            default: vec!["not a valid iri".into()],
            named: vec![],
        };
        assert!(matches!(
            prepare_with_dataset("SELECT * WHERE { ?s ?p ?o }", &over),
            Err(PrepareError::BadGraphUri(_))
        ));
    }

    #[test]
    fn override_re_scopes_active_dataset_on_engine() {
        // A FROM of a graph the store does not hold ⇒ empty default graph ⇒ zero rows; the same
        // query without the override sees the store's two triples. End-to-end through the engine.
        let over = DatasetOverride {
            default: vec!["http://ex/absent".into()],
            named: vec![],
        };
        let p = prepare_with_dataset("SELECT * WHERE { ?s ?p ?o }", &over).unwrap();
        let res = sparq_engine::query(&g(), &p.runnable).unwrap();
        assert_eq!(
            res.rows.len(),
            0,
            "FROM of an absent graph must yield an empty default graph"
        );

        let plain = prepare("SELECT * WHERE { ?s ?p ?o }").unwrap();
        assert_eq!(
            sparq_engine::query(&g(), &plain.runnable)
                .unwrap()
                .rows
                .len(),
            2
        );
    }

    #[cfg(feature = "server")]
    #[test]
    fn syntax_rejected_matches_the_query_grammar_before_preparation() {
        for text in [
            "VERSION 'unsupported' ASK {}",
            "PREFIX ex: <urn:> VERSION '1.2' SELECT * { ?s ex:p ?o }",
            "VERSION '1.1' CLEAR DEFAULT",
            "SELECT * WHERE {",
        ] {
            assert_eq!(
                ParsedQuery::parse(text).syntax_rejected(),
                SparqlParser::new().parse_query(text).is_err(),
                "{text}"
            );
        }
    }

    // Protocol dataset rewriting must retain query VERSION metadata.
    #[test]
    fn version_survives_protocol_dataset_rewrite_and_conflicts_reject() {
        let over = DatasetOverride { default: vec!["http://ex/absent".into()], named: vec![] };
        for override_dataset in [&DatasetOverride::default(), &over] {
            for label in ["1.1", "1.2", "1.2-basic"] {
                let p = prepare_with_dataset(&format!("VERSION '{label}' SELECT (!!\"z\"^^<http://www.w3.org/2001/XMLSchema#boolean> AS ?v) {{}}"), override_dataset).unwrap();
                assert_eq!(p.query.versions(), [label]);
                let from_text = sparq_engine::PreparedQuery::parse(&p.runnable).unwrap();
                assert_eq!(from_text.versions(), [label]);
                let pin = sparq_engine::QueryBudget { ebv_semantics: Some(sparq_engine::EbvSemantics::Rec2013), ..Default::default() };
                let pinned = sparq_engine::query_prepared_with_budget(&g(), &p.query, &pin);
                assert_eq!(pinned.is_ok(), label == "1.1");
                let rows = sparq_engine::query_prepared(&g(), &p.query).unwrap().rows;
                assert_eq!(rows[0][0].is_none(), label != "1.1");
            }
            let p = prepare_with_dataset("VERSION '1.2' VERSION '1.2-basic' VERSION '1.2' ASK {}", override_dataset).unwrap();
            assert_eq!(p.query.versions(), ["1.2", "1.2-basic", "1.2"]);
            assert_eq!(sparq_engine::PreparedQuery::parse(&p.runnable).unwrap().versions(), p.query.versions());
        }
        assert!(prepare("VERSION 'unsupported' ASK {}").is_err());
    }

    // ---------------------------------------------------------------------------
    // sq-z33x — SPARQL 1.1 Protocol §2.2 UPDATE dataset override
    // ---------------------------------------------------------------------------

    #[test]
    fn empty_using_override_leaves_update_verbatim() {
        let u = "INSERT DATA { <http://ex/a> <http://ex/p> <http://ex/b> }";
        assert_eq!(
            apply_update_dataset(u, &UsingOverride::default()).unwrap(),
            u
        );
    }

    #[test]
    fn using_override_keeps_the_announced_version() {
        let over = UsingOverride { default: vec!["urn:g".into()], named: vec![] };
        for over in [over, UsingOverride::default()] {
            for labels in [&["1.1"][..], &["1.2"], &["1.2", "1.2-basic"], &["unknown"]] {
                let announced: String = labels.iter().map(|l| format!("VERSION '{l}' ")).collect();
                let text = format!("{announced}INSERT {{?s <urn:q> ?o}} WHERE {{?s <urn:p> ?o}}");
                let out = apply_update_dataset(&text, &over).unwrap();
                let (_, kept) =
                    sparq_engine::parse_versioned_update(SparqlParser::new(), &out).unwrap();
                assert_eq!(kept, labels, "{out}");
                // The engine, which gets the text, refuses what it does not know.
                let known = !labels.contains(&"unknown");
                let update = sparq_engine::parse_update(&out, &Default::default());
                assert_eq!(update.is_ok(), known, "{out}");
            }
        }
    }

    #[test]
    fn using_override_refuses_graph_copies() {
        let over = UsingOverride {
            default: vec!["http://e/g".into()],
            named: vec![],
        };
        for op in ["ADD", "COPY", "MOVE", "MOVE SILENT"] {
            for (from, to) in [("<urn:a>", "<urn:b>"), ("DEFAULT", "<urn:b>"), ("<urn:a>", "DEFAULT")] {
                let update = format!("CLEAR GRAPH <urn:c> ; {op} {from} TO {to}");
                assert!(
                    matches!(
                        apply_update_dataset(&update, &over),
                        Err(UpdateDatasetError::UsingConflict)
                    ),
                    "{update}"
                );
                assert!(apply_update_dataset(&update, &UsingOverride::default()).is_ok());
            }
        }
        // The same insert, written in the request, reads the dataset that the parameters name.
        let insert = "INSERT { GRAPH <urn:b> { ?s ?p ?o } } WHERE { ?s ?p ?o }";
        assert!(apply_update_dataset(insert, &over)
            .unwrap()
            .contains("USING <http://e/g>"));
    }

    #[test]
    fn using_override_without_named_graphs_hides_them() {
        let over = UsingOverride { default: vec!["http://e/g".into()], named: vec![] };
        let text = "INSERT { GRAPH <urn:out> { ?s ?p ?o } } WHERE { { ?s ?p ?o } UNION { GRAPH ?h { ?s ?p ?o } } }";
        let rewritten = apply_update_dataset(text, &over).unwrap();
        let mut graph = Graph::load_dataset(
            "<http://e/g> { <urn:s> <urn:p> 1 } <http://e/h> { <urn:s> <urn:p> 2 }",
            "trig",
        )
        .unwrap();
        sparq_engine::update_in_place(&mut graph, &rewritten).unwrap();
        let out = sparq_engine::query(&graph, "SELECT ?o { GRAPH <urn:out> { ?s ?p ?o } }").unwrap();
        assert_eq!(out.rows.len(), 1, "{rewritten}");
    }

    #[test]
    fn using_override_preserves_iris_across_bases() {
        let over = UsingOverride {
            default: vec!["http://e/g".into()],
            named: vec![],
        };
        let text = r#"INSERT { <http://e/a/../b> <http://e/p> ?o } WHERE { ?s <http://e/p> ?o } ;
            BASE <http://e/> INSERT { <s> <p> ?x } WHERE { BIND(IRI(<o>) AS ?x) } ;
            BASE <sub/> INSERT { <s> <p> ?y } WHERE { BIND(URI("o") AS ?y) }"#;
        let rewritten = apply_update_dataset(text, &over).unwrap();
        let mut graph = Graph::new();
        sparq_engine::update_in_place(
            &mut graph,
            "INSERT DATA { GRAPH <http://e/g> { <urn:s> <http://e/p> <urn:o> } }",
        )
        .unwrap();
        sparq_engine::update_in_place(&mut graph, &rewritten).unwrap();
        assert!(sparq_engine::ask(
            &graph,
            "ASK { <http://e/a/../b> <http://e/p> <urn:o> .
                   <http://e/s> <http://e/p> <http://e/o> .
                   <http://e/sub/s> <http://e/sub/p> <http://e/sub/o> }"
        )
        .unwrap());
    }

    #[test]
    fn using_override_keeps_the_shared_base_and_empty_templates() {
        let over = UsingOverride {
            default: vec!["http://e/a/../g".into()],
            named: vec![],
        };
        let text = "BASE <http://e/> INSERT {} WHERE { ?s ?p ?o } ; DELETE WHERE {}";
        let rewritten = apply_update_dataset(text, &over).unwrap();
        let expected = "BASE <http://e/>
            INSERT {} USING <http://e/a/../g> WHERE { ?s ?p ?o } ;
            INSERT {} USING <http://e/a/../g> WHERE {}";
        assert_eq!(
            sparq_engine::parse_update_rec2013(&rewritten).unwrap(),
            sparq_engine::parse_update_rec2013(expected).unwrap()
        );
    }

    #[test]
    fn using_override_injects_using_into_delete_insert() {
        let over = UsingOverride {
            default: vec!["http://ex/g".into()],
            named: vec![],
        };
        let out = apply_update_dataset(
            "INSERT { ?s <http://ex/q> ?o } WHERE { ?s <http://ex/p> ?o }",
            &over,
        )
        .unwrap();
        assert!(out.contains("USING <http://ex/g>"), "out: {out}");
        // The rewritten update re-parses cleanly.
        assert!(SparqlParser::new().parse_update(&out).is_ok());
    }

    #[test]
    fn using_named_override_injects_using_named() {
        let over = UsingOverride {
            default: vec![],
            named: vec!["http://ex/g".into()],
        };
        let out = apply_update_dataset(
            "DELETE { ?s ?p ?o } WHERE { GRAPH <http://ex/g> { ?s ?p ?o } }",
            &over,
        )
        .unwrap();
        assert!(out.contains("USING NAMED <http://ex/g>"), "out: {out}");
        assert!(SparqlParser::new().parse_update(&out).is_ok());
    }

    #[test]
    fn using_override_conflicts_with_in_string_using() {
        // §2.2: supplying the protocol params alongside an in-string USING/WITH is an error.
        let over = UsingOverride {
            default: vec!["http://ex/g".into()],
            named: vec![],
        };
        assert!(matches!(
            apply_update_dataset(
                "INSERT { ?s <http://ex/q> ?o } USING <http://ex/h> WHERE { ?s <http://ex/p> ?o }",
                &over,
            ),
            Err(UpdateDatasetError::UsingConflict)
        ));
        // WITH is encoded the same way — also a conflict.
        assert!(matches!(
            apply_update_dataset(
                "WITH <http://ex/h> DELETE { ?s ?p ?o } WHERE { ?s ?p ?o }",
                &over,
            ),
            Err(UpdateDatasetError::UsingConflict)
        ));
    }

    #[test]
    fn using_override_leaves_data_only_ops_untouched() {
        // INSERT DATA has no WHERE clause to re-scope: the override applies to no operation, so the
        // update is structurally unchanged (still parses, still an INSERT DATA).
        let over = UsingOverride {
            default: vec!["http://ex/g".into()],
            named: vec![],
        };
        let out = apply_update_dataset(
            "INSERT DATA { <http://ex/a> <http://ex/p> <http://ex/b> }",
            &over,
        )
        .unwrap();
        assert!(
            !out.contains("USING"),
            "data-only op must not gain a USING: {out}"
        );
        assert!(SparqlParser::new().parse_update(&out).is_ok());
    }

    #[test]
    fn bad_using_graph_uri_is_error() {
        let over = UsingOverride {
            default: vec!["not a valid iri".into()],
            named: vec![],
        };
        assert!(matches!(
            apply_update_dataset("DELETE { ?s ?p ?o } WHERE { ?s ?p ?o }", &over),
            Err(UpdateDatasetError::BadGraphUri(_))
        ));
    }
}
