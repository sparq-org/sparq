//! Native-only snapshot controls shared by the Solid and LWS application routers.

use std::io;
use std::sync::Arc;

use axum::extract::Request;
use axum::http::{header, HeaderMap, Method, StatusCode};
use axum::middleware::{from_fn, Next};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use sparq_lws_core::store::{BlobStore, EmbeddedSparqClient};
use subtle::ConstantTimeEq;

use super::{invalid, validate_format, StorageConfig, ENV_DATA_DIR};

const SNAPSHOT_PATH: &str = "/admin/snapshot";

impl StorageConfig {
    /// Answer the operator's POST ahead of `app`. Every other request passes through
    /// unchanged, so a resource allocated at this path stays reachable.
    pub(crate) fn with_snapshot_route(&self, app: Router, client: EmbeddedSparqClient) -> Router {
        let Some(token) = self.snapshot_token.clone() else {
            return app;
        };
        let operator = Arc::new((token, client));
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
        let data = self
            .data_dir
            .as_ref()
            .ok_or_else(|| invalid(format!("restore-snapshot requires {ENV_DATA_DIR}")))?;
        // As at boot, refuse a foreign data directory before opening either plane.
        let marker = std::fs::read(data.join("format.json"))?;
        let _major = validate_format(&marker, self.encryption_enabled(), self.blob_url.as_deref())?;
        // Refuse a live server immediately. Keep the same lock through blob
        // verification and the core's recoverable replacement of the index.
        let mut live = sparq_core::Graph::open(&data.join("index"))?;
        if marker != std::fs::read(data.join("format.json"))? {
            return Err(invalid(
                "format.json changed while acquiring the index lock",
            ));
        }
        let (image, keys) = EmbeddedSparqClient::open_snapshot(data, id)?;
        let blobs = self.native_blobs(Some(&data.join("blobs")))?;
        for key in keys {
            if !blobs.exists(&key).await.map_err(io::Error::other)? {
                return Err(invalid("snapshot references a missing blob"));
            }
        }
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

async fn take_snapshot(headers: &HeaderMap, token: &str, client: &EmbeddedSparqClient) -> Response {
    let mut auth = headers.get_all(header::AUTHORIZATION).iter();
    let allowed = auth
        .next()
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split_once(' '))
        .is_some_and(|(scheme, value)| {
            scheme.eq_ignore_ascii_case("Bearer")
                && bool::from(value.as_bytes().ct_eq(token.as_bytes()))
        })
        && auth.next().is_none();
    if !allowed {
        return (
            StatusCode::UNAUTHORIZED,
            [(header::WWW_AUTHENTICATE, "Bearer")],
        )
            .into_response();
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
