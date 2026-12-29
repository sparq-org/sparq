//! Key maintenance over the real cloud providers, against an in-process key service.

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use sparq_lws_crypt::{HttpRequest, HttpResponse, HttpTransport};

use super::*;

const ROOT: &str = "https://pod.example/";
const ALICE_POD: &str = "https://pod.example/alice/";

type Shared = Arc<dyn KeyProvider>;
type CloudStore = CompositeStore<InMemorySparqClient, EncryptingBlobStore<Backend, Shared>>;

/// A key service whose ciphertext states the key and context that opens it, which is
/// what both services enforce. Azure keys carry versions.
#[derive(Clone, Default)]
struct Cloud {
    /// The version new Azure wraps get.
    version: Arc<AtomicU64>,
    /// Operations called on the key service.
    calls: Arc<std::sync::Mutex<Vec<String>>>,
    /// Calls to refuse, by operation.
    denied: Arc<std::sync::Mutex<Option<&'static str>>>,
}

fn answer(status: u16, body: serde_json::Value) -> HttpResponse {
    HttpResponse {
        status,
        body: serde_json::to_vec(&body).unwrap().into(),
    }
}

fn header<'a>(request: &'a HttpRequest, name: &str) -> Option<&'a str> {
    let found = request.headers.iter().find(|(key, _)| key == name);
    found.map(|(_, value)| value.as_str())
}

#[async_trait]
impl HttpTransport for Cloud {
    async fn send(&self, request: HttpRequest) -> sparq_lws_crypt::Result<HttpResponse> {
        if request.method == "GET" {
            // Both identity endpoints: each provider reads its own fields.
            return Ok(answer(
                200,
                serde_json::json!({
                    "AccessKeyId": "id", "SecretAccessKey": "secret",
                    "Expiration": "2099-01-01T00:00:00Z",
                    "access_token": "token", "expires_on": "4102444800",
                }),
            ));
        }
        let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap();
        let operation = match header(&request, "x-amz-target") {
            Some(target) => target.to_owned(),
            None => {
                let path = request.url.split_once('?').unwrap().0;
                path.rsplit_once('/').unwrap().1.to_owned()
            }
        };
        self.calls.lock().unwrap().push(operation.clone());
        if self
            .denied
            .lock()
            .unwrap()
            .is_some_and(|denied| operation.ends_with(denied))
        {
            return Ok(answer(403, serde_json::json!({})));
        }
        Ok(if operation.starts_with("TrentService.") {
            kms(&operation, &body)
        } else {
            self.vault(&request.url, &operation, &body)
        })
    }
}

/// KMS answers in padded base64.
fn blob(value: &serde_json::Value) -> String {
    base64::engine::general_purpose::STANDARD.encode(value.to_string())
}

fn kms(operation: &str, body: &serde_json::Value) -> HttpResponse {
    let seal = |key, context, plain: &serde_json::Value| {
        blob(&serde_json::json!({ "key": body[key], "context": body[context], "plain": plain }))
    };
    let open = |key, context| {
        let sealed = body["CiphertextBlob"].as_str().unwrap();
        let sealed = base64::engine::general_purpose::STANDARD
            .decode(sealed)
            .unwrap();
        let sealed: serde_json::Value = serde_json::from_slice(&sealed).unwrap();
        (sealed["key"] == body[key] && sealed["context"] == body[context])
            .then(|| sealed["plain"].clone())
    };
    let opened = match operation {
        "TrentService.GenerateDataKey" => {
            let mut key = [0; 32];
            getrandom::getrandom(&mut key).unwrap();
            let plain = base64::engine::general_purpose::STANDARD.encode(key).into();
            let sealed = seal("KeyId", "EncryptionContext", &plain);
            return answer(
                200,
                serde_json::json!({ "CiphertextBlob": sealed, "Plaintext": plain }),
            );
        }
        "TrentService.Decrypt" => open("KeyId", "EncryptionContext")
            .map(|plain| serde_json::json!({ "Plaintext": plain })),
        "TrentService.ReEncrypt" => open("SourceKeyId", "SourceEncryptionContext").map(|plain| {
            let sealed = seal("DestinationKeyId", "DestinationEncryptionContext", &plain);
            serde_json::json!({ "CiphertextBlob": sealed })
        }),
        other => panic!("unexpected KMS operation {other}"),
    };
    match opened {
        Some(body) => answer(200, body),
        None => answer(
            400,
            serde_json::json!({ "__type": "InvalidCiphertextException" }),
        ),
    }
}

impl Cloud {
    fn vault(&self, url: &str, operation: &str, body: &serde_json::Value) -> HttpResponse {
        let key = url.rsplit_once('/').unwrap().0;
        let value = body["value"].as_str().unwrap();
        let sealed = if operation == "wrapkey" {
            let key = format!("{key}/v{}", self.version.load(Ordering::SeqCst));
            let sealed = serde_json::json!({ "key": key, "plain": value }).to_string();
            Some((key, URL_SAFE_NO_PAD.encode(sealed)))
        } else {
            let sealed = URL_SAFE_NO_PAD.decode(value).unwrap();
            let sealed: serde_json::Value = serde_json::from_slice(&sealed).unwrap();
            let plain = sealed["plain"].as_str().unwrap().to_owned();
            (sealed["key"] == key).then(|| (key.to_owned(), plain))
        };
        match sealed {
            Some((kid, value)) => answer(200, serde_json::json!({ "kid": kid, "value": value })),
            None => answer(400, serde_json::json!({})),
        }
    }

    #[cfg(feature = "crypt-aws-kms")]
    fn aws(&self, key: &str, previous: Option<&str>) -> Shared {
        let mut options = sparq_lws_crypt::AwsKmsOptions::new(key, "eu-west-2");
        options.previous_key_id = previous.map(str::to_owned);
        let source = sparq_lws_crypt::AwsCredentialSource::Container {
            url: "http://169.254.170.2/credentials".into(),
            token: None,
        };
        Arc::new(
            sparq_lws_crypt::AwsKmsKeyProvider::with_transports(
                options,
                source,
                Box::new(self.clone()),
                Box::new(self.clone()),
            )
            .unwrap(),
        )
    }

    #[cfg(feature = "crypt-azure-kv")]
    fn azure(&self, key: &str, previous: Option<&str>) -> Shared {
        let algorithm = sparq_lws_crypt::WrapAlgorithm::A256Kw;
        let mut options = sparq_lws_crypt::AzureKeyVaultOptions::new(key, algorithm);
        options.previous_key_url = previous.map(str::to_owned);
        Arc::new(
            sparq_lws_crypt::AzureKeyVaultKeyProvider::with_transports(
                options,
                sparq_lws_crypt::AzureIdentitySource::InstanceMetadata,
                Box::new(self.clone()),
                Box::new(self.clone()),
            )
            .unwrap(),
        )
    }
}

async fn open(f: &Fixture, provider: Shared) -> Result<CloudStore, BlobError> {
    f.plain()
        .encrypt_blobs(provider, CryptScheme::Solid, f.options())
        .await
}

async fn post(store: &CloudStore, operation: &str, query: Option<&str>) -> u16 {
    let path = format!("/admin/crypt/{operation}");
    crate::crypt_http::serve(store, ROOT, &path, query)
        .await
        .as_u16()
}

/// Every record's KEK id, sorted.
async fn keks(store: &CloudStore) -> Vec<String> {
    let records = store.blob.records.all().await.unwrap();
    let kek = |record: &KeyRecord| WrappedKey::from_bytes(&record.wrapped).unwrap().kek_id;
    let mut keks: Vec<_> = records.iter().map(kek).collect();
    keks.sort();
    keks
}

/// Move a store with two pods from the key `old` to the key `new`, then rotate and
/// re-encrypt one pod. `denied` is a call the move needs.
async fn changes_keys(
    provider: impl Fn(&str, Option<&str>) -> Shared,
    cloud: &Cloud,
    (old, new): (&str, &str),
    denied: &'static str,
) {
    let f = Fixture::new();
    let store = open(&f, provider(old, None)).await.unwrap();
    for iri in [ALICE, BOB] {
        store
            .write(iri, Bytes::from_static(BODY), "text/plain")
            .await
            .unwrap();
    }
    drop(store);
    let refused = open(&f, provider(new, None)).await;
    assert!(matches!(refused, Err(BlobError::Backend(ref e)) if e == "wrong KEK"));

    let store = open(&f, provider(new, Some(old))).await.unwrap();
    let before = keks(&store).await;
    assert!(before.iter().all(|kek| kek.starts_with(old)));
    *cloud.denied.lock().unwrap() = Some(denied);
    assert_eq!(post(&store, "rewrap", None).await, 500);
    *cloud.denied.lock().unwrap() = None;
    assert_eq!(
        keks(&store).await,
        before,
        "a failed rewrap changes nothing"
    );
    assert_eq!(store.read(ALICE).await.unwrap().body, BODY);

    assert_eq!(post(&store, "rewrap", None).await, 204);
    let moved = keks(&store).await;
    assert_eq!(moved.len(), 2);
    assert!(moved.iter().all(|kek| kek.starts_with(new)), "{moved:?}");
    drop(store);

    // The previous key is no longer needed, and no longer enough.
    assert!(open(&f, provider(old, None)).await.is_err());
    let store = open(&f, provider(new, None)).await.unwrap();
    let old_blob = store.read(ALICE).await.unwrap().meta.blob_key;
    let pod = format!("pod={ALICE_POD}");
    assert_eq!(post(&store, "rotate-dek", Some(&pod)).await, 204);
    assert_eq!(keks(&store).await.len(), 3);
    assert_eq!(post(&store, "reencrypt", Some(&pod)).await, 202);
    store.lifecycle.wait_for_crypt().await;
    let alice = store.read(ALICE).await.unwrap();
    assert_eq!(alice.body, BODY);
    assert_ne!(alice.meta.blob_key, old_blob);
    let (_, current) = store
        .blob
        .read_for_reseal(&BlobScope(ALICE_POD.into()), &alice.meta.blob_key)
        .await
        .unwrap();
    assert!(current);
    assert_eq!(store.read(BOB).await.unwrap().body, BODY);
}

/// Boot unwraps one record however many pods there are, and the others on first use. A
/// record of another key still refuses the boot, before any call.
async fn boots_with_one_unwrap(
    provider: impl Fn(&str, Option<&str>) -> Shared,
    cloud: &Cloud,
    (old, new): (&str, &str),
    unwrap: &str,
) {
    const PODS: usize = 20;
    let f = Fixture::new();
    let iri = |pod: usize| format!("https://pod.example/{pod}/file");
    let store = open(&f, provider(old, None)).await.unwrap();
    for pod in 0..PODS {
        store
            .write(&iri(pod), Bytes::from_static(BODY), "text/plain")
            .await
            .unwrap();
    }
    // Make one record the newest, as records of one second otherwise tie.
    let mut newest = store.blob.records.all().await.unwrap().swap_remove(7);
    newest.created += 60;
    store.blob.records.update(&newest).await.unwrap();
    drop(store);

    let calls = || std::mem::take(&mut *cloud.calls.lock().unwrap());
    calls();
    let store = open(&f, provider(old, None)).await.unwrap();
    assert_eq!(calls(), [unwrap]);
    let cached: Vec<_> = store.blob.keys.lock().await.keys().copied().collect();
    assert_eq!(cached, [newest.id().unwrap()]);
    for _ in 0..2 {
        for pod in 0..PODS {
            assert_eq!(store.read(&iri(pod)).await.unwrap().body, BODY);
        }
    }
    assert_eq!(calls(), vec![unwrap; PODS - 1]);
    drop(store);

    // A key that no longer unwraps refuses the boot.
    *cloud.denied.lock().unwrap() = Some(if unwrap == "unwrapkey" {
        "unwrapkey"
    } else {
        "Decrypt"
    });
    assert!(open(&f, provider(old, None)).await.is_err());
    *cloud.denied.lock().unwrap() = None;

    // Move all records but the oldest-listed one, which alone must refuse the new key.
    let store = open(&f, provider(new, Some(old))).await.unwrap();
    let stale = store
        .blob
        .records
        .all()
        .await
        .unwrap()
        .into_iter()
        .find(|record| record.dek_id != newest.dek_id)
        .unwrap();
    assert_eq!(post(&store, "rewrap", None).await, 204);
    store.blob.records.update(&stale).await.unwrap();
    drop(store);
    calls();
    let refused = open(&f, provider(new, None)).await;
    assert!(matches!(refused, Err(BlobError::Backend(ref e)) if e == "wrong KEK"));
    assert!(calls().is_empty());
}

#[cfg(feature = "crypt-aws-kms")]
#[tokio::test]
async fn aws_boot_does_not_unwrap_a_key_per_pod() {
    let cloud = Cloud::default();
    let provider = |key: &str, previous: Option<&str>| cloud.aws(key, previous);
    let keys = ("alias/old", "alias/new");
    boots_with_one_unwrap(provider, &cloud, keys, "TrentService.Decrypt").await;
}

#[cfg(feature = "crypt-azure-kv")]
#[tokio::test]
async fn azure_boot_does_not_unwrap_a_key_per_pod() {
    let cloud = Cloud::default();
    let provider = |key: &str, previous: Option<&str>| cloud.azure(key, previous);
    let keys = (
        "https://old.vault.azure.net/keys/kek",
        "https://new.managedhsm.azure.net/keys/kek",
    );
    boots_with_one_unwrap(provider, &cloud, keys, "unwrapkey").await;
}

#[cfg(feature = "crypt-aws-kms")]
#[tokio::test]
async fn aws_records_move_to_a_new_key_and_pods_rotate() {
    let cloud = Cloud::default();
    for denied in ["ReEncrypt", "Decrypt"] {
        let provider = |key: &str, previous: Option<&str>| cloud.aws(key, previous);
        changes_keys(provider, &cloud, ("alias/old", "alias/new"), denied).await;
    }
}

/// KMS key rotation keeps the key, so a rewrap checks each record and changes none.
#[cfg(feature = "crypt-aws-kms")]
#[tokio::test]
async fn aws_rewrap_under_the_configured_key_changes_no_record() {
    let (f, cloud) = (Fixture::new(), Cloud::default());
    let store = open(&f, cloud.aws("alias/key", None)).await.unwrap();
    store
        .write(ALICE, Bytes::from_static(BODY), "text/plain")
        .await
        .unwrap();
    let wrapped = || async { store.blob.records.all().await.unwrap()[0].wrapped.clone() };
    let before = wrapped().await;
    assert_eq!(post(&store, "rewrap", None).await, 204);
    assert_eq!(wrapped().await, before);
}

#[cfg(feature = "crypt-azure-kv")]
#[tokio::test]
async fn azure_records_move_to_a_new_key_and_pods_rotate() {
    let cloud = Cloud::default();
    let keys = (
        "https://old.vault.azure.net/keys/kek",
        "https://new.managedhsm.azure.net/keys/kek",
    );
    for denied in ["wrapkey", "unwrapkey"] {
        let provider = |key: &str, previous: Option<&str>| cloud.azure(key, previous);
        changes_keys(provider, &cloud, keys, denied).await;
    }
}

#[cfg(feature = "crypt-azure-kv")]
#[tokio::test]
async fn azure_rewrap_follows_a_new_version_of_the_same_key() {
    const KEY: &str = "https://sparq.vault.azure.net/keys/kek";
    let (f, cloud) = (Fixture::new(), Cloud::default());
    let store = open(&f, cloud.azure(KEY, None)).await.unwrap();
    store
        .write(ALICE, Bytes::from_static(BODY), "text/plain")
        .await
        .unwrap();
    assert_eq!(keks(&store).await, [format!("{KEY}/v0")]);
    cloud.version.store(1, Ordering::SeqCst);
    assert_eq!(store.read(ALICE).await.unwrap().body, BODY);
    assert_eq!(post(&store, "rewrap", None).await, 204);
    assert_eq!(keks(&store).await, [format!("{KEY}/v1")]);
    drop(store);
    let store = open(&f, cloud.azure(KEY, None)).await.unwrap();
    assert_eq!(store.read(ALICE).await.unwrap().body, BODY);
}
