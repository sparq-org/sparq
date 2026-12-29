//! Startup checks and offline installation of a copied online snapshot.

use super::super::{
    invalid, validate_format, write_format, StorageConfig, ENV_REPLICA_CA_FILE, ENV_REPLICA_NAME,
    ENV_REPLICA_OF, ENV_REPLICA_WAIT,
};
use super::positive;
use sparq_core::shipping::Position;
use sparq_lws_core::store::EmbeddedSparqClient;
use std::{fs, io, path::Path, sync::Arc, time::Duration};
use url::{Host, Url};

pub(super) struct ReplicaConfig {
    pub origin: Url,
    pub roots: Vec<reqwest::Certificate>,
    pub wait: Duration,
    /// What the writer calls this replica in a handover.
    pub name: Option<String>,
}

/// Whether `name` can name a replica, in the settings, the feed and a handover.
pub(super) fn is_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

impl ReplicaConfig {
    pub(super) fn read(
        origin: String,
        wait: Option<String>,
        ca: Option<String>,
        name: Option<String>,
    ) -> io::Result<Self> {
        if name.as_deref().is_some_and(|name| !is_name(name)) {
            return Err(invalid(format!(
                "{ENV_REPLICA_NAME} must be 1 to 64 letters, digits, dots, dashes or underscores"
            )));
        }
        let origin =
            Url::parse(&origin).map_err(|_| invalid(format!("invalid {ENV_REPLICA_OF}")))?;
        let local = match origin.host() {
            Some(Host::Ipv4(ip)) => ip.is_loopback(),
            Some(Host::Ipv6(ip)) => ip.is_loopback(),
            _ => false,
        };
        if !(origin.scheme() == "https" || (local && origin.scheme() == "http"))
            || !origin.has_host()
            || !origin.username().is_empty()
            || origin.password().is_some()
            || origin.path() != "/"
            || origin.query().is_some()
            || origin.fragment().is_some()
        {
            return Err(invalid(format!(
                "{ENV_REPLICA_OF} must be an HTTPS origin without credentials (HTTP allowed on loopback IPs)"
            )));
        }
        let wait = Duration::from_millis(positive(ENV_REPLICA_WAIT, wait, 5_000)?);
        if std::time::Instant::now().checked_add(wait).is_none() {
            return Err(invalid(format!("{ENV_REPLICA_WAIT} is too large")));
        }
        let roots = ca.map(load_roots).transpose()?.unwrap_or_default();
        Ok(Self {
            origin,
            roots,
            wait,
            name,
        })
    }
}

fn load_roots(file: String) -> io::Result<Vec<reqwest::Certificate>> {
    use rustls::pki_types::{pem::PemObject, CertificateDer};
    let pem =
        fs::read(file).map_err(|e| invalid(format!("cannot read {ENV_REPLICA_CA_FILE}: {e}")))?;
    let malformed = || {
        invalid(format!(
            "{ENV_REPLICA_CA_FILE} must contain a valid, nonempty PEM certificate bundle"
        ))
    };
    // Decoding PEM alone accepts arbitrary DER. Validate every anchor
    // at configuration time, before opening the index or binding a socket.
    let mut store = rustls::RootCertStore::empty();
    let mut roots = Vec::new();
    for cert in CertificateDer::pem_slice_iter(&pem) {
        let cert = cert.map_err(|_| malformed())?;
        store.add(cert.clone()).map_err(|_| malformed())?;
        roots.push(reqwest::Certificate::from_der(&cert).map_err(|_| malformed())?);
    }
    if roots.is_empty() {
        return Err(malformed());
    }
    Ok(roots)
}

pub(super) fn format(dir: &Path, encrypted: bool, url: Option<&str>) -> io::Result<Vec<u8>> {
    let bytes = fs::read(dir.join("format.json"))?;
    let major = validate_format(&bytes, encrypted, url)?;
    if (major == 2) != encrypted {
        return Err(invalid("the encryption setting must match format.json"));
    }
    Ok(bytes)
}

pub(in crate::storage_runtime) fn open_replica(
    data: &Path,
    encrypted: bool,
    url: Option<&str>,
    wait: Duration,
) -> io::Result<EmbeddedSparqClient> {
    // Do not prepare an empty directory or upgrade either plane on a replica.
    let marker = format(data, encrypted, url)?;
    let client = crate::lock_wait::open_with_retry(&data.join("index"), wait, |_| {
        EmbeddedSparqClient::open_replica(data)
    })?;
    if marker != format(data, encrypted, url)? {
        return Err(invalid("replica format changed while acquiring the lock"));
    }
    Ok(client)
}

impl StorageConfig {
    pub(crate) async fn bootstrap_replica(&self, image: &Path) -> io::Result<()> {
        if !self.is_replica() {
            return Err(invalid(format!(
                "bootstrap-replica requires {ENV_REPLICA_OF}"
            )));
        }
        let data = self
            .data_dir
            .as_ref()
            .ok_or_else(|| invalid("missing replica data directory"))?;
        if data.try_exists()? && fs::read_dir(data)?.next().transpose()?.is_some() {
            return Err(invalid(
                "bootstrap-replica needs a new or empty data directory",
            ));
        }
        let encrypted = self.encryption_enabled();
        let url = self.blob_url.as_deref();
        let (marker, position) = self.check_image(image).await?;
        sparq_lws_core::store::embedded::owner_only_dirs()
            .recursive(true)
            .create(data)?;
        // The core claims root-replica before writing any graph files. Keep
        // that lock until format.json is durable. Never repair or reuse an
        // interrupted bootstrap in place.
        let replica =
            sparq_core::Graph::bootstrap_replica(&image.join("index"), &data.join("index"))?;
        if replica.shipping_history()?.position() != position
            || marker != format(image, encrypted, url)?
        {
            return Err(invalid("image changed during bootstrap"));
        }
        write_format(data, &marker, false, encrypted, url)?;
        if format(data, encrypted, url)? != marker {
            return Err(invalid("replica format was replaced during bootstrap"));
        }
        Ok(())
    }

    /// Check all that a new replica needs from the snapshot in `image`: its format, that it is
    /// complete, each body in the object store and the keys. Returns its format and position.
    pub(super) async fn check_image(&self, image: &Path) -> io::Result<(Vec<u8>, Position)> {
        let encrypted = self.encryption_enabled();
        let url = self.blob_url.as_deref();
        let marker = format(image, encrypted, url)?;
        let (graph, keys) = EmbeddedSparqClient::open_shipping_image(image)?;
        let position = graph.shipping_history()?.position();
        let blobs = self.native_blobs(None)?;
        super::super::snapshot_objects::verify(&blobs, keys).await?;
        if encrypted {
            // Check the KEK against an isolated copy without retiring any
            // writer keys or upgrading the replica's format.
            let index = EmbeddedSparqClient::over(graph.try_fork()?).map_err(io::Error::other)?;
            self.encrypt(Arc::new(index), blobs).await?;
        }
        Ok((marker, position))
    }
}
