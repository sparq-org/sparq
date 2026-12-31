//! Offline contract tests. The fake vault performs the REAL wrapping algorithms,
//! RSA-OAEP-256 and AES-256 key wrap, so what each one does and does not
//! authenticate shows up here as it would in a vault.

use std::sync::{Arc, Mutex, OnceLock};

use aws_lc_rs::{
    key_wrap::{AesKek, KeyWrap, AES_256},
    rsa::{
        KeySize, OaepPrivateDecryptingKey, OaepPublicEncryptingKey, PrivateDecryptingKey,
        OAEP_SHA256_MGF1SHA256,
    },
};

use super::*;
use crate::http::{tests::Script, HttpResponse};

const VAULT: &str = "https://sparq-lws.vault.azure.net";
const KEY_URL: &str = "https://sparq-lws.vault.azure.net/keys/blob-kek";
const VERSION: &str = "7b9f1c0e1f4b4a6d8e2c5f30a1b2c3d4";
const FIXED_TIME: u64 = 1_765_843_200;
const KEK: [u8; 32] = [0xa5; 32];

fn rsa_key() -> &'static PrivateDecryptingKey {
    static KEY: OnceLock<PrivateDecryptingKey> = OnceLock::new();
    KEY.get_or_init(|| PrivateDecryptingKey::generate(KeySize::Rsa2048).unwrap())
}

/// RSA-OAEP-256 with the vault key's public half only.
fn rsa_wrap(block: &[u8]) -> Vec<u8> {
    let key = OaepPublicEncryptingKey::new(rsa_key().public_key()).unwrap();
    let mut out = vec![0; key.ciphertext_size()];
    key.encrypt(&OAEP_SHA256_MGF1SHA256, block, &mut out, None)
        .unwrap()
        .to_vec()
}

fn aes_wrap(kek: &[u8; 32], block: &[u8]) -> Vec<u8> {
    let mut out = vec![0; block.len() + 8];
    AesKek::new(&AES_256, kek)
        .unwrap()
        .wrap(block, &mut out)
        .unwrap()
        .to_vec()
}

fn unwrap_block(algorithm: &str, wrapped: &[u8]) -> Option<Vec<u8>> {
    match algorithm {
        "RSA-OAEP-256" => {
            let key = OaepPrivateDecryptingKey::new(rsa_key().clone()).unwrap();
            let mut out = vec![0; key.min_output_size()];
            key.decrypt(&OAEP_SHA256_MGF1SHA256, wrapped, &mut out, None)
                .ok()
                .map(|block| block.to_vec())
        }
        "A256KW" => {
            let mut out = vec![0; wrapped.len()];
            AesKek::new(&AES_256, &KEK)
                .unwrap()
                .unwrap(wrapped, &mut out)
                .ok()
                .map(|block| block.to_vec())
        }
        other => panic!("unexpected algorithm {}", other),
    }
}

struct FakeVault {
    requests: Mutex<Vec<HttpRequest>>,
    kid: String,
}

impl FakeVault {
    fn new() -> Self {
        Self::answering(format!("{}/{}", KEY_URL, VERSION))
    }

    fn answering(kid: String) -> Self {
        Self {
            requests: Mutex::new(Vec::new()),
            kid,
        }
    }

    fn requests(&self) -> Vec<HttpRequest> {
        self.requests.lock().unwrap().clone()
    }
}

#[async_trait]
impl HttpTransport for FakeVault {
    async fn send(&self, request: HttpRequest) -> Result<HttpResponse> {
        let url = request.url.clone();
        let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap();
        self.requests.lock().unwrap().push(request);
        let algorithm = body["alg"].as_str().unwrap();
        let value = BASE64URL.decode(body["value"].as_str().unwrap()).unwrap();
        let answer = if url.contains("/wrapkey") {
            Some(match algorithm {
                "RSA-OAEP-256" => rsa_wrap(&value),
                _ => aes_wrap(&KEK, &value),
            })
        } else {
            assert!(
                url.starts_with(&format!("{}/unwrapkey", self.kid)),
                "{}",
                url
            );
            unwrap_block(algorithm, &value)
        };
        Ok(match answer {
            Some(value) => HttpResponse {
                status: 200,
                body: serde_json::to_vec(&serde_json::json!({
                    "kid": self.kid,
                    "value": BASE64URL.encode(&value),
                }))
                .unwrap()
                .into(),
            },
            // Key Vault answers 400 when the block cannot be unwrapped.
            None => HttpResponse {
                status: 400,
                body: br#"{"error":{"code":"BadParameter"}}"#.to_vec().into(),
            },
        })
    }
}

struct FakeIdentity;

#[async_trait]
impl HttpTransport for FakeIdentity {
    async fn send(&self, _request: HttpRequest) -> Result<HttpResponse> {
        Ok(HttpResponse {
            status: 200,
            body: serde_json::to_vec(&serde_json::json!({
                "access_token": "identity-access-token",
                "expires_on": "4102444800",
            }))
            .unwrap()
            .into(),
        })
    }
}

struct Unreachable;

#[async_trait]
impl HttpTransport for Unreachable {
    async fn send(&self, request: HttpRequest) -> Result<HttpResponse> {
        panic!("unexpected request to {}", request.url);
    }
}

fn context(pod: &str) -> KeyContext {
    KeyContext {
        pod: pod.to_owned(),
        scheme: "solid".to_owned(),
    }
}

fn provider(vault: Arc<FakeVault>, algorithm: WrapAlgorithm) -> AzureKeyVaultKeyProvider {
    AzureKeyVaultKeyProvider::with_transports(
        AzureKeyVaultOptions::new(KEY_URL, algorithm),
        AzureIdentitySource::InstanceMetadata,
        Box::new(vault),
        Box::new(FakeIdentity),
    )
    .unwrap()
    .with_fixed_time(FIXED_TIME)
}

#[tokio::test]
async fn wrap_and_unwrap_round_trip() {
    for algorithm in [WrapAlgorithm::RsaOaep256, WrapAlgorithm::A256Kw] {
        let vault = Arc::new(FakeVault::new());
        let provider = provider(vault.clone(), algorithm);
        let context = context("https://pods.example/alice/");
        let (secret, wrapped) = provider.generate_data_key(&context).await.unwrap();
        assert_eq!(wrapped.provider_id, "azure-kv");
        assert_eq!(provider.id(), "azure-kv");
        assert_eq!(wrapped.kek_id, format!("{}/{}", KEY_URL, VERSION));
        let restored = WrappedKey::from_bytes(&wrapped.to_bytes().unwrap()).unwrap();
        assert_eq!(
            provider
                .unwrap(&restored, &context)
                .await
                .unwrap()
                .as_bytes(),
            secret.as_bytes()
        );
    }
}

#[tokio::test]
async fn wrap_request_shape() {
    let vault = Arc::new(FakeVault::new());
    let provider = provider(vault.clone(), WrapAlgorithm::RsaOaep256);
    let (_, wrapped) = provider
        .generate_data_key(&context("https://pods.example/alice/"))
        .await
        .unwrap();
    provider
        .unwrap(&wrapped, &context("https://pods.example/alice/"))
        .await
        .unwrap();
    let requests = vault.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].method, "POST");
    assert_eq!(
        requests[0].url,
        format!("{}/wrapkey?api-version=7.4", KEY_URL)
    );
    assert_eq!(
        requests[0].header("authorization"),
        Some("Bearer identity-access-token")
    );
    assert_eq!(requests[0].header("content-type"), Some("application/json"));
    let body: serde_json::Value = serde_json::from_slice(&requests[0].body).unwrap();
    assert_eq!(body["alg"], "RSA-OAEP-256");
    // The wrapped block is the pod commitment followed by the 32-byte data key,
    // sent as unpadded base64url exactly as the data plane requires.
    let value = BASE64URL.decode(body["value"].as_str().unwrap()).unwrap();
    assert_eq!(value.len(), 64);
    assert_eq!(
        &value[..32],
        &commitment(&context("https://pods.example/alice/")).unwrap()[..]
    );
    assert!(!body["value"].as_str().unwrap().contains('='));
    assert_eq!(
        requests[1].url,
        format!("{}/{}/unwrapkey?api-version=7.4", KEY_URL, VERSION)
    );
    let body: serde_json::Value = serde_json::from_slice(&requests[1].body).unwrap();
    assert_eq!(body["alg"], "RSA-OAEP-256");
}

#[tokio::test]
async fn another_pods_context_fails_closed_after_the_vault_call() {
    let vault = Arc::new(FakeVault::new());
    let provider = provider(vault.clone(), WrapAlgorithm::A256Kw);
    let (_, wrapped) = provider
        .generate_data_key(&context("https://pods.example/alice/"))
        .await
        .unwrap();
    assert_eq!(
        provider
            .unwrap(&wrapped, &context("https://pods.example/bob/"))
            .await
            .unwrap_err(),
        Error::AuthenticationFailed
    );
    // The vault was asked, and the provider — not the vault — refused the answer.
    assert_eq!(vault.requests().len(), 2);
    let other = KeyContext {
        pod: "https://pods.example/alice/".to_owned(),
        scheme: "lws".to_owned(),
    };
    assert_eq!(
        provider.unwrap(&wrapped, &other).await.unwrap_err(),
        Error::AuthenticationFailed
    );
}

#[tokio::test]
async fn tampered_wrapped_key_fails_closed() {
    let vault = Arc::new(FakeVault::new());
    let context = context("https://pods.example/alice/");
    for algorithm in [WrapAlgorithm::RsaOaep256, WrapAlgorithm::A256Kw] {
        let provider = provider(vault.clone(), algorithm);
        let (_, wrapped) = provider.generate_data_key(&context).await.unwrap();
        let ciphertext_start = 4 + algorithm.as_str().len() + 4;
        for index in [ciphertext_start, wrapped.bytes.len() - 1] {
            let mut tampered = wrapped.clone();
            tampered.bytes[index] ^= 1;
            assert_eq!(
                provider.unwrap(&tampered, &context).await.unwrap_err(),
                Error::AuthenticationFailed
            );
        }
    }
}

fn record(algorithm: WrapAlgorithm, ciphertext: &[u8]) -> WrappedKey {
    let mut bytes = Vec::new();
    wire::push_field(&mut bytes, algorithm.as_str().as_bytes()).unwrap();
    wire::push_field(&mut bytes, ciphertext).unwrap();
    WrappedKey {
        provider_id: PROVIDER_ID.to_owned(),
        kek_id: format!("{}/{}", KEY_URL, VERSION),
        bytes,
    }
}

/// Pins the documented limit of the default algorithm. The commitment is public and
/// RSA-OAEP encryption needs only the public key, so a wrapped key built without the
/// vault unwraps. `A256KW` refuses one made without the key-encryption key. If the
/// first half of this test ever fails, the threat-model text needs changing too.
#[tokio::test]
async fn only_a256kw_authenticates_who_wrapped_a_key() {
    let alice = context("https://pods.example/alice/");
    let mut block = commitment(&alice).unwrap().to_vec();
    block.extend_from_slice(&[0x42; 32]);
    let vault = Arc::new(FakeVault::new());

    let forged = record(WrapAlgorithm::RsaOaep256, &rsa_wrap(&block));
    let accepted = provider(vault.clone(), WrapAlgorithm::RsaOaep256)
        .unwrap(&forged, &alice)
        .await
        .unwrap();
    assert_eq!(accepted.as_bytes(), &[0x42; 32]);

    let forged = record(WrapAlgorithm::A256Kw, &aes_wrap(&[0x42; 32], &block));
    assert_eq!(
        provider(vault, WrapAlgorithm::A256Kw)
            .unwrap(&forged, &alice)
            .await
            .unwrap_err(),
        Error::AuthenticationFailed
    );
}

/// The stored id becomes a request path, so nothing but one version segment may
/// follow the pinned key, whether it comes from a record or from the vault.
#[tokio::test]
async fn a_key_id_that_could_reach_another_key_is_refused() {
    let alice = context("https://pods.example/alice/");
    let offline = AzureKeyVaultKeyProvider::with_transports(
        AzureKeyVaultOptions::new(KEY_URL, WrapAlgorithm::A256Kw),
        AzureIdentitySource::InstanceMetadata,
        Box::new(Unreachable),
        Box::new(Unreachable),
    )
    .unwrap();
    for suffix in [
        "",
        "..",
        "../attacker-kek/v9",
        "%2e%2e/attacker-kek/v9",
        "%2e%2e",
        "v1/",
        "v1/decrypt",
        "v1/decrypt?x=",
        "v1?x=",
        "v1#x",
        "v1\\x",
        "v-1",
        " v1",
    ] {
        let kid = format!("{}/{}", KEY_URL, suffix);
        let mut stored = record(WrapAlgorithm::A256Kw, &[0; 72]);
        stored.kek_id.clone_from(&kid);
        assert_eq!(
            offline.unwrap(&stored, &alice).await.unwrap_err(),
            Error::WrongKek,
            "stored {}",
            kid
        );
        let vault = Arc::new(FakeVault::answering(kid.clone()));
        assert_eq!(
            provider(vault, WrapAlgorithm::A256Kw)
                .generate_data_key(&alice)
                .await
                .unwrap_err(),
            Error::WrongKek,
            "answered {}",
            kid
        );
    }
}

fn scripted(service: Arc<Script>, metadata: Arc<Script>) -> AzureKeyVaultKeyProvider {
    AzureKeyVaultKeyProvider::with_transports(
        AzureKeyVaultOptions::new(KEY_URL, WrapAlgorithm::A256Kw),
        AzureIdentitySource::InstanceMetadata,
        Box::new(service),
        Box::new(metadata),
    )
    .unwrap()
    .with_fixed_time(FIXED_TIME)
}

const TOKEN: (u16, &str) = (200, r#"{"access_token":"t","expires_on":"4102444800"}"#);

/// A token is used again while it lasts more than five minutes longer. One whose end
/// can't be read is asked for again.
#[tokio::test]
async fn a_token_is_kept_until_shortly_before_it_expires() {
    for (answer, fetches) in [
        (r#"{"access_token":"t","expires_on":"1765843500"}"#, 2),
        (r#"{"access_token":"t","expires_on":"1765843501"}"#, 1),
        (r#"{"access_token":"t","expires_on":1765843501}"#, 1),
        (r#"{"access_token":"t","expires_on":"tomorrow"}"#, 2),
        (r#"{"access_token":"t"}"#, 2),
    ] {
        let identity = Script::new(&[(200, answer)]);
        let provider = scripted(Script::new(&[(400, "")]), identity.clone());
        let alice = context("https://pods.example/alice/");
        let stored = record(WrapAlgorithm::A256Kw, &[0; 72]);
        for _ in 0..2 {
            let refused = provider.unwrap(&stored, &alice).await;
            assert_eq!(refused.unwrap_err(), Error::AuthenticationFailed);
        }
        assert_eq!(identity.calls(), fetches, "{answer}");
    }
}

/// Without a time fixed by a test, tokens are held against the clock of the system.
#[test]
fn the_time_is_the_systems() {
    let mut provider = scripted(Script::new(&[TOKEN]), Script::new(&[TOKEN]));
    assert_eq!(provider.now().unwrap(), FIXED_TIME);
    provider.clock = None;
    let system = || {
        let since = SystemTime::now().duration_since(UNIX_EPOCH);
        since.unwrap().as_secs()
    };
    let before = system();
    let now = provider.now().unwrap();
    assert!((before..=system()).contains(&now), "{now}");
}

/// Only an `unwrapkey` 400 says that a block does not authenticate. Throttling and
/// server errors are tried again; an identity, policy or key answer is not.
#[tokio::test(start_paused = true)]
async fn service_refusals_are_classified_and_only_transient_ones_repeated() {
    let alice = context("https://pods.example/alice/");
    let stored = record(WrapAlgorithm::A256Kw, &[0; 72]);
    for (status, unwrap_error, calls) in [
        (400, Error::AuthenticationFailed, 1),
        (401, Error::ProviderUnavailable, 1),
        (403, Error::ProviderUnavailable, 1),
        (404, Error::ProviderUnavailable, 1),
        (429, Error::ProviderUnavailable, 4),
        (503, Error::ProviderUnavailable, 4),
    ] {
        let service = Script::new(&[(status, "")]);
        let provider = scripted(service.clone(), Script::new(&[TOKEN]));
        assert_eq!(
            provider.generate_data_key(&alice).await.unwrap_err(),
            Error::ProviderUnavailable
        );
        assert_eq!(service.calls(), calls, "wrapkey {}", status);
        assert_eq!(
            provider.unwrap(&stored, &alice).await.unwrap_err(),
            unwrap_error
        );
        assert_eq!(service.calls(), 2 * calls, "unwrapkey {}", status);
    }
    // A refused token request is final, and the vault is never asked.
    let (service, metadata) = (Script::new(&[(500, "")]), Script::new(&[(400, "")]));
    let provider = scripted(service.clone(), metadata.clone());
    assert_eq!(
        provider.unwrap(&stored, &alice).await.unwrap_err(),
        Error::CredentialsUnavailable
    );
    assert_eq!((service.calls(), metadata.calls()), (0, 1));
}

/// The identity endpoint can refuse connections while a container starts.
#[tokio::test(start_paused = true)]
async fn a_lost_connection_to_the_identity_endpoint_is_retried() {
    let alice = context("https://pods.example/alice/");
    let lost = || Err(Error::ProviderUnavailable);
    let metadata = Script::slow(vec![lost(), Ok(TOKEN)], Duration::ZERO);
    let provider = AzureKeyVaultKeyProvider::with_transports(
        AzureKeyVaultOptions::new(KEY_URL, WrapAlgorithm::A256Kw),
        AzureIdentitySource::InstanceMetadata,
        Box::new(FakeVault::new()),
        Box::new(metadata.clone()),
    )
    .unwrap()
    .with_fixed_time(FIXED_TIME);
    provider.generate_data_key(&alice).await.unwrap();
    assert_eq!(metadata.calls(), 2);

    let service = Script::new(&[(500, "")]);
    let metadata = Script::slow(vec![lost()], Duration::ZERO);
    let provider = scripted(service.clone(), metadata.clone());
    assert_eq!(
        provider.generate_data_key(&alice).await.unwrap_err(),
        Error::CredentialsUnavailable
    );
    assert_eq!((service.calls(), metadata.calls()), (0, 4));
}

/// The instance metadata service answers 404 or 410 while it is updated. From another
/// identity endpoint they are final.
#[tokio::test(start_paused = true)]
async fn an_instance_metadata_service_that_is_updated_is_asked_again() {
    let alice = context("https://pods.example/alice/");
    let app_service = AzureIdentitySource::AppService {
        endpoint: "http://localhost:4141/msi/token".to_owned(),
        header: "header".to_owned(),
    };
    for (source, status, calls) in [
        (AzureIdentitySource::InstanceMetadata, 404, 2),
        (AzureIdentitySource::InstanceMetadata, 410, 2),
        (AzureIdentitySource::InstanceMetadata, 403, 1),
        (app_service.clone(), 404, 1),
        (app_service, 410, 1),
    ] {
        let metadata = Script::new(&[(status, ""), TOKEN]);
        let provider = AzureKeyVaultKeyProvider::with_transports(
            AzureKeyVaultOptions::new(KEY_URL, WrapAlgorithm::A256Kw),
            source,
            Box::new(FakeVault::new()),
            Box::new(metadata.clone()),
        )
        .unwrap()
        .with_fixed_time(FIXED_TIME);
        let answer = provider.generate_data_key(&alice).await;
        assert_eq!(answer.is_ok(), calls == 2, "{}", status);
        assert_eq!(metadata.calls(), calls, "{}", status);
    }
}

/// One throttled, failed or lost answer must not fail a key operation, and so a boot.
#[tokio::test(start_paused = true)]
async fn a_transient_service_failure_is_retried() {
    /// Fails the first request, then hands every later one to a working vault.
    struct FailsOnce(Arc<Script>, FakeVault);

    #[async_trait]
    impl HttpTransport for FailsOnce {
        async fn send(&self, request: HttpRequest) -> Result<HttpResponse> {
            match self.0.calls() {
                0 => self.0.send(request).await,
                _ => self.1.send(request).await,
            }
        }
    }

    let alice = context("https://pods.example/alice/");
    for first in [
        Ok((429, "")),
        Ok((503, "")),
        Err(Error::ProviderUnavailable),
    ] {
        let failure = Script::slow(vec![first], Duration::ZERO);
        let metadata = Script::new(&[(429, ""), TOKEN]);
        let provider = AzureKeyVaultKeyProvider::with_transports(
            AzureKeyVaultOptions::new(KEY_URL, WrapAlgorithm::A256Kw),
            AzureIdentitySource::InstanceMetadata,
            Box::new(FailsOnce(failure.clone(), FakeVault::new())),
            Box::new(metadata.clone()),
        )
        .unwrap()
        .with_fixed_time(FIXED_TIME);
        let (secret, wrapped) = provider.generate_data_key(&alice).await.unwrap();
        assert_eq!((failure.calls(), metadata.calls()), (1, 2));
        assert_eq!(
            provider.unwrap(&wrapped, &alice).await.unwrap().as_bytes(),
            secret.as_bytes()
        );
    }
}

#[tokio::test]
async fn a_record_naming_another_key_or_algorithm_is_refused() {
    let vault = Arc::new(FakeVault::new());
    let provider = provider(vault.clone(), WrapAlgorithm::RsaOaep256);
    let context = context("https://pods.example/alice/");
    let (_, wrapped) = provider.generate_data_key(&context).await.unwrap();

    let elsewhere = AzureKeyVaultKeyProvider::with_transports(
        AzureKeyVaultOptions::new(
            "https://sparq-lws.vault.azure.net/keys/other-kek",
            WrapAlgorithm::RsaOaep256,
        ),
        AzureIdentitySource::InstanceMetadata,
        Box::new(Unreachable),
        Box::new(Unreachable),
    )
    .unwrap();
    assert_eq!(
        elsewhere.unwrap(&wrapped, &context).await.unwrap_err(),
        Error::WrongKek
    );

    // An unversioned key id names no vault key version and is refused.
    let mut unversioned = wrapped.clone();
    unversioned.kek_id = format!("{}/", KEY_URL);
    assert_eq!(
        provider.unwrap(&unversioned, &context).await.unwrap_err(),
        Error::WrongKek
    );

    let mut other_provider = wrapped.clone();
    other_provider.provider_id = "aws-kms".to_owned();
    assert_eq!(
        provider
            .unwrap(&other_provider, &context)
            .await
            .unwrap_err(),
        Error::WrongProvider
    );

    // A stored record must not be able to name an algorithm outside the vetted set.
    let mut forged = wrapped.clone();
    let ciphertext = wire::field(&mut { &wrapped.bytes[..] }).unwrap().to_vec();
    forged.bytes = Vec::new();
    wire::push_field(&mut forged.bytes, b"RSA1_5").unwrap();
    wire::push_field(&mut forged.bytes, &ciphertext).unwrap();
    assert_eq!(
        provider.unwrap(&forged, &context).await.unwrap_err(),
        Error::MalformedInput
    );

    // Neither a block with more after it nor an empty one is sent to the vault.
    vault.requests.lock().unwrap().clear();
    let mut longer = wrapped.clone();
    longer.bytes.push(0);
    for malformed in [longer, record(WrapAlgorithm::RsaOaep256, &[])] {
        let refused = provider.unwrap(&malformed, &context).await;
        assert_eq!(refused.unwrap_err(), Error::MalformedInput);
    }
    assert!(vault.requests().is_empty());
}

#[tokio::test]
async fn identity_request_shape() {
    struct Recorder(Mutex<Vec<HttpRequest>>);

    #[async_trait]
    impl HttpTransport for Recorder {
        async fn send(&self, request: HttpRequest) -> Result<HttpResponse> {
            self.0.lock().unwrap().push(request);
            Ok(HttpResponse {
                status: 200,
                body: br#"{"access_token":"t","expires_on":"4102444800"}"#.to_vec().into(),
            })
        }
    }

    for (key_url, resource) in [
        (KEY_URL, "https%3A%2F%2Fvault.azure.net"),
        (
            "https://sparq.managedhsm.azure.net/keys/blob-kek",
            "https%3A%2F%2Fmanagedhsm.azure.net",
        ),
    ] {
        let recorder = Arc::new(Recorder(Mutex::new(Vec::new())));
        let mut options = AzureKeyVaultOptions::new(key_url, WrapAlgorithm::RsaOaep256);
        options.client_id = Some("00000000-0000-0000-0000-000000000001".to_owned());
        let provider = AzureKeyVaultKeyProvider::with_transports(
            options,
            AzureIdentitySource::InstanceMetadata,
            Box::new(Arc::new(FakeVault::new())),
            Box::new(recorder.clone()),
        )
        .unwrap()
        .with_fixed_time(FIXED_TIME);
        provider.token(provider.active.resource).await.unwrap();
        let requests = recorder.0.lock().unwrap().clone();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].method, "GET");
        assert_eq!(
            requests[0].url,
            format!(
                "http://169.254.169.254/metadata/identity/oauth2/token?api-version=2018-02-01&resource={}&client_id=00000000-0000-0000-0000-000000000001",
                resource
            )
        );
        assert_eq!(requests[0].header("metadata"), Some("true"));
        // The cached token is reused rather than re-fetched.
        provider.token(provider.active.resource).await.unwrap();
        assert_eq!(recorder.0.lock().unwrap().len(), 1);
    }
}

#[test]
fn identity_source_reads_the_app_service_pair() {
    let env = |pairs: &[(&str, &str)]| {
        let owned: Vec<(String, String)> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        move |key: &str| {
            owned
                .iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value.clone())
        }
    };
    assert_eq!(
        identity_source_from_env(env(&[
            ("IDENTITY_ENDPOINT", "http://127.0.0.1:42/token"),
            ("IDENTITY_HEADER", "header-value"),
        ])),
        AzureIdentitySource::AppService {
            endpoint: "http://127.0.0.1:42/token".to_owned(),
            header: "header-value".to_owned(),
        }
    );
    assert_eq!(
        identity_source_from_env(env(&[("IDENTITY_ENDPOINT", "http://127.0.0.1:42/token")])),
        AzureIdentitySource::InstanceMetadata
    );
    assert_eq!(
        identity_source_from_env(env(&[])),
        AzureIdentitySource::InstanceMetadata
    );
}

#[test]
fn client_id_is_read_trimmed_and_only_when_present() {
    let read = |value: Option<&str>| {
        client_id_from_env(|key| {
            assert_eq!(key, "AZURE_CLIENT_ID");
            value.map(str::to_owned)
        })
    };
    assert_eq!(read(Some(" 1111-2222\n")).as_deref(), Some("1111-2222"));
    for absent in [None, Some(""), Some("  ")] {
        assert_eq!(read(absent), None);
    }
}

/// The vault names its keys without a default port, so one spelt out in the
/// configuration must not make its answers look like another key's.
#[tokio::test]
async fn an_explicit_default_port_names_the_same_key() {
    let with_port = "https://sparq-lws.vault.azure.net:443/keys/blob-kek";
    let vault = Arc::new(FakeVault::new());
    let provider = AzureKeyVaultKeyProvider::with_transports(
        AzureKeyVaultOptions::new(with_port, WrapAlgorithm::A256Kw),
        AzureIdentitySource::InstanceMetadata,
        Box::new(vault.clone()),
        Box::new(FakeIdentity),
    )
    .unwrap();
    let alice = context("https://pods.example/alice/");
    let (_, wrapped) = provider.generate_data_key(&alice).await.unwrap();
    assert_eq!(wrapped.kek_id, format!("{}/{}", KEY_URL, VERSION));
    provider.unwrap(&wrapped, &alice).await.unwrap();
    assert!(vault.requests()[0].url.starts_with(KEY_URL));

    // Another port stays part of the key's identity, but not of the vault's domain.
    let (prefix, host, url) =
        key_prefix("https://h.managedhsm.azure.net:8443/keys/blob-kek").unwrap();
    assert_eq!(prefix, "https://h.managedhsm.azure.net:8443/keys/blob-kek/");
    assert_eq!(host, "h.managedhsm.azure.net");
    assert_eq!(url, "https://h.managedhsm.azure.net:8443/keys/blob-kek");
}

#[test]
fn key_urls_are_validated() {
    assert_eq!(
        key_prefix(KEY_URL).unwrap(),
        (
            format!("{}/keys/blob-kek/", VAULT),
            "sparq-lws.vault.azure.net".to_owned(),
            KEY_URL.to_owned()
        )
    );
    assert_eq!(
        key_prefix(&format!("{}/{}", KEY_URL, VERSION)).unwrap(),
        (
            format!("{}/keys/blob-kek/", VAULT),
            "sparq-lws.vault.azure.net".to_owned(),
            format!("{}/{}", KEY_URL, VERSION)
        )
    );
    // The vault answers with a lowercase host, so a mixed-case configuration is
    // canonicalised rather than refused at the first wrap.
    assert_eq!(
        key_prefix("https://SPARQ-LWS.Vault.Azure.NET/keys/blob-kek").unwrap(),
        (
            format!("{}/keys/blob-kek/", VAULT),
            "sparq-lws.vault.azure.net".to_owned(),
            KEY_URL.to_owned()
        )
    );
    for rejected in [
        "http://sparq-lws.vault.azure.net/keys/blob-kek",
        "https://sparq-lws.vault.azure.net/secrets/blob-kek",
        "https://sparq-lws.vault.azure.net/keys/",
        "https://sparq-lws.vault.azure.net/keys/blob-kek/v/extra",
        "https://sparq-lws.vault.azure.net/keys/blob-kek?api-version=7.4",
        "https://user@sparq-lws.vault.azure.net/keys/blob-kek",
        "https://sparq-lws.vault.azure.net",
        "https://sparq-lws.vault.azure.net/keys/..",
        "https://sparq-lws.vault.azure.net/keys/blob-kek/..",
        "https://sparq-lws.vault.azure.net/keys/blob%2dkek",
        "https:///keys/blob-kek",
        "missing-scheme",
    ] {
        assert_eq!(
            key_prefix(rejected).unwrap_err(),
            Error::InvalidEndpoint,
            "{}",
            rejected
        );
    }
}

#[test]
fn algorithms_outside_the_vetted_set_are_refused() {
    assert_eq!(
        WrapAlgorithm::parse("RSA-OAEP-256").unwrap(),
        WrapAlgorithm::RsaOaep256
    );
    assert_eq!(
        WrapAlgorithm::parse("A256KW").unwrap(),
        WrapAlgorithm::A256Kw
    );
    for rejected in ["RSA-OAEP", "RSA1_5", "A128KW", "", "rsa-oaep-256"] {
        assert_eq!(
            WrapAlgorithm::parse(rejected).unwrap_err(),
            Error::MalformedInput,
            "{}",
            rejected
        );
    }
}

#[test]
fn the_commitment_separates_pods_schemes_and_domains() {
    let alice = commitment(&context("https://pods.example/alice/")).unwrap();
    assert_ne!(
        alice,
        commitment(&context("https://pods.example/bob/")).unwrap()
    );
    assert_ne!(
        alice,
        commitment(&KeyContext {
            pod: "https://pods.example/alice/".to_owned(),
            scheme: "lws".to_owned(),
        })
        .unwrap()
    );
    // Domain separated from the plain context encoding the local provider signs.
    let plain = digest::digest(
        &digest::SHA256,
        &context("https://pods.example/alice/").to_bytes().unwrap(),
    );
    assert_ne!(&alice[..], plain.as_ref());
}

#[tokio::test]
async fn diagnostics_redact_the_vault_identity() {
    let provider = provider(Arc::new(FakeVault::new()), WrapAlgorithm::A256Kw);
    assert_eq!(
        format!("{:?}", provider),
        "AzureKeyVaultKeyProvider([REDACTED])"
    );
    assert_eq!(
        format!(
            "{:?}",
            AzureIdentitySource::AppService {
                endpoint: "http://127.0.0.1:42/token".to_owned(),
                header: "SECRET-HEADER".to_owned(),
            }
        ),
        "AppService([REDACTED])"
    );
    let request = HttpRequest {
        method: "POST",
        url: format!("{}/wrapkey", KEY_URL),
        headers: vec![("authorization".to_owned(), "Bearer secret-token".to_owned())],
        body: b"wrapped".to_vec().into(),
    };
    let rendered = format!("{:?}", request);
    assert!(!rendered.contains("secret-token"), "{}", rendered);
    assert!(!rendered.contains("wrapped"), "{}", rendered);
}

/// Keys in two services, each with the versions it has had. The last is current.
struct Vaults(Mutex<Vec<(String, Vec<String>)>>, Mutex<Vec<HttpRequest>>);

const HSM_KEY: &str = "https://sparq.managedhsm.azure.net/keys/blob-kek";

impl Vaults {
    fn new() -> Arc<Self> {
        let key = |url: &str| (url.to_owned(), vec!["v1".to_owned()]);
        Arc::new(Self(
            Mutex::new(vec![key(KEY_URL), key(HSM_KEY)]),
            Mutex::default(),
        ))
    }

    fn calls(&self) -> Vec<String> {
        std::mem::take(&mut *self.1.lock().unwrap())
            .into_iter()
            .map(|request| {
                let (path, _) = request.url.split_once('?').unwrap();
                let token = request.header("authorization").unwrap();
                format!("{token} {path}")
            })
            .collect()
    }
}

#[async_trait]
impl HttpTransport for Vaults {
    async fn send(&self, request: HttpRequest) -> Result<HttpResponse> {
        let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap();
        let (path, _) = request.url.split_once('?').unwrap();
        let (id, operation) = path.rsplit_once('/').unwrap();
        let (id, operation) = (id.to_owned(), operation.to_owned());
        self.1.lock().unwrap().push(request);
        let keys = self.0.lock().unwrap();
        let (url, versions) = keys.iter().find(|(url, _)| id.starts_with(url)).unwrap();
        // Bind the block to its version, as a new version is new key material.
        let version = id.strip_prefix(&format!("{url}/"));
        let version = version
            .unwrap_or_else(|| versions.last().unwrap())
            .to_owned();
        assert!(versions.contains(&version));
        let algorithm = body["alg"].as_str().unwrap();
        let mut value = BASE64URL.decode(body["value"].as_str().unwrap()).unwrap();
        if operation == WRAP {
            value = match algorithm {
                "RSA-OAEP-256" => rsa_wrap(&value),
                _ => aes_wrap(&KEK, &value),
            };
            value.extend_from_slice(version.as_bytes());
        } else {
            let at = value.len() - 2;
            assert_eq!(value.split_off(at), version.as_bytes());
            value = unwrap_block(algorithm, &value).unwrap();
        }
        Ok(HttpResponse {
            status: 200,
            body: serde_json::to_vec(&serde_json::json!({
                "kid": format!("{url}/{version}"),
                "value": BASE64URL.encode(&value),
            }))
            .unwrap()
            .into(),
        })
    }
}

/// Answers with a token naming the audience it was asked for.
struct AudienceIdentity;

#[async_trait]
impl HttpTransport for AudienceIdentity {
    async fn send(&self, request: HttpRequest) -> Result<HttpResponse> {
        let hsm = request.url.contains("managedhsm");
        Ok(HttpResponse {
            status: 200,
            body: serde_json::to_vec(&serde_json::json!({
                "access_token": if hsm { "hsm" } else { "vault" },
                "expires_on": "4102444800",
            }))
            .unwrap()
            .into(),
        })
    }
}

fn over(
    vaults: &Arc<Vaults>,
    key: &str,
    previous: Option<&str>,
    algorithm: WrapAlgorithm,
) -> AzureKeyVaultKeyProvider {
    let mut options = AzureKeyVaultOptions::new(key, algorithm);
    options.previous_key_url = previous.map(str::to_owned);
    AzureKeyVaultKeyProvider::with_transports(
        options,
        AzureIdentitySource::InstanceMetadata,
        Box::new(vaults.clone()),
        Box::new(AudienceIdentity),
    )
    .unwrap()
    .with_fixed_time(FIXED_TIME)
}

#[tokio::test]
async fn rewrap_moves_a_record_to_the_current_version_only() {
    let vaults = Vaults::new();
    let provider = over(&vaults, KEY_URL, None, WrapAlgorithm::RsaOaep256);
    let alice = context("https://pods.example/alice/");
    let (key, first) = provider.generate_data_key(&alice).await.unwrap();
    assert_eq!(first.kek_id, format!("{KEY_URL}/v1"));
    // Nothing changed in the vault, so the record stays as it is.
    assert_eq!(provider.rewrap(&first, &alice).await.unwrap(), first);

    vaults.0.lock().unwrap()[0].1.push("v2".to_owned());
    vaults.calls();
    let second = provider.rewrap(&first, &alice).await.unwrap();
    assert_eq!(second.kek_id, format!("{KEY_URL}/v2"));
    let vault = "Bearer vault https://sparq-lws.vault.azure.net/keys/blob-kek";
    assert_eq!(
        vaults.calls(),
        [
            format!("{vault}/v1/unwrapkey"),
            format!("{vault}/wrapkey"),
            format!("{vault}/v2/unwrapkey"),
        ]
    );
    for record in [&first, &second] {
        let read = provider.unwrap(record, &alice).await.unwrap();
        assert_eq!(read.as_bytes(), key.as_bytes());
    }
    let bob = context("https://pods.example/bob/");
    assert_eq!(
        provider.rewrap(&first, &bob).await.unwrap_err(),
        Error::AuthenticationFailed
    );
}

#[tokio::test]
async fn rewrap_moves_a_record_to_another_key_service_and_algorithm() {
    let vaults = Vaults::new();
    let alice = context("https://pods.example/alice/");
    let old = over(&vaults, KEY_URL, None, WrapAlgorithm::RsaOaep256);
    let (key, record) = old.generate_data_key(&alice).await.unwrap();
    vaults.calls();

    let new = over(&vaults, HSM_KEY, None, WrapAlgorithm::A256Kw);
    assert_eq!(new.check_kek(&record), Err(Error::WrongKek));
    assert_eq!(new.rewrap(&record, &alice).await, Err(Error::WrongKek));
    assert!(vaults.calls().is_empty());

    let both = over(&vaults, HSM_KEY, Some(KEY_URL), WrapAlgorithm::A256Kw);
    both.check_kek(&record).unwrap();
    let moved = both.rewrap(&record, &alice).await.unwrap();
    assert_eq!(moved.kek_id, format!("{HSM_KEY}/v1"));
    assert_eq!(
        vaults.calls(),
        [
            format!("Bearer vault {KEY_URL}/v1/unwrapkey"),
            format!("Bearer hsm {HSM_KEY}/wrapkey"),
            format!("Bearer hsm {HSM_KEY}/v1/unwrapkey"),
        ]
    );
    assert_eq!(
        new.unwrap(&moved, &alice).await.unwrap().as_bytes(),
        key.as_bytes()
    );
    assert_eq!(
        old.unwrap(&moved, &alice).await.unwrap_err(),
        Error::WrongKek
    );
    // New data keys use the active key while the previous one is still configured.
    let (_, fresh) = both.generate_data_key(&alice).await.unwrap();
    assert_eq!(fresh.kek_id, moved.kek_id);
}

/// A record is replaced only by one that opens to the same data key.
#[tokio::test]
async fn rewrap_refuses_a_replacement_that_does_not_read_back() {
    let alice = context("https://pods.example/alice/");
    let block = |byte: u8| {
        let mut block = commitment(&alice).unwrap().to_vec();
        block.extend_from_slice(&[byte; 32]);
        BASE64URL.encode(block)
    };
    let answer = |value: String| {
        let kid = format!("{KEY_URL}/v2");
        let body = serde_json::json!({ "kid": kid, "value": value }).to_string();
        (200, &*body.leak())
    };
    let service = Script::new(&[
        answer(block(1)),
        answer(BASE64URL.encode([9; 72])),
        answer(block(2)),
    ]);
    let provider = scripted(service, Script::new(&[TOKEN]));
    assert_eq!(
        provider
            .rewrap(&record(WrapAlgorithm::A256Kw, &[0; 72]), &alice)
            .await,
        Err(Error::AuthenticationFailed)
    );
}

#[test]
fn a_previous_key_url_is_validated() {
    let mut options = AzureKeyVaultOptions::new(KEY_URL, WrapAlgorithm::A256Kw);
    options.previous_key_url = Some(HSM_KEY.to_owned());
    options.validate().unwrap();
    options.previous_key_url = Some("http://sparq-lws.vault.azure.net/keys/old".to_owned());
    assert_eq!(options.validate(), Err(Error::InvalidEndpoint));
}
