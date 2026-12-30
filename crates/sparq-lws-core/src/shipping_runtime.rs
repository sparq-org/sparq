//! Native log shipping. Only an explicitly configured writer publishes a feed.
//! All settings used on the request path are captured before binding the listener.

use super::{
    invalid, NativeBlobs, StorageConfig, ENV_BLOB_URL, ENV_RECLAIM_DELAY, ENV_REPLICA_CA_FILE,
    ENV_REPLICA_NAME, ENV_REPLICA_OF, ENV_REPLICA_WAIT, ENV_SHIP_MAX_BYTES, ENV_SHIP_TOKEN,
};
use axum::Router;
use sha2::{Digest, Sha256};
use sparq_core::shipping::ShipConfig;
use sparq_lws_core::{
    drain::Drain,
    operator::OperatorToken,
    redis_replay::BackendReplay,
    store::{blob_object::ObjectBlobStore, EmbeddedSparqClient},
};
use std::{
    io,
    path::Path,
    sync::{Arc, OnceLock},
    time::Duration,
};

#[path = "replica_client.rs"]
mod client;
#[path = "replica_config.rs"]
pub(super) mod config;
#[path = "replica_download.rs"]
mod download;
#[path = "handover_routes.rs"]
pub(super) mod handover;
#[path = "image_stream.rs"]
mod image;
#[path = "handover_runtime.rs"]
mod offline;
#[path = "replica_runtime.rs"]
mod replica;
#[path = "ship_routes.rs"]
pub(super) mod wire;

pub(super) struct Shipping {
    token: String,
    protocol: &'static str,
    delay: Duration,
    pub(super) log: ShipConfig,
    replay_id: OnceLock<String>,
    replica: Option<config::ReplicaConfig>,
}

fn positive(key: &str, raw: Option<String>, default: u64) -> io::Result<u64> {
    let Some(raw) = raw else { return Ok(default) };
    raw.trim()
        .parse::<u64>()
        .ok()
        .filter(|n| *n > 0)
        .ok_or_else(|| invalid(format!("{key} requires a positive integer")))
}

impl Shipping {
    pub(super) fn is_replica(&self) -> bool {
        self.replica.is_some()
    }

    pub(super) fn read(
        var: &mut impl FnMut(&str) -> Option<String>,
        blob_url: Option<&str>,
        snapshot: Option<&str>,
    ) -> io::Result<Option<Self>> {
        let cap = var(ENV_SHIP_MAX_BYTES);
        let delay = var(ENV_RECLAIM_DELAY);
        let origin = var(ENV_REPLICA_OF);
        let wait = var(ENV_REPLICA_WAIT);
        let ca = var(ENV_REPLICA_CA_FILE);
        let name = var(ENV_REPLICA_NAME);
        for (key, set) in [(ENV_REPLICA_CA_FILE, &ca), (ENV_REPLICA_NAME, &name)] {
            if set.is_some() && origin.is_none() {
                return Err(invalid(format!("{key} requires {ENV_REPLICA_OF}")));
            }
        }
        let Some(token) = var(ENV_SHIP_TOKEN) else {
            if cap.is_some() || delay.is_some() || origin.is_some() || wait.is_some() {
                return Err(invalid(format!(
                    "shipping settings require {ENV_SHIP_TOKEN}"
                )));
            }
            return Ok(None);
        };
        if token.len() < 32 || !token.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(invalid(format!(
                "{ENV_SHIP_TOKEN} must be at least 32 printable ASCII characters without spaces because it grants access to the whole index"
            )));
        }
        if snapshot == Some(token.as_str()) || var(crate::ENV_DRAIN_TOKEN).as_ref() == Some(&token)
        {
            return Err(invalid(format!(
                "{ENV_SHIP_TOKEN} must differ from other operator tokens"
            )));
        }
        if blob_url.is_none() {
            return Err(invalid(format!(
                "log shipping requires the shared object backend ({ENV_BLOB_URL})"
            )));
        }
        let protocol = match var(crate::ENV_PROTOCOL).as_deref().map(str::trim) {
            None => "solid",
            Some(v) if v.eq_ignore_ascii_case("solid") => "solid",
            Some(v) if v.eq_ignore_ascii_case("lws") => "lws",
            _ => return Err(invalid("expected a Solid or LWS protocol")),
        };
        let replica = if let Some(origin) = origin {
            use sparq_lws_core::pop::sk::ENV_DPOP_SK;
            if matches!(
                var(ENV_DPOP_SK).as_deref().map(str::trim),
                Some("1" | "true")
            ) {
                return Err(invalid(format!(
                    "{ENV_DPOP_SK} session keys are process-local. Use ordinary DPoP on replicas"
                )));
            }
            if protocol != "solid" {
                return Err(invalid("replicas require Solid protocol mode"));
            }
            if snapshot.is_some()
                || var(crate::ENV_DRAIN_TOKEN).is_some()
                || cap.is_some()
                || delay.is_some()
            {
                return Err(invalid(
                    "replicas cannot configure snapshots, admin drain, log retention or reclaim",
                ));
            }
            Some(config::ReplicaConfig::read(origin, wait, ca, name)?)
        } else {
            if wait.is_some() {
                return Err(invalid(format!(
                    "{ENV_REPLICA_WAIT} requires {ENV_REPLICA_OF}"
                )));
            }
            None
        };
        let log = ShipConfig {
            max_bytes: positive(ENV_SHIP_MAX_BYTES, cap, ShipConfig::default().max_bytes)?,
            ..ShipConfig::default()
        };
        let delay = Duration::from_secs(positive(ENV_RECLAIM_DELAY, delay, 60)?);
        if std::time::Instant::now().checked_add(delay).is_none() {
            return Err(invalid(format!("{ENV_RECLAIM_DELAY} is too large")));
        }
        Ok(Some(Self {
            token,
            protocol,
            delay,
            log,
            replay_id: OnceLock::new(),
            replica,
        }))
    }
}

impl StorageConfig {
    pub(crate) fn bind_replay(&self, replay: &BackendReplay) -> io::Result<()> {
        if self.is_replica() && !matches!(replay, BackendReplay::Redis(_)) {
            return Err(invalid("replicas require SOLID_SERVER_REPLAY_REDIS_URL"));
        }
        if let (Some(settings), BackendReplay::Redis(redis)) = (&self.shipping, replay) {
            let id = redis.shipping_identity().map_err(|e| invalid(e.0))?;
            settings
                .replay_id
                .set(id)
                .map_err(|_| invalid("replay store already configured"))?;
        }
        Ok(())
    }

    /// The data directory and the object store of a shipping writer.
    fn written_store(&self) -> io::Result<Option<(&Path, ObjectBlobStore)>> {
        let (Some(data), Some(_), false) = (&self.data_dir, &self.shipping, self.is_replica())
        else {
            return Ok(None);
        };
        match self.native_blobs(None)? {
            NativeBlobs::Object(blobs) => Ok(Some((data, blobs.0))),
            _ => Ok(None),
        }
    }

    /// Refuse the data directory of a writer if another one has taken over its object store.
    pub(super) async fn check_owner(&self) -> io::Result<()> {
        match self.written_store()? {
            Some((data, blobs)) => EmbeddedSparqClient::check_owner(data, &blobs).await,
            None => Ok(()),
        }
    }

    /// Make the writer `client` the owner of its object store.
    pub(super) async fn claim_store(&self, client: &EmbeddedSparqClient) -> io::Result<()> {
        match self.written_store()? {
            Some((data, blobs)) => client.claim_store(data, &blobs).await,
            None => Ok(()),
        }
    }

    pub(crate) fn reclaim_delay(&self) -> Duration {
        self.shipping.as_ref().map_or(Duration::ZERO, |s| s.delay)
    }

    pub(super) fn fingerprint(&self, base_url: &str) -> io::Result<String> {
        let data = self
            .data_dir
            .as_ref()
            .ok_or_else(|| invalid("shipping needs a data directory"))?;
        config::format(data, self.encryption_enabled(), self.blob_url.as_deref())?;
        self.configured_fingerprint(base_url)
    }

    // Hash the format fields in a fixed order. Credentials and the
    // origin used to reach the private feed are deliberately excluded.
    fn configured_fingerprint(&self, base_url: &str) -> io::Result<String> {
        let pod = self.crypt.as_ref().and_then(|crypt| crypt.pod.as_deref());
        // validate_format fixes schema and index at 1, and binds the blob
        // major to either plaintext (1) or envelope-v1 (2).
        let major = if self.encryption_enabled() { 2 } else { 1 };
        let fields = (
            1,
            1,
            "object",
            &self.blob_url,
            major,
            base_url,
            self.shipping
                .as_ref()
                .ok_or_else(|| invalid("log shipping is disabled"))?
                .protocol,
            pod,
        );
        Ok(format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&fields)?)
        ))
    }

    pub(crate) fn with_shipping_routes(
        &self,
        app: Router,
        client: &EmbeddedSparqClient,
        base_url: &str,
        followers: Arc<wire::Followers>,
        drain: Drain,
    ) -> io::Result<Router> {
        let Some(settings) = &self.shipping else {
            return Ok(app);
        };
        let reader = client
            .ship_reader()
            .ok_or_else(|| invalid("writer has no ship log"))?;
        let writer = wire::Writer {
            token: OperatorToken::new(&settings.token),
            reader,
            followers,
            images: client.clone(),
            fingerprint: self.fingerprint(base_url)?,
            replay_id: settings.replay_id.get().cloned(),
            delay: settings.delay,
            max_bytes: settings.log.max_bytes,
            drain,
        };
        Ok(writer.routes(app))
    }

    /// Serve the handover around `app`, which is already behind `drain`.
    pub(crate) fn with_handover_route(
        &self,
        app: Router,
        index: EmbeddedSparqClient,
        followers: Arc<wire::Followers>,
        drain: Drain,
    ) -> Router {
        // Only a shipping writer has replicas that could go on.
        let Some(reader) = index.ship_reader() else {
            return app;
        };
        let handover = handover::Handover {
            drain,
            index,
            reader,
            followers,
        };
        handover.route(app)
    }
}
