//! What a refused key-service request writes to the log.
//!
//! This is its own test binary because `tracing` caches for the whole process
//! whether a log statement is enabled. In the unit-test binary another test could
//! reach the statement first, with no subscriber, and leave it disabled. Here every
//! test starts with [`capture`], so the subscriber always comes first.
#![cfg(all(
    not(target_arch = "wasm32"),
    any(feature = "aws-kms", feature = "azure-kv")
))]

use std::{cell::RefCell, fmt, sync::OnceLock};

use async_trait::async_trait;
use sparq_lws_crypt::{
    Error, HttpRequest, HttpResponse, HttpTransport, KeyContext, KeyProvider, Result, WrappedKey,
};

thread_local! {
    static LOG: RefCell<String> = const { RefCell::new(String::new()) };
}

/// Appends the fields of every event to the log of the thread that emitted it.
struct ThreadLog;

impl tracing::Subscriber for ThreadLog {
    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn event(&self, event: &tracing::Event<'_>) {
        event.record(
            &mut |field: &tracing::field::Field, value: &dyn fmt::Debug| {
                LOG.with_borrow_mut(|log| log.push_str(&format!("{}={:?} ", field, value)));
            },
        );
    }
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
}

/// Install the subscriber once for the process and start this thread's log afresh.
/// Later callers wait until it is installed.
fn capture() {
    static INSTALLED: OnceLock<()> = OnceLock::new();
    INSTALLED.get_or_init(|| tracing::subscriber::set_global_default(ThreadLog).unwrap());
    LOG.take();
}

struct Answer(u16, String);

#[async_trait]
impl HttpTransport for Answer {
    async fn send(&self, _request: HttpRequest) -> Result<HttpResponse> {
        Ok(HttpResponse {
            status: self.0,
            body: self.1.clone().into_bytes().into(),
        })
    }
}

/// Run both operations and check that each one's refusal is logged by its code, and
/// that nothing else from the exchange is.
async fn check(
    provider: impl KeyProvider,
    stored: WrappedKey,
    operations: [&str; 2],
    (status, code): (u16, &str),
    unwrap_error: Error,
) {
    let context = KeyContext {
        pod: "https://pods.example/alice/".to_owned(),
        scheme: "solid".to_owned(),
    };
    LOG.take();
    assert_eq!(
        provider.generate_data_key(&context).await.unwrap_err(),
        Error::ProviderUnavailable
    );
    assert_eq!(
        provider.unwrap(&stored, &context).await.unwrap_err(),
        unwrap_error
    );
    let log = LOG.take();
    for operation in operations {
        let expected = format!(
            "operation=\"{}\" status={} code=\"{}\"",
            operation, status, code
        );
        assert!(log.contains(&expected), "{} in {}", expected, log);
    }
    assert!(!log.contains("SECRET"), "{}", log);
}

#[cfg(feature = "aws-kms")]
#[tokio::test(start_paused = true)]
async fn aws_refusals_are_logged_by_code() {
    use sparq_lws_crypt::{AwsCredentialSource, AwsKmsKeyProvider, AwsKmsOptions};

    capture();
    let key = "arn:aws:kms:eu-west-2:123456789012:key/SECRET-KEY-ID";
    for (status, code) in [
        (400, "AccessDeniedException"),
        (400, "ThrottlingException"),
        (500, "KMSInternalException"),
    ] {
        let refusal = format!(
            r#"{{"__type":"com.amazonaws.kms#{}","message":"SECRET detail"}}"#,
            code
        );
        let credentials = r#"{"AccessKeyId":"SECRET-ID","SecretAccessKey":"SECRET","Token":"SECRET-TOKEN","Expiration":"2099-01-01T00:00:00Z"}"#;
        let provider = AwsKmsKeyProvider::with_transports(
            AwsKmsOptions::new(key, "eu-west-2"),
            AwsCredentialSource::Container {
                url: "http://169.254.170.2/SECRET-PATH".to_owned(),
                token: None,
            },
            Box::new(Answer(status, refusal)),
            Box::new(Answer(200, credentials.to_owned())),
        )
        .unwrap();
        let stored = WrappedKey {
            provider_id: "aws-kms".to_owned(),
            kek_id: key.to_owned(),
            bytes: vec![1],
        };
        check(
            provider,
            stored,
            ["GenerateDataKey", "Decrypt"],
            (status, code),
            Error::ProviderUnavailable,
        )
        .await;
    }
}

#[cfg(feature = "azure-kv")]
#[tokio::test(start_paused = true)]
async fn azure_refusals_are_logged_by_code() {
    use sparq_lws_crypt::{
        AzureIdentitySource, AzureKeyVaultKeyProvider, AzureKeyVaultOptions, WrapAlgorithm,
    };

    capture();
    let key = "https://sparq-lws.vault.azure.net/keys/blob-kek";
    for (status, code, unwrap_error) in [
        (400, "BadParameter", Error::AuthenticationFailed),
        (403, "Forbidden", Error::ProviderUnavailable),
        (429, "Throttled", Error::ProviderUnavailable),
    ] {
        let refusal = format!(
            r#"{{"error":{{"code":"{}","message":"SECRET detail"}}}}"#,
            code
        );
        let token = r#"{"access_token":"SECRET-TOKEN","expires_on":"4102444800"}"#;
        let provider = AzureKeyVaultKeyProvider::with_transports(
            AzureKeyVaultOptions::new(key, WrapAlgorithm::A256Kw),
            AzureIdentitySource::InstanceMetadata,
            Box::new(Answer(status, refusal)),
            Box::new(Answer(200, token.to_owned())),
        )
        .unwrap();
        // The record's payload is two fields, each behind its big-endian length.
        let bytes = ["A256KW", "ciphertext"]
            .iter()
            .flat_map(|field| [&(field.len() as u32).to_be_bytes(), field.as_bytes()].concat())
            .collect();
        let stored = WrappedKey {
            provider_id: "azure-kv".to_owned(),
            kek_id: format!("{}/v1", key),
            bytes,
        };
        check(
            provider,
            stored,
            ["wrapkey", "unwrapkey"],
            (status, code),
            unwrap_error,
        )
        .await;
    }
}
