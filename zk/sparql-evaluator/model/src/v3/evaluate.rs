// Native/guest-shared V3 evaluation; execution evidence is separate.
use super::*;
use crate::evaluate::{DatasetProfile, admit_query, ordered, query_budget};
use crate::EvaluationError;
use sparq_engine::{
    PreparedQuery, QueryFailure, construct_prepared_with_budget_detailed,
    describe_prepared_with_budget_detailed, query_prepared_with_budget_detailed,
};

/// Checks the complete V3 query, including templates and nested expressions.
/// Actual source blank nodes additionally restrict EXISTS during evaluation.
///
/// # Errors
/// Rejects unimplemented or nondeterministic operations and excessive query structure.
pub fn admit(request: &Request) -> Result<(), Rejected> {
    validate_request(request)?;
    let prepared =
        PreparedQuery::parse(&request.query).map_err(|_| Rejected("SPARQL parse rejected"))?;
    prepared.resolve_ebv_semantics(Some(sparq_engine::EbvSemantics::Rec2013))
        .map_err(|_| Rejected("query VERSION contradicts REC 2013 profile"))?;
    admit_query(prepared.query(), DatasetProfile::GraphResultsBlankFree)
}

/// Executes the exact source and canonicalizes the complete observable result.
///
/// # Errors
/// Rejects wrong dataset anchors, unsupported input, evaluation errors and any
/// source, query, result-encoding or canonicalization capacity exhaustion.
pub fn evaluate(witness: &Witness) -> Result<Journal, Rejected> {
    evaluate_inner(witness, |_, legacy_message| Rejected(legacy_message))
}

/// Evaluates V3 graph/table results with actual typed engine causes.
///
/// Journal framing, blank-node canonicalization and DESCRIBE policy are unchanged.
/// Ordinary relation/canonicalization rejections retain their existing category;
/// an unclassified library failure is never inferred to be capacity from text.
///
/// # Errors
/// Returns a relation rejection, actual engine budget/capacity, or execution error.
pub fn evaluate_detailed(witness: &Witness) -> Result<Journal, EvaluationError> {
    evaluate_inner(witness, |error, _| error.into())
}

// Both public paths share the same relation. This callback selects only error
// representation and preserves the legacy query-versus-graph diagnostic strings.
fn evaluate_inner<E: From<Rejected>>(
    witness: &Witness,
    failure: impl Fn(QueryFailure, &'static str) -> E,
) -> Result<Journal, E> {
    let request = &witness.request;
    validate_request(request)?;
    let commitment = dataset_commitment(&witness.dataset, &request.policy)?;
    let provenance = match request.authority {
        DatasetAuthority::VerifierAgreed {
            commitment: expected,
        } => {
            if commitment != expected {
                return Err(Rejected("V3 complete dataset anchor mismatch").into());
            }
            Provenance::VerifierAcceptedCommitment
        }
        DatasetAuthority::HolderDeclared => Provenance::HolderDeclaredOnly,
    };
    let prepared =
        PreparedQuery::parse(&request.query).map_err(|_| Rejected("SPARQL parse rejected"))?;
    admit_query(prepared.query(), DatasetProfile::GraphResultsBlankFree)?;
    let graph = v2::evaluate::build_dataset(&witness.dataset, &request.policy.dataset, true)?;
    // No admitted expression creates a blank term before WHERE finishes:
    // BNODE/custom calls and triple terms are excluded, query blank nodes are
    // existential variables, and template nodes are allocated only afterward.
    // Inspect all source graphs, including unselected named graphs, so captured
    // blank-node substitution never enters the disputed SPARQL 1.1 EXISTS lane.
    if std::iter::once(&graph)
        .chain(graph.named().iter().map(|(_, graph)| &**graph))
        .any(|graph| {
            graph
                .dict()
                .iter()
                .any(|(_, term)| matches!(term, sparq_core::dict::TermParts::Blank(_)))
        })
    {
        admit_query(prepared.query(), DatasetProfile::GraphResults)?;
    }
    let max_rows = request.policy.dataset.max_rows;
    let budget = query_budget(max_rows);
    let canonical = &request.policy.canonicalization;
    let result = match prepared.query() {
        spargebra::Query::Select { pattern, .. } => {
            let table = query_prepared_with_budget_detailed(&graph, &prepared, &budget)
                .map_err(|error| failure(error, "V3 query evaluation or resource budget rejected"))?;
            if table.rows.len() > max_rows as usize {
                return Err(Rejected("V3 result row capacity").into());
            }
            result::select(
                table,
                if ordered(pattern) {
                    RowOrder::Sequence
                } else {
                    RowOrder::Bag
                },
                canonical,
            )?
        }
        spargebra::Query::Ask { .. } => {
            let table = query_prepared_with_budget_detailed(&graph, &prepared, &budget)
                .map_err(|error| failure(error, "V3 query evaluation or resource budget rejected"))?;
            CanonicalResult::Ask(!table.rows.is_empty())
        }
        spargebra::Query::Construct { .. } => {
            let triples = construct_prepared_with_budget_detailed(&graph, &prepared, &budget)
                .map_err(|error| failure(error, "V3 graph evaluation or resource budget rejected"))?;
            result::graph(triples, canonical)?
        }
        spargebra::Query::Describe { .. } => {
            // The enum has one explicitly bound closure policy; the engine
            // traverses outgoing blank objects in the selected active default graph.
            let triples = match &request.policy.describe {
                DescribePolicy::OutgoingBlankNodeClosure => {
                    describe_prepared_with_budget_detailed(&graph, &prepared, &budget)
                }
            }
            .map_err(|error| failure(error, "V3 graph evaluation or resource budget rejected"))?;
            result::graph(triples, canonical)?
        }
    };
    result::check_output(&result, canonical)?;
    Ok(Journal {
        version: VERSION,
        request_digest: request_digest(request)?,
        dataset_commitment: commitment,
        provenance,
        result,
    })
}

// Everything below is compiled only for the V5 relation. It is appended here, and
// `evaluate_inner` is left unchanged, so that the exact guest, which compiles this
// file without `authenticated-rdf`, keeps its code and source positions.

/// Evaluates an admitted query over a dataset that the V5 relation built, and
/// encodes the result as [`evaluate`] does.
///
/// The caller validates the request and applies [`admit_query`] with the
/// profile that fits the blank nodes of `graph`.
///
/// # Errors
/// Rejects evaluation errors and result or canonicalization capacity exhaustion.
#[cfg(feature = "authenticated-rdf")]
pub(crate) fn evaluate_prepared(
    prepared: &PreparedQuery,
    graph: &sparq_core::Graph,
    policy: &Policy,
) -> Result<CanonicalResult, Rejected> {
    let max_rows = policy.dataset.max_rows;
    let budget = sparq_engine::QueryBudget {
        ebv_semantics: Some(crate::authenticated_rdf::EBV_SEMANTICS),
        ..query_budget(max_rows)
    };
    let canonical = &policy.canonicalization;
    let table = || {
        query_prepared_with_budget_detailed(graph, prepared, &budget)
            .map_err(|_| Rejected("V3 query evaluation or resource budget rejected"))
    };
    let rejected = |_: QueryFailure| Rejected("V3 graph evaluation or resource budget rejected");
    let result = match prepared.query() {
        spargebra::Query::Select { pattern, .. } => {
            let table = table()?;
            if table.rows.len() > max_rows as usize {
                return Err(Rejected("V3 result row capacity"));
            }
            let order = if ordered(pattern) {
                RowOrder::Sequence
            } else {
                RowOrder::Bag
            };
            result::select(table, order, canonical)?
        }
        spargebra::Query::Ask { .. } => CanonicalResult::Ask(!table()?.rows.is_empty()),
        spargebra::Query::Construct { .. } => result::graph(
            construct_prepared_with_budget_detailed(graph, prepared, &budget).map_err(rejected)?,
            canonical,
        )?,
        spargebra::Query::Describe { .. } => {
            let DescribePolicy::OutgoingBlankNodeClosure = policy.describe;
            result::graph(
                describe_prepared_with_budget_detailed(graph, prepared, &budget)
                    .map_err(rejected)?,
                canonical,
            )?
        }
    };
    result::check_output(&result, canonical)?;
    Ok(result)
}
