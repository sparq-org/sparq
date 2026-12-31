//! Offline contract tests. The fake endpoint performs the REAL KMS semantics the
//! provider depends on — AES-256-GCM over the canonical encryption context — so a
//! wrong context or a tampered blob fails because the ciphertext does not
//! authenticate, not because the double chose to refuse.

use std::sync::{Arc, Mutex};

use aws_lc_rs::aead::{self, Aad, LessSafeKey, Nonce, UnboundKey};

use super::*;
use crate::http::{tests::Script, HttpResponse};

const KEY_ARN: &str = "arn:aws:kms:eu-west-2:123456789012:key/2b8f1d2e-4a2c-4d9f-9d2b-7c1a0f5e6d30";
const NEW_ARN: &str = "arn:aws:kms:eu-west-2:123456789012:key/9d1c7a40-0b6e-4a53-8f1e-5b2d3c4e6f70";
const FIXED_TIME: u64 = 1_765_843_200; // 2025-12-16T00:00:00Z
const KEK: [u8; 32] = [0x5a; 32];

/// Test-only stand-in for the KMS key: the fake wraps the data key with
/// AES-256-GCM, authenticating the key's name and the canonical encryption context.
struct FakeKms {
    requests: Mutex<Vec<HttpRequest>>,
    keys: Vec<String>,
}

impl FakeKms {
    fn new() -> Self {
        Self {
            requests: Mutex::new(Vec::new()),
            keys: vec![KEY_ARN.to_owned(), NEW_ARN.to_owned()],
        }
    }

    fn targets(&self) -> Vec<String> {
        let target = |request: &HttpRequest| request.header("x-amz-target").unwrap().to_owned();
        self.requests().iter().map(target).collect()
    }

    fn requests(&self) -> Vec<HttpRequest> {
        self.requests.lock().unwrap().clone()
    }

    fn aead() -> LessSafeKey {
        LessSafeKey::new(UnboundKey::new(&aead::AES_256_GCM, &KEK).unwrap())
    }

    /// The exact bytes KMS treats as additional authenticated data: the
    /// encryption context's entries sorted by key.
    fn aad(key: &str, context: &serde_json::Value) -> Vec<u8> {
        let mut entries: Vec<_> = context
            .as_object()
            .expect("EncryptionContext must be an object")
            .iter()
            .map(|(key, value)| (key.clone(), value.as_str().unwrap().to_owned()))
            .collect();
        entries.sort();
        entries
            .into_iter()
            .flat_map(|(key, value)| format!("{}\u{1}{}\u{1}", key, value).into_bytes())
            .chain(key.bytes())
            .collect()
    }

    fn seal(aad: &[u8], plaintext: &[u8]) -> String {
        let mut sealed = plaintext.to_vec();
        Self::aead()
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key([7; 12]),
                Aad::from(aad),
                &mut sealed,
            )
            .unwrap();
        BASE64.encode(&sealed)
    }

    fn open(aad: &[u8], blob: &serde_json::Value) -> Option<Vec<u8>> {
        let mut sealed = BASE64.decode(blob.as_str().unwrap()).unwrap();
        let nonce = Nonce::assume_unique_for_key([7; 12]);
        Self::aead()
            .open_in_place(nonce, Aad::from(aad), &mut sealed)
            .ok()
            .map(|plaintext| plaintext.to_vec())
    }

    fn answer(body: serde_json::Value) -> HttpResponse {
        HttpResponse {
            status: 200,
            body: serde_json::to_vec(&body).unwrap().into(),
        }
    }

    fn error(code: &str) -> HttpResponse {
        HttpResponse {
            status: 400,
            body: serde_json::to_vec(&serde_json::json!({
                "__type": format!("com.amazonaws.kms#{}", code)
            }))
            .unwrap()
            .into(),
        }
    }
}

#[async_trait]
impl HttpTransport for FakeKms {
    async fn send(&self, request: HttpRequest) -> Result<HttpResponse> {
        let target = request
            .header("x-amz-target")
            .unwrap_or_default()
            .to_owned();
        let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap();
        self.requests.lock().unwrap().push(request);
        let named = |field: &str| {
            let key = body[field].as_str()?;
            self.keys.iter().find(|known| *known == key)
        };
        let blob = &body["CiphertextBlob"];
        if target == "TrentService.ReEncrypt" {
            let (Some(source), Some(destination)) =
                (named("SourceKeyId"), named("DestinationKeyId"))
            else {
                return Ok(Self::error("NotFoundException"));
            };
            let from = Self::aad(source, &body["SourceEncryptionContext"]);
            let to = Self::aad(destination, &body["DestinationEncryptionContext"]);
            return Ok(match Self::open(&from, blob) {
                Some(plaintext) => Self::answer(serde_json::json!({
                    "KeyId": destination,
                    "SourceKeyId": source,
                    "CiphertextBlob": Self::seal(&to, &plaintext),
                })),
                None => Self::error("InvalidCiphertextException"),
            });
        }
        let Some(key) = named("KeyId") else {
            return Ok(Self::error("NotFoundException"));
        };
        let aad = Self::aad(key, &body["EncryptionContext"]);
        match target.as_str() {
            "TrentService.GenerateDataKey" => {
                assert_eq!(body["KeySpec"], "AES_256");
                Ok(Self::answer(serde_json::json!({
                    "KeyId": key,
                    "CiphertextBlob": Self::seal(&aad, &[0x11; 32]),
                    "Plaintext": BASE64.encode([0x11; 32]),
                })))
            }
            "TrentService.Decrypt" => Ok(match Self::open(&aad, blob) {
                Some(plaintext) => Self::answer(serde_json::json!({
                    "KeyId": key,
                    "Plaintext": BASE64.encode(plaintext),
                })),
                None => Self::error("InvalidCiphertextException"),
            }),
            other => panic!("unexpected KMS target {}", other),
        }
    }
}

/// A transport that must never be reached.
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

fn static_credentials() -> AwsCredentials {
    AwsCredentials {
        access_key_id: "AKIAIOSFODNN7EXAMPLE".to_owned(),
        secret_access_key: Zeroizing::new("wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY".to_owned()),
        session_token: None,
    }
}

fn provider(kms: Arc<FakeKms>) -> AwsKmsKeyProvider {
    over(kms, KEY_ARN, None)
}

fn over(kms: Arc<FakeKms>, key: &str, previous: Option<&str>) -> AwsKmsKeyProvider {
    let mut options = AwsKmsOptions::new(key, "eu-west-2");
    options.previous_key_id = previous.map(str::to_owned);
    AwsKmsKeyProvider::with_transports(
        options,
        AwsCredentialSource::Container {
            url: "http://169.254.170.2/v2/credentials/token".to_owned(),
            token: None,
        },
        Box::new(kms),
        Box::new(StaticCredentialEndpoint),
    )
    .unwrap()
    .with_fixed_time(FIXED_TIME)
}

/// The container credential endpoint, answering the documented JSON shape.
struct StaticCredentialEndpoint;

#[async_trait]
impl HttpTransport for StaticCredentialEndpoint {
    async fn send(&self, _request: HttpRequest) -> Result<HttpResponse> {
        Ok(HttpResponse {
            status: 200,
            body: serde_json::to_vec(&serde_json::json!({
                "AccessKeyId": "AKIAIOSFODNN7EXAMPLE",
                "SecretAccessKey": "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
                "Token": "session-token",
                "Expiration": "2099-01-01T00:00:00Z",
            }))
            .unwrap()
            .into(),
        })
    }
}

#[tokio::test]
async fn generate_and_unwrap_round_trip() {
    let kms = Arc::new(FakeKms::new());
    let provider = provider(kms.clone());
    let context = context("https://pods.example/alice/");
    let (secret, wrapped) = provider.generate_data_key(&context).await.unwrap();
    assert_eq!(wrapped.provider_id, "aws-kms");
    assert_eq!(provider.id(), "aws-kms");
    assert_eq!(wrapped.kek_id, KEY_ARN);
    let restored = WrappedKey::from_bytes(&wrapped.to_bytes().unwrap()).unwrap();
    let unwrapped = provider.unwrap(&restored, &context).await.unwrap();
    assert_eq!(unwrapped.as_bytes(), secret.as_bytes());
}

#[tokio::test]
async fn generate_data_key_request_shape() {
    let kms = Arc::new(FakeKms::new());
    provider(kms.clone())
        .generate_data_key(&context("https://pods.example/alice/"))
        .await
        .unwrap();
    let requests = kms.requests();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert_eq!(request.method, "POST");
    assert_eq!(request.url, "https://kms.eu-west-2.amazonaws.com");
    assert_eq!(
        request.header("x-amz-target"),
        Some("TrentService.GenerateDataKey")
    );
    assert_eq!(
        request.header("content-type"),
        Some("application/x-amz-json-1.1")
    );
    assert_eq!(request.header("host"), Some("kms.eu-west-2.amazonaws.com"));
    assert_eq!(request.header("x-amz-date"), Some("20251216T000000Z"));
    assert_eq!(
        request.header("x-amz-security-token"),
        Some("session-token")
    );
    let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap();
    assert_eq!(
        body,
        serde_json::json!({
            "KeyId": KEY_ARN,
            "KeySpec": "AES_256",
            "EncryptionContext": {
                "pod": "https://pods.example/alice/",
                "scheme": "solid",
            },
        })
    );
    let authorization = request.header("authorization").unwrap();
    assert!(
        authorization.starts_with(
            "AWS4-HMAC-SHA256 Credential=AKIAIOSFODNN7EXAMPLE/20251216/eu-west-2/kms/aws4_request, \
             SignedHeaders=content-type;host;x-amz-content-sha256;x-amz-date;\
             x-amz-security-token;x-amz-target, Signature="
        ),
        "{}",
        authorization
    );
}

#[tokio::test]
async fn decrypt_request_names_the_key_and_context() {
    let kms = Arc::new(FakeKms::new());
    let provider = provider(kms.clone());
    let context = context("https://pods.example/alice/");
    let (_, wrapped) = provider.generate_data_key(&context).await.unwrap();
    provider.unwrap(&wrapped, &context).await.unwrap();
    let requests = kms.requests();
    let body: serde_json::Value = serde_json::from_slice(&requests[1].body).unwrap();
    assert_eq!(
        requests[1].header("x-amz-target"),
        Some("TrentService.Decrypt")
    );
    assert_eq!(body["KeyId"], KEY_ARN);
    assert_eq!(body["EncryptionAlgorithm"], "SYMMETRIC_DEFAULT");
    assert_eq!(
        body["EncryptionContext"]["pod"],
        "https://pods.example/alice/"
    );
    assert_eq!(body["EncryptionContext"]["scheme"], "solid");
}

/// A signature is reproducible from the same credentials, clock and payload.
/// The expected value was produced by an independent SigV4 implementation written
/// from the specification, which reproduces the signature AWS publishes for its
/// own worked example, so this vector pins interoperability and not merely
/// self-consistency.
#[tokio::test]
async fn signature_is_a_known_answer() {
    let request = sign(
        &AwsKmsOptions::new(KEY_ARN, "eu-west-2"),
        &static_credentials(),
        "TrentService.Decrypt",
        b"{}".to_vec(),
        FIXED_TIME,
    )
    .unwrap();
    assert_eq!(
        request.header("x-amz-content-sha256"),
        Some("44136fa355b3678a1146ad16f7e8649e94fb4fc21fe77e8310c060f61caaff8a")
    );
    assert_eq!(
        request.header("authorization"),
        Some(
            "AWS4-HMAC-SHA256 Credential=AKIAIOSFODNN7EXAMPLE/20251216/eu-west-2/kms/aws4_request, \
             SignedHeaders=content-type;host;x-amz-content-sha256;x-amz-date;x-amz-target, \
             Signature=6ae395dca277f55ae88fc670e3ac1b79ca8c38169b436316d312563b8af66b94"
        )
    );
}

#[tokio::test]
async fn another_pods_context_fails_closed() {
    let kms = Arc::new(FakeKms::new());
    let provider = provider(kms.clone());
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
}

#[tokio::test]
async fn another_scheme_fails_closed() {
    let kms = Arc::new(FakeKms::new());
    let provider = provider(kms.clone());
    let (_, wrapped) = provider
        .generate_data_key(&context("https://pods.example/alice/"))
        .await
        .unwrap();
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
    let kms = Arc::new(FakeKms::new());
    let provider = provider(kms.clone());
    let context = context("https://pods.example/alice/");
    let (_, mut wrapped) = provider.generate_data_key(&context).await.unwrap();
    for index in [0, 31, 47] {
        let mut tampered = wrapped.clone();
        tampered.bytes[index] ^= 1;
        assert_eq!(
            provider.unwrap(&tampered, &context).await.unwrap_err(),
            Error::AuthenticationFailed
        );
    }
    wrapped.bytes.clear();
    assert_eq!(
        provider.unwrap(&wrapped, &context).await.unwrap_err(),
        Error::MalformedInput
    );
}

#[tokio::test]
async fn another_key_id_is_refused_before_any_call() {
    let provider = AwsKmsKeyProvider::with_transports(
        AwsKmsOptions::new(KEY_ARN, "eu-west-2"),
        AwsCredentialSource::Environment,
        Box::new(Unreachable),
        Box::new(Unreachable),
    )
    .unwrap();
    let wrapped = WrappedKey {
        provider_id: "aws-kms".to_owned(),
        kek_id: "arn:aws:kms:eu-west-2:123456789012:key/other".to_owned(),
        bytes: vec![1, 2, 3],
    };
    assert_eq!(
        provider
            .unwrap(&wrapped, &context("https://pods.example/alice/"))
            .await
            .unwrap_err(),
        Error::WrongKek
    );
    let other = WrappedKey {
        provider_id: "local".to_owned(),
        kek_id: KEY_ARN.to_owned(),
        bytes: vec![1, 2, 3],
    };
    assert_eq!(
        provider
            .unwrap(&other, &context("https://pods.example/alice/"))
            .await
            .unwrap_err(),
        Error::WrongProvider
    );
}

#[test]
fn credential_source_prefers_static_then_container() {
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
        credential_source_from_env(env(&[
            ("AWS_ACCESS_KEY_ID", "id"),
            ("AWS_SECRET_ACCESS_KEY", "secret"),
            ("AWS_CONTAINER_CREDENTIALS_RELATIVE_URI", "/creds"),
        ]))
        .unwrap(),
        AwsCredentialSource::Environment
    );
    assert_eq!(
        credential_source_from_env(env(&[(
            "AWS_CONTAINER_CREDENTIALS_RELATIVE_URI",
            "/v2/credentials/abc"
        )]))
        .unwrap(),
        AwsCredentialSource::Container {
            url: "http://169.254.170.2/v2/credentials/abc".to_owned(),
            token: None,
        }
    );
    assert_eq!(
        credential_source_from_env(env(&[
            (
                "AWS_CONTAINER_CREDENTIALS_FULL_URI",
                "http://127.0.0.1:80/creds"
            ),
            ("AWS_CONTAINER_AUTHORIZATION_TOKEN", "token"),
        ]))
        .unwrap(),
        AwsCredentialSource::Container {
            url: "http://127.0.0.1:80/creds".to_owned(),
            token: Some(ContainerToken::Value("token".to_owned())),
        }
    );
    // A full URI carries the authorization token, so only loopback or link-local
    // plaintext, and otherwise HTTPS, may receive it.
    for trusted in [
        "http://127.0.0.1:80/creds",
        "http://169.254.170.2/v2/credentials/abc",
        "http://169.254.170.23/v1/credentials",
        "http://localhost:8080/creds",
        "http://[::1]:8080/creds",
        "http://[fd00:ec2::23]/v1/credentials",
        "https://credentials.example/creds",
    ] {
        assert_eq!(
            credential_source_from_env(env(&[("AWS_CONTAINER_CREDENTIALS_FULL_URI", trusted)]))
                .unwrap(),
            AwsCredentialSource::Container {
                url: trusted.to_owned(),
                token: None,
            },
            "{}",
            trusted
        );
    }
    for refused in [
        "http://credentials.example/creds",
        "http://10.0.0.1/creds",
        "http://169.253.170.2/creds",
        "http://[2001:db8::1]/creds",
        "http://[fd00:ec2::24]/creds",
        "http://user@127.0.0.1/creds",
        "ftp://127.0.0.1/creds",
        "127.0.0.1/creds",
    ] {
        assert_eq!(
            credential_source_from_env(env(&[("AWS_CONTAINER_CREDENTIALS_FULL_URI", refused)]))
                .unwrap_err(),
            Error::CredentialsUnavailable,
            "{}",
            refused
        );
    }
    // The relative URI counts if both are set, as in AWS's own tools.
    assert_eq!(
        credential_source_from_env(env(&[
            ("AWS_CONTAINER_CREDENTIALS_FULL_URI", "http://127.0.0.1/a"),
            ("AWS_CONTAINER_CREDENTIALS_RELATIVE_URI", "/b"),
        ]))
        .unwrap(),
        AwsCredentialSource::Container {
            url: "http://169.254.170.2/b".to_owned(),
            token: None,
        }
    );
    // A relative URI must not be able to move the request to another host.
    assert_eq!(
        credential_source_from_env(env(&[(
            "AWS_CONTAINER_CREDENTIALS_RELATIVE_URI",
            ".attacker.example/creds"
        )]))
        .unwrap_err(),
        Error::CredentialsUnavailable
    );
    // A half-set static pair must not be used as credentials.
    assert_eq!(
        credential_source_from_env(env(&[("AWS_ACCESS_KEY_ID", "id")])).unwrap_err(),
        Error::CredentialsUnavailable
    );
    assert_eq!(
        credential_source_from_env(env(&[])).unwrap_err(),
        Error::CredentialsUnavailable
    );
}

/// EKS rotates the projected token file, so a later fetch must send the new value.
#[tokio::test]
async fn a_rotated_token_file_is_read_again_on_every_fetch() {
    struct Endpoint(Mutex<Vec<Option<String>>>);

    #[async_trait]
    impl HttpTransport for Endpoint {
        async fn send(&self, request: HttpRequest) -> Result<HttpResponse> {
            let token = request.header("authorization").map(str::to_owned);
            self.0.lock().unwrap().push(token);
            // Already expired, so every operation fetches again.
            Ok(HttpResponse {
                status: 200,
                body: br#"{"AccessKeyId":"id","SecretAccessKey":"secret","Expiration":"2020-01-01T00:00:00Z"}"#
                    .to_vec()
                    .into(),
            })
        }
    }

    let file = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(file.path(), "token-1\n").unwrap();
    let path = file.path().to_str().unwrap().to_owned();
    let source = credential_source_from_env(|key| match key {
        "AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE" => Some(path.clone()),
        "AWS_CONTAINER_CREDENTIALS_FULL_URI" => Some("http://169.254.170.23/v1".to_owned()),
        _ => None,
    })
    .unwrap();
    let endpoint = Arc::new(Endpoint(Mutex::new(Vec::new())));
    let provider = AwsKmsKeyProvider::with_transports(
        AwsKmsOptions::new(KEY_ARN, "eu-west-2"),
        source,
        Box::new(FakeKms::new()),
        Box::new(endpoint.clone()),
    )
    .unwrap();
    let alice = context("https://pods.example/alice/");
    let (_, wrapped) = provider.generate_data_key(&alice).await.unwrap();
    std::fs::write(file.path(), "token-2\n").unwrap();
    provider.unwrap(&wrapped, &alice).await.unwrap();
    assert_eq!(
        *endpoint.0.lock().unwrap(),
        [Some("token-1".to_owned()), Some("token-2".to_owned())]
    );
    drop(file);
    assert_eq!(
        provider.unwrap(&wrapped, &alice).await.unwrap_err(),
        Error::CredentialsUnavailable
    );
}

/// Credentials are fetched again once they expire within five minutes.
#[tokio::test]
async fn credentials_are_kept_until_shortly_before_they_expire() {
    struct Endpoint(&'static str, Mutex<usize>);

    #[async_trait]
    impl HttpTransport for Endpoint {
        async fn send(&self, _: HttpRequest) -> Result<HttpResponse> {
            *self.1.lock().unwrap() += 1;
            let body = serde_json::json!({
                "AccessKeyId": "id",
                "SecretAccessKey": "secret",
                "Expiration": self.0,
            });
            Ok(HttpResponse {
                status: 200,
                body: serde_json::to_vec(&body).unwrap().into(),
            })
        }
    }

    for (expiration, fetches) in [("2025-12-16T00:05:00Z", 2), ("2025-12-16T00:05:01Z", 1)] {
        let endpoint = Arc::new(Endpoint(expiration, Mutex::new(0)));
        let provider = AwsKmsKeyProvider::with_transports(
            AwsKmsOptions::new(KEY_ARN, "eu-west-2"),
            AwsCredentialSource::Container {
                url: "http://169.254.170.2/v2/credentials".into(),
                token: None,
            },
            Box::new(FakeKms::new()),
            Box::new(endpoint.clone()),
        )
        .unwrap()
        .with_fixed_time(FIXED_TIME);
        let alice = context("https://pods.example/alice/");
        let (_, wrapped) = provider.generate_data_key(&alice).await.unwrap();
        provider.unwrap(&wrapped, &alice).await.unwrap();
        assert_eq!(*endpoint.1.lock().unwrap(), fetches, "{expiration}");
    }
}

/// A session token is sent when there is one; a blank one counts as unset.
#[test]
fn environment_credentials_take_a_session_token() {
    for (token, expect) in [
        (None, None),
        (Some(" "), None),
        (Some("session"), Some("session")),
    ] {
        let credentials = environment_credentials(|key| match key {
            "AWS_ACCESS_KEY_ID" => Some("id".to_owned()),
            "AWS_SECRET_ACCESS_KEY" => Some("secret".to_owned()),
            "AWS_SESSION_TOKEN" => token.map(str::to_owned),
            _ => None,
        })
        .unwrap();
        assert_eq!(credentials.access_key_id, "id");
        assert_eq!(credentials.secret_access_key.as_str(), "secret");
        assert_eq!(credentials.session_token.as_deref(), expect, "{token:?}");
    }
}

/// `http::validate_endpoint`, through the options and the constructor that use it.
#[test]
fn endpoints_must_be_bare_https_or_loopback_origins() {
    let validate = |endpoint: &str| {
        let mut options = AwsKmsOptions::new(KEY_ARN, "eu-west-2");
        options.endpoint = endpoint.to_owned();
        options.validate()
    };
    for accepted in [
        "https://kms.eu-west-2.amazonaws.com",
        "https://vpce-1.kms.eu-west-2.vpce.amazonaws.com:443/",
        "http://127.0.0.1:4566",
        "http://localhost:4566",
        "http://[::1]:4566",
    ] {
        assert_eq!(validate(accepted), Ok(()), "{}", accepted);
    }
    for refused in [
        "missing-scheme",
        "missing-scheme:4566",
        "https://",
        "https:///kms.example",
        "http://kms.eu-west-2.amazonaws.com",
        "http://169.254.170.2",
        "ftp://127.0.0.1",
        "https://kms.example/path",
        "https://kms.example?x=1",
        "https://kms.example#x",
        "https://user@kms.example",
    ] {
        assert_eq!(
            validate(refused),
            Err(Error::InvalidEndpoint),
            "{}",
            refused
        );
    }
    let mut options = AwsKmsOptions::new(KEY_ARN, "eu-west-2");
    options.endpoint = "http://kms.example".to_owned();
    let refused = AwsKmsKeyProvider::with_transports(
        options,
        AwsCredentialSource::Environment,
        Box::new(Unreachable),
        Box::new(Unreachable),
    );
    assert_eq!(refused.unwrap_err(), Error::InvalidEndpoint);
}

/// Only a ciphertext that does not authenticate is an authentication failure, and
/// only throttling and server errors are worth another try.
#[test]
fn service_refusals_are_classified() {
    let unavailable = || Error::ProviderUnavailable;
    for (status, code, expected) in [
        (
            400,
            "InvalidCiphertextException",
            Failure::Final(Error::AuthenticationFailed),
        ),
        (
            400,
            "IncorrectKeyException",
            Failure::Final(Error::WrongKek),
        ),
        (400, "AccessDeniedException", Failure::Final(unavailable())),
        (
            400,
            "ThrottlingException",
            Failure::Transient(unavailable()),
        ),
        (
            500,
            "InvalidCiphertextException",
            Failure::Transient(unavailable()),
        ),
        (
            503,
            "DependencyTimeoutException",
            Failure::Transient(unavailable()),
        ),
    ] {
        let body = format!(r#"{{"__type":"com.amazonaws.kms#{}"}}"#, code);
        assert_eq!(
            kms_error("TrentService.Decrypt", status, body.as_bytes()),
            expected,
            "{}",
            code
        );
    }
}

const CREDENTIALS: (u16, &str) = (
    200,
    r#"{"AccessKeyId":"a","SecretAccessKey":"s","Token":"t","Expiration":"2099-01-01T00:00:00Z"}"#,
);

fn scripted(service: Arc<Script>, metadata: Arc<Script>) -> AwsKmsKeyProvider {
    AwsKmsKeyProvider::with_transports(
        AwsKmsOptions::new(KEY_ARN, "eu-west-2"),
        AwsCredentialSource::Container {
            url: "http://169.254.170.2/v2/credentials/abc".to_owned(),
            token: None,
        },
        Box::new(service),
        Box::new(metadata),
    )
    .unwrap()
    .with_fixed_time(FIXED_TIME)
}

fn stored() -> WrappedKey {
    WrappedKey {
        provider_id: PROVIDER_ID.to_owned(),
        kek_id: KEY_ARN.to_owned(),
        bytes: vec![1],
    }
}

/// One throttled, failed or lost answer must not fail a key operation, and so a
/// boot. The plaintext is 32 bytes of 0x11.
#[tokio::test(start_paused = true)]
async fn a_transient_service_failure_is_retried() {
    let answer =
        r#"{"Plaintext":"ERERERERERERERERERERERERERERERERERERERERERE=","CiphertextBlob":"AQ=="}"#;
    let throttled = r#"{"__type":"ThrottlingException"}"#;
    for first in [Ok((400, throttled)), Ok((503, "")), Err(unavailable())] {
        let service = Script::slow(vec![first, Ok((200, answer))], Duration::ZERO);
        let metadata = Script::new(&[(429, ""), CREDENTIALS]);
        let provider = scripted(service.clone(), metadata.clone());
        let alice = context("https://pods.example/alice/");
        let key = provider.unwrap(&stored(), &alice).await.unwrap();
        assert_eq!(key.as_bytes(), &[0x11; 32]);
        assert_eq!((service.calls(), metadata.calls()), (2, 2));
        let (key, _) = provider.generate_data_key(&alice).await.unwrap();
        assert_eq!(key.as_bytes(), &[0x11; 32]);
    }
}

/// The credential endpoint can refuse connections while a container starts.
#[tokio::test(start_paused = true)]
async fn a_lost_connection_to_the_credential_endpoint_is_retried() {
    let answer = r#"{"Plaintext":"ERERERERERERERERERERERERERERERERERERERERERE="}"#;
    let alice = context("https://pods.example/alice/");
    let service = Script::new(&[(200, answer)]);
    let metadata = Script::slow(vec![Err(unavailable()), Ok(CREDENTIALS)], Duration::ZERO);
    let provider = scripted(service.clone(), metadata.clone());
    let key = provider.unwrap(&stored(), &alice).await.unwrap();
    assert_eq!(key.as_bytes(), &[0x11; 32]);
    assert_eq!((service.calls(), metadata.calls()), (1, 2));

    let service = Script::new(&[(200, answer)]);
    let metadata = Script::slow(vec![Err(unavailable())], Duration::ZERO);
    let provider = scripted(service.clone(), metadata.clone());
    assert_eq!(
        provider.unwrap(&stored(), &alice).await.unwrap_err(),
        Error::CredentialsUnavailable
    );
    assert_eq!((service.calls(), metadata.calls()), (0, 4));
}

fn unavailable() -> Error {
    Error::ProviderUnavailable
}

#[tokio::test(start_paused = true)]
async fn persistent_throttling_gives_up_and_a_refusal_is_not_repeated() {
    for (status, body, expected, calls) in [
        (400, r#"{"__type":"ThrottlingException"}"#, unavailable(), 4),
        (
            400,
            r#"{"__type":"AccessDeniedException"}"#,
            unavailable(),
            1,
        ),
        (
            400,
            r#"{"__type":"InvalidCiphertextException"}"#,
            Error::AuthenticationFailed,
            1,
        ),
        (
            400,
            r#"{"__type":"IncorrectKeyException"}"#,
            Error::WrongKek,
            1,
        ),
        (200, "not json", unavailable(), 1),
    ] {
        let service = Script::new(&[(status, body)]);
        let provider = scripted(service.clone(), Script::new(&[CREDENTIALS]));
        let alice = context("https://pods.example/alice/");
        assert_eq!(
            provider.unwrap(&stored(), &alice).await.unwrap_err(),
            expected
        );
        assert_eq!(service.calls(), calls, "{}", body);
    }
    // Refused credentials are final too, and the key service is never asked.
    let (service, metadata) = (Script::new(&[(500, "")]), Script::new(&[(403, "")]));
    let provider = scripted(service.clone(), metadata.clone());
    let alice = context("https://pods.example/alice/");
    assert_eq!(
        provider.generate_data_key(&alice).await.unwrap_err(),
        Error::CredentialsUnavailable
    );
    assert_eq!((service.calls(), metadata.calls()), (0, 1));
}

#[test]
fn region_is_read_from_a_key_arn() {
    assert_eq!(
        AwsKmsOptions::region_from_key_arn(KEY_ARN),
        Some("eu-west-2")
    );
    assert_eq!(
        AwsKmsOptions::region_from_key_arn("arn:aws-us-gov:kms:us-gov-west-1:1:key/k"),
        Some("us-gov-west-1")
    );
    assert_eq!(AwsKmsOptions::region_from_key_arn("alias/sparq-lws"), None);
    assert_eq!(
        AwsKmsOptions::region_from_key_arn("arn:aws:s3:::bucket"),
        None
    );
}

#[test]
fn timestamps_and_expiries_round_trip() {
    assert_eq!(
        amz_date(0).unwrap(),
        ("19700101".to_owned(), "19700101T000000Z".to_owned())
    );
    assert_eq!(
        amz_date(FIXED_TIME).unwrap(),
        ("20251216".to_owned(), "20251216T000000Z".to_owned())
    );
    assert_eq!(
        amz_date(1_709_164_799).unwrap().1,
        "20240228T235959Z".to_owned()
    );
    assert_eq!(parse_rfc3339("1970-01-01T00:00:00Z"), Some(0));
    assert_eq!(parse_rfc3339("2025-12-16T00:00:00Z"), Some(FIXED_TIME));
    assert_eq!(parse_rfc3339("2025-12-16T00:00:00.123Z"), Some(FIXED_TIME));
    assert_eq!(parse_rfc3339("not-a-timestamp-at-all"), None);
    for absent in [
        "2025-13-16T00:00:00Z",
        "2025-00-16T00:00:00Z",
        "2025-02-29T00:00:00Z",
        "2025-12-32T00:00:00Z",
        "2025-12-00T00:00:00Z",
        "2025-12-16T24:00:00Z",
        "2025-12-16T00:60:00Z",
        "2025-12-16T00:00:61Z",
        "2025-12-16T+1:00:00Z",
        "2025-12-16T00.00.00Z",
        "2025-12-16 00:00:00Z",
        "2025/12/16T00:00:00Z",
        "2025-12-16T00:00:0Z",
        "2025-12-16T00:00:00+01:00",
        "2025-12-16T00:00:0\u{20ac}Z",
        "1969-12-31T23:59:59Z",
    ] {
        assert_eq!(parse_rfc3339(absent), None, "{absent}");
    }
}

/// Every day of 140 years, against a calendar that is counted up day by day.
#[test]
fn each_day_has_its_date() {
    let (mut year, mut month, mut day) = (1970, 1, 1);
    for days in 0..51_134u64 {
        // A time of day that differs from one day to the next.
        let seconds = days * 7919 % 86_400;
        let (hour, minute, second) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
        let time = days * 86_400 + seconds;
        let date = format!("{year:04}{month:02}{day:02}");
        let stamp = format!("{date}T{hour:02}{minute:02}{second:02}Z");
        assert_eq!(amz_date(time).unwrap(), (date, stamp));
        let text = format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z");
        assert_eq!(parse_rfc3339(&text), Some(time), "{text}");
        let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
        let length = match month {
            2 => 28 + i32::from(leap),
            4 | 6 | 9 | 11 => 30,
            _ => 31,
        };
        day += 1;
        if day > length {
            (month, day) = (month + 1, 1);
        }
        if month > 12 {
            (year, month) = (year + 1, 1);
        }
    }
    assert_eq!((year, month, day), (2110, 1, 1));
}

#[test]
fn diagnostics_redact_credentials() {
    assert_eq!(
        format!("{:?}", static_credentials()),
        "AwsCredentials([REDACTED])"
    );
    let provider = AwsKmsKeyProvider::with_transports(
        AwsKmsOptions::new(KEY_ARN, "eu-west-2"),
        AwsCredentialSource::Environment,
        Box::new(Unreachable),
        Box::new(Unreachable),
    )
    .unwrap();
    assert_eq!(format!("{:?}", provider), "AwsKmsKeyProvider([REDACTED])");
    let source = AwsCredentialSource::Container {
        url: "http://169.254.170.2/v2/credentials/SECRET-PATH".to_owned(),
        token: Some(ContainerToken::Value("SECRET-TOKEN".to_owned())),
    };
    assert_eq!(format!("{:?}", source), "Container([REDACTED])");
    assert_eq!(
        format!("{:?}", ContainerToken::Value("SECRET-TOKEN".to_owned())),
        "Value([REDACTED])"
    );
    let signed = sign(
        &AwsKmsOptions::new(KEY_ARN, "eu-west-2"),
        &static_credentials(),
        "TrentService.Decrypt",
        b"{}".to_vec(),
        FIXED_TIME,
    )
    .unwrap();
    let rendered = format!("{:?}", signed);
    assert!(!rendered.contains("AWS4-HMAC-SHA256"), "{}", rendered);
    assert!(!rendered.contains("AKIAIOSFODNN7EXAMPLE"), "{}", rendered);
}

/// Live round trip against a LocalStack KMS endpoint, which no CI job provides, so
/// it is `#[ignore]`d and additionally refuses to run unless the endpoint is named:
///
/// ```text
/// SPARQ_LWS_CRYPT_KMS_ENDPOINT=http://127.0.0.1:4566 \
/// SPARQ_LWS_CRYPT_KMS_KEY_ID=<key id from awslocal kms create-key> \
/// AWS_ACCESS_KEY_ID=test AWS_SECRET_ACCESS_KEY=test \
/// cargo test -p sparq-lws-crypt --features aws-kms -- --ignored localstack
/// ```
#[tokio::test]
#[ignore = "requires a reachable LocalStack KMS endpoint"]
async fn localstack_round_trip() {
    let Ok(endpoint) = std::env::var("SPARQ_LWS_CRYPT_KMS_ENDPOINT") else {
        eprintln!("SPARQ_LWS_CRYPT_KMS_ENDPOINT is unset; skipping");
        return;
    };
    let key_id = std::env::var("SPARQ_LWS_CRYPT_KMS_KEY_ID")
        .expect("SPARQ_LWS_CRYPT_KMS_KEY_ID names the key created in LocalStack");
    let region = std::env::var("AWS_REGION").unwrap_or_else(|_| "us-east-1".to_owned());
    let mut options = AwsKmsOptions::new(key_id, region);
    options.endpoint = endpoint;
    let provider = AwsKmsKeyProvider::from_env(options).unwrap();
    let alice = context("https://pods.example/alice/");
    let (secret, wrapped) = provider.generate_data_key(&alice).await.unwrap();
    assert_eq!(
        provider.unwrap(&wrapped, &alice).await.unwrap().as_bytes(),
        secret.as_bytes()
    );
    assert_eq!(
        provider
            .unwrap(&wrapped, &context("https://pods.example/bob/"))
            .await
            .unwrap_err(),
        Error::AuthenticationFailed
    );
}

/// KMS keeps the earlier material of a rotated key, so a record under the configured key
/// is checked and kept. That needs no grant beyond the two the server always has.
#[tokio::test]
async fn rewrap_checks_and_keeps_a_record_of_the_configured_key() {
    let kms = Arc::new(FakeKms::new());
    let provider = provider(kms.clone());
    let alice = context("https://pods.example/alice/");
    let (_, wrapped) = provider.generate_data_key(&alice).await.unwrap();
    assert_eq!(provider.rewrap(&wrapped, &alice).await.unwrap(), wrapped);
    assert_eq!(
        kms.targets(),
        ["TrentService.GenerateDataKey", "TrentService.Decrypt"]
    );
    let bob = context("https://pods.example/bob/");
    assert_eq!(
        provider.rewrap(&wrapped, &bob).await,
        Err(Error::AuthenticationFailed)
    );
}

#[tokio::test]
async fn rewrap_moves_a_record_from_the_previous_key() {
    let kms = Arc::new(FakeKms::new());
    let alice = context("https://pods.example/alice/");
    let old = provider(kms.clone());
    let (key, record) = old.generate_data_key(&alice).await.unwrap();

    let new = over(kms.clone(), NEW_ARN, None);
    assert_eq!(new.check_kek(&record), Err(Error::WrongKek));
    assert_eq!(new.rewrap(&record, &alice).await, Err(Error::WrongKek));
    assert_eq!(kms.requests().len(), 1);

    let both = over(kms.clone(), NEW_ARN, Some(KEY_ARN));
    both.check_kek(&record).unwrap();
    assert_eq!(
        both.unwrap(&record, &alice).await.unwrap().as_bytes(),
        key.as_bytes()
    );
    let moved = both.rewrap(&record, &alice).await.unwrap();
    assert_eq!(moved.kek_id, NEW_ARN);
    assert_eq!(
        kms.targets()[2..],
        ["TrentService.ReEncrypt", "TrentService.Decrypt"]
    );
    let body: serde_json::Value = serde_json::from_slice(&kms.requests()[2].body).unwrap();
    let pair = serde_json::json!({ "pod": "https://pods.example/alice/", "scheme": "solid" });
    assert_eq!(
        body,
        serde_json::json!({
            "CiphertextBlob": BASE64.encode(&record.bytes),
            "SourceKeyId": KEY_ARN,
            "SourceEncryptionAlgorithm": "SYMMETRIC_DEFAULT",
            "SourceEncryptionContext": pair,
            "DestinationKeyId": NEW_ARN,
            "DestinationEncryptionAlgorithm": "SYMMETRIC_DEFAULT",
            "DestinationEncryptionContext": pair,
        })
    );
    assert_eq!(
        new.unwrap(&moved, &alice).await.unwrap().as_bytes(),
        key.as_bytes()
    );
    assert_eq!(
        old.unwrap(&moved, &alice).await.unwrap_err(),
        Error::WrongKek
    );
    // New data keys use the configured key while the previous one is still named.
    let (_, fresh) = both.generate_data_key(&alice).await.unwrap();
    assert_eq!(fresh.kek_id, NEW_ARN);
    let bob = context("https://pods.example/bob/");
    assert_eq!(
        both.rewrap(&record, &bob).await,
        Err(Error::AuthenticationFailed)
    );
}

/// A record is replaced only by one that `Decrypt` accepts: a workload that may write
/// under the new key but not read under it must not lose its only readable copy.
#[tokio::test]
async fn rewrap_refuses_a_replacement_that_cannot_be_read() {
    let service = Script::new(&[
        (200, r#"{"CiphertextBlob":"AAAA"}"#),
        (400, r#"{"__type":"AccessDeniedException"}"#),
    ]);
    let mut options = AwsKmsOptions::new(NEW_ARN, "eu-west-2");
    options.previous_key_id = Some(KEY_ARN.to_owned());
    let provider = AwsKmsKeyProvider::with_transports(
        options,
        AwsCredentialSource::Container {
            url: "http://169.254.170.2/v2/credentials/token".to_owned(),
            token: None,
        },
        Box::new(service.clone()),
        Box::new(StaticCredentialEndpoint),
    )
    .unwrap()
    .with_fixed_time(FIXED_TIME);
    assert_eq!(
        provider
            .rewrap(&stored(), &context("https://pods.example/alice/"))
            .await,
        Err(Error::ProviderUnavailable)
    );
    assert_eq!(service.calls(), 2);
}
