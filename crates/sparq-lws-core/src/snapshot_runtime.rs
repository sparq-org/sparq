//! Native-only snapshot controls shared by the Solid and LWS application routers.

use std::io;

use axum::http::{header, HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::{routing::post, Json, Router};
use sparq_lws_core::store::{BlobStore, EmbeddedSparqClient};
use subtle::ConstantTimeEq;

use super::{invalid, validate_format, StorageConfig, ENV_DATA_DIR};

impl StorageConfig {
    pub(crate) fn with_snapshot_route(&self, app: Router, client: EmbeddedSparqClient) -> Router {
        let Some(token) = self.snapshot_token.clone() else {
            return app;
        };
        app.route(
            "/admin/snapshot",
            post(move |headers: HeaderMap| async move {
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
            }),
        )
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
            let index = EmbeddedSparqClient::over(image.fork()).map_err(io::Error::other)?;
            self.encrypt(std::sync::Arc::new(index), blobs).await?;
        }
        // The read-only snapshot stays immutable. A fork shares its mapped
        // base and supplies independent write state for the replacement.
        live.restore_in_place(image.fork())
    }
}
