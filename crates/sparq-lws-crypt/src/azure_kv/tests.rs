//! Offline contract tests. The fake vault performs a real integrity-protected
//! wrap (AES-256-GCM standing in for RSA-OAEP-256 / A256KW), so a tampered block
//! fails to unwrap at the vault and a substituted pod commitment is caught by the
//! provider's own constant-time check rather than by a cooperative double.

use std::sync::Mutex;

use aws_lc_rs::aead::{self, Aad, LessSafeKey, Nonce, UnboundKey};

use super::*;
use crate::http::HttpResponse;

const VAULT: &str = "https://sparq-lws.vault.azure.net";
const KEY_URL: &str = "https://sparq-lws.vault.azure.net/keys/blob-kek";
const VERSION: &str = "7b9f1c0e1f4b4a6d8e2c5f30a1b2c3d4";
const FIXED_TIME: u64 = 1_765_843_200;
const KEK: [u8; 32] = [0xa5; 32];

struct FakeVault {
    requests: Mutex<Vec<HttpRequest>>,
}

impl FakeVault {
    fn new() -> Self {
        Self {
            requests: Mutex::new(Vec::new()),
        }
    }

    fn requests(&self) -> Vec<HttpRequest> {
        self.requests.lock().unwrap().clone()
    }

    fn aead() -> LessSafeKey {
        LessSafeKey::new(UnboundKey::new(&aead::AES_256_GCM, &KEK).unwrap())
    }
}

#[async_trait]
impl HttpTransport for FakeVault {
    async fn send(&self, request: HttpRequest) -> Result<HttpResponse> {
        let url = request.url.clone();
        let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap();
        self.requests.lock().unwrap().push(request);
        let mut value = BASE64URL.decode(body["value"].as_str().unwrap()).unwrap();
        let kid = format!("{}/{}", KEY_URL, VERSION);
        if url.contains("/wrapkey") {
            Self::aead()
                .seal_in_place_append_tag(
                    Nonce::assume_unique_for_key([3; 12]),
                    Aad::empty(),
                    &mut value,
                )
                .unwrap();
            return Ok(HttpResponse {
                status: 200,
                body: serde_json::to_vec(&serde_json::json!({
                    "kid": kid,
                    "value": BASE64URL.encode(&value),
                }))
                .unwrap(),
            });
        }
        assert!(url.starts_with(&format!("{}/unwrapkey", kid)), "{}", url);
        match Self::aead().open_in_place(
            Nonce::assume_unique_for_key([3; 12]),
            Aad::empty(),
            &mut value,
        ) {
            Ok(plaintext) => Ok(HttpResponse {
                status: 200,
                body: serde_json::to_vec(&serde_json::json!({
                    "kid": kid,
                    "value": BASE64URL.encode(plaintext),
                }))
                .unwrap(),
            }),
            // Key Vault answers 400 when the block cannot be unwrapped.
            Err(_) => Ok(HttpResponse {
                status: 400,
                body: br#"{"error":{"code":"BadParameter"}}"#.to_vec(),
            }),
        }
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
            .unwrap(),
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

fn provider(
    vault: std::sync::Arc<FakeVault>,
    algorithm: WrapAlgorithm,
) -> AzureKeyVaultKeyProvider {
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
        let vault = std::sync::Arc::new(FakeVault::new());
        let provider = provider(vault.clone(), algorithm);
        let context = context("https://pods.example/alice/");
        let (secret, wrapped) = provider.generate_data_key(&context).await.unwrap();
        assert_eq!(wrapped.provider_id, "azure-kv");
        assert_eq!(wrapped.kek_id, format!("{}/{}", KEY_URL, VERSION));
        let restored = WrappedKey::from_bytes(&wrapped.to_bytes().unwrap()).unwrap();
        assert_eq!(
            provider.unwrap(&restored, &context).await.unwrap().as_bytes(),
            secret.as_bytes()
        );
    }
}

#[tokio::test]
async fn wrap_request_shape() {
    let vault = std::sync::Arc::new(FakeVault::new());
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
    let vault = std::sync::Arc::new(FakeVault::new());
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
    let vault = std::sync::Arc::new(FakeVault::new());
    let provider = provider(vault.clone(), WrapAlgorithm::RsaOaep256);
    let context = context("https://pods.example/alice/");
    let (_, wrapped) = provider.generate_data_key(&context).await.unwrap();
    let ciphertext_start = wrapped.bytes.len() - 80;
    for index in [ciphertext_start, wrapped.bytes.len() - 1] {
        let mut tampered = wrapped.clone();
        tampered.bytes[index] ^= 1;
        assert_eq!(
            provider.unwrap(&tampered, &context).await.unwrap_err(),
            Error::AuthenticationFailed
        );
    }
}

#[tokio::test]
async fn a_record_naming_another_key_or_algorithm_is_refused() {
    let vault = std::sync::Arc::new(FakeVault::new());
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
        provider.unwrap(&other_provider, &context).await.unwrap_err(),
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
                body: br#"{"access_token":"t","expires_on":"4102444800"}"#.to_vec(),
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
        let recorder = std::sync::Arc::new(Recorder(Mutex::new(Vec::new())));
        let mut options = AzureKeyVaultOptions::new(key_url, WrapAlgorithm::RsaOaep256);
        options.client_id = Some("00000000-0000-0000-0000-000000000001".to_owned());
        let provider = AzureKeyVaultKeyProvider::with_transports(
            options,
            AzureIdentitySource::InstanceMetadata,
            Box::new(std::sync::Arc::new(FakeVault::new())),
            Box::new(recorder.clone()),
        )
        .unwrap()
        .with_fixed_time(FIXED_TIME);
        provider.token().await.unwrap();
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
        provider.token().await.unwrap();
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
    ] {
        assert_eq!(
            key_prefix(rejected).unwrap_err(),
            Error::MalformedInput,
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
    assert_eq!(WrapAlgorithm::parse("A256KW").unwrap(), WrapAlgorithm::A256Kw);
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
    assert_ne!(alice, commitment(&context("https://pods.example/bob/")).unwrap());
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
    let provider = provider(std::sync::Arc::new(FakeVault::new()), WrapAlgorithm::A256Kw);
    assert_eq!(
        format!("{:?}", provider),
        "AzureKeyVaultKeyProvider([REDACTED])"
    );
    let request = HttpRequest {
        method: "POST",
        url: format!("{}/wrapkey", KEY_URL),
        headers: vec![("authorization".to_owned(), "Bearer secret-token".to_owned())],
        body: b"wrapped".to_vec(),
    };
    let rendered = format!("{:?}", request);
    assert!(!rendered.contains("secret-token"), "{}", rendered);
    assert!(!rendered.contains("wrapped"), "{}", rendered);
}
