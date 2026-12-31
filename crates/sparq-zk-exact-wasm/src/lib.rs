//! JavaScript bindings for the post-quantum exact SPARQL answer method.
//!
//! Research grade and not externally audited. Every check, refusal and their
//! order live in `sparq-zk-exact`. This crate converts types and supplies the
//! replay store and the release clock from JavaScript callbacks.
//!
//! A thrown error carries the name of the Rust error as its message. A holder
//! operation on a request only ever reports `Refused`. The verifier's names
//! are local diagnostics: send a holder one refusal for all of them.
//!
//! Calls run on the calling thread, so use a worker in a browser. A trap (for
//! example, no memory left) leaves the instance unusable: load a new one.
use js_sys::{Array, Function, Promise, Uint8Array};
use sparq_merkle_suite::columns::{registry, Purpose};
use sparq_zk_exact::{
    pq,
    service::{AcceptOnce, ReleaseClock, ReleaseSlot, StoredRequest},
    Digest, Error, Evidence, Imported, Inputs, Pseudonym, Request, Snapshot, TrustList,
};
use std::cell::Cell;
use wasm_bindgen::{prelude::*, JsCast};
use wasm_bindgen_futures::{future_to_promise, JsFuture};
use zeroize::Zeroizing;

mod issuer;
pub mod wire;

pub use issuer::{issue_credentials, sign_status_list};

type Result<T> = std::result::Result<T, Error>;
type JsResult<T> = std::result::Result<T, JsError>;

fn thrown(e: Error) -> JsError {
    JsError::new(&format!("{e:?}"))
}

#[wasm_bindgen(typescript_custom_section)]
const TYPES: &str = r#"
/** Absolute UTC seconds. `waitUntil` blocks and returns in that second. */
export interface HolderClock {
  now(): number;
  waitUntil(second: number): void;
}
/**
 * One durable, atomic transaction: check that the current second is within
 * `from..=until`, then record the challenge only if it is not yet recorded.
 * Every outcome other than these strings refuses the presentation.
 */
export type AcceptOnce = (
  challenge: Uint8Array,
  from: number,
  until: number,
) => "accepted" | "replay" | "window" | Promise<"accepted" | "replay" | "window">;
/**
 * `AcceptOnce` for a request with a pseudonym: the same transaction records
 * the challenge and the pseudonym, only if neither is recorded yet. All
 * requests share the recorded pseudonyms.
 */
export type AcceptPseudonym = (
  challenge: Uint8Array,
  from: number,
  until: number,
  pseudonym: Uint8Array,
) => "accepted" | "replay" | "window" | Promise<"accepted" | "replay" | "window">;
/** What a holder allows beyond the plain checks. Nothing by default. */
export interface PresentOptions {
  /** Prove the data conditions that the request names. */
  allowConditions?: boolean;
  /**
   * Choose the use number of a pseudonym, below `uses`. Anything else
   * declines. Count the uses per holder secret, domain and label.
   */
  chooseUse?: (domain: string, label: string, uses: number) => number | undefined;
}
/** Sees the exact answer as JSON. Only `true` releases the presentation. */
export type Consent = (answer: string) => boolean;
"#;

#[wasm_bindgen]
extern "C" {
    /// The holder's trusted clock.
    #[wasm_bindgen(typescript_type = "HolderClock")]
    pub type HolderClock;
    #[wasm_bindgen(method, structural, catch)]
    fn now(this: &HolderClock) -> std::result::Result<JsValue, JsValue>;
    #[wasm_bindgen(method, structural, catch, js_name = waitUntil)]
    fn wait_until(this: &HolderClock, second: f64) -> std::result::Result<JsValue, JsValue>;

    /// The verifier's durable replay store.
    #[wasm_bindgen(typescript_type = "AcceptOnce", extends = Function)]
    pub type AcceptOnceCallback;
    #[wasm_bindgen(typescript_type = "AcceptPseudonym", extends = Function)]
    pub type AcceptPseudonymCallback;
    #[wasm_bindgen(typescript_type = "PresentOptions")]
    pub type PresentOptions;
    #[wasm_bindgen(method, structural, getter, catch, js_name = allowConditions)]
    fn allow_conditions(this: &PresentOptions) -> std::result::Result<JsValue, JsValue>;
    #[wasm_bindgen(method, structural, getter, catch, js_name = chooseUse)]
    fn choose_use(this: &PresentOptions) -> std::result::Result<JsValue, JsValue>;
    /// The holder's decision on the exact answer.
    #[wasm_bindgen(typescript_type = "Consent", extends = Function)]
    pub type ConsentCallback;
    #[wasm_bindgen(typescript_type = "Promise<string>")]
    pub type AcceptancePromise;
}

/// A whole, exactly representable, non-negative number of seconds.
fn second(value: f64) -> Option<u64> {
    (0.0..=9_007_199_254_740_991.0)
        .contains(&value)
        .then_some(value as u64)
        .filter(|&s| s as f64 == value)
}

impl ReleaseClock for HolderClock {
    /// A clock that fails reads as past every window, which refuses.
    fn now(&self) -> u64 {
        HolderClock::now(self)
            .ok()
            .and_then(|v| v.as_f64())
            .and_then(second)
            .unwrap_or(u64::MAX)
    }
    fn wait_until(&self, second: u64) {
        // The slot reads the clock again and refuses any other second.
        let _ = HolderClock::wait_until(self, second as f64);
    }
}

/// Verifier: a request together with the session that may accept its answer.
#[wasm_bindgen]
pub struct VerifierRequest(StoredRequest);

#[wasm_bindgen]
impl VerifierRequest {
    /// Create a request from a JSON template. The challenge is fresh, and
    /// `session` is 32 bytes that name the local session to credit.
    pub fn create(template: &str, session: &[u8]) -> JsResult<VerifierRequest> {
        wire::digest(session)
            .and_then(|s| StoredRequest::create_pq(wire::decode_template(template)?, s))
            .map(Self)
            .map_err(thrown)
    }

    /// Restore a request that this verifier created, from its own store:
    /// the saved carrier, the saved issuers and the saved session. Never pass
    /// a carrier that a holder sent back.
    pub fn restore(carrier: &[u8], issuers: &str, session: &[u8]) -> JsResult<VerifierRequest> {
        wire::digest(session)
            .and_then(|s| StoredRequest::restore_pq(carrier, wire::decode_issuers(issuers)?, s))
            .map(Self)
            .map_err(thrown)
    }

    /// `restore` for a request with a pinned trust list.
    #[wasm_bindgen(js_name = restorePinned)]
    pub fn restore_pinned(
        carrier: &[u8],
        content: Vec<u8>,
        session: &[u8],
    ) -> JsResult<VerifierRequest> {
        wire::digest(session)
            .and_then(|s| StoredRequest::restore_pinned_pq(carrier, content, s))
            .map(Self)
            .map_err(thrown)
    }

    /// The exact bytes to save and to send to the holder.
    pub fn carrier(&self) -> Vec<u8> {
        self.0.bytes().to_vec()
    }

    /// Verify a presentation for `domain`, then ask the store to accept its
    /// challenge once. The answer appears only after the store accepts.
    ///
    /// A request with a pseudonym asks `acceptPseudonym` instead, and refuses
    /// without one.
    pub fn verify(
        &self,
        presentation: &[u8],
        domain: &str,
        accept_once: AcceptOnceCallback,
        #[wasm_bindgen(js_name = acceptPseudonym)] accept_pseudonym: Option<
            AcceptPseudonymCallback,
        >,
    ) -> AcceptancePromise {
        let deferred = Deferred::default();
        let checked = self.0.verify_pq(presentation, domain, &deferred);
        future_to_promise(async move {
            let accepted = async {
                let accepted = checked?;
                let entry = deferred.0.take().ok_or(Error::Store)?;
                let store: &Function = match entry.pseudonym {
                    None => &accept_once,
                    Some(_) => accept_pseudonym.as_ref().ok_or(Error::UnsupportedChecks)?,
                };
                store_once(store, entry).await?;
                Ok(accepted)
            };
            let accepted = accepted.await.map_err(thrown)?;
            Ok(wire::acceptance(&accepted).into())
        })
        .unchecked_into()
    }
}

struct Entry {
    challenge: Digest,
    from: u64,
    until: u64,
    pseudonym: Option<Digest>,
}

/// Holds the entry of a presentation that passed every other check, for
/// the asynchronous store. `verify` reveals nothing until that store accepts.
#[derive(Default)]
struct Deferred(Cell<Option<Entry>>);

impl Deferred {
    fn keep(&self, challenge: Digest, from: u64, until: u64, pseudonym: Option<Digest>) {
        self.0.set(Some(Entry {
            challenge,
            from,
            until,
            pseudonym,
        }));
    }
}

impl AcceptOnce for Deferred {
    fn accept_once(&self, challenge: Digest, from: u64, until: u64) -> Result<()> {
        self.keep(challenge, from, until, None);
        Ok(())
    }
    fn accept_once_with_pseudonym(
        &self,
        challenge: Digest,
        from: u64,
        until: u64,
        pseudonym: Digest,
    ) -> Result<()> {
        self.keep(challenge, from, until, Some(pseudonym));
        Ok(())
    }
}

async fn store_once(store: &Function, entry: Entry) -> Result<()> {
    let arguments = Array::of3(
        &Uint8Array::from(&entry.challenge[..]),
        &(entry.from as f64).into(),
        &(entry.until as f64).into(),
    );
    if let Some(pseudonym) = entry.pseudonym {
        arguments.push(&Uint8Array::from(&pseudonym[..]));
    }
    let outcome = store
        .apply(&JsValue::NULL, &arguments)
        .map_err(|_| Error::Store)?;
    let outcome = JsFuture::from(Promise::resolve(&outcome))
        .await
        .map_err(|_| Error::Store)?;
    match outcome.as_string().as_deref() {
        Some("accepted") => Ok(()),
        Some("replay") => Err(Error::Replay),
        Some("window") => Err(Error::Window),
        _ => Err(Error::Store),
    }
}

/// Holder: private credentials, holder secrets and status snapshots. Keep it
/// in the holder's own context and call `free()` when done.
#[wasm_bindgen]
#[derive(Default)]
pub struct Wallet {
    credentials: Vec<Imported>,
    secrets: Vec<registry::HolderSecret>,
    snapshots: Vec<Snapshot>,
}

#[wasm_bindgen]
impl Wallet {
    #[wasm_bindgen(constructor)]
    pub fn new() -> Self {
        Self::default()
    }

    /// Check and import one credential with its place under a signed root.
    /// Returns the index that `present` selects it by.
    #[wasm_bindgen(js_name = importCredential)]
    pub fn import_credential(&mut self, credential: &str, registration: &str) -> JsResult<usize> {
        self.import(credential, registration).map_err(thrown)
    }

    /// Add the 32-byte seed of a holder secret, used for nothing else.
    #[wasm_bindgen(js_name = addHolderSecret)]
    pub fn add_holder_secret(&mut self, seed: Vec<u8>) -> JsResult<()> {
        self.secrets.push(holder_secret(seed).map_err(thrown)?);
        Ok(())
    }

    /// Add a decoded status list of `bits` entries for the given purposes
    /// (`"revocation"`, `"suspension"`).
    #[wasm_bindgen(js_name = addStatusSnapshot)]
    pub fn add_status_snapshot(
        &mut self,
        url: &str,
        purposes: Vec<String>,
        list: &[u8],
        bits: u32,
    ) -> JsResult<()> {
        self.snapshots
            .push(snapshot(url, &purposes, list, bits).map_err(thrown)?);
        Ok(())
    }
}

impl Wallet {
    fn import(&mut self, credential: &str, registration: &str) -> Result<usize> {
        let credential = wire::decode_credential(credential)?;
        let (root, membership) = wire::decode_registration(registration, &credential)?;
        self.credentials
            .push(Imported::import_registry(&credential, &root, &membership)?);
        Ok(self.credentials.len() - 1)
    }
}

fn holder_secret(seed: Vec<u8>) -> Result<registry::HolderSecret> {
    let seed = Zeroizing::new(seed);
    let seed = Zeroizing::new(wire::digest(&seed)?);
    Ok(registry::HolderSecret::from_seed(*seed))
}

fn snapshot(url: &str, purposes: &[String], list: &[u8], bits: u32) -> Result<Snapshot> {
    let purposes = purposes
        .iter()
        .map(|p| match p.as_str() {
            "revocation" => Ok(Purpose::Revocation),
            "suspension" => Ok(Purpose::Suspension),
            _ => Err(Error::Encoding),
        })
        .collect::<Result<Vec<_>>>()?;
    Snapshot::new(url, &purposes, list, bits.into())
}

/// Holder: a received request, reconstructed against local issuers.
#[wasm_bindgen]
pub struct HolderRequest(StoredRequest);

#[wasm_bindgen]
impl HolderRequest {
    /// Read a received request. `issuers` is the holder's own resolution of
    /// the listed issuers and their current roots, not the verifier's copy.
    pub fn read(carrier: &[u8], issuers: &str) -> JsResult<HolderRequest> {
        wire::decode_issuers(issuers)
            .and_then(|issuers| StoredRequest::read_pq(carrier, issuers))
            .map(Self)
            .map_err(|_| thrown(Error::Refused))
    }

    /// `read` for a request with a pinned trust list, whose exact bytes the
    /// holder obtained in advance.
    #[wasm_bindgen(js_name = readPinned)]
    pub fn read_pinned(carrier: &[u8], content: Vec<u8>) -> JsResult<HolderRequest> {
        StoredRequest::read_pinned_pq(carrier, content)
            .map(Self)
            .map_err(thrown)
    }

    /// The checked request, to show the holder what is asked.
    pub fn carrier(&self) -> Vec<u8> {
        self.0.bytes().to_vec()
    }

    /// Resource report of the request as JSON.
    pub fn explain(&self) -> String {
        wire::report(&self.0.request().explain())
    }

    /// Prove and return the presentation in the second `at`, or refuse in
    /// that second.
    ///
    /// `selection` holds wallet indices in dataset order. `minRegistry` is
    /// the smallest anonymity set the holder accepts in any listed registry;
    /// zero refuses. `consent` runs after proving and sees the exact answer.
    /// Data conditions and pseudonyms need the holder's `options`.
    #[allow(clippy::too_many_arguments)]
    pub fn present(
        &self,
        origin: &str,
        wallet: &Wallet,
        selection: Vec<u32>,
        #[wasm_bindgen(js_name = minRegistry)] min_registry: u32,
        at: f64,
        clock: &HolderClock,
        consent: &ConsentCallback,
        options: Option<PresentOptions>,
    ) -> JsResult<Vec<u8>> {
        let consent = |_: &Request, e: &Evidence| {
            let answer = JsValue::from(wire::evidence(e));
            // A callback that throws or answers anything but `true` declines.
            matches!(consent.call1(&JsValue::NULL, &answer), Ok(v) if v == JsValue::TRUE)
        };
        let slot = ReleaseSlot {
            // An unusable second lies outside every request window.
            at: second(at).unwrap_or(u64::MAX),
            clock,
            consent: &consent,
        };
        // An option that is absent, throws or has another type allows nothing.
        let option = |read: fn(&PresentOptions) -> std::result::Result<JsValue, JsValue>| {
            options.as_ref().and_then(|o| read(o).ok())
        };
        let chosen = option(PresentOptions::choose_use).and_then(|v| v.dyn_into::<Function>().ok());
        let named = self.0.request().checks.pseudonym.is_some();
        let choose = |domain: &str, policy: &Pseudonym| {
            let [domain, label] = [domain, &policy.label].map(JsValue::from);
            let index =
                chosen
                    .as_ref()?
                    .call3(&JsValue::NULL, &domain, &label, &policy.uses.into());
            index
                .ok()?
                .as_f64()
                .and_then(second)
                .and_then(|i| i.try_into().ok())
        };
        let inputs = Inputs {
            holder_secrets: &wallet.secrets,
            snapshots: &wallet.snapshots,
            min_registry,
            allow_conditions: option(PresentOptions::allow_conditions) == Some(JsValue::TRUE),
            choose_use: (named && chosen.is_some()).then_some(&choose),
            ..Inputs::default()
        };
        self.0
            .present_pq(origin, &wallet.credentials, &inputs, slot, |_| {
                Some(selection.iter().map(|&i| i as usize).collect())
            })
            .map_err(thrown)
    }
}

/// Resource report of a verifier's template as JSON. `firstFailure` names the
/// first bound that the request exceeds.
#[wasm_bindgen(js_name = explainTemplate)]
pub fn explain_template(template: &str) -> JsResult<String> {
    let mut request = wire::decode_template(template).map_err(thrown)?;
    // Admission requires a nonzero challenge. Only its fixed width affects
    // sizing. This preview stays local and create_pq draws its own challenge.
    request.challenge = [1; 32];
    Ok(wire::report(&request.explain()))
}

/// The exact trust-list bytes for `trustList.content` and for both parties.
#[wasm_bindgen(js_name = pinIssuers)]
pub fn pin_issuers(url: String, issuers: &str) -> JsResult<Vec<u8>> {
    wire::decode_issuers(issuers)
        .and_then(|issuers| TrustList::pin(url, &issuers))
        .map(|list| list.content)
        .map_err(thrown)
}

/// Digest that `checks.status.accepted` lists for a decoded status list.
#[wasm_bindgen(js_name = statusSnapshotDigest)]
pub fn status_snapshot_digest(
    url: &str,
    purposes: Vec<String>,
    list: &[u8],
    bits: u32,
) -> JsResult<String> {
    snapshot(url, &purposes, list, bits)
        .map(|s| wire::mb(&s.digest()))
        .map_err(thrown)
}

/// The holder commitment that an issuer puts into the credential. It is a
/// stable identifier: give each issuer the commitment of its own seed.
#[wasm_bindgen(js_name = holderMultikey)]
pub fn holder_multikey(seed: Vec<u8>) -> JsResult<String> {
    holder_secret(seed)
        .map(|s| registry::holder_multikey(&s))
        .map_err(thrown)
}

/// Drop every compiled query shape and the prover's tables. The time of a later answer can otherwise
/// show that this holder handled the same query before.
#[wasm_bindgen(js_name = forgetKeys)]
pub fn forget_keys() {
    pq::forget_keys();
}
