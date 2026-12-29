// sq-r1ei8: WAC-scoped, query-only SPARQL Protocol endpoint.
//!
//! The security boundary is dataset assembly, not query rewriting or result
//! filtering: a resource enters the engine's graph only after the same planned
//! per-resource WAC read decision used by LDP GET returns `Allow`. A document that is
//! no RDF, or does not parse, has no graph. An enumeration, authorization or byte read
//! that fails refuses the query: an answer never leaves out what could not be read.

use std::collections::BTreeSet;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Extension, RawQuery, State};
use axum::http::{header, HeaderMap};
use axum::response::Response;
use oxrdf::NamedNode;

use crate::auth::VerifiedToken;
use crate::authz::{is_acl_resource, AccessMode, ReadDecision, WacAuthorizer};
use crate::error::ServerResult;
use crate::ldp::content::{classify, RdfFormat};
use crate::ldp::handler::LdpState;
use crate::sparql_protocol::{self as protocol, ProtocolRequest};
use crate::sparql_view::{
    self, Admission, CpuStage, Deadline, QueryRefusal, Surface, View, ViewSource,
};
use crate::store::Store;

/// `GET /sparql?query=...` (SPARQL 1.1 Protocol query operation).
pub(crate) async fn get_handler<S: Store>(
    State(state): State<Arc<LdpState<S>>>,
    Extension(token): Extension<VerifiedToken>,
    admission: Option<Extension<Admission>>,
    RawQuery(raw): RawQuery,
    headers: HeaderMap,
) -> Result<Response, QueryRefusal> {
    let request = protocol::parse_parameters(raw.as_deref().unwrap_or_default().as_bytes())?;
    execute(state, token, admission, &headers, request).await
}

/// `POST /sparql`, accepting either a direct `application/sparql-query` body or
/// the protocol's `application/x-www-form-urlencoded` query operation.
pub(crate) async fn post_handler<S: Store>(
    State(state): State<Arc<LdpState<S>>>,
    Extension(token): Extension<VerifiedToken>,
    admission: Option<Extension<Admission>>,
    RawQuery(raw): RawQuery,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, QueryRefusal> {
    let request = protocol::parse_post(raw.as_deref(), &headers, &body)?;
    execute(state, token, admission, &headers, request).await
}

async fn execute<S: Store>(
    state: Arc<LdpState<S>>,
    token: VerifiedToken,
    admission: Option<Extension<Admission>>,
    headers: &HeaderMap,
    request: ProtocolRequest,
) -> Result<Response, QueryRefusal> {
    let deadline = Deadline::new(&state.sparql_limits);
    let query = protocol::prepare(request)?;
    let source = WacView {
        state: &state,
        token: &token,
        // The request Origin is part of WAC rule matching. Preserve the exact LDP
        // trim/empty semantics without exposing the handler's private helper.
        origin: headers
            .get(header::ORIGIN)
            .and_then(|value| value.to_str().ok())
            .map(str::trim)
            .filter(|value| !value.is_empty()),
    };
    sparql_view::answer(
        &source,
        query,
        headers,
        &state.sparql_limits,
        deadline,
        CpuStage {
            slots: &state.sparql_slots,
            admission: admission.map(|Extension(slot)| slot),
            #[cfg(test)]
            gates: Default::default(),
        },
    )
    .await
}

struct WacView<'a, S: Store> {
    state: &'a LdpState<S>,
    token: &'a VerifiedToken,
    origin: Option<&'a str>,
}

#[async_trait::async_trait]
impl<S: Store> ViewSource for WacView<'_, S> {
    const SURFACE: Surface = Surface::Solid;

    async fn collect(
        &self,
        barrier: bool,
        deadline: Deadline,
    ) -> Option<Result<View, QueryRefusal>> {
        // Every LDP mutation holds the same gate, so target bytes, ACLs and containment come
        // from one server generation or the attempt is discarded.
        let snapshot = self.state.writes.snapshot(barrier).await;
        let stopped = || deadline.passed() || !snapshot.unchanged();
        let view = assemble(self.state, self.token, self.origin, stopped).await;
        snapshot.unchanged().then_some(view)
    }
}

/// Collect physically admitted resources only.
async fn assemble<S: Store>(
    state: &LdpState<S>,
    token: &VerifiedToken,
    origin: Option<&str>,
    stopped: impl Fn() -> bool,
) -> Result<View, QueryRefusal> {
    let root = format!("{}/", state.base_url().trim_end_matches('/'));
    let mut queue = vec![root.clone()];
    let mut contained = BTreeSet::new();
    let mut view = View::new(&state.sparql_limits);

    while let Some(resource) = queue.pop() {
        if stopped() {
            return Err(QueryRefusal::Timeout);
        }
        if !resource.starts_with(&root) || !contained.insert(resource.clone()) {
            continue;
        }
        if resource.ends_with('/') {
            let children =
                sparql_view::read(&resource, || state.store.list_children(&resource)).await?;
            for child in children.into_iter().flatten() {
                let child = child.as_str();
                // A record of the LWS surface is no member, and is never read here.
                if child.starts_with(&root)
                    && !crate::ldp::target::names_linkset_record(child)
                    && !crate::ldp::target::names_lws_service_record(child, &root)
                {
                    // Kept in `contained`, and in `candidates` with and without its `.acl`.
                    view.hold_name(child, 3)?;
                    queue.push(child.to_owned());
                }
            }
        }
    }

    // ACL auxiliaries are deliberately absent from `ldp:contains`; derive each
    // candidate so a Control-holder sees the same ACL resource that LDP GET does.
    let mut candidates = contained.clone();
    for resource in contained {
        if !is_acl_resource(&resource) {
            candidates.insert(format!("{resource}.acl"));
        }
    }

    let wac = WacAuthorizer::with_cache(&state.store, state.base_url(), &state.acl_cache);
    for resource in candidates {
        if stopped() {
            return Err(QueryRefusal::Timeout);
        }
        // Each attempt plans and authorizes afresh: a version that replaced the planned one may
        // be governed by a different ACL.
        let document = sparql_view::read(&resource, || {
            authorized_document(state, &wac, token, origin, &resource)
        });
        let Some(document) = document.await?.flatten() else {
            continue;
        };
        let Ok(graph_name) = NamedNode::new(resource) else {
            continue;
        };
        view.admit(graph_name, Some(document))?;
    }
    Ok(view)
}

/// The RDF document at `resource`, or `None` when the caller may not read it, nothing is there
/// or it is not RDF. A failed read or decision is an error, never `None`.
async fn authorized_document<S: Store>(
    state: &LdpState<S>,
    wac: &WacAuthorizer<'_, S>,
    token: &VerifiedToken,
    origin: Option<&str>,
    resource: &str,
) -> ServerResult<Option<(RdfFormat, Bytes)>> {
    let required = if is_acl_resource(resource) {
        AccessMode::Control
    } else {
        AccessMode::Read
    };
    let acl_candidates = wac.read_plan_candidates(resource);
    let acl_iris = acl_candidates
        .iter()
        .map(|candidate| candidate.acl.clone())
        .collect::<Vec<_>>();
    let plan = state.store.read_plan(resource, &acl_iris).await?;
    let decision = wac
        .authorize_read_planned(
            required,
            token.web_id.as_deref(),
            origin,
            &acl_candidates,
            &plan.acls,
        )
        .await?;
    let admitted = matches!(decision, ReadDecision::Allow(_));
    // sq-elg47: compose the opt-in ODRL gate per candidate graph — a Deny
    // excludes the graph from the authorized dataset even under a static WAC grant
    // (deny-overrides); a Permit admits a Read-required graph WAC alone would exclude
    // (permit-extends; never the Control-gated `.acl` auxiliaries). Compiled out entirely
    // when the `odrl-authz` feature is off; an unattached gate changes nothing.
    #[cfg(all(feature = "odrl-authz", not(target_arch = "wasm32")))]
    let admitted = match state.odrl_gate.as_deref() {
        Some(gate) => {
            use crate::authz::odrl::OdrlVerdict;
            match gate.decide_read(resource, token.web_id.as_deref()) {
                OdrlVerdict::Deny => false,
                OdrlVerdict::Permit if required == AccessMode::Read => true,
                OdrlVerdict::Permit | OdrlVerdict::NotApplicable => admitted,
            }
        }
        None => admitted,
    };
    let Some(meta) = plan.target.filter(|_| admitted) else {
        return Ok(None);
    };
    // RDF eligibility from the authorized metadata BEFORE any byte fetch: a readable
    // non-RDF body (image, video, …) is never fetched only to be discarded.
    let Ok(format) = classify(Some(&meta.content_type)) else {
        return Ok(None);
    };
    // `read_at` serves ONLY the version this attempt authorized (so `format` describes
    // exactly these bytes).
    Ok(Some((format, state.store.read_at(resource, &meta).await?)))
}
