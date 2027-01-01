//! Native envelope encryption and index-backed wrapped keys.
//!
//! A single decorator owns reservations for one exclusive index. Native boot selects
//! it with the encryption provider configuration. See the server skill for
//! the integration boundary and the crypt crate README for the envelope format.

use std::{
    collections::{HashMap, VecDeque},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

use async_trait::async_trait;
use bytes::Bytes;
use serde::{Deserialize, Serialize};
use sparq_lws_crypt::{
    is_envelope, open, parse_header, seal, Dek, KeyContext, KeyProvider, WrappedKey,
};
use tokio::sync::Mutex;

use super::{
    blob::BlobScope, limits::DATA_KEY_CONTAINER, BlobEntry, BlobError, BlobScopePolicy, BlobStore,
    CompositeStore, ResourceMeta, SparqClient, SparqError,
};

const BLOCK: u64 = 1 << 16;
const ROTATE_AT: u64 = 1 << 31;
const RECORD_TYPE: &str = "application/x-sparq-lws-data-key+json";

/// Default lifetime of an unwrapped key, including the current write key.
pub const DEFAULT_DEK_TTL: Duration = Duration::from_secs(600);

/// Protocol label authenticated by key wrapping and stored with every DEK.
#[derive(Debug, Clone, Copy)]
pub enum CryptScheme {
    /// Linked Web Storage: the storage root is the pod identity.
    Lws,
    /// Solid: the first path segment is the pod identity.
    Solid,
}

impl CryptScheme {
    fn as_str(self) -> &'static str {
        match self {
            Self::Lws => "lws",
            Self::Solid => "solid",
        }
    }
}

/// Monotonic clock used for key expiration. Implementations must not go backwards.
pub trait CryptClock: Send + Sync {
    /// Elapsed time from an arbitrary, stable epoch.
    fn now(&self) -> Duration;
}

struct Clock(Instant);
impl CryptClock for Clock {
    fn now(&self) -> Duration {
        self.0.elapsed()
    }
}

/// Key cache configuration. The seal reservation and rotation limits are fixed.
pub struct CryptOptions {
    /// Lifetime of unwrapped DEKs. Expiry re-unwraps, never regenerates a current key.
    pub ttl: Duration,
    /// Monotonic time source; tests can advance it without sleeping.
    pub clock: Arc<dyn CryptClock>,
    block: u64,
    rotate_at: u64,
}

impl Default for CryptOptions {
    fn default() -> Self {
        Self {
            ttl: DEFAULT_DEK_TTL,
            clock: Arc::new(Clock(Instant::now())),
            block: BLOCK,
            rotate_at: ROTATE_AT,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct KeyRecord {
    dek_id: String,
    wrapped: Vec<u8>,
    pod: String,
    scheme: String,
    reserved_seals: u64,
    created: u64,
    current: bool,
}

impl KeyRecord {
    fn context(&self) -> KeyContext {
        KeyContext {
            pod: self.pod.clone(),
            scheme: self.scheme.clone(),
        }
    }

    fn id(&self) -> Result<[u8; 16], BlobError> {
        let mut id = [0; 16];
        if self.dek_id.len() != 32
            || !self
                .dek_id
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(invalid_record());
        }
        for (i, byte) in id.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&self.dek_id[i * 2..i * 2 + 2], 16)
                .map_err(|_| invalid_record())?;
        }
        Ok(id)
    }

    fn meta(&self) -> Result<ResourceMeta, BlobError> {
        Ok(ResourceMeta {
            content_type: RECORD_TYPE.into(),
            blob_key: String::new(),
            etag: serde_json::to_string(self).map_err(|_| invalid_record())?,
            last_modified: None,
            append_seq: 0,
        })
    }
}

fn invalid_record() -> BlobError {
    BlobError::Backend("invalid data-key record".into())
}
fn crypt_error(error: sparq_lws_crypt::Error) -> BlobError {
    BlobError::Backend(error.to_string())
}
fn index_error(error: SparqError) -> BlobError {
    match error {
        // Key bookkeeping is never a service-pool resource create.
        SparqError::QuotaExceeded | SparqError::ServicePoolFull => BlobError::QuotaExceeded,
        _ => BlobError::Backend("data-key index operation failed".into()),
    }
}
fn hex(id: &[u8; 16]) -> String {
    id.iter().map(|b| format!("{b:02x}")).collect()
}
fn record_iri(id: &[u8; 16]) -> String {
    format!("{DATA_KEY_CONTAINER}{}", hex(id))
}

/// Wrapped-key records live only in the authoritative index. Their blob pointer
/// is empty; no key object is ever published to, listed by, or GC'd from the byte plane.
struct KeyRecords {
    index: Arc<dyn SparqClient>,
}

impl KeyRecords {
    async fn load(&self, id: &[u8; 16]) -> Result<KeyRecord, BlobError> {
        let meta = self
            .index
            .get_meta(&record_iri(id))
            .await
            .map_err(|e| match e {
                SparqError::NotFound => BlobError::UnknownDataKey,
                other => index_error(other),
            })?;
        if meta.content_type != RECORD_TYPE || !meta.blob_key.is_empty() {
            return Err(invalid_record());
        }
        let record: KeyRecord = serde_json::from_str(&meta.etag).map_err(|_| invalid_record())?;
        if record.id()? != *id
            || record.reserved_seals > ROTATE_AT
            || !matches!(record.scheme.as_str(), "lws" | "solid")
            || record.pod.is_empty()
        {
            return Err(invalid_record());
        }
        WrappedKey::from_bytes(&record.wrapped).map_err(crypt_error)?;
        Ok(record)
    }

    async fn all(&self) -> Result<Vec<KeyRecord>, BlobError> {
        let children = match self.index.list_children(DATA_KEY_CONTAINER).await {
            Ok(children) => children,
            Err(SparqError::NotFound) => Vec::new(),
            Err(e) => return Err(index_error(e)),
        };
        let mut records = Vec::new();
        for iri in children {
            let suffix = iri
                .strip_prefix(DATA_KEY_CONTAINER)
                .ok_or_else(invalid_record)?;
            let dummy = KeyRecord {
                dek_id: suffix.into(),
                wrapped: Vec::new(),
                pod: String::new(),
                scheme: String::new(),
                reserved_seals: 0,
                created: 0,
                current: false,
            };
            records.push(self.load(&dummy.id()?).await?);
        }
        Ok(records)
    }

    async fn insert(&self, record: &KeyRecord) -> Result<(), BlobError> {
        self.index
            .create_child(
                DATA_KEY_CONTAINER,
                &record_iri(&record.id()?),
                record.meta()?,
            )
            .await
            .map_err(index_error)
    }

    // The child edge already exists. Updating the record directly avoids a
    // directory membership scan for every key during rewrap.
    async fn update(&self, record: &KeyRecord) -> Result<(), BlobError> {
        self.index
            .put_meta(&record_iri(&record.id()?), record.meta()?)
            .await
            .map_err(index_error)
    }
}

#[cfg(feature = "embedded-sparq")]
pub(super) async fn retire_write_keys(index: Arc<dyn SparqClient>) -> Result<(), BlobError> {
    let records = KeyRecords { index };
    for mut record in records.all().await? {
        if record.current {
            record.current = false;
            records.update(&record).await?;
        }
    }
    Ok(())
}

struct CachedDek {
    dek: Dek,
    record: KeyRecord,
    expires: Duration,
}

struct SlotState<T> {
    value: Option<T>,
    failure: Option<BlobError>,
}

struct Slot<T> {
    state: Mutex<SlotState<T>>,
    failure_epoch: AtomicU64,
}

impl<T> Default for Slot<T> {
    fn default() -> Self {
        Self {
            state: Mutex::new(SlotState {
                value: None,
                failure: None,
            }),
            failure_epoch: AtomicU64::new(0),
        }
    }
}

impl<T> Slot<T> {
    fn observed(&self) -> u64 {
        self.failure_epoch.load(Ordering::Acquire)
    }

    async fn lock(&self) -> tokio::sync::MutexGuard<'_, SlotState<T>> {
        self.state.lock().await
    }

    fn joined_failure(&self, state: &SlotState<T>, observed: u64) -> Option<BlobError> {
        (self.observed() != observed)
            .then(|| state.failure.clone())
            .flatten()
    }

    fn failed(&self, state: &mut SlotState<T>, error: &BlobError) {
        state.failure = Some(error.clone());
        self.failure_epoch.fetch_add(1, Ordering::Release);
    }
}

type KeySlot = Arc<Slot<CachedDek>>;
type PodSlot = Arc<Slot<PodKey>>;

#[derive(Clone, Copy)]
enum PodKey {
    Pending([u8; 16]),
    Current([u8; 16]),
}

/// Encrypt resource bodies under one current DEK per pod. Unscoped writes refuse.
///
/// Construct once per exclusive index and share the decorator across tasks. All
/// reservations and provider calls are serialized per pod/key, across reads and writes.
/// Native boot assembles one decorator before sharing it with request and maintenance paths.
pub struct EncryptingBlobStore<B, K: KeyProvider> {
    inner: Arc<B>,
    provider: K,
    records: KeyRecords,
    scheme: CryptScheme,
    options: CryptOptions,
    keys: Mutex<HashMap<[u8; 16], KeySlot>>,
    pods: Mutex<HashMap<String, PodSlot>>,
    /// Cached keys in order of expiry, so that a sweep visits only the expired ones.
    expiries: std::sync::Mutex<VecDeque<(Duration, [u8; 16])>>,
    #[cfg(test)]
    swept: AtomicU64,
}

impl<B: BlobStore, K: KeyProvider> EncryptingBlobStore<B, K> {
    /// Open over an exclusive index. Every record must name the provider and one of its
    /// configured KEKs, which is checked without unwrapping. Unwrapping the newest record
    /// then proves that the provider works. `local` also unwraps every current key; for a
    /// remote provider that would be a request for each pod before the server is ready.
    /// With no record, a provider other than `local` must wrap and unwrap a throwaway key;
    /// if it cannot, nothing has been written.
    /// Other keys are unwrapped on their first use, through the shared TTL cache.
    /// Errors include a wrong KEK. Wrapped-key records never contain plaintext keys.
    pub async fn new(
        inner: B,
        provider: K,
        index: Arc<dyn SparqClient>,
        scheme: CryptScheme,
        options: CryptOptions,
    ) -> Result<Self, BlobError> {
        Self::from_shared(Arc::new(inner), provider, index, scheme, options).await
    }

    async fn from_shared(
        inner: Arc<B>,
        provider: K,
        index: Arc<dyn SparqClient>,
        scheme: CryptScheme,
        options: CryptOptions,
    ) -> Result<Self, BlobError> {
        index.exclusive().map_err(index_error)?;
        let this = Self {
            inner,
            provider,
            records: KeyRecords { index },
            scheme,
            options,
            keys: Mutex::new(HashMap::new()),
            pods: Mutex::new(HashMap::new()),
            expiries: Default::default(),
            #[cfg(test)]
            swept: AtomicU64::new(0),
        };
        let local = this.provider.id() == "local";
        let records = this.records.all().await?;
        for record in &records {
            if record.scheme != scheme.as_str() {
                return Err(invalid_record());
            }
            let wrapped = WrappedKey::from_bytes(&record.wrapped).map_err(crypt_error)?;
            if wrapped.provider_id != this.provider.id() {
                return Err(crypt_error(sparq_lws_crypt::Error::WrongProvider));
            }
            this.provider.check_kek(&wrapped).map_err(crypt_error)?;
            if record.current {
                let slot = this.pod_slot(&record.pod).await;
                let current = PodKey::Current(record.id()?);
                if slot.lock().await.value.replace(current).is_some() {
                    return Err(invalid_record());
                }
            }
        }
        let newest = records
            .iter()
            .enumerate()
            .max_by_key(|(_, record)| (record.created, record.current))
            .map(|(position, _)| position);
        // No record can show that a remote key works, so prove it before writing anything.
        if newest.is_none() && !local {
            this.probe_provider().await.map_err(crypt_error)?;
        }
        for (position, record) in records.into_iter().enumerate() {
            if Some(position) == newest || local && record.current {
                let id = record.id()?;
                let cached = this.unwrap_record(id, record).await?;
                this.cache_key(id, &mut *this.key_slot(id).await.lock().await, cached);
            }
        }
        // Only the writer creates the key directory. A replica receives it
        // and every wrapped-key record through the same index as the bodies.
        if this.records.index.lifecycle().is_replica() {
            return Ok(this);
        }
        // A directory has no byte-plane object. Reopening preserves its child edges.
        this.records
            .index
            .put_meta(
                DATA_KEY_CONTAINER,
                ResourceMeta {
                    content_type: RECORD_TYPE.into(),
                    blob_key: String::new(),
                    etag: String::new(),
                    last_modified: None,
                    append_seq: 0,
                },
            )
            .await
            .map_err(index_error)?;
        Ok(this)
    }

    /// Wrap and unwrap one throwaway key under a context no pod can have.
    async fn probe_provider(&self) -> sparq_lws_crypt::Result<()> {
        let context = KeyContext {
            pod: format!("{DATA_KEY_CONTAINER}probe"),
            scheme: self.scheme.as_str().into(),
        };
        let (key, wrapped) = self.provider.generate_data_key(&context).await?;
        let unwrapped = self.provider.unwrap(&wrapped, &context).await?;
        if key.as_bytes() != unwrapped.as_bytes() {
            return Err(sparq_lws_crypt::Error::AuthenticationFailed);
        }
        Ok(())
    }

    fn expires(&self) -> Duration {
        self.options.clock.now().saturating_add(self.options.ttl)
    }

    async fn unwrap_record(&self, id: [u8; 16], record: KeyRecord) -> Result<CachedDek, BlobError> {
        let wrapped = WrappedKey::from_bytes(&record.wrapped).map_err(crypt_error)?;
        let key = self
            .provider
            .unwrap(&wrapped, &record.context())
            .await
            .map_err(crypt_error)?;
        Ok(CachedDek {
            dek: Dek::new(key, id, record.reserved_seals).map_err(crypt_error)?,
            record,
            expires: self.expires(),
        })
    }

    fn cache_key(&self, id: [u8; 16], state: &mut SlotState<CachedDek>, cached: CachedDek) {
        self.expiries().push_back((cached.expires, id));
        state.value = Some(cached);
    }

    fn expiries(&self) -> std::sync::MutexGuard<'_, VecDeque<(Duration, [u8; 16])>> {
        self.expiries.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Erase the keys that have expired. Each cached key is visited once after its expiry,
    /// not once for every key inserted, so filling the cache takes linear time.
    async fn sweep_expired_keys(&self) {
        let now = self.options.clock.now();
        let mut keys = self.keys.lock().await;
        let mut expiries = self.expiries();
        let mut busy = Vec::new();
        while expiries.front().is_some_and(|(expires, _)| *expires <= now) {
            let Some(entry) = expiries.pop_front() else {
                break;
            };
            #[cfg(test)]
            self.swept.fetch_add(1, Ordering::SeqCst);
            if !release_slot(&mut keys, &entry.1, |cached| now < cached.expires) {
                busy.push(entry);
            }
        }
        // In use at this moment: look again after the next insert.
        for entry in busy.into_iter().rev() {
            expiries.push_front(entry);
        }
    }

    /// Drop the slots that a failed call or a rewrap may have left without a value. Not
    /// a scan: a call that is cancelled leaves its slot to the next use of the key or pod.
    async fn release_empty(&self, id: Option<[u8; 16]>, pod: Option<&str>) {
        if let Some(id) = id {
            release_slot(&mut *self.keys.lock().await, &id, |_| true);
        }
        if let Some(pod) = pod {
            release_slot(&mut *self.pods.lock().await, pod, |_| true);
        }
    }

    async fn key_slot(&self, id: [u8; 16]) -> KeySlot {
        self.keys
            .lock()
            .await
            .entry(id)
            .or_insert_with(|| Arc::new(Slot::default()))
            .clone()
    }

    async fn pod_slot(&self, pod: &str) -> PodSlot {
        self.pods
            .lock()
            .await
            .entry(pod.to_owned())
            .or_insert_with(|| Arc::new(Slot::default()))
            .clone()
    }

    async fn refresh(
        &self,
        id: [u8; 16],
        slot: &Slot<CachedDek>,
        cached: &mut SlotState<CachedDek>,
        observed: u64,
    ) -> Result<(), BlobError> {
        if cached
            .value
            .as_ref()
            .is_some_and(|c| self.options.clock.now() < c.expires)
        {
            return Ok(());
        }
        if let Some(error) = slot.joined_failure(cached, observed) {
            return Err(error);
        }
        // Drop the old secret even when the provider refuses the refresh.
        cached.value = None;
        cached.failure = None;
        let refreshed = async {
            let record = self.records.load(&id).await?;
            self.unwrap_record(id, record).await
        }
        .await;
        match refreshed {
            Ok(value) => {
                self.cache_key(id, cached, value);
                self.sweep_expired_keys().await;
                Ok(())
            }
            Err(error) => {
                slot.failed(cached, &error);
                Err(error)
            }
        }
    }

    async fn generate(
        &self,
        scope: &BlobScope,
        current: &mut Option<PodKey>,
    ) -> Result<[u8; 16], BlobError> {
        let context = KeyContext {
            pod: scope.0.clone(),
            scheme: self.scheme.as_str().into(),
        };
        let (key, wrapped) = self
            .provider
            .generate_data_key(&context)
            .await
            .map_err(crypt_error)?;
        let mut id = [0; 16];
        getrandom::getrandom(&mut id)
            .map_err(|_| crypt_error(sparq_lws_crypt::Error::ProviderUnavailable))?;
        if self
            .records
            .index
            .exists(&record_iri(&id))
            .await
            .map_err(index_error)?
        {
            return Err(invalid_record());
        }
        let record = KeyRecord {
            dek_id: hex(&id),
            wrapped: wrapped.to_bytes().map_err(crypt_error)?,
            pod: scope.0.clone(),
            scheme: context.scheme,
            reserved_seals: self.options.block.min(self.options.rotate_at),
            created: crate::clock::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs(),
            current: true,
        };
        // Retain the candidate before the commit await so a cancelled writer can
        // check this record directly, even if the index committed without replying.
        *current = Some(PodKey::Pending(id));
        // The reservation commits BEFORE a caller can use this key for its first seal.
        self.records.insert(&record).await?;
        let cached = CachedDek {
            dek: Dek::new(key, id, 0).map_err(crypt_error)?,
            record,
            expires: self.expires(),
        };
        self.cache_key(id, &mut *self.key_slot(id).await.lock().await, cached);
        self.sweep_expired_keys().await;
        *current = Some(PodKey::Current(id));
        Ok(id)
    }

    async fn encrypt(&self, scope: &BlobScope, key: &str, body: Bytes) -> Result<Bytes, BlobError> {
        if scope.0.is_empty() {
            return Err(invalid_record());
        }
        let pod = self.pod_slot(&scope.0).await;
        // Observe before waiting: only callers already queued on this flight share
        // its failure. A later independent request can retry immediately.
        let pod_observed = pod.observed();
        let mut current = pod.lock().await;
        let result = if let Some(error) = pod.joined_failure(&current, pod_observed) {
            Err(error)
        } else {
            let result = self
                .encrypt_current(scope, key, body, &mut current.value)
                .await;
            match &result {
                Ok(_) => current.failure = None,
                Err(error) => pod.failed(&mut current, error),
            }
            result
        };
        let id = current
            .value
            .map(|(PodKey::Pending(id) | PodKey::Current(id))| id);
        drop(current);
        drop(pod);
        if result.is_err() {
            self.release_empty(id, Some(&scope.0)).await;
        }
        result
    }

    // The pod slot is held throughout. A cancelled publication or retirement may
    // have committed without replying, so consult the durable current flag first.
    async fn resolve_current(
        &self,
        scope: &BlobScope,
        current: &mut Option<PodKey>,
    ) -> Result<Option<[u8; 16]>, BlobError> {
        match *current {
            Some(PodKey::Current(id)) => Ok(Some(id)),
            Some(PodKey::Pending(id)) => {
                let active = match self.records.load(&id).await {
                    Ok(record)
                        if record.pod == scope.0 && record.scheme == self.scheme.as_str() =>
                    {
                        record.current
                    }
                    Ok(_) => return Err(invalid_record()),
                    Err(BlobError::UnknownDataKey) => false,
                    Err(error) => return Err(error),
                };
                *current = active.then_some(PodKey::Current(id));
                Ok(active.then_some(id))
            }
            None => Ok(None),
        }
    }

    async fn retire(
        &self,
        scope: &BlobScope,
        current: &mut Option<PodKey>,
        cached: &mut SlotState<CachedDek>,
    ) -> Result<(), BlobError> {
        let mut old = cached.value.take().ok_or_else(invalid_record)?;
        if old.record.pod != scope.0 || old.record.scheme != self.scheme.as_str() {
            return Err(invalid_record());
        }
        let id = old.record.id()?;
        old.record.current = false;
        *current = Some(PodKey::Pending(id));
        self.records.update(&old.record).await?;
        cached.value = Some(old);
        *current = None;
        Ok(())
    }

    async fn encrypt_current(
        &self,
        scope: &BlobScope,
        key: &str,
        body: Bytes,
        current: &mut Option<PodKey>,
    ) -> Result<Bytes, BlobError> {
        loop {
            let id = match self.resolve_current(scope, current).await? {
                Some(id) => id,
                None => self.generate(scope, current).await?,
            };
            let slot = self.key_slot(id).await;
            let observed = slot.observed();
            let mut cached = slot.lock().await;
            self.refresh(id, &slot, &mut cached, observed).await?;
            let c = cached.value.as_mut().ok_or_else(invalid_record)?;
            if c.record.pod != scope.0 || c.record.scheme != self.scheme.as_str() {
                return Err(invalid_record());
            }
            if c.dek.seal_count() >= self.options.rotate_at {
                self.retire(scope, current, &mut cached).await?;
                continue;
            }
            if c.dek.seal_count() >= c.record.reserved_seals {
                let mut raised = c.record.clone();
                raised.reserved_seals = raised
                    .reserved_seals
                    .checked_add(self.options.block)
                    .ok_or_else(invalid_record)?
                    .min(self.options.rotate_at);
                if let Err(e) = self.records.update(&raised).await {
                    cached.value = None;
                    return Err(e);
                }
                c.record = raised;
            }
            return seal(&c.dek, key, &body)
                .map(Bytes::from)
                .map_err(crypt_error);
        }
    }
    async fn decrypt(
        &self,
        scope: Option<&BlobScope>,
        key: &str,
    ) -> Result<(Bytes, bool), BlobError> {
        let body = match scope {
            Some(scope) => self.inner.get_scoped(scope, key).await?,
            None => self.inner.get(key).await?,
        };
        if !is_envelope(&body) {
            if envelope_key(key) {
                return Err(BlobError::Backend(
                    "encrypted body requires an envelope".into(),
                ));
            }
            return Ok((body, false));
        }
        let id = parse_header(&body)
            .ok_or_else(|| crypt_error(sparq_lws_crypt::Error::MalformedInput))?
            .dek_id;
        let slot = self.key_slot(id).await;
        let observed = slot.observed();
        let mut cached = slot.lock().await;
        let result = async {
            self.refresh(id, &slot, &mut cached, observed).await?;
            let c = cached.value.as_ref().ok_or_else(invalid_record)?;
            let plaintext = open(&c.dek, key, &body).map_err(crypt_error)?;
            if scope.is_some_and(|scope| c.record.pod != scope.0) {
                return Err(BlobError::Backend(
                    "data-key pod does not match resource pod".into(),
                ));
            }
            Ok((Bytes::from(plaintext), c.record.current))
        }
        .await;
        drop(cached);
        drop(slot);
        if matches!(result, Err(BlobError::UnknownDataKey)) {
            tracing::warn!(blob_key = key, "UnknownDataKey");
        }
        if result.is_err() {
            self.release_empty(Some(id), None).await;
        }
        result
    }
}

/// Erase a slot's value unless `keep` accepts it, and remove the slot once it is empty and
/// no caller holds it, active or queued on the same flight. False if it is locked now.
fn release_slot<Q, N, T>(
    slots: &mut HashMap<N, Arc<Slot<T>>>,
    name: &Q,
    keep: impl FnOnce(&T) -> bool,
) -> bool
where
    N: std::borrow::Borrow<Q> + Eq + std::hash::Hash,
    Q: Eq + std::hash::Hash + ?Sized,
{
    let Some(slot) = slots.get(name) else {
        return true;
    };
    let Ok(mut state) = slot.state.try_lock() else {
        return false;
    };
    if !state.value.as_ref().is_some_and(keep) {
        state.value = None;
    }
    let unused = state.value.is_none() && Arc::strong_count(slot) == 1;
    drop(state);
    if unused {
        slots.remove(name);
    }
    true
}

fn envelope_key(key: &str) -> bool {
    key.strip_prefix(super::limits::POOLED_BLOB_KEY_MARK)
        .unwrap_or(key)
        .starts_with("e1-")
}

#[deny(clippy::missing_trait_methods)]
#[async_trait]
impl<B: BlobStore, K: KeyProvider> BlobStore for EncryptingBlobStore<B, K> {
    fn key_admin(&self) -> Option<&dyn KeyAdmin> {
        Some(self)
    }

    fn requires_envelope(&self) -> bool {
        true
    }

    async fn get(&self, key: &str) -> Result<Bytes, BlobError> {
        // Unscoped reads authenticate by blob key; resource reads use get_scoped.
        self.decrypt(None, key).await.map(|(bytes, _)| bytes)
    }

    async fn get_scoped(&self, scope: &BlobScope, key: &str) -> Result<Bytes, BlobError> {
        self.decrypt(Some(scope), key).await.map(|(bytes, _)| bytes)
    }

    async fn put(&self, _: &str, _: Bytes) -> Result<(), BlobError> {
        Err(BlobError::Backend(
            "encrypted blob writes require a pod scope".into(),
        ))
    }

    async fn put_scoped(&self, scope: &BlobScope, key: &str, body: Bytes) -> Result<(), BlobError> {
        if !envelope_key(key) {
            return Err(BlobError::Backend(
                "encrypted body writes require an envelope key".into(),
            ));
        }
        let envelope = self.encrypt(scope, key, body).await?;
        self.inner.put_scoped(scope, key, envelope).await
    }

    async fn exists(&self, key: &str) -> Result<bool, BlobError> {
        self.inner.exists(key).await
    }
    async fn delete(&self, key: &str) -> Result<(), BlobError> {
        self.inner.delete(key).await
    }
    async fn list(&self) -> Result<Vec<BlobEntry>, BlobError> {
        self.inner.list().await
    }
    async fn list_stream(
        &self,
    ) -> Result<futures_util::stream::BoxStream<'_, Result<BlobEntry, BlobError>>, BlobError> {
        self.inner.list_stream().await
    }
    async fn stat(&self, key: &str) -> Result<Option<BlobEntry>, BlobError> {
        self.inner.stat(key).await
    }
    async fn delete_if_unchanged(&self, key: &str, generation: u64) -> Result<bool, BlobError> {
        self.inner.delete_if_unchanged(key, generation).await
    }
}

impl<S: SparqClient + 'static, B: BlobStore> CompositeStore<S, B> {
    /// Assemble the library decorator over this store's index and byte plane.
    /// Native server boot also validates the data-directory format before serving requests.
    pub async fn encrypt_blobs<K: KeyProvider>(
        self,
        provider: K,
        scheme: CryptScheme,
        options: CryptOptions,
    ) -> Result<CompositeStore<S, EncryptingBlobStore<B, K>>, BlobError> {
        let policy = match scheme {
            CryptScheme::Lws if matches!(self.blob_scope, BlobScopePolicy::LwsStorage(_)) => {
                self.blob_scope
            }
            CryptScheme::Lws => BlobScopePolicy::Lws,
            CryptScheme::Solid => self.blob_scope,
        };
        let blob = EncryptingBlobStore::from_shared(
            self.blob,
            provider,
            self.sparq.clone(),
            scheme,
            options,
        )
        .await?;
        // Re-read existing bodies through the envelope sniff after changing decoders.
        let body_cache = super::BodyCache::with_max_entry_bytes(
            self.body_cache.max_bytes(),
            self.body_cache.max_entry_bytes(),
        );
        Ok(CompositeStore {
            sparq: self.sparq,
            blob: Arc::new(blob),
            blob_scope: policy,
            body_cache: Arc::new(body_cache),
            failed_folds: self.failed_folds,
            lifecycle: self.lifecycle,
            history: self.history,
            holding: self.holding,
        })
    }
}

mod maintenance;
pub use maintenance::{CryptAdmin, KeyAdmin, Proceed};

#[cfg(test)]
mod tests;
