use std::{
    collections::VecDeque,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Weak,
    },
};

use tokio::time::sleep;

use super::*;

const ID: &str = "fake-kms";
const LIFETIME: Duration = Duration::from_secs(1_000);

fn context() -> KeyContext {
    KeyContext {
        pod: "https://pods.example/alice/".to_owned(),
        scheme: "solid".to_owned(),
    }
}

fn record(kek_id: &str) -> WrappedKey {
    WrappedKey {
        provider_id: ID.to_owned(),
        kek_id: kek_id.to_owned(),
        bytes: vec![1],
    }
}

/// A provider that names its grant's number in every answer.
struct Granted {
    id: &'static str,
    number: u8,
}

#[async_trait]
impl KeyProvider for Granted {
    fn id(&self) -> &str {
        self.id
    }

    async fn generate_data_key(&self, context: &KeyContext) -> Result<(SecretKey, WrappedKey)> {
        assert_eq!(context.pod, "https://pods.example/alice/");
        Ok((SecretKey::from_bytes([self.number; 32]), record("active")))
    }

    async fn unwrap(&self, wrapped: &WrappedKey, context: &KeyContext) -> Result<SecretKey> {
        assert_eq!(context.scheme, "solid");
        self.check_kek(wrapped)?;
        Ok(SecretKey::from_bytes([self.number; 32]))
    }

    fn check_kek(&self, wrapped: &WrappedKey) -> Result<()> {
        if wrapped.kek_id == "active" || wrapped.kek_id == "previous" {
            Ok(())
        } else {
            Err(Error::WrongKek)
        }
    }

    async fn rewrap(&self, wrapped: &WrappedKey, _: &KeyContext) -> Result<WrappedKey> {
        self.check_kek(wrapped)?;
        Ok(record("active"))
    }
}

/// What the scripted service answers, and what it was asked.
#[derive(Default)]
struct Service {
    /// The failures of the next attempts, in order. `None` grants.
    script: Mutex<VecDeque<Option<Error>>>,
    /// When each attempt arrived.
    attempts: Mutex<Vec<Instant>>,
    /// The most attempts that were ever in progress together.
    in_progress: AtomicUsize,
    together: AtomicUsize,
    /// How long each attempt takes.
    latency: Mutex<Duration>,
    granted: Mutex<Vec<Weak<Granted>>>,
}

impl Service {
    fn then(&self, answers: impl IntoIterator<Item = Option<Error>>) {
        self.script.lock().unwrap().extend(answers);
    }

    fn attempts(&self) -> usize {
        self.attempts.lock().unwrap().len()
    }

    /// Whether anything still holds the provider of this grant, counted from 1.
    fn holds(&self, number: usize) -> bool {
        self.granted.lock().unwrap()[number - 1].strong_count() > 0
    }
}

struct Release {
    service: Arc<Service>,
    lifetime: Duration,
    provider_id: &'static str,
}

fn release(service: &Arc<Service>) -> Release {
    Release {
        service: service.clone(),
        lifetime: LIFETIME,
        provider_id: ID,
    }
}

#[async_trait]
impl AttestedRelease for Release {
    type Provider = Granted;

    fn id(&self) -> &str {
        ID
    }

    async fn establish(&self) -> Result<Grant<Granted>> {
        let service = &self.service;
        service.attempts.lock().unwrap().push(Instant::now());
        let together = service.in_progress.fetch_add(1, Ordering::SeqCst) + 1;
        service.together.fetch_max(together, Ordering::SeqCst);
        let latency = *service.latency.lock().unwrap();
        sleep(latency).await;
        service.in_progress.fetch_sub(1, Ordering::SeqCst);
        if let Some(Some(error)) = service.script.lock().unwrap().pop_front() {
            return Err(error);
        }
        let mut granted = service.granted.lock().unwrap();
        let provider = Arc::new(Granted {
            id: self.provider_id,
            number: granted.len() as u8 + 1,
        });
        granted.push(Arc::downgrade(&provider));
        Ok(Grant {
            provider,
            lifetime: self.lifetime,
        })
    }
}

/// The number of the grant that serves a call now.
async fn served_by(provider: &impl KeyProvider) -> Result<u8> {
    let key = provider.unwrap(&record("active"), &context()).await?;
    Ok(key.as_bytes()[0])
}

#[tokio::test(start_paused = true)]
async fn every_call_reaches_the_granted_provider() {
    let service = Arc::new(Service::default());
    let provider: Arc<dyn KeyProvider> = Arc::new(
        AttestedKeyProvider::connect(release(&service))
            .await
            .unwrap(),
    );
    assert_eq!(provider.id(), ID);
    assert_eq!(provider.check_kek(&record("previous")), Ok(()));
    assert_eq!(provider.check_kek(&record("other")), Err(Error::WrongKek));
    let (key, wrapped) = provider.generate_data_key(&context()).await.unwrap();
    assert_eq!(key.as_bytes(), &[1; 32]);
    assert_eq!(wrapped, record("active"));
    assert_eq!(served_by(&provider).await, Ok(1));
    assert_eq!(
        provider.rewrap(&record("previous"), &context()).await,
        Ok(record("active"))
    );
    assert_eq!(service.attempts(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_refused_first_grant_stops_the_connection() {
    for error in [Error::ReleaseDenied, Error::AttestationUnavailable] {
        let service = Arc::new(Service::default());
        service.then([Some(error)]);
        let refused = AttestedKeyProvider::connect(release(&service)).await;
        assert_eq!(refused.unwrap_err(), error);
        sleep(LIFETIME).await;
        assert_eq!(service.attempts(), 1, "nothing goes on in the background");
    }
}

#[tokio::test(start_paused = true)]
async fn a_grant_is_replaced_after_about_four_fifths_of_its_lifetime() {
    let service = Arc::new(Service::default());
    let provider = AttestedKeyProvider::connect(release(&service))
        .await
        .unwrap();
    sleep(LIFETIME * 74 / 100).await;
    assert_eq!((service.attempts(), served_by(&provider).await), (1, Ok(1)));
    sleep(LIFETIME * 12 / 100).await;
    assert_eq!((service.attempts(), served_by(&provider).await), (2, Ok(2)));
    assert!(!service.holds(1), "the replaced grant is dropped");
    // Nobody called in between, and the third grant is there all the same.
    sleep(LIFETIME * 86 / 100).await;
    assert_eq!((service.attempts(), served_by(&provider).await), (3, Ok(3)));
}

#[tokio::test(start_paused = true)]
async fn calls_keep_the_current_grant_during_one_slow_renewal() {
    let service = Arc::new(Service::default());
    let provider = Arc::new(
        AttestedKeyProvider::connect(release(&service))
            .await
            .unwrap(),
    );
    *service.latency.lock().unwrap() = Duration::from_secs(20);
    while service.attempts() == 1 {
        sleep(Duration::from_secs(1)).await;
    }
    let before = Instant::now();
    let calls: Vec<_> = (0..64)
        .map(|_| {
            let provider = provider.clone();
            tokio::spawn(async move { served_by(&provider).await })
        })
        .collect();
    for call in calls {
        assert_eq!(call.await.unwrap(), Ok(1));
    }
    assert_eq!(Instant::now(), before, "no call waits for the renewal");
    sleep(Duration::from_secs(21)).await;
    assert_eq!(served_by(&*provider).await, Ok(2));
    assert_eq!(service.attempts(), 2);
    assert_eq!(service.together.load(Ordering::SeqCst), 1);
}

#[tokio::test(start_paused = true)]
async fn an_ended_grant_fails_closed_until_a_renewal_succeeds() {
    let service = Arc::new(Service::default());
    let provider = AttestedKeyProvider::connect(release(&service))
        .await
        .unwrap();
    service.then(vec![Some(Error::AttestationUnavailable); 1_000]);
    sleep(LIFETIME - Duration::from_millis(1)).await;
    assert!(service.attempts() > 1, "renewals were tried");
    assert_eq!(served_by(&provider).await, Ok(1), "still inside the grant");
    sleep(Duration::from_millis(1)).await;
    let ended = Error::AttestationUnavailable;
    let old = record("active");
    assert_eq!(served_by(&provider).await, Err(ended));
    assert_eq!(provider.check_kek(&old), Err(ended));
    assert_eq!(provider.rewrap(&old, &context()).await, Err(ended));
    let refused = provider.generate_data_key(&context()).await;
    assert_eq!(refused.unwrap_err(), ended);
    tokio::task::yield_now().await;
    assert!(!service.holds(1), "the ended grant is dropped");

    // A burst of calls asks the service nothing.
    let attempts = service.attempts();
    for _ in 0..1_000 {
        assert_eq!(served_by(&provider).await, Err(ended));
    }
    assert_eq!(service.attempts(), attempts);

    service.script.lock().unwrap().clear();
    sleep(LONGEST_RETRY).await;
    assert_eq!(served_by(&provider).await, Ok(2));
}

#[tokio::test(start_paused = true)]
async fn failed_renewals_slow_down_and_a_denial_is_asked_about_least() {
    for (error, first_wait) in [
        (Error::AttestationUnavailable, FIRST_RETRY),
        (Error::ReleaseDenied, LONGEST_RETRY),
    ] {
        let service = Arc::new(Service::default());
        let provider = AttestedKeyProvider::connect(release(&service))
            .await
            .unwrap();
        service.then(vec![Some(error); 1_000]);
        sleep(LIFETIME * 2).await;
        assert_eq!(served_by(&provider).await, Err(error));
        let attempts = service.attempts.lock().unwrap().clone();
        // The first attempt is the connection, the second the first renewal.
        let waits: Vec<_> = attempts[1..].windows(2).map(|w| w[1] - w[0]).collect();
        let mut longest = first_wait;
        for wait in &waits {
            // A millisecond of slack, because that is how precise the timer is.
            assert!(*wait >= longest / 2, "{wait:?} after {error:?}");
            assert!(*wait <= longest + Duration::from_millis(1), "{wait:?}");
            longest = (longest * 2).min(LONGEST_RETRY);
        }
        assert!(waits.len() > 10, "it keeps trying");
    }
}

#[tokio::test(start_paused = true)]
async fn the_configured_maximum_ends_a_longer_grant() {
    let service = Arc::new(Service::default());
    let options = AttestedOptions {
        max_lifetime: Duration::from_secs(100),
        ..AttestedOptions::default()
    };
    let provider = AttestedKeyProvider::connect_with(release(&service), options)
        .await
        .unwrap();
    service.then(vec![Some(Error::ReleaseDenied); 100]);
    sleep(Duration::from_secs(99)).await;
    assert_eq!(served_by(&provider).await, Ok(1));
    sleep(Duration::from_secs(1)).await;
    assert_eq!(served_by(&provider).await, Err(Error::ReleaseDenied));
}

#[tokio::test(start_paused = true)]
async fn a_lifetime_counts_from_the_request() {
    let service = Arc::new(Service::default());
    let slow = Duration::from_secs(20);
    *service.latency.lock().unwrap() = slow;
    let mut brief = release(&service);
    brief.lifetime = slow + Duration::from_secs(5);
    let provider = AttestedKeyProvider::connect(brief).await.unwrap();
    service.then(vec![Some(Error::AttestationUnavailable); 100]);
    sleep(Duration::from_secs(4)).await;
    assert_eq!(served_by(&provider).await, Ok(1));
    sleep(Duration::from_secs(1)).await;
    assert!(served_by(&provider).await.is_err());

    let mut ended = release(&service);
    ended.lifetime = slow;
    service.script.lock().unwrap().clear();
    let refused = AttestedKeyProvider::connect(ended).await;
    assert_eq!(refused.unwrap_err(), Error::AttestationUnavailable);
}

#[tokio::test(start_paused = true)]
async fn a_service_that_never_answers_counts_as_unavailable() {
    let service = Arc::new(Service::default());
    *service.latency.lock().unwrap() = Duration::from_secs(1_000_000);
    let started = Instant::now();
    let refused = AttestedKeyProvider::connect(release(&service)).await;
    assert_eq!(refused.unwrap_err(), Error::AttestationUnavailable);
    assert!(started.elapsed() <= Duration::from_secs(31));
}

#[tokio::test(start_paused = true)]
async fn a_grant_for_another_provider_is_refused() {
    let service = Arc::new(Service::default());
    let mut other = release(&service);
    other.provider_id = "local";
    let refused = AttestedKeyProvider::connect(other).await;
    assert_eq!(refused.unwrap_err(), Error::WrongProvider);
}

#[tokio::test(start_paused = true)]
async fn a_dropped_provider_stops_renewing_and_holds_nothing() {
    let service = Arc::new(Service::default());
    let provider = AttestedKeyProvider::connect(release(&service))
        .await
        .unwrap();
    assert!(service.holds(1));
    let shown = format!("{provider:?}");
    assert_eq!(shown, "AttestedKeyProvider([REDACTED])");
    drop(provider);
    sleep(LIFETIME * 2).await;
    assert_eq!(service.attempts(), 1);
    assert!(!service.holds(1));
}

#[test]
fn evidence_is_redacted_and_every_request_has_its_own_nonce() {
    let evidence = Evidence::new(b"bearer token".to_vec());
    assert_eq!(evidence.as_bytes(), b"bearer token");
    assert_eq!(format!("{evidence:?}"), "Evidence([REDACTED])");
    let first = EvidenceRequest::new().unwrap();
    let second = EvidenceRequest::new().unwrap();
    assert_ne!(first.nonce, second.nonce);
    assert_eq!((first.public_key, first.audience), (None, None));
}

/// Servers that were started together, or refused together, don't come back together.
#[tokio::test(start_paused = true)]
async fn renewals_and_retries_are_spread() {
    let spread = |share: &dyn Fn() -> f64, from: f64, to: f64| {
        let shares: Vec<f64> = (0..200).map(|_| share()).collect();
        let slack = (to - from) / 100.0;
        for share in &shares {
            assert!((from - slack..=to + slack).contains(share), "{share}");
        }
        let edge = (to - from) / 5.0;
        assert!(shares.iter().any(|share| *share < from + edge));
        assert!(shares.iter().any(|share| *share > to - edge));
    };
    let mut renewals = Vec::new();
    let release = release(&Arc::new(Service::default()));
    for _ in 0..200 {
        let started = Instant::now();
        let (_, renew_at) = establish(&release, &AttestedOptions::default())
            .await
            .unwrap();
        renewals.push((renew_at - started).as_secs_f64() / LIFETIME.as_secs_f64());
    }
    let renewals = std::cell::RefCell::new(renewals.into_iter());
    spread(&|| renewals.borrow_mut().next().unwrap(), 0.75, 0.85);
    for (error, failures, longest) in [
        (Error::AttestationUnavailable, 1, FIRST_RETRY),
        (Error::AttestationUnavailable, 4, FIRST_RETRY * 8),
        (Error::AttestationUnavailable, 100, LONGEST_RETRY),
        (Error::ReleaseDenied, 1, LONGEST_RETRY),
    ] {
        let share = || retry_delay(error, failures).as_secs_f64() / longest.as_secs_f64();
        spread(&share, 0.5, 1.0);
    }
}

#[tokio::test(start_paused = true)]
async fn a_very_short_grant_is_renewed_once_a_second() {
    let service = Arc::new(Service::default());
    let mut release = release(&service);
    release.lifetime = Duration::from_millis(20);
    let _provider = AttestedKeyProvider::connect(release).await.unwrap();
    sleep(FIRST_RETRY * 10 + FIRST_RETRY / 2).await;
    // The connection, the renewal right after it, and one in each second.
    assert_eq!(service.attempts(), 12);
}
