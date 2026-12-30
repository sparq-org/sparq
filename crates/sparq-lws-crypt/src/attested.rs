//! The default-off `attested` key provider: a KEK that the key service releases to this
//! process only against platform evidence, and only for a limited time.
//!
//! [`AttestedKeyProvider`] owns the timing and the failure rules. Each platform supplies an
//! [`AttestedRelease`], because evidence enters at a different point on each cloud: with
//! every key request, in a token exchange before it, or in the release of the KEK itself.

use std::{
    fmt,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use async_trait::async_trait;
use aws_lc_rs::rand;
use tokio::{
    task::JoinHandle,
    time::{sleep_until, timeout, Instant},
};
use zeroize::Zeroizing;

use crate::{Error, KeyContext, KeyProvider, Result, SecretKey, WrappedKey};

/// Wait after a first failed renewal. It doubles for each later one.
const FIRST_RETRY: Duration = Duration::from_secs(1);
/// Longest wait between failed renewals, and the wait after a denial.
const LONGEST_RETRY: Duration = Duration::from_secs(60);

/// Produces platform evidence, optionally bound to a public key held in this process.
#[async_trait]
pub trait EvidenceSource: Send + Sync {
    /// Obtain fresh evidence. When the platform or the attestation service produces none,
    /// return [`Error::AttestationUnavailable`].
    async fn evidence(&self, request: &EvidenceRequest) -> Result<Evidence>;
}

/// What evidence is asked to carry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EvidenceRequest {
    /// Random bytes for this request only. The surveyed key services issue no challenge,
    /// so nobody on the release path is known to compare it. Our own verifiers do.
    pub nonce: [u8; 32],
    /// The public key the answer is to be encrypted to, where the platform supports it.
    pub public_key: Option<Vec<u8>>,
    /// The service the evidence is meant for, where the platform names one.
    pub audience: Option<String>,
}

impl EvidenceRequest {
    /// A request with a fresh nonce and nothing else bound.
    pub fn new() -> Result<Self> {
        let mut nonce = [0; 32];
        rand::fill(&mut nonce).map_err(|_| Error::ProviderUnavailable)?;
        Ok(Self {
            nonce,
            public_key: None,
            audience: None,
        })
    }
}

/// Evidence as the platform issued it. A platform token can be a bearer credential, so the
/// bytes are erased on drop and never printed.
pub struct Evidence(Zeroizing<Vec<u8>>);

impl Evidence {
    /// Take ownership of the evidence bytes.
    pub fn new(bytes: impl Into<Zeroizing<Vec<u8>>>) -> Self {
        Self(bytes.into())
    }

    /// Borrow the evidence to send it to the service it is meant for; never log it.
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

impl fmt::Debug for Evidence {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Evidence([REDACTED])")
    }
}

/// Turns evidence into a provider that can use the KEK for a limited time.
#[async_trait]
pub trait AttestedRelease: Send + Sync {
    /// The provider a grant holds.
    type Provider: KeyProvider;

    /// The [`KeyProvider::id`] of every provider this backend grants.
    fn id(&self) -> &str;

    /// Obtain evidence and exchange it for a grant. Report missing evidence as
    /// [`Error::AttestationUnavailable`] and a refusal by the authority as
    /// [`Error::ReleaseDenied`].
    async fn establish(&self) -> Result<Grant<Self::Provider>>;
}

/// A provider that may be used for a limited time.
pub struct Grant<P> {
    /// The provider to use until the grant ends.
    pub provider: Arc<P>,
    /// How long the grant lasts, counted from the call to [`AttestedRelease::establish`]:
    /// the shorter of what the credential and the evidence allow. Take it from a relative
    /// value such as `expires_in` when there is one, because the host can influence this
    /// machine's clock.
    pub lifetime: Duration,
}

/// Settings for [`AttestedKeyProvider`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttestedOptions {
    /// Longest use of one grant, whatever its own lifetime. Withdrawing a measurement
    /// reaches a running process only when its grant ends. One hour by default.
    pub max_lifetime: Duration,
    /// Time limit for obtaining one grant. 30 seconds by default.
    pub timeout: Duration,
}

impl Default for AttestedOptions {
    fn default() -> Self {
        Self {
            max_lifetime: Duration::from_secs(60 * 60),
            timeout: Duration::from_secs(30),
        }
    }
}

/// A [`KeyProvider`] that works only while the key service keeps granting it.
///
/// One background task renews the grant after about four fifths of its lifetime, so calls
/// never wait for the attestation service and a burst of them causes no extra request to it.
/// If a renewal fails, the current grant stays in use until it ends and the task tries again.
/// It waits longer after each failure, up to a minute, and at least half a minute when the
/// authority denied the release. Once the grant has ended, the provider that held it is
/// dropped and every call returns the last failure. There is no fallback to an unattested
/// provider.
///
/// [`KeyProvider::id`] is the granted provider's own, so records written before attestation
/// was turned on stay readable.
///
/// The task runs on the Tokio runtime that [`connect`](Self::connect) was called on, and
/// stops when the provider is dropped. If that runtime ends first, the grant is not renewed.
pub struct AttestedKeyProvider<R: AttestedRelease> {
    id: String,
    held: Arc<Mutex<Held<R::Provider>>>,
    renewal: JoinHandle<()>,
}

/// The grant in use, or why there is none.
struct Held<P> {
    provider: Option<Arc<P>>,
    expires: Instant,
    /// The last failed renewal of this grant.
    failure: Error,
}

impl<R: AttestedRelease + 'static> AttestedKeyProvider<R> {
    /// Obtain a first grant with the default [`AttestedOptions`]. Fails when that is refused,
    /// so a measurement that is not allowed stops startup.
    pub async fn connect(release: R) -> Result<Self> {
        Self::connect_with(release, AttestedOptions::default()).await
    }

    /// As [`connect`](Self::connect), with other settings.
    pub async fn connect_with(release: R, options: AttestedOptions) -> Result<Self> {
        let id = release.id().to_owned();
        let (held, renew_at) = establish(&release, &options).await?;
        let held = Arc::new(Mutex::new(held));
        let renewal = tokio::spawn(keep_renewed(release, options, held.clone(), renew_at));
        Ok(Self { id, held, renewal })
    }
}

impl<R: AttestedRelease> AttestedKeyProvider<R> {
    fn granted(&self) -> Result<Arc<R::Provider>> {
        let held = lock(&self.held);
        match &held.provider {
            Some(provider) if Instant::now() < held.expires => Ok(provider.clone()),
            _ => Err(held.failure),
        }
    }
}

impl<R: AttestedRelease> Drop for AttestedKeyProvider<R> {
    fn drop(&mut self) {
        self.renewal.abort();
    }
}

impl<R: AttestedRelease> fmt::Debug for AttestedKeyProvider<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AttestedKeyProvider([REDACTED])")
    }
}

#[async_trait]
impl<R: AttestedRelease> KeyProvider for AttestedKeyProvider<R> {
    fn id(&self) -> &str {
        &self.id
    }

    async fn generate_data_key(&self, context: &KeyContext) -> Result<(SecretKey, WrappedKey)> {
        self.granted()?.generate_data_key(context).await
    }

    async fn unwrap(&self, wrapped: &WrappedKey, context: &KeyContext) -> Result<SecretKey> {
        self.granted()?.unwrap(wrapped, context).await
    }

    fn check_kek(&self, wrapped: &WrappedKey) -> Result<()> {
        self.granted()?.check_kek(wrapped)
    }

    // Without this, the trait's refusal would hide a backend that can rotate its KEK.
    async fn rewrap(&self, wrapped: &WrappedKey, context: &KeyContext) -> Result<WrappedKey> {
        self.granted()?.rewrap(wrapped, context).await
    }
}

fn lock<T>(held: &Mutex<T>) -> MutexGuard<'_, T> {
    // Every update is one assignment, so a panicking holder leaves nothing half-written.
    held.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One attempt to obtain a grant, and when to replace it.
async fn establish<R: AttestedRelease>(
    release: &R,
    options: &AttestedOptions,
) -> Result<(Held<R::Provider>, Instant)> {
    // Counted from before the request: the service may have started the lifetime at any
    // point since. This clock is monotonic, so setting the wall clock back adds nothing.
    let started = Instant::now();
    let grant = timeout(options.timeout, release.establish())
        .await
        .unwrap_or(Err(Error::AttestationUnavailable))?;
    if grant.provider.id() != release.id() {
        return Err(Error::WrongProvider);
    }
    let lifetime = grant.lifetime.min(options.max_lifetime);
    let expires = started
        .checked_add(lifetime)
        .filter(|expires| Instant::now() < *expires)
        .ok_or(Error::AttestationUnavailable)?;
    // Between 75% and 85% of the lifetime, so that servers started together spread out.
    let renew_at = started + lifetime / 10_200 * (7_650 + 4 * u32::from(random_byte()));
    let held = Held {
        provider: Some(grant.provider),
        expires,
        failure: Error::AttestationUnavailable,
    };
    Ok((held, renew_at))
}

async fn keep_renewed<R: AttestedRelease>(
    release: R,
    options: AttestedOptions,
    held: Arc<Mutex<Held<R::Provider>>>,
    mut next: Instant,
) {
    let mut failures = 0;
    loop {
        let expires = lock(&held).expires;
        if expires <= next {
            // Drop what an ended grant can still hold in memory, such as a released KEK.
            sleep_until(expires).await;
            lock(&held).provider = None;
        }
        sleep_until(next).await;
        match establish(&release, &options).await {
            Ok((renewed, renew_at)) => {
                if failures > 0 {
                    tracing::info!(failures, "attested key grant renewed after failures");
                }
                failures = 0;
                next = renew_at.max(Instant::now() + FIRST_RETRY);
                *lock(&held) = renewed;
            }
            Err(error) => {
                failures += 1;
                let provider = release.id();
                if error == Error::ReleaseDenied {
                    tracing::error!(provider, failures, "attested key grant denied");
                } else {
                    tracing::warn!(provider, failures, %error, "attested key grant not renewed");
                }
                next = Instant::now() + retry_delay(error, failures);
                lock(&held).failure = error;
            }
        }
    }
}

/// How long to wait after `failures` failed renewals in a row, the last one with `error`.
fn retry_delay(error: Error, failures: u32) -> Duration {
    let delay = match error {
        // Only a change of policy helps, so asking often would only add noise.
        Error::ReleaseDenied => LONGEST_RETRY,
        _ => FIRST_RETRY
            .saturating_mul(2_u32.saturating_pow(failures - 1))
            .min(LONGEST_RETRY),
    };
    delay / 2 + delay * u32::from(random_byte()) / 510
}

/// Spreads servers out. A failed random source must not stop renewals.
fn random_byte() -> u8 {
    let mut byte = [u8::MAX];
    let _ = rand::fill(&mut byte);
    byte[0]
}

#[cfg(test)]
mod tests;
