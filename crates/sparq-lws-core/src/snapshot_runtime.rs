//! Native-only snapshot controls shared by the Solid and LWS application routers.

use std::io;
use std::sync::Arc;

use axum::extract::Request;
use axum::http::{HeaderMap, Method, StatusCode};
use axum::middleware::{from_fn, Next};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use sparq_lws_core::operator::OperatorToken;
use sparq_lws_core::store::EmbeddedSparqClient;

use super::{invalid, validate_format, StorageConfig, ENV_DATA_DIR};

const SNAPSHOT_PATH: &str = "/admin/snapshot";

impl StorageConfig {
    /// Answer the operator's POST ahead of `app`. Every other request passes through
    /// unchanged, so a resource allocated at this path stays reachable.
    ///
    /// The drain gate must wrap the result: it refuses this POST once a drain has begun. A
    /// snapshot already started runs as one job on the index actor, ahead of the checkpoint.
    pub(crate) fn with_snapshot_route(&self, app: Router, client: EmbeddedSparqClient) -> Router {
        let Some(token) = &self.snapshot_token else {
            return app;
        };
        let operator = Arc::new((OperatorToken::new(token), client));
        app.layer(from_fn(move |request: Request, next: Next| {
            let operator = operator.clone();
            async move {
                if request.method() != Method::POST || request.uri().path() != SNAPSHOT_PATH {
                    return next.run(request).await;
                }
                let (token, client) = &*operator;
                take_snapshot(request.headers(), token, client).await
            }
        }))
    }

    pub(crate) async fn restore_snapshot(&self, id: &str) -> io::Result<()> {
        if self.is_replica() {
            return Err(invalid("a replica cannot restore a snapshot"));
        }
        let data = self
            .data_dir
            .as_ref()
            .ok_or_else(|| invalid(format!("restore-snapshot requires {ENV_DATA_DIR}")))?;
        // As at boot, refuse a foreign data directory before opening either plane.
        let marker = std::fs::read(data.join("format.json"))?;
        let _major = validate_format(&marker, self.encryption_enabled(), self.blob_url.as_deref())?;
        // Refuse a live server immediately. Keep the same lock through blob
        // verification and the core's recoverable replacement of the index.
        let index = data.join("index");
        let live = sparq_core::Graph::open(&index);
        // A writer must stay a writer until the restore has succeeded. Opening
        // it as for a restart preserves continuity even if verification fails.
        #[cfg(feature = "log-shipping")]
        let live = match live {
            Err(e) if e.kind() == io::ErrorKind::InvalidInput => {
                let log = self.shipping.as_ref().map(|s| s.log).unwrap_or_default();
                sparq_core::Graph::open_writer(&index, log)
            }
            other => other,
        };
        let mut live = live?;
        if marker != std::fs::read(data.join("format.json"))? {
            return Err(invalid(
                "format.json changed while acquiring the index lock",
            ));
        }
        let (image, keys) = EmbeddedSparqClient::open_snapshot(data, id)?;
        let blobs = self.native_blobs(Some(&data.join("blobs")))?;
        super::snapshot_objects::verify(&blobs, keys).await?;
        #[cfg(feature = "crypt")]
        if _major == 2 {
            // Apply the same wrapped-key checks as startup, against the saved
            // records. The marker is already encrypted so no upgrade runs.
            let isolated = || EmbeddedSparqClient::over(image.fork()).map_err(io::Error::other);
            self.encrypt(Arc::new(isolated()?), blobs).await?;
            // The saved seal counts are behind those of the replaced index, so
            // no saved key may seal again.
            return live.restore_in_place(isolated()?.into_restore_image().await?);
        }
        // The read-only snapshot stays immutable. A fork shares its mapped
        // base and supplies independent write state for the replacement.
        live.restore_in_place(image.fork())
    }
}

async fn take_snapshot(
    headers: &HeaderMap,
    token: &OperatorToken,
    client: &EmbeddedSparqClient,
) -> Response {
    if let Err(refused) = token.authorize(headers) {
        return refused;
    }
    match client.snapshot().await {
        Ok(id) => (
            StatusCode::CREATED,
            Json(serde_json::json!({"timestamp": id})),
        )
            .into_response(),
        Err(error) => {
            eprintln!("Snapshot failed: {error}");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}
