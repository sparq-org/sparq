//! SPARQL Protocol parsing, dataset selection and result serialization shared by both modes.

use crate::error::ServerError;
use crate::sparql_view::QueryRefusal;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use oxrdf::{BlankNode, NamedNode, NamedOrBlankNode, Term, Triple};
use spargebra::algebra::QueryDataset;
use spargebra::{Query, SparqlParser};
use std::fmt::Write as _;
use std::ops::ControlFlow;

/// Solid SPARQL Query's reserved opt-in for the authorized union default graph.
const UNION_DEFAULT_GRAPH_IRI: &str = "http://www.w3.org/ns/solid/sparql#union-default-graph";

const RESULTS_JSON: &str = "application/sparql-results+json";
const N_TRIPLES: &str = "application/n-triples";

pub(crate) enum ProtocolError {
    Update,
    Other(ServerError),
}

impl From<ServerError> for ProtocolError {
    fn from(error: ServerError) -> Self {
        Self::Other(error)
    }
}

impl From<ProtocolError> for ServerError {
    fn from(error: ProtocolError) -> Self {
        match error {
            ProtocolError::Update => Self::BadRequest(
                "SPARQL Update is not supported by the query-only endpoint".to_owned(),
            ),
            ProtocolError::Other(error) => error,
        }
    }
}

#[derive(Default)]
pub(crate) struct ProtocolRequest {
    query: Option<String>,
    default_graphs: Vec<String>,
    named_graphs: Vec<String>,
}

pub(crate) fn parse_parameters(input: &[u8]) -> Result<ProtocolRequest, ProtocolError> {
    let mut request = ProtocolRequest::default();
    for (name, value) in form_urlencoded::parse(input) {
        match name.as_ref() {
            "query" => {
                if request.query.replace(value.into_owned()).is_some() {
                    return Err(ServerError::BadRequest(
                        "exactly one query parameter is required".to_owned(),
                    )
                    .into());
                }
            }
            "default-graph-uri" => request.default_graphs.push(value.into_owned()),
            "named-graph-uri" => request.named_graphs.push(value.into_owned()),
            "update" => {
                return Err(ProtocolError::Update);
            }
            _ => {}
        }
    }
    Ok(request)
}

fn apply_protocol_dataset(query: &mut Query, request: &ProtocolRequest) -> Result<(), ServerError> {
    if request.default_graphs.is_empty() && request.named_graphs.is_empty() {
        return Ok(());
    }
    let default = request
        .default_graphs
        .iter()
        .map(|iri| protocol_graph_iri(iri))
        .collect::<Result<Vec<_>, _>>()?;
    // Supplying either protocol dataset parameter replaces the whole query
    // dataset. `Some(empty)` is therefore significant: no named graphs were
    // requested, rather than `None` (the store's complete named graph set).
    let named = Some(
        request
            .named_graphs
            .iter()
            .map(|iri| protocol_graph_iri(iri))
            .collect::<Result<Vec<_>, _>>()?,
    );
    let dataset = QueryDataset { default, named };
    match query {
        Query::Select { dataset: slot, .. }
        | Query::Ask { dataset: slot, .. }
        | Query::Construct { dataset: slot, .. }
        | Query::Describe { dataset: slot, .. } => *slot = Some(dataset),
    }
    Ok(())
}

fn protocol_graph_iri(iri: &str) -> Result<spargebra::term::NamedNode, ServerError> {
    spargebra::term::NamedNode::new(iri.to_owned())
        .map_err(|error| ServerError::BadRequest(format!("invalid graph IRI: {error}")))
}

fn expand_union_default(query: &mut Query, graph_names: &[String]) -> Result<(), ServerError> {
    let dataset = match query {
        Query::Select { dataset, .. }
        | Query::Ask { dataset, .. }
        | Query::Construct { dataset, .. }
        | Query::Describe { dataset, .. } => dataset.as_mut(),
    };
    let Some(dataset) = dataset else {
        return Ok(());
    };
    if !dataset
        .default
        .iter()
        .any(|name| name.as_str() == UNION_DEFAULT_GRAPH_IRI)
    {
        return Ok(());
    }
    dataset
        .default
        .retain(|name| name.as_str() != UNION_DEFAULT_GRAPH_IRI);
    for graph_name in graph_names {
        let graph_name = protocol_graph_iri(graph_name)?;
        if !dataset.default.contains(&graph_name) {
            dataset.default.push(graph_name);
        }
    }
    Ok(())
}

pub(crate) fn write_quad(output: &mut String, triple: &Triple, graph_name: &NamedNode) {
    // `String`'s formatting implementation is infallible.
    let _ = writeln!(
        output,
        "{} {} {} {} .",
        triple.subject, triple.predicate, triple.object, graph_name
    );
}

/// Blank-node labels are document-scoped. Prefix recursively (including RDF 1.2
/// triple terms) so equal source labels in two resources cannot become one node.
pub(crate) fn scope_blank_nodes(triples: Vec<Triple>, scope: usize) -> Vec<Triple> {
    triples
        .into_iter()
        .map(|triple| Triple {
            subject: scope_subject(triple.subject, scope),
            predicate: triple.predicate,
            object: scope_term(triple.object, scope),
        })
        .collect()
}

fn scope_subject(subject: NamedOrBlankNode, scope: usize) -> NamedOrBlankNode {
    match subject {
        NamedOrBlankNode::BlankNode(blank) => {
            NamedOrBlankNode::BlankNode(scope_blank(blank, scope))
        }
        named => named,
    }
}

fn scope_term(term: Term, scope: usize) -> Term {
    match term {
        Term::BlankNode(blank) => Term::BlankNode(scope_blank(blank, scope)),
        Term::Triple(triple) => Term::Triple(Box::new(Triple {
            subject: scope_subject(triple.subject, scope),
            predicate: triple.predicate,
            object: scope_term(triple.object, scope),
        })),
        other => other,
    }
}

fn scope_blank(blank: BlankNode, scope: usize) -> BlankNode {
    BlankNode::new_unchecked(format!("lws{scope}x{}", blank.as_str()))
}

fn require_acceptable(headers: &HeaderMap, produced: &str) -> Result<(), ServerError> {
    let Some(accept) = headers
        .get(header::ACCEPT)
        .and_then(|value| value.to_str().ok())
    else {
        return Ok(());
    };
    let accepted = crate::accept::media_ranges(accept)
        .any(|range| range.q > 0.0 && range.specificity(produced).is_some());
    if accepted || accept.trim().is_empty() {
        Ok(())
    } else {
        Err(ServerError::NotAcceptable)
    }
}

pub(crate) fn parse_post(
    raw: Option<&str>,
    headers: &HeaderMap,
    body: &[u8],
) -> Result<ProtocolRequest, ProtocolError> {
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .map(str::trim)
        .map(str::to_ascii_lowercase)
        .ok_or_else(|| ServerError::UnsupportedMediaType("missing".to_owned()))?;

    let request = match content_type.as_str() {
        "application/sparql-query" => {
            let mut request = parse_parameters(raw.unwrap_or_default().as_bytes())?;
            if request.query.is_some() {
                return Err(ServerError::BadRequest(
                    "a direct query body cannot also carry a query parameter".to_owned(),
                )
                .into());
            }
            request.query = Some(
                std::str::from_utf8(body)
                    .map_err(|_| ServerError::BadRequest("query body is not UTF-8".to_owned()))?
                    .to_owned(),
            );
            request
        }
        "application/x-www-form-urlencoded" => {
            if raw.is_some_and(|query| !query.is_empty()) {
                return Err(ServerError::BadRequest(
                    "form query parameters must be carried in the request body".to_owned(),
                )
                .into());
            }
            parse_parameters(body)?
        }
        other => return Err(ServerError::UnsupportedMediaType(other.to_owned()).into()),
    };

    Ok(request)
}

#[derive(Clone)]
pub(crate) struct ParsedQuery {
    query: Query,
    versions: Vec<String>,
}

pub(crate) fn prepare(request: ProtocolRequest) -> Result<ParsedQuery, ServerError> {
    let query_text = request
        .query
        .as_deref()
        .filter(|query| !query.trim().is_empty())
        .ok_or_else(|| ServerError::BadRequest("missing query parameter".to_owned()))?;
    let (mut query, versions) =
        sparq_engine::parse_versioned_query(SparqlParser::new(), query_text)
            .map_err(|error| ServerError::BadRequest(format!("invalid SPARQL query: {error}")))?;
    apply_protocol_dataset(&mut query, &request)?;

    Ok(ParsedQuery { query, versions })
}

pub(crate) struct AuthorizedDataset {
    pub graph: sparq_core::Graph,
    pub graph_names: Vec<String>,
}

pub(crate) fn dataset(
    nquads: &str,
    graph_names: Vec<String>,
) -> Result<AuthorizedDataset, ServerError> {
    let mut graph = sparq_core::Graph::load_dataset(nquads, "nquads").map_err(|error| {
        ServerError::Storage(format!("authorized dataset build failed: {error}"))
    })?;
    for name in &graph_names {
        graph
            .ensure_named(&Term::NamedNode(NamedNode::new_unchecked(name.clone())))
            .map_err(|error| {
                ServerError::Storage(format!("authorized named graph build failed: {error}"))
            })?;
    }
    Ok(AuthorizedDataset { graph, graph_names })
}

/// The refusal an engine failure stands for. The engine reports causes as text.
fn failure(error: String) -> QueryRefusal {
    if error.contains("query budget exceeded (max-") {
        return QueryRefusal::TooMuchWork;
    }
    ServerError::BadRequest(format!("query failed: {error}")).into()
}

pub(crate) fn evaluate(
    mut parsed: ParsedQuery,
    authorized: &AuthorizedDataset,
    headers: &HeaderMap,
    budget: &sparq_engine::QueryBudget,
    describe: bool,
) -> Result<Response, QueryRefusal> {
    let ParsedQuery { query, versions } = &mut parsed;
    expand_union_default(query, &authorized.graph_names)?;
    let prepared = sparq_engine::PreparedQuery::from_query_with_versions(
        query.clone(),
        std::mem::take(versions),
    )
    .map_err(ServerError::BadRequest)?;
    let (content_type, body) = match prepared.query() {
        Query::Select { .. } | Query::Ask { .. } => {
            require_acceptable(headers, RESULTS_JSON)?;
            // The response counts against the same bound as the evaluation, and stops at it.
            let room = budget.max_bytes.unwrap_or(usize::MAX);
            let mut json = String::new();
            let mut fits = true;
            sparq_engine::query_json_stream_prepared_with_budget(
                &authorized.graph,
                &prepared,
                budget,
                |chunk| {
                    fits = chunk.len() <= room - json.len();
                    if !fits {
                        return ControlFlow::Break(());
                    }
                    json.push_str(&chunk);
                    ControlFlow::Continue(())
                },
            )
            .map_err(failure)?;
            if !fits {
                return Err(QueryRefusal::TooMuchWork);
            }
            (RESULTS_JSON, json)
        }
        Query::Describe { .. } if !describe => {
            return Err(ServerError::BadRequest(
                "the query-only v1 endpoint supports SELECT, ASK, and CONSTRUCT".to_owned(),
            )
            .into());
        }
        Query::Construct { .. } | Query::Describe { .. } => {
            require_acceptable(headers, N_TRIPLES)?;
            let ntriples = sparq_engine::construct_ntriples_prepared_with_budget(
                &authorized.graph,
                &prepared,
                budget,
            )
            .map_err(failure)?;
            (N_TRIPLES, ntriples)
        }
    };

    let mut response = (StatusCode::OK, body).into_response();
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    response
        .headers_mut()
        .insert(header::VARY, HeaderValue::from_static("Accept, Origin"));
    Ok(response)
}

impl ProtocolRequest {
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn is_update(&self) -> bool {
        self.query.as_deref().is_some_and(|text| {
            !text.trim().is_empty() && SparqlParser::new().parse_update(text).is_ok()
        })
    }
}

impl ParsedQuery {
    // The engine can declare a requested FROM NAMED graph even when no stored graph exists.
    // LWS's graph catalog consists exactly of admitted resources, including empty ones.
    pub(crate) fn restrict_named(&mut self, graph_names: &[String]) {
        let dataset = match &mut self.query {
            Query::Select { dataset, .. }
            | Query::Ask { dataset, .. }
            | Query::Construct { dataset, .. }
            | Query::Describe { dataset, .. } => dataset,
        };
        if let Some(QueryDataset {
            named: Some(named), ..
        }) = dataset
        {
            let admitted: std::collections::BTreeSet<&str> =
                graph_names.iter().map(String::as_str).collect();
            named.retain(|name| admitted.contains(name.as_str()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(parameters: &str) -> ProtocolRequest {
        parse_parameters(parameters.as_bytes()).ok().unwrap()
    }

    /// The answer to `query` over two graphs, with the protocol's own parameters after it.
    async fn answer(query: &str, parameters: &str) -> Result<String, QueryRefusal> {
        let data = "<urn:a> <urn:p> \"1\" <urn:g1> .\n\
                    <urn:b> <urn:p> \"2\" <urn:g2> .\n\
                    <urn:c> <urn:p> \"3\" .\n";
        let data = dataset(
            data,
            vec!["urn:g1".into(), "urn:g2".into(), "urn:empty".into()],
        )?;
        let query: String = form_urlencoded::byte_serialize(query.as_bytes()).collect();
        let parsed = prepare(request(&format!("query={query}{parameters}")))?;
        let budget = sparq_engine::QueryBudget::unlimited();
        let response = evaluate(parsed, &data, &HeaderMap::new(), &budget, false)?;
        assert_eq!(response.headers()[header::VARY], "Accept, Origin");
        let body = axum::body::to_bytes(response.into_body(), usize::MAX).await;
        Ok(String::from_utf8(body.unwrap().to_vec()).unwrap())
    }

    /// The subjects a query for them finds, in order.
    async fn subjects(query: &str, parameters: &str) -> Vec<String> {
        let json = answer(query, parameters).await.ok().unwrap();
        let json: serde_json::Value = serde_json::from_str(&json).unwrap();
        let rows = json["results"]["bindings"].as_array().unwrap();
        let mut found: Vec<String> = rows
            .iter()
            .map(|row| row["s"]["value"].as_str().unwrap().to_owned())
            .collect();
        found.sort();
        found
    }

    /// SPARQL 1.1 Protocol section 2.1.4: a dataset in the request replaces the query's own.
    #[tokio::test]
    async fn the_graphs_of_the_request_replace_those_of_the_query() {
        let all = "SELECT ?s WHERE { ?s ?p ?o }";
        let named = "SELECT ?s WHERE { GRAPH ?g { ?s ?p ?o } }";
        let own = "SELECT ?s FROM <urn:g2> FROM NAMED <urn:g2> WHERE { ?s ?p ?o }";
        let own_named = "SELECT ?s FROM NAMED <urn:g2> WHERE { GRAPH ?g { ?s ?p ?o } }";
        assert_eq!(subjects(all, "").await, ["urn:c"]);
        assert_eq!(subjects(named, "").await, ["urn:a", "urn:b"]);
        assert_eq!(subjects(own, "").await, ["urn:b"]);

        let one = "&default-graph-uri=urn:g1";
        assert_eq!(subjects(all, one).await, ["urn:a"]);
        assert_eq!(subjects(own, one).await, ["urn:a"]);
        assert!(subjects(named, one).await.is_empty());
        assert!(subjects(own_named, one).await.is_empty());
        let both = "&default-graph-uri=urn:g1&default-graph-uri=urn:g2";
        assert_eq!(subjects(all, both).await, ["urn:a", "urn:b"]);

        let one = "&named-graph-uri=urn:g1";
        assert_eq!(subjects(named, one).await, ["urn:a"]);
        assert_eq!(subjects(own_named, one).await, ["urn:a"]);
        assert!(subjects(all, one).await.is_empty());
        for parameter in ["default-graph-uri", "named-graph-uri"] {
            let refused = answer(all, &format!("&{parameter}=not%20an%20iri")).await;
            assert!(matches!(
                refused,
                Err(QueryRefusal::Server(ServerError::BadRequest(_)))
            ));
        }
    }

    /// The name for the union of all graphs stands for each of them, once, beside other names.
    #[tokio::test]
    async fn the_union_graph_stands_for_every_graph() {
        let count = |from: &str| {
            format!("SELECT ?s (COUNT(*) AS ?n) {from} WHERE {{ ?s ?p ?o }} GROUP BY ?s")
        };
        let union = format!("FROM <{UNION_DEFAULT_GRAPH_IRI}>");
        for from in [
            union.clone(),
            format!("FROM <urn:g1> {union}"),
            format!("{union} FROM <urn:g2>"),
        ] {
            let found = subjects(&count(&from), "").await;
            assert_eq!(found, ["urn:a", "urn:b"], "{from}");
        }
        let elsewhere = "FROM <urn:g1> FROM <urn:other>";
        assert_eq!(subjects(&count(elsewhere), "").await, ["urn:a"]);

        let mut query = SparqlParser::new()
            .parse_query(&format!("ASK FROM <urn:g2> {union} {{ ?s ?p ?o }}"))
            .unwrap();
        expand_union_default(&mut query, &["urn:g1".into(), "urn:g2".into()]).unwrap();
        let Query::Ask { dataset, .. } = query else {
            unreachable!()
        };
        let names: Vec<_> = dataset.unwrap().default;
        let names: Vec<_> = names.iter().map(NamedNode::as_str).collect();
        assert_eq!(names, ["urn:g2", "urn:g1"]);
    }

    #[test]
    fn a_graph_not_admitted_leaves_the_named_graphs() {
        let named = |text: &str| {
            let mut parsed = prepare(request(&format!("query={text}"))).unwrap();
            parsed.restrict_named(&["urn:g1".into(), "urn:g3".into()]);
            match parsed.query {
                Query::Ask { dataset, .. } => dataset.and_then(|d| d.named),
                _ => unreachable!(),
            }
        };
        let g1 = NamedNode::new("urn:g1").unwrap();
        let both = "ASK FROM NAMED <urn:g1> FROM NAMED <urn:g2> { GRAPH ?g { ?s ?p ?o } }";
        assert_eq!(named(both), Some(vec![g1]));
        assert_eq!(named("ASK { ?s ?p ?o }"), None);
    }

    #[test]
    fn a_request_names_one_query_and_no_update() {
        assert!(matches!(
            parse_parameters(b"query=ASK{}&query=ASK{}"),
            Err(ProtocolError::Other(ServerError::BadRequest(_)))
        ));
        for update in ["update=CLEAR+ALL", "query=ASK{}&update="] {
            assert!(matches!(
                parse_parameters(update.as_bytes()),
                Err(ProtocolError::Update)
            ));
        }
        // A parameter that the protocol doesn't name is left alone.
        assert_eq!(
            request("query=ASK{}&other=1").query.as_deref(),
            Some("ASK{}")
        );
        for (text, update) in [
            ("query=INSERT+DATA+{+<urn:a>+<urn:b>+<urn:c>+}", true),
            ("query=ASK+{+?s+?p+?o+}", false),
            ("query=nonsense", false),
            ("query=+", false),
            ("query=", false),
            ("", false),
        ] {
            assert_eq!(request(text).is_update(), update, "{text}");
        }
        for missing in ["", "query=", "query=+"] {
            assert!(prepare(request(missing)).is_err(), "{missing:?}");
        }
    }

    /// The parameters of a form are in its body, and nowhere else.
    #[test]
    fn a_query_is_in_one_place_of_the_request() {
        let post = |kind: &str, raw: Option<&str>, body: &[u8]| {
            let mut headers = HeaderMap::new();
            headers.insert(header::CONTENT_TYPE, kind.parse().unwrap());
            parse_post(raw, &headers, body).map(|r| (r.query, r.default_graphs, r.named_graphs))
        };
        let form = "application/x-www-form-urlencoded; charset=UTF-8";
        let direct = "Application/SPARQL-Query";
        let text = Some("ASK{}".to_owned());
        assert_eq!(
            post(form, None, b"query=ASK{}&named-graph-uri=urn:a").ok(),
            Some((text.clone(), vec![], vec!["urn:a".to_owned()]))
        );
        assert_eq!(
            post(form, Some(""), b"query=ASK{}").ok(),
            Some((text.clone(), vec![], vec![]))
        );
        assert!(post(form, Some("default-graph-uri=urn:a"), b"query=ASK{}").is_err());
        assert_eq!(
            post(direct, Some("default-graph-uri=urn:a"), b"ASK{}").ok(),
            Some((text, vec!["urn:a".to_owned()], vec![]))
        );
        assert!(post(direct, Some("query=ASK{}"), b"ASK{}").is_err());
        assert!(post(direct, None, b"ASK{\xff}").is_err());
        assert!(post("text/plain", None, b"ASK{}").is_err());
        assert!(parse_post(None, &HeaderMap::new(), b"query=ASK{}").is_err());
    }

    /// Equal labels in two documents stay two nodes, also inside a triple term.
    #[test]
    fn a_blank_node_belongs_to_its_document() {
        let blank = |label: &str| BlankNode::new(label).unwrap();
        let p = NamedNode::new("urn:p").unwrap();
        let inner = Triple {
            subject: blank("x").into(),
            predicate: p.clone(),
            object: blank("y").into(),
        };
        let outer = Triple {
            subject: blank("x").into(),
            predicate: p.clone(),
            object: Term::Triple(Box::new(inner)),
        };
        let named = Triple {
            subject: p.clone().into(),
            predicate: p.clone(),
            object: p.into(),
        };
        let scoped = scope_blank_nodes(vec![outer.clone(), named.clone()], 7);
        assert_eq!(
            scoped[0].to_string(),
            "_:lws7xx <urn:p> <<( _:lws7xx <urn:p> _:lws7xy )>>"
        );
        assert_eq!(scoped[1], named);
        assert_ne!(scope_blank_nodes(vec![outer], 8)[0], scoped[0]);
    }

    /// N-Triples escapes make this literal's text larger than the terms the query builds.
    #[test]
    fn the_budget_covers_the_serialized_graph() {
        let data = format!("<urn:s> <urn:p> \"{}\" .", "\\u0001".repeat(10_000));
        let data = dataset(&data, Vec::new()).unwrap();
        for query in ["CONSTRUCT WHERE { ?s ?p ?o }", "DESCRIBE <urn:s>"] {
            let run = |max_bytes| {
                let parsed = ParsedQuery {
                    query: SparqlParser::new().parse_query(query).unwrap(),
                    versions: Vec::new(),
                };
                let budget = sparq_engine::QueryBudget {
                    max_bytes: Some(max_bytes),
                    ..sparq_engine::QueryBudget::unlimited()
                };
                evaluate(parsed, &data, &HeaderMap::new(), &budget, true)
            };
            assert!(run(70_000).is_ok(), "{query}");
            assert!(
                matches!(run(40_000), Err(QueryRefusal::TooMuchWork)),
                "{query}"
            );
        }
    }
}
