//! Native crypt administration. Only status codes cross the HTTP boundary.

use std::sync::Arc;

use axum::{
    extract::State,
    http::{HeaderMap, StatusCode, Uri},
    Extension,
};

use crate::{
    auth::VerifiedToken,
    authz::AccessMode,
    error::{ServerError, ServerResult},
    ldp::handler::{request_origin, LdpState},
    store::{BlobScope, Store},
};

const ROTATE: &str = "/admin/crypt/rotate-dek";
const REWRAP: &str = "/admin/crypt/rewrap";
const REENCRYPT: &str = "/admin/crypt/reencrypt";
pub(crate) const PATHS: [&str; 3] = [ROTATE, REWRAP, REENCRYPT];

pub(crate) async fn solid<S: Store + 'static>(
    State(state): State<Arc<LdpState<S>>>,
    Extension(token): Extension<VerifiedToken>,
    uri: Uri,
    headers: HeaderMap,
) -> ServerResult<StatusCode> {
    let root = format!("{}/", state.base_url().trim_end_matches('/'));
    state
        .authorize_iri(&root, AccessMode::Write, &token, request_origin(&headers))
        .await?;
    if token.web_id.is_none() {
        return Err(ServerError::Forbidden);
    }
    Ok(serve(&state.store, &root, uri.path(), uri.query()).await)
}

pub(crate) async fn serve<S: Store + 'static>(
    store: &S,
    root: &str,
    path: &str,
    query: Option<&str>,
) -> StatusCode {
    let Some(admin) = store.crypt_admin() else {
        return StatusCode::NOT_FOUND;
    };
    let Ok(guard) = store.lifecycle().crypt_job.clone().try_lock_owned() else {
        return StatusCode::CONFLICT;
    };
    let result = if path == REWRAP {
        if query.is_some_and(|q| !q.is_empty()) {
            return StatusCode::BAD_REQUEST;
        }
        tracing::info!("key rewrap started");
        // A job of its own: with a cloud provider it can outlast the request, and one that
        // ended with the request would leave the same last records behind on every repeat.
        let job = tokio::spawn(async move {
            let _guard = guard;
            let result = admin.rewrap().await;
            match &result {
                Ok(()) => tracing::info!("key rewrap complete"),
                Err(error) => tracing::warn!(%error, "key rewrap incomplete"),
            }
            result.is_ok()
        });
        return match job.await {
            Ok(true) => StatusCode::NO_CONTENT,
            _ => StatusCode::INTERNAL_SERVER_ERROR,
        };
    } else {
        let mut fields = url::form_urlencoded::parse(query.unwrap_or_default().as_bytes());
        let Some((name, value)) = fields.next() else {
            return StatusCode::BAD_REQUEST;
        };
        let pod = BlobScope(value.into_owned());
        if name != "pod"
            || fields.next().is_some()
            || pod.0.trim().is_empty()
            || !admin.accepts_pod(root, &pod)
        {
            return StatusCode::BAD_REQUEST;
        }
        match admin.has_pod(root, &pod).await {
            Ok(true) => {}
            Ok(false) => return StatusCode::NOT_FOUND,
            Err(error) => return failed(path, &error),
        }
        match path {
            ROTATE => admin.rotate_dek(&pod).await,
            REENCRYPT => {
                // The binary's log filter admits this module's INFO lines: they are the
                // operator's only sign that a pass ran and what it left behind.
                tracing::info!(pod = %pod.0, "blob re-encryption started");
                tokio::spawn(async move {
                    let _guard = guard;
                    if let Err(error) = admin.reencrypt(&pod).await {
                        tracing::warn!(pod = %pod.0, %error, "blob re-encryption incomplete");
                    } else {
                        tracing::info!(pod = %pod.0, "blob re-encryption complete");
                    }
                });
                return StatusCode::ACCEPTED;
            }
            _ => return StatusCode::NOT_FOUND,
        }
    };
    match result {
        Ok(()) => StatusCode::NO_CONTENT,
        Err(error) => failed(path, &error),
    }
}

/// The caller sees only the status, so the reason must reach the operator in the log.
fn failed(operation: &str, error: &ServerError) -> StatusCode {
    tracing::warn!(operation, %error, "key maintenance failed");
    StatusCode::INTERNAL_SERVER_ERROR
}
