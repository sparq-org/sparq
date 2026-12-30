//! Native storage selection and durable-directory boot. The index owns the data-directory lock.

use std::io;
use std::path::PathBuf;
use std::time::Duration;

use sparq_lws_core::drain::Drain;
#[cfg(all(feature = "embedded-sparq", feature = "blob-fs"))]
use sparq_lws_core::store::blob_fs::FsBlobStore;
#[cfg(all(feature = "embedded-sparq", feature = "blob-object"))]
use sparq_lws_core::store::blob_object::{ObjectBlobAdapter, ObjectBlobStore};
#[cfg(feature = "embedded-sparq")]
use sparq_lws_core::store::{BlobEntry, BlobError, BlobStore, InMemoryBlobStore};

#[cfg(feature = "embedded-sparq")]
#[path = "snapshot_runtime.rs"]
mod snapshot;

#[cfg(feature = "embedded-sparq")]
#[path = "snapshot_objects.rs"]
mod snapshot_objects;

#[cfg(feature = "log-shipping")]
#[path = "shipping_runtime.rs"]
mod shipping;

const ENV_SHIP_TOKEN: &str = "SOLID_SERVER_SHIP_TOKEN";
const ENV_SHIP_MAX_BYTES: &str = "SOLID_SERVER_SHIP_MAX_BYTES";
const ENV_RECLAIM_DELAY: &str = "SOLID_SERVER_RECLAIM_DELAY_SECS";
const ENV_REPLICA_OF: &str = "SOLID_SERVER_REPLICA_OF";
const ENV_REPLICA_CA_FILE: &str = "SOLID_SERVER_REPLICA_CA_FILE";
const ENV_REPLICA_WAIT: &str = "SOLID_SERVER_REPLICA_WAIT_MS";
const ENV_REPLICA_NAME: &str = "SOLID_SERVER_REPLICA_NAME";
const SHIPPING_SETTINGS: &[&str] = &[
    ENV_SHIP_TOKEN,
    ENV_SHIP_MAX_BYTES,
    ENV_RECLAIM_DELAY,
    ENV_REPLICA_OF,
    ENV_REPLICA_CA_FILE,
    ENV_REPLICA_WAIT,
    ENV_REPLICA_NAME,
];

const ENV_SNAPSHOT_TOKEN: &str = "SOLID_SERVER_SNAPSHOT_TOKEN";
const ENV_BLOB_URL: &str = "SOLID_SERVER_BLOB_URL";
const ENV_BLOB_OPTIONS: &str = "SOLID_SERVER_BLOB_OPTIONS";

const ENV_DATA_DIR: &str = "SOLID_SERVER_DATA_DIR";
const ENV_SPARQ_DIR: &str = "SOLID_SERVER_SPARQ_DIR";
const ENV_BACKEND: &str = "PSS_SPARQ_BACKEND";
const ENV_WAL_BYTES: &str = "SOLID_SERVER_SPARQ_WAL_COMPACT_BYTES";
const ENV_WAIT: &str = "SOLID_SERVER_WAIT_FOR_LOCK_SECS";
const ENV_ALLOW_INCONSISTENT: &str = "SOLID_SERVER_ALLOW_INCONSISTENT_DURABILITY";
const ENV_CRYPT_PROVIDER: &str = "SOLID_SERVER_CRYPT_PROVIDER";
#[cfg(feature = "crypt")]
const ENV_CRYPT_KEK: &str = "SOLID_SERVER_CRYPT_LOCAL_KEK_FILE";
#[cfg(feature = "crypt")]
const ENV_PREVIOUS_KEK: &str = "SOLID_SERVER_CRYPT_LOCAL_PREVIOUS_KEK_FILE";
#[cfg(feature = "crypt")]
const ENV_CRYPT_TTL: &str = "SOLID_SERVER_CRYPT_DEK_TTL_SECS";
#[cfg(feature = "crypt")]
const ENV_CRYPT_SCOPE: &str = "SOLID_SERVER_CRYPT_POD_SCOPE";
#[cfg(feature = "crypt-aws-kms")]
const ENV_CRYPT_AWS_KEY_ID: &str = "SOLID_SERVER_CRYPT_AWS_KMS_KEY_ID";
#[cfg(feature = "crypt-aws-kms")]
const ENV_PREVIOUS_AWS_KEY_ID: &str = "SOLID_SERVER_CRYPT_AWS_KMS_PREVIOUS_KEY_ID";
#[cfg(feature = "crypt-aws-kms")]
const ENV_CRYPT_AWS_REGION: &str = "SOLID_SERVER_CRYPT_AWS_KMS_REGION";
#[cfg(feature = "crypt-aws-kms")]
const ENV_CRYPT_AWS_ENDPOINT: &str = "SOLID_SERVER_CRYPT_AWS_KMS_ENDPOINT";
#[cfg(feature = "crypt-azure-kv")]
const ENV_CRYPT_AZURE_KEY_URL: &str = "SOLID_SERVER_CRYPT_AZURE_KEY_URL";
#[cfg(feature = "crypt-azure-kv")]
const ENV_PREVIOUS_AZURE_KEY_URL: &str = "SOLID_SERVER_CRYPT_AZURE_PREVIOUS_KEY_URL";
#[cfg(feature = "crypt-azure-kv")]
const ENV_CRYPT_AZURE_WRAP_ALG: &str = "SOLID_SERVER_CRYPT_AZURE_WRAP_ALG";

/// The key-encryption key the selected provider will use. Only the variants whose
/// build feature is enabled exist, so an unbuilt provider cannot be constructed.
#[cfg(feature = "crypt")]
#[derive(Debug)]
enum CryptKeys {
    Local {
        kek_file: PathBuf,
        previous_kek_file: Option<PathBuf>,
    },
    #[cfg(feature = "crypt-aws-kms")]
    AwsKms(sparq_lws_crypt::AwsKmsOptions),
    #[cfg(feature = "crypt-azure-kv")]
    AzureKeyVault(sparq_lws_crypt::AzureKeyVaultOptions),
}

#[cfg(feature = "crypt")]
#[derive(Debug)]
struct CryptConfig {
    keys: CryptKeys,
    ttl: Duration,
    lws: bool,
    pod: Option<String>,
}

/// The one provider type the encrypted runtime is generic over. Selection is a
/// runtime choice, so the decorator holds the provider behind a shared trait
/// object rather than one concrete type per build.
#[cfg(feature = "crypt")]
pub(super) type SelectedKeyProvider = std::sync::Arc<dyn sparq_lws_crypt::KeyProvider>;

#[cfg(feature = "crypt")]
impl CryptKeys {
    /// Construct the configured provider, validating the local KEK file or the
    /// cloud key reference before any blob is written.
    fn provider(&self) -> io::Result<SelectedKeyProvider> {
        match self {
            Self::Local {
                kek_file,
                previous_kek_file,
            } => {
                let mut provider = sparq_lws_crypt::LocalKeyProvider::from_file(kek_file)
                    .map_err(|error| invalid(format!("{ENV_CRYPT_KEK}: {error}")))?;
                if let Some(path) = previous_kek_file {
                    provider = provider
                        .with_previous_file(path)
                        .map_err(|error| invalid(format!("{ENV_PREVIOUS_KEK}: {error}")))?;
                }
                Ok(std::sync::Arc::new(provider))
            }
            #[cfg(feature = "crypt-aws-kms")]
            Self::AwsKms(options) => Ok(std::sync::Arc::new(
                sparq_lws_crypt::AwsKmsKeyProvider::from_env(options.clone())
                    .map_err(|error| self.boot_error(error))?,
            )),
            #[cfg(feature = "crypt-azure-kv")]
            Self::AzureKeyVault(options) => Ok(std::sync::Arc::new(
                sparq_lws_crypt::AzureKeyVaultKeyProvider::from_env(options.clone())
                    .map_err(|error| self.boot_error(error))?,
            )),
        }
    }

    /// Say which settings to check when the provider cannot be built or used. The
    /// service's own error code is in the warning log.
    fn boot_error(&self, error: impl std::fmt::Display) -> io::Error {
        let (provider, settings) = match self {
            Self::Local { .. } => ("local", format!("{ENV_CRYPT_KEK} and {ENV_PREVIOUS_KEK}")),
            #[cfg(feature = "crypt-aws-kms")]
            Self::AwsKms(_) => (
                "aws-kms",
                format!(
                    "the workload credentials (AWS_ACCESS_KEY_ID and AWS_SECRET_ACCESS_KEY, or \
                     AWS_CONTAINER_CREDENTIALS_FULL_URI or AWS_CONTAINER_CREDENTIALS_RELATIVE_URI \
                     with any AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE), {ENV_CRYPT_AWS_KEY_ID}, \
                     {ENV_PREVIOUS_AWS_KEY_ID}, {ENV_CRYPT_AWS_REGION}, {ENV_CRYPT_AWS_ENDPOINT} and the key's grants"
                ),
            ),
            #[cfg(feature = "crypt-azure-kv")]
            Self::AzureKeyVault(_) => (
                "azure-kv",
                format!(
                    "the managed identity (IDENTITY_ENDPOINT, IDENTITY_HEADER, AZURE_CLIENT_ID), \
                     {ENV_CRYPT_AZURE_KEY_URL}, {ENV_PREVIOUS_AZURE_KEY_URL}, \
                     {ENV_CRYPT_AZURE_WRAP_ALG} and the key's grants"
                ),
            ),
        };
        io::Error::other(format!(
            "{ENV_CRYPT_PROVIDER}={provider}: {error}; check {settings}"
        ))
    }
}

/// Read the selected provider's key settings. The provider name has already been
/// checked against the features this binary was built with.
#[cfg(feature = "crypt")]
fn crypt_keys(
    provider: &str,
    mut var: impl FnMut(&str) -> Option<String>,
    path: impl Fn(Option<String>) -> Option<PathBuf>,
) -> io::Result<CryptKeys> {
    let required = |value: Option<String>, key: &str| {
        value
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
            .ok_or_else(|| invalid(format!("{key} is required for provider={provider}")))
    };
    let optional = |value: Option<String>| {
        value
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
    };
    #[cfg(not(any(feature = "crypt-aws-kms", feature = "crypt-azure-kv")))]
    let _ = (&required, &optional);
    match provider {
        #[cfg(feature = "crypt-aws-kms")]
        "aws-kms" => {
            let key_id = required(var(ENV_CRYPT_AWS_KEY_ID), ENV_CRYPT_AWS_KEY_ID)?;
            // A key ARN already names its region; anything else must say so.
            let region = match optional(var(ENV_CRYPT_AWS_REGION)) {
                Some(region) => region,
                None => sparq_lws_crypt::AwsKmsOptions::region_from_key_arn(&key_id)
                    .map(str::to_owned)
                    .ok_or_else(|| {
                        invalid(format!(
                            "{ENV_CRYPT_AWS_REGION} is required unless {ENV_CRYPT_AWS_KEY_ID} is a key ARN"
                        ))
                    })?,
            };
            // The region is part of the default endpoint's host name.
            if !region
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            {
                return Err(invalid(format!(
                    "{ENV_CRYPT_AWS_REGION} is not a region name"
                )));
            }
            let mut options = sparq_lws_crypt::AwsKmsOptions::new(key_id, region);
            options.previous_key_id = optional(var(ENV_PREVIOUS_AWS_KEY_ID));
            // One endpoint serves both keys, and KMS re-encrypts within a region only.
            if options
                .previous_key_id
                .as_deref()
                .and_then(sparq_lws_crypt::AwsKmsOptions::region_from_key_arn)
                .is_some_and(|region| region != options.region)
            {
                return Err(invalid(format!(
                    "{ENV_PREVIOUS_AWS_KEY_ID} must be in the region of {ENV_CRYPT_AWS_KEY_ID}"
                )));
            }
            if let Some(endpoint) = optional(var(ENV_CRYPT_AWS_ENDPOINT)) {
                options.endpoint = endpoint;
            }
            options
                .validate()
                .map_err(|error| invalid(format!("{ENV_CRYPT_AWS_ENDPOINT}: {error}")))?;
            Ok(CryptKeys::AwsKms(options))
        }
        #[cfg(feature = "crypt-azure-kv")]
        "azure-kv" => {
            let key_url = required(var(ENV_CRYPT_AZURE_KEY_URL), ENV_CRYPT_AZURE_KEY_URL)?;
            let algorithm = match optional(var(ENV_CRYPT_AZURE_WRAP_ALG)) {
                None => sparq_lws_crypt::WrapAlgorithm::RsaOaep256,
                Some(value) => sparq_lws_crypt::WrapAlgorithm::parse(&value).map_err(|_| {
                    invalid(format!(
                        "{ENV_CRYPT_AZURE_WRAP_ALG} must be RSA-OAEP-256 or A256KW"
                    ))
                })?,
            };
            let mut options = sparq_lws_crypt::AzureKeyVaultOptions::new(key_url, algorithm);
            let valid = |options: &sparq_lws_crypt::AzureKeyVaultOptions, key| {
                options.validate().map_err(|_| {
                    invalid(format!(
                        "{key} must be https://<vault-host>/keys/<name>, optionally with a version"
                    ))
                })
            };
            valid(&options, ENV_CRYPT_AZURE_KEY_URL)?;
            options.previous_key_url = optional(var(ENV_PREVIOUS_AZURE_KEY_URL));
            valid(&options, ENV_PREVIOUS_AZURE_KEY_URL)?;
            Ok(CryptKeys::AzureKeyVault(options))
        }
        _ => Ok(CryptKeys::Local {
            kek_file: path(var(ENV_CRYPT_KEK)).ok_or_else(|| {
                invalid(format!("{ENV_CRYPT_KEK} is required for provider=local"))
            })?,
            previous_kek_file: var(ENV_PREVIOUS_KEK)
                .map(|raw| {
                    path(Some(raw))
                        .ok_or_else(|| invalid(format!("{ENV_PREVIOUS_KEK} must be a path")))
                })
                .transpose()?,
        }),
    }
}

pub(super) struct StorageConfig {
    pub backend: String,
    data_dir: Option<PathBuf>,
    sparq_dir: Option<PathBuf>,
    #[cfg(feature = "embedded-sparq")]
    blob_url: Option<String>,
    #[cfg(feature = "embedded-sparq")]
    snapshot_token: Option<String>,
    #[cfg(feature = "log-shipping")]
    shipping: Option<shipping::Shipping>,
    #[cfg(all(feature = "embedded-sparq", feature = "blob-object"))]
    blob_options: std::collections::BTreeMap<String, String>,
    #[cfg(feature = "embedded-sparq")]
    wait: Duration,
    /// Compact while serving once the logs reach this size. `None` runs no such check.
    #[cfg(feature = "embedded-sparq")]
    wal_bytes: Option<u64>,
    allow_inconsistent: bool,
    #[cfg(feature = "crypt")]
    crypt: Option<CryptConfig>,
}

// Configuration can contain provider credentials. Never expose its values in diagnostics.
impl std::fmt::Debug for StorageConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StorageConfig").finish_non_exhaustive()
    }
}

impl StorageConfig {
    pub fn from_env() -> io::Result<Self> {
        Self::read_environment(|key| std::env::var(key))
    }

    fn read_environment(
        mut var: impl FnMut(&str) -> Result<String, std::env::VarError>,
    ) -> io::Result<Self> {
        let mut invalid_key = None;
        let result = Self::read(|key| match var(key) {
            Ok(value) => Some(value),
            Err(std::env::VarError::NotUnicode(_))
                if key.starts_with("SOLID_SERVER_CRYPT_")
                    || SHIPPING_SETTINGS.contains(&key)
                    || matches!(
                        key,
                        ENV_BLOB_URL | ENV_BLOB_OPTIONS | ENV_WAL_BYTES | ENV_SNAPSHOT_TOKEN
                    ) =>
            {
                // Invalid provider bytes must never silently select the plaintext default.
                invalid_key = Some(key.to_owned());
                None
            }
            Err(_) => None,
        });
        if let Some(key) = invalid_key {
            return Err(invalid(format!("{key} must contain valid Unicode")));
        }
        result
    }

    fn read(mut var: impl FnMut(&str) -> Option<String>) -> io::Result<Self> {
        let path = |raw: Option<String>| {
            raw.filter(|value| !value.trim().is_empty())
                .map(PathBuf::from)
        };
        #[cfg(not(feature = "log-shipping"))]
        if let Some(key) = SHIPPING_SETTINGS.iter().find(|key| var(key).is_some()) {
            return Err(invalid(format!("{key} requires the opt-in log-shipping feature")));
        }
        let data_dir = path(var(ENV_DATA_DIR));
        let sparq_dir = path(var(ENV_SPARQ_DIR));
        let snapshot_token = var(ENV_SNAPSHOT_TOKEN);
        if let Some(token) = &snapshot_token {
            if data_dir.is_none() {
                return Err(invalid(format!(
                    "{ENV_SNAPSHOT_TOKEN} requires {ENV_DATA_DIR}"
                )));
            }
            if token.is_empty() || !token.bytes().all(|byte| byte.is_ascii_graphic()) {
                return Err(invalid(format!(
                    "{ENV_SNAPSHOT_TOKEN} requires a nonempty visible ASCII token"
                )));
            }
        }
        let blob_url = var(ENV_BLOB_URL);
        let blob_options = var(ENV_BLOB_OPTIONS);
        #[cfg(not(feature = "blob-object"))]
        if blob_url.is_some() {
            return Err(invalid(format!(
                "{ENV_BLOB_URL} requires the opt-in `blob-object` build feature"
            )));
        }
        if blob_url.is_some() && data_dir.is_none() {
            return Err(invalid(format!("{ENV_BLOB_URL} requires {ENV_DATA_DIR}")));
        }
        if blob_options.is_some() && blob_url.is_none() {
            return Err(invalid(format!(
                "{ENV_BLOB_OPTIONS} requires {ENV_BLOB_URL}"
            )));
        }
        if let Some(raw) = &blob_url {
            let url =
                url::Url::parse(raw).map_err(|_| invalid(format!("invalid {ENV_BLOB_URL}")))?;
            if !matches!(url.scheme(), "file" | "s3" | "az" | "gs")
                || !url.username().is_empty()
                || url.password().is_some()
                || url.query().is_some()
                || url.fragment().is_some()
            {
                return Err(invalid(format!(
                    "{ENV_BLOB_URL} requires file://, s3://, az:// or gs:// without user information, query or fragment"
                )));
            }
        }
        let blob_options: std::collections::BTreeMap<String, String> = blob_options
            .map(|raw| serde_json::from_str(&raw))
            .transpose()
            .map_err(|_| {
                invalid(format!(
                    "{ENV_BLOB_OPTIONS} must be a JSON object of string values"
                ))
            })?
            .unwrap_or_default();
        #[cfg(not(all(feature = "embedded-sparq", feature = "blob-object")))]
        let _ = blob_options;
        #[cfg(not(feature = "embedded-sparq"))]
        if blob_url.is_some() {
            return Err(invalid(format!(
                "{ENV_BLOB_URL} requires the `embedded-sparq` build feature"
            )));
        }
        let backend = var(ENV_BACKEND).map(|value| value.trim().to_ascii_lowercase());
        if data_dir.is_some() && sparq_dir.is_some() {
            return Err(invalid(format!(
                "{ENV_DATA_DIR} and {ENV_SPARQ_DIR} cannot be set together"
            )));
        }
        if data_dir.is_some() && backend.as_ref().is_some_and(|value| value != "embedded") {
            return Err(invalid(format!(
                "{ENV_DATA_DIR} requires {ENV_BACKEND}=embedded; unset {ENV_BACKEND} or set it to embedded"
            )));
        }
        let wait = match var(ENV_WAIT) {
            None => Duration::ZERO,
            Some(raw) => Duration::from_secs(raw.trim().parse::<u64>().map_err(|_| {
                invalid(format!(
                    "{ENV_WAIT} must be a non-negative integer in seconds"
                ))
            })?),
        };
        let wal_bytes = var(ENV_WAL_BYTES)
            .map(|raw| raw.trim().parse::<u64>())
            .transpose()
            .map_err(|_| {
                invalid(format!(
                    "{ENV_WAL_BYTES} must be a byte count, or 0 for off"
                ))
            })?
            .filter(|bytes| *bytes > 0);
        #[cfg(not(feature = "embedded-sparq"))]
        let _ = (wait, wal_bytes);
        let allow_inconsistent = var(ENV_ALLOW_INCONSISTENT).as_deref() == Some("1");
        let provider = var(ENV_CRYPT_PROVIDER).unwrap_or_else(|| "none".into());
        let provider = provider.trim().to_ascii_lowercase();
        // Each provider has its own build feature, so a runtime selection the binary
        // cannot honour aborts the boot instead of falling back to plaintext.
        let (feature, built) = match provider.as_str() {
            "none" => ("", true),
            "local" => ("crypt", cfg!(feature = "crypt")),
            "aws-kms" => ("crypt-aws-kms", cfg!(feature = "crypt-aws-kms")),
            "azure-kv" => ("crypt-azure-kv", cfg!(feature = "crypt-azure-kv")),
            _ => {
                return Err(invalid(format!(
                    "{ENV_CRYPT_PROVIDER} must be none, local, aws-kms or azure-kv"
                )))
            }
        };
        if !built {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!(
                    "{ENV_CRYPT_PROVIDER}={provider} is not built; enable the `{feature}` feature"
                ),
            ));
        }
        #[cfg(feature = "crypt")]
        let crypt = if provider == "none" {
            None
        } else {
            let keys = crypt_keys(&provider, &mut var, path)?;
            let ttl = match var(ENV_CRYPT_TTL) {
                None => sparq_lws_core::store::blob_crypt::DEFAULT_DEK_TTL,
                Some(raw) => Duration::from_secs(raw.trim().parse::<u64>().map_err(|_| {
                    invalid(format!(
                        "{ENV_CRYPT_TTL} must be a non-negative integer in seconds"
                    ))
                })?),
            };
            let pod = var(ENV_CRYPT_SCOPE).map(|value| value.trim().to_owned());
            if pod.as_deref() == Some("") {
                return Err(invalid(format!(
                    "{ENV_CRYPT_SCOPE} must be a non-empty pod identity"
                )));
            }
            Some(CryptConfig {
                keys,
                ttl,
                pod,
                lws: var("SOLID_SERVER_PROTOCOL")
                    .is_some_and(|value| value.trim().eq_ignore_ascii_case("lws")),
            })
        };
        #[cfg(feature = "log-shipping")]
        let shipping = shipping::Shipping::read(&mut var, blob_url.as_deref(), snapshot_token.as_deref())?;
        Ok(Self {
            backend: backend.unwrap_or_else(|| {
                if data_dir.is_some() {
                    "embedded"
                } else {
                    "memory"
                }
                .into()
            }),
            data_dir,
            sparq_dir,
            #[cfg(feature = "embedded-sparq")]
            blob_url,
            #[cfg(feature = "embedded-sparq")]
            snapshot_token,
            #[cfg(feature = "log-shipping")]
            shipping,
            #[cfg(all(feature = "embedded-sparq", feature = "blob-object"))]
            blob_options,
            #[cfg(feature = "embedded-sparq")]
            wait,
            #[cfg(feature = "embedded-sparq")]
            wal_bytes,
            allow_inconsistent,
            #[cfg(feature = "crypt")]
            crypt,
        })
    }

    #[cfg(any(feature = "embedded-sparq", feature = "crypt"))]
    fn encryption_enabled(&self) -> bool {
        #[cfg(feature = "crypt")]
        return self.crypt.is_some();
        #[cfg(not(feature = "crypt"))]
        false
    }

    pub fn blob_scope(&self, base_url: &str) -> sparq_lws_core::store::BlobScopePolicy {
        use sparq_lws_core::store::BlobScopePolicy;
        #[cfg(not(feature = "crypt"))]
        let _ = base_url;
        #[cfg(feature = "crypt")]
        if let Some(crypt) = &self.crypt {
            if crypt.lws {
                return BlobScopePolicy::LwsStorage(sparq_lws_core::store::BlobScope(format!(
                    "{}/",
                    base_url.trim_end_matches('/')
                )));
            }
            if let Some(pod) = &crypt.pod {
                return BlobScopePolicy::Fixed(sparq_lws_core::store::BlobScope(pod.clone()));
            }
        }
        BlobScopePolicy::Solid
    }

    #[cfg(feature = "crypt")]
    pub fn crypt_enabled(&self) -> bool {
        self.encryption_enabled()
    }

    /// Called once per index, before sharing handles with the router and reconciler.
    /// The embedded index retains its exclusive data-directory lock through this call.
    #[cfg(feature = "crypt")]
    pub async fn encrypt<B: sparq_lws_core::store::BlobStore>(
        &self,
        index: std::sync::Arc<dyn sparq_lws_core::store::SparqClient>,
        blob: B,
    ) -> io::Result<sparq_lws_core::store::blob_crypt::EncryptingBlobStore<B, SelectedKeyProvider>>
    {
        let crypt = self
            .crypt
            .as_ref()
            .ok_or_else(|| invalid("encryption is not configured"))?;
        self.encrypt_with(crypt, crypt.keys.provider()?, index, blob)
            .await
    }

    #[cfg(feature = "crypt")]
    async fn encrypt_with<B: sparq_lws_core::store::BlobStore>(
        &self,
        crypt: &CryptConfig,
        provider: SelectedKeyProvider,
        index: std::sync::Arc<dyn sparq_lws_core::store::SparqClient>,
        blob: B,
    ) -> io::Result<sparq_lws_core::store::blob_crypt::EncryptingBlobStore<B, SelectedKeyProvider>>
    {
        use sparq_lws_core::store::blob_crypt::{CryptOptions, CryptScheme, EncryptingBlobStore};
        let mut options = CryptOptions::default();
        options.ttl = crypt.ttl;
        let scheme = if crypt.lws {
            CryptScheme::Lws
        } else {
            CryptScheme::Solid
        };
        // Opening checks which KEK every record names and unwraps the newest, or proves a
        // remote key usable when there are none yet. The format marker, which
        // provider `none` cannot reopen, is only upgraded after that succeeds.
        let encrypted = EncryptingBlobStore::new(blob, provider, index, scheme, options)
            .await
            .map_err(|error| crypt.keys.boot_error(error))?;
        #[cfg(feature = "embedded-sparq")]
        if let Some(data) = self.data_dir.as_ref().filter(|_| !self.is_replica()) {
            upgrade_blob_format(data, self.blob_url.as_deref())?;
        }
        Ok(encrypted)
    }

    #[cfg(feature = "embedded-sparq")]
    pub(crate) fn is_replica(&self) -> bool {
        #[cfg(feature = "log-shipping")]
        return self.shipping.as_ref().is_some_and(shipping::Shipping::is_replica);
        #[cfg(not(feature = "log-shipping"))]
        false
    }

    pub fn has_data_dir(&self) -> bool {
        self.data_dir.is_some()
    }

    pub fn index_is_durable(&self) -> bool {
        sparq_backend_is_durable(
            &self.backend,
            self.data_dir.is_some() || self.sparq_dir.is_some(),
        )
    }

    pub fn check_durability(&self, blob_is_durable: bool) -> io::Result<()> {
        let index_is_durable = self.index_is_durable();
        if reject_durable_sparq_with_inmem_blob(
            &self.backend,
            self.data_dir.is_some() || self.sparq_dir.is_some(),
            !blob_is_durable,
        ) {
            return Err(invalid(
                "a durable/shared SPARQ index requires a durable blob store; the in-memory blob store is ephemeral",
            ));
        }
        if blob_is_durable && !index_is_durable && !self.allow_inconsistent {
            return Err(invalid(format!(
                "a durable blob store requires a durable SPARQ index; set {ENV_ALLOW_INCONSISTENT}=1 only to allow inconsistent durability explicitly"
            )));
        }
        Ok(())
    }

    /// Apply operator and drain layers once. Replicas reject writes before
    /// admission, authentication, or any request body consumption.
    #[cfg(feature = "embedded-sparq")]
    pub(crate) async fn finish_embedded(
        &self,
        mut native: crate::NativeApp,
        index: sparq_lws_core::store::EmbeddedSparqClient,
        _base_url: &str,
        drain: &sparq_lws_core::drain::Drain,
    ) -> io::Result<axum::Router> {
        #[cfg(feature = "log-shipping")]
        {
            if let Some(access) = native.replica.take() {
                return self
                    .serve_replica(native, index, access, _base_url, drain.clone())
                    .await;
            }
            let followers = std::sync::Arc::new(shipping::wire::Followers::default());
            native.app = self.with_snapshot_route(native.app, index.clone());
            // The feed only reads the log, and replicas need it while changes are refused. Its
            // `POST` would count as a change behind the drain.
            let app = native.behind(drain);
            let app = self.with_shipping_routes(app, &index, _base_url, followers.clone(), drain.clone())?;
            Ok(self.with_handover_route(app, index, followers, drain.clone()))
        }
        #[cfg(not(feature = "log-shipping"))]
        {
            native.app = self.with_snapshot_route(native.app, index);
            Ok(native.behind(drain))
        }
    }

    /// Open the configured native byte plane while retaining the data-directory index.
    #[cfg(feature = "embedded-sparq")]
    pub async fn open_embedded(
        &self,
    ) -> io::Result<(sparq_lws_core::store::EmbeddedSparqClient, NativeBlobs)> {
        // An outdated directory of a writer is refused before anything is written there.
        #[cfg(feature = "log-shipping")]
        self.check_owner().await?;
        let (client, blobs) = self
            .open_embedded_with(self.has_data_dir(), |path| self.native_blobs(path))
            .await?;
        #[cfg(feature = "log-shipping")]
        self.claim_store(&client).await?;
        // Before anything can delete a blob. A replica deletes none.
        #[cfg(feature = "blob-object")]
        if let (NativeBlobs::Object(blobs), false) = (&blobs, self.is_replica()) {
            let elsewhere = client.share_snapshot_pins(blobs.0.clone()).await?;
            if !elsewhere.is_empty() {
                eprintln!(
                    "  STORAGE: the blob store keeps the bytes of snapshots that are not in this \
                     data directory: {}. Run `sparq-lws-core forget-snapshot <timestamp>` for \
                     each that is no longer needed.",
                    elsewhere.join(", ")
                );
            }
        }
        Ok((client, blobs))
    }

    #[cfg(feature = "embedded-sparq")]
    fn native_blobs(&self, path: Option<&std::path::Path>) -> io::Result<NativeBlobs> {
        #[cfg(feature = "blob-object")]
        if let Some(url) = &self.blob_url {
            return ObjectBlobStore::from_url(url, &self.blob_options)
                .map(|store| NativeBlobs::Object(ObjectBlobAdapter(store)))
                .map_err(|_| invalid(format!(
                    "cannot configure {ENV_BLOB_URL}: check the URL, provider build feature and {ENV_BLOB_OPTIONS}"
                )));
        }
        make_blobs(path)
    }

    /// The constructor is injected so tests can exercise the boot order with durable test bytes.
    /// It runs only after the index lock is held; a failure drops and joins the index actor.
    #[cfg(feature = "embedded-sparq")]
    pub async fn open_embedded_with<B, F>(
        &self,
        blob_is_durable: bool,
        make_blob: F,
    ) -> io::Result<(sparq_lws_core::store::EmbeddedSparqClient, B)>
    where
        B: sparq_lws_core::store::BlobStore,
        F: FnOnce(Option<&std::path::Path>) -> io::Result<B>,
    {
        self.check_durability(blob_is_durable)?;
        let data_dir = self.data_dir.clone();
        let sparq_dir = self.sparq_dir.clone();
        let wait = self.wait;
        let encrypted = self.encryption_enabled();
        let blob_url = self.blob_url.clone();
        #[cfg(feature = "log-shipping")]
        let writer = self.shipping.as_ref().map(|settings| settings.log);
        #[cfg(feature = "log-shipping")]
        let replica = self.is_replica();
        let client = tokio::task::spawn_blocking(move || {
            use sparq_lws_core::store::EmbeddedSparqClient;
            if let Some(data) = data_dir {
                #[cfg(feature = "log-shipping")]
                if replica {
                    #[cfg(unix)]
                    warn_if_open_to_others(&data)?;
                    return shipping::config::open_replica(&data, encrypted, blob_url.as_deref(), wait);
                }
                prepare_format(&data, encrypted, blob_url.as_deref())?;
                #[cfg(unix)]
                warn_if_open_to_others(&data)?;
                let client = crate::lock_wait::open_with_retry(&data.join("index"), wait, |_| {
                    #[cfg(feature = "log-shipping")]
                    if let Some(config) = writer {
                        return EmbeddedSparqClient::open_shipping_writer(&data, config);
                    }
                    EmbeddedSparqClient::open_data_dir(&data)
                })?;
                // A prior holder may have upgraded the marker while this boot waited.
                prepare_format(&data, encrypted, blob_url.as_deref())?;
                Ok(client)
            } else if let Some(dir) = sparq_dir {
                // Keep the legacy path's existing-snapshot semantics and backend error text.
                EmbeddedSparqClient::open(&dir).map_err(io::Error::other)
            } else {
                EmbeddedSparqClient::in_memory().map_err(io::Error::other)
            }
        })
        .await
        .map_err(io::Error::other)??;
        let blobs = self.data_dir.as_ref().map(|data| data.join("blobs"));
        let blob = make_blob(blobs.as_deref())?;
        Ok((client, blob))
    }
}

pub(super) fn sparq_backend_is_durable(backend: &str, sparq_dir_set: bool) -> bool {
    match backend {
        "http" => true,
        "embedded" => sparq_dir_set,
        _ => false,
    }
}

pub(super) fn reject_durable_sparq_with_inmem_blob(
    backend: &str,
    sparq_dir_set: bool,
    blob_is_in_memory: bool,
) -> bool {
    blob_is_in_memory && sparq_backend_is_durable(backend, sparq_dir_set)
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

#[cfg(feature = "embedded-sparq")]
pub(super) enum NativeBlobs {
    InMemory(InMemoryBlobStore),
    #[cfg(feature = "blob-fs")]
    Filesystem(FsBlobStore),
    #[cfg(feature = "blob-object")]
    Object(ObjectBlobAdapter),
}

#[cfg(feature = "embedded-sparq")]
#[async_trait::async_trait]
impl BlobStore for NativeBlobs {
    async fn get(&self, key: &str) -> Result<bytes::Bytes, BlobError> {
        match self {
            Self::InMemory(store) => BlobStore::get(store, key).await,
            #[cfg(feature = "blob-fs")]
            Self::Filesystem(store) => BlobStore::get(store, key).await,
            #[cfg(feature = "blob-object")]
            Self::Object(store) => BlobStore::get(store, key).await,
        }
    }

    async fn put(&self, key: &str, body: bytes::Bytes) -> Result<(), BlobError> {
        match self {
            Self::InMemory(store) => BlobStore::put(store, key, body).await,
            #[cfg(feature = "blob-fs")]
            Self::Filesystem(store) => BlobStore::put(store, key, body).await,
            #[cfg(feature = "blob-object")]
            Self::Object(store) => BlobStore::put(store, key, body).await,
        }
    }

    async fn exists(&self, key: &str) -> Result<bool, BlobError> {
        match self {
            Self::InMemory(store) => BlobStore::exists(store, key).await,
            #[cfg(feature = "blob-fs")]
            Self::Filesystem(store) => BlobStore::exists(store, key).await,
            #[cfg(feature = "blob-object")]
            Self::Object(store) => BlobStore::exists(store, key).await,
        }
    }

    async fn delete(&self, key: &str) -> Result<(), BlobError> {
        match self {
            Self::InMemory(store) => BlobStore::delete(store, key).await,
            #[cfg(feature = "blob-fs")]
            Self::Filesystem(store) => BlobStore::delete(store, key).await,
            #[cfg(feature = "blob-object")]
            Self::Object(store) => BlobStore::delete(store, key).await,
        }
    }

    async fn list(&self) -> Result<Vec<BlobEntry>, BlobError> {
        match self {
            Self::InMemory(store) => BlobStore::list(store).await,
            #[cfg(feature = "blob-fs")]
            Self::Filesystem(store) => BlobStore::list(store).await,
            #[cfg(feature = "blob-object")]
            Self::Object(store) => BlobStore::list(store).await,
        }
    }

    async fn list_stream(
        &self,
    ) -> Result<futures_util::stream::BoxStream<'_, Result<BlobEntry, BlobError>>, BlobError> {
        match self {
            Self::InMemory(store) => BlobStore::list_stream(store).await,
            #[cfg(feature = "blob-fs")]
            Self::Filesystem(store) => BlobStore::list_stream(store).await,
            #[cfg(feature = "blob-object")]
            Self::Object(store) => BlobStore::list_stream(store).await,
        }
    }

    async fn stat(&self, key: &str) -> Result<Option<BlobEntry>, BlobError> {
        match self {
            Self::InMemory(store) => BlobStore::stat(store, key).await,
            #[cfg(feature = "blob-fs")]
            Self::Filesystem(store) => BlobStore::stat(store, key).await,
            #[cfg(feature = "blob-object")]
            Self::Object(store) => BlobStore::stat(store, key).await,
        }
    }

    async fn delete_if_unchanged(&self, key: &str, generation: u64) -> Result<bool, BlobError> {
        match self {
            Self::InMemory(store) => BlobStore::delete_if_unchanged(store, key, generation).await,
            #[cfg(feature = "blob-fs")]
            Self::Filesystem(store) => BlobStore::delete_if_unchanged(store, key, generation).await,
            #[cfg(feature = "blob-object")]
            Self::Object(store) => BlobStore::delete_if_unchanged(store, key, generation).await,
        }
    }
}

/// Single blob construction point, called with the index lock held for a data directory.
#[cfg(feature = "embedded-sparq")]
pub(super) fn make_blobs(path: Option<&std::path::Path>) -> io::Result<NativeBlobs> {
    if let Some(path) = path {
        #[cfg(feature = "blob-fs")]
        return FsBlobStore::open(path).map(NativeBlobs::Filesystem);
        #[cfg(not(feature = "blob-fs"))]
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!(
                "{ENV_DATA_DIR} cannot boot: the filesystem blob store is not built in; enable the `blob-fs` feature (requested {})",
                path.display()
            ),
        ));
    }
    Ok(NativeBlobs::InMemory(InMemoryBlobStore::new()))
}

/// Report a data directory its operator left open to every user, without changing it. Group
/// access is expected: Kubernetes grants it on a volume root through `fsGroup`.
#[cfg(all(unix, feature = "embedded-sparq"))]
fn warn_if_open_to_others(data: &std::path::Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(data)?.permissions().mode() & 0o7777;
    if mode & 0o007 != 0 {
        eprintln!(
            "  WARNING: the data directory {} is accessible by other users (mode {mode:04o}); \
             remove their access with chmod o-rwx",
            data.display()
        );
    }
    Ok(())
}

#[cfg(feature = "embedded-sparq")]
fn prepare_format(
    data: &std::path::Path,
    encrypted: bool,
    blob_url: Option<&str>,
) -> io::Result<()> {
    use std::fs;

    const FORMAT: &[u8] = b"{\"schema\":1,\"index\":{\"major\":1},\"blobs\":{\"major\":1}}\n";
    sparq_lws_core::store::embedded::owner_only_dirs()
        .recursive(true)
        .create(data)?;
    let marker = data.join("format.json");
    match fs::read(&marker) {
        Ok(bytes) => return validate_format(&bytes, encrypted, blob_url).map(|_| ()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    // Inspect only. Neither plane is created until the marker has been published.
    for name in ["index", "blobs"] {
        match fs::read_dir(data.join(name)) {
            Ok(mut entries) => {
                if entries.next().transpose()?.is_some() {
                    // A concurrent fresh boot may have published the marker after our first read.
                    if let Ok(bytes) = fs::read(&marker) {
                        return validate_format(&bytes, encrypted, blob_url).map(|_| ());
                    }
                    return Err(invalid(format!(
                        "refusing foreign data directory {}: format.json is absent but {name}/ has content",
                        data.display()
                    )));
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    let object_format;
    let bytes = if let Some(url) = blob_url {
        object_format = serde_json::to_vec(&serde_json::json!({
            "schema": 1,
            "index": {"major": 1},
            "blobs": {"major": 1, "backend": "object", "url": url}
        }))?;
        &object_format[..]
    } else {
        FORMAT
    };
    write_format(data, bytes, false, encrypted, blob_url)?;
    validate_format(&fs::read(marker)?, encrypted, blob_url).map(|_| ())
}

#[cfg(all(feature = "crypt", feature = "embedded-sparq"))]
fn upgrade_blob_format(data: &std::path::Path, blob_url: Option<&str>) -> io::Result<()> {
    let bytes = std::fs::read(data.join("format.json"))?;
    if validate_format(&bytes, true, blob_url)? == 2 {
        return Ok(());
    }
    let mut format: serde_json::Value = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
    format["blobs"]["major"] = 2.into();
    format["blobs"]["encryption"] = "envelope-v1".into();
    write_format(
        data,
        &serde_json::to_vec(&format).map_err(io::Error::other)?,
        true,
        true,
        blob_url,
    )
}

#[cfg(feature = "embedded-sparq")]
fn write_format(
    data: &std::path::Path,
    bytes: &[u8],
    replace: bool,
    encrypted: bool,
    blob_url: Option<&str>,
) -> io::Result<()> {
    use std::fs::{self, File, OpenOptions};
    use std::io::Write;

    let marker = data.join("format.json");
    // Unique temporary names allow concurrent fresh boots without introducing another lock.
    let mut random = [0u8; 16];
    getrandom::getrandom(&mut random).map_err(|error| io::Error::other(error.to_string()))?;
    let suffix: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
    let tmp = data.join(format!(".format-{suffix}.tmp"));
    let mut file = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
    let result = (|| {
        file.write_all(bytes)?;
        file.sync_all()?;
        if replace {
            // Upgrades run with the exclusive index lock held.
            fs::rename(&tmp, &marker)?;
        } else {
            publish_format(&tmp, &marker, encrypted, blob_url)?;
            fs::remove_file(&tmp)?;
        }
        File::open(data)?.sync_all()
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

#[cfg(feature = "embedded-sparq")]
fn publish_format(
    tmp: &std::path::Path,
    marker: &std::path::Path,
    encrypted: bool,
    blob_url: Option<&str>,
) -> io::Result<()> {
    // Publish without replacing a marker from a concurrent first boot.
    match std::fs::hard_link(tmp, marker) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            validate_format(&std::fs::read(marker)?, encrypted, blob_url).map(|_| ())
        }
        Err(error) => Err(error),
    }
}

#[cfg(feature = "embedded-sparq")]
fn validate_format(bytes: &[u8], encrypted: bool, blob_url: Option<&str>) -> io::Result<u64> {
    #[derive(serde::Deserialize)]
    struct Plane {
        major: u64,
    }
    #[derive(serde::Deserialize)]
    struct BlobFormat {
        major: u64,
        encryption: Option<String>,
        backend: Option<String>,
        url: Option<String>,
    }
    #[derive(serde::Deserialize)]
    struct Format {
        schema: u64,
        index: Plane,
        blobs: BlobFormat,
    }
    let format: Format =
        serde_json::from_slice(bytes).map_err(|_| invalid("invalid format.json"))?;
    if format.schema != 1
        || format.index.major != 1
        || (!encrypted && format.blobs.encryption.is_none() && format.blobs.major != 1)
    {
        return Err(invalid(
            "unsupported format.json: expected schema=1, index.major=1, blobs.major=1",
        ));
    }
    let major = match (format.blobs.major, format.blobs.encryption.as_deref()) {
        (1, None) => 1,
        (2, Some("envelope-v1")) if encrypted => 2,
        (2, Some("envelope-v1")) => return Err(invalid(format!(
            "format.json blobs.major=2 requires encryption; {ENV_CRYPT_PROVIDER}=none cannot open this directory"
        ))),
        _ => return Err(invalid("unsupported format.json blob format: expected major=1 or major=2 with encryption=envelope-v1")),
    };
    let backend = format.blobs.backend.as_deref().unwrap_or("filesystem");
    let expected_backend = if blob_url.is_some() {
        "object"
    } else {
        "filesystem"
    };
    if backend != expected_backend {
        return Err(invalid("format.json blob backend mismatch: reopen with the recorded backend; changing backends requires migration"));
    }
    if format.blobs.url.as_deref() != blob_url {
        return Err(invalid("format.json blob URL mismatch: reopen with the recorded SOLID_SERVER_BLOB_URL; changing locations requires migration"));
    }
    Ok(major)
}

/// Space to leave free on top of a compaction's own copy, for what else writes to the volume.
#[cfg(feature = "embedded-sparq")]
const COMPACT_MARGIN: u64 = 64 * 1024 * 1024;
#[cfg(feature = "embedded-sparq")]
const WAL_CHECK_INTERVAL: Duration = Duration::from_secs(60);
/// How often a shipping writer looks for a newer writer on its object store.
#[cfg(feature = "log-shipping")]
const OWNER_CHECK: Duration = if cfg!(test) {
    Duration::from_millis(100)
} else {
    Duration::from_secs(10)
};
#[cfg(feature = "embedded-sparq")]
const SUPERSEDED: &str = "another writer has claimed the object store";
#[cfg(feature = "embedded-sparq")]
const WAL_CHECK_MAX_DELAY: Duration = Duration::from_secs(3600);

/// The size of the files under `index`, or of its `wal.log` files alone, counted until it
/// reaches `limit`. Checkpoints and swaps run meanwhile: what vanishes counts as zero.
#[cfg(feature = "embedded-sparq")]
fn index_bytes(index: &std::path::Path, logs_only: bool, limit: u64) -> io::Result<u64> {
    fn present<T>(result: io::Result<T>) -> io::Result<Option<T>> {
        match result {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            other => other.map(Some),
        }
    }
    let mut total = 0u64;
    let mut pending = vec![index.to_owned()];
    while let Some(dir) = pending.pop() {
        let Some(entries) = present(std::fs::read_dir(dir))? else {
            continue;
        };
        for entry in entries {
            let Some(entry) = present(entry)? else {
                continue;
            };
            let Some(kind) = present(entry.file_type())? else {
                continue;
            };
            if kind.is_dir() {
                pending.push(entry.path());
            }
            if logs_only && !(kind.is_file() && entry.file_name() == "wal.log") {
                continue;
            }
            let Some(meta) = present(entry.metadata())? else {
                continue;
            };
            // Many small graphs take far more blocks than bytes.
            #[cfg(unix)]
            let blocks = std::os::unix::fs::MetadataExt::blocks(&meta).saturating_mul(512);
            #[cfg(not(unix))]
            let blocks = 0;
            total = total.saturating_add(meta.len().max(if logs_only { 0 } else { blocks }));
            if total >= limit {
                return Ok(total);
            }
        }
    }
    Ok(total)
}

/// The directory above the index, where a compaction stages its copy.
#[cfg(feature = "embedded-sparq")]
struct Staging {
    /// Whether the index is on another device or is a mount point itself: no rename can put
    /// the copy in place.
    unreachable: bool,
    /// Bytes this process may still write there, or `None` when the platform cannot say.
    free: Option<u64>,
}

/// Whether `mountinfo` (the format of `/proc/self/mountinfo`) lists `path`, which must be
/// canonical, as a mount point. A bind mount from the same filesystem has the device number
/// of its parent directory, so only this list tells.
#[cfg(all(feature = "embedded-sparq", target_os = "linux"))]
fn is_mount_point(mountinfo: &[u8], path: &std::path::Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    // The kernel writes these four bytes of a path as an octal escape, and no others.
    let mut escaped = Vec::new();
    for &byte in path.as_os_str().as_bytes() {
        match byte {
            b' ' | b'\t' | b'\n' | b'\\' => escaped.extend(format!("\\{byte:03o}").bytes()),
            _ => escaped.push(byte),
        }
    }
    mountinfo
        .split(|byte| *byte == b'\n')
        .any(|line| line.split(|byte| *byte == b' ').nth(4) == Some(&escaped))
}

#[cfg(feature = "embedded-sparq")]
impl Staging {
    fn of(index: &std::path::Path) -> Self {
        let index = index.canonicalize().unwrap_or_else(|_| index.to_owned());
        let parent = index.parent().unwrap_or(&index);
        #[cfg(unix)]
        let unreachable = {
            let device = |path: &std::path::Path| {
                std::fs::metadata(path).map(|meta| std::os::unix::fs::MetadataExt::dev(&meta))
            };
            matches!((device(&index), device(parent)), (Ok(a), Ok(b)) if a != b)
        };
        #[cfg(not(unix))]
        let unreachable = false;
        #[cfg(target_os = "linux")]
        let unreachable = unreachable
            || std::fs::read("/proc/self/mountinfo")
                .is_ok_and(|info| is_mount_point(&info, &index));
        #[cfg(any(unix, windows))]
        let free = fs4::available_space(parent).ok();
        #[cfg(not(any(unix, windows)))]
        let free = None;
        Self { unreachable, free }
    }
}

/// Compact once the logs reach `threshold`. A resource update can grow only a named graph's
/// log, so all of them count. Walks the index off the actor. A compaction writes a second
/// copy of the index and renames it into place: it is skipped when `staging` says that
/// either cannot work.
#[cfg(feature = "embedded-sparq")]
async fn compact_if_due(
    client: &sparq_lws_core::store::EmbeddedSparqClient,
    index: &std::path::Path,
    threshold: u64,
    staging: impl FnOnce(&std::path::Path) -> Staging + Send + 'static,
) -> Result<(), String> {
    let index = index.to_owned();
    let due = tokio::task::spawn_blocking(move || {
        if index_bytes(&index, true, threshold)? < threshold {
            return Ok(None);
        }
        // The logs being folded in are part of this size.
        let size = index_bytes(&index, false, u64::MAX)?;
        let needed = size.saturating_add(size / 4).saturating_add(COMPACT_MARGIN);
        Ok(Some((needed, staging(&index))))
    })
    .await
    .unwrap_or_else(|error| Err(io::Error::other(error)));
    let (needed, staging) = match due {
        Err(error) => return Err(format!("size check failed: {error}")),
        Ok(None) => return Ok(()),
        Ok(Some(due)) => due,
    };
    if staging.unreachable {
        return Err(
            "skipped: the index directory is a mount point or on another device than its \
             parent; mount the volume above the index"
                .into(),
        );
    }
    if let Some(free) = staging.free.filter(|free| *free < needed) {
        return Err(format!(
            "skipped: it needs {needed} bytes free beside the index, which has {free}"
        ));
    }
    eprintln!("  STORAGE: WAL compaction started; index requests wait until it ends");
    let started = std::time::Instant::now();
    let result = client.compact().await;
    let seconds = started.elapsed().as_secs_f64();
    result.map_err(|error| format!("failed after {seconds:.1} seconds: {error}"))?;
    eprintln!("  STORAGE: WAL compaction complete after {seconds:.1} seconds");
    Ok(())
}

/// Run `check` at a steady interval, waiting twice as long after each failure in a row: a
/// compaction holds all index requests while it writes, also when it then fails.
#[cfg(feature = "embedded-sparq")]
async fn watch_wal<F>(mut check: impl FnMut() -> F) -> std::convert::Infallible
where
    F: std::future::Future<Output = Result<(), String>>,
{
    let mut delay = WAL_CHECK_INTERVAL;
    loop {
        tokio::time::sleep(delay).await;
        delay = match check().await {
            Ok(()) => WAL_CHECK_INTERVAL,
            Err(reason) => {
                let next = (delay * 2).min(WAL_CHECK_MAX_DELAY);
                eprintln!(
                    "  STORAGE: WARNING: WAL compaction {reason}; next check in {} seconds",
                    next.as_secs()
                );
                next
            }
        };
    }
}

/// Own the final embedded handle across listener drain, background-task stop and compaction.
#[derive(Clone, Default)]
pub(super) struct StorageShutdown {
    #[cfg(feature = "embedded-sparq")]
    durable: Option<(
        sparq_lws_core::store::EmbeddedSparqClient,
        PathBuf,
        Option<u64>,
    )>,
}

impl StorageShutdown {
    #[cfg(feature = "embedded-sparq")]
    pub fn retain(
        &mut self,
        config: &StorageConfig,
        client: &sparq_lws_core::store::EmbeddedSparqClient,
    ) {
        if let Some(index) = config
            .data_dir
            .as_ref()
            .map(|d| d.join("index"))
            .or_else(|| config.sparq_dir.clone())
        {
            self.durable = Some((client.clone(), index, config.wal_bytes));
        }
    }

    /// Compact the index when its logs grow, until a drain or shutdown begins. Then stop key
    /// maintenance too: at once and not at the checkpoint, so that a rewrap request ends within
    /// the time that admitted requests get.
    #[cfg(feature = "embedded-sparq")]
    async fn maintain(&self, drain: &Drain) {
        let Some((client, index, threshold)) = &self.durable else {
            return;
        };
        #[cfg(feature = "log-shipping")]
        let superseded = client.superseded(OWNER_CHECK);
        #[cfg(not(feature = "log-shipping"))]
        let superseded = std::future::pending();
        let watch = async {
            match threshold {
                Some(threshold) => {
                    watch_wal(|| compact_if_due(client, index, *threshold, Staging::of)).await
                }
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            () = drain.draining() => {}
            () = superseded => {
                eprintln!("  STORAGE: {SUPERSEDED}. This one ends now.");
                drain.begin(false);
            }
            never = watch => match never {},
        }
        #[cfg(feature = "crypt")]
        sparq_lws_core::store::SparqClient::lifecycle(client)
            .stop_crypt()
            .await;
    }

    /// Serve behind `drain` with the index's own maintenance beside it, then compact.
    pub async fn run(
        self,
        drain: &Drain,
        serving: impl std::future::Future<Output = Result<(), Box<dyn std::error::Error>>>,
        signal: impl std::future::Future<Output = bool>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        #[cfg(feature = "embedded-sparq")]
        {
            let index = self.clone();
            let run = drain.run(serving, signal, self.compact());
            tokio::join!(run, index.maintain(drain)).0
        }
        #[cfg(not(feature = "embedded-sparq"))]
        drain.run(serving, signal, self.compact()).await
    }

    pub async fn compact(self) -> Result<(), Box<dyn std::error::Error>> {
        #[cfg(feature = "embedded-sparq")]
        if let Some((client, _, _)) = self.durable {
            // Usually over by now (see `maintain`). Nothing may write after the checkpoint.
            #[cfg(feature = "crypt")]
            sparq_lws_core::store::SparqClient::lifecycle(&client)
                .stop_crypt()
                .await;
            // Another directory may already go on from here, and this one is checkpointed.
            #[cfg(feature = "log-shipping")]
            if client.handed_over() {
                return Ok(());
            }
            #[cfg(feature = "log-shipping")]
            if client.is_superseded() {
                return Err(SUPERSEDED.into());
            }
            // Graph::compact checkpoints and fsyncs the image and parent directory under
            // the index lock. The last handle (including any serving reads) joins the actor.
            let result = client.compact().await;
            if let Err(error) = &result {
                eprintln!("  SHUTDOWN: embedded index compaction failed: {error}");
            }
            drop(client);
            result?;
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "storage_runtime_tests.rs"]
mod tests;
