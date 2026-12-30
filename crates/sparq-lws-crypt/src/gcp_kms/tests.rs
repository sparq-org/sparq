//! Offline contract tests. The fake service encrypts with the real algorithm, AES-256-GCM with
//! the additional authenticated data, so another context or a changed byte fails as in Cloud KMS.

use std::collections::{BTreeMap, VecDeque};

use aws_lc_rs::aead::{Aad, Nonce, RandomizedNonceKey, AES_256_GCM, NONCE_LEN};
use serde_json::{json, Value as Json};

use super::*;
use crate::http::HttpResponse;

pub(crate) const KEY: &str = "projects/pods-1/locations/europe-west3/keyRings/lws/cryptoKeys/blobs";
const OLD: &str = "projects/example.com:old/locations/global/keyRings/lws/cryptoKeys/blobs_1";
pub(crate) const POD: &str = "https://pods.example/alice/";

/// Google's endpoints: the metadata server, the token exchange and Cloud KMS.
#[derive(Default)]
pub(crate) struct Google {
    pub(crate) requests: Mutex<Vec<HttpRequest>>,
    /// The primary version of each key that is not 1.
    primary: Mutex<BTreeMap<String, u32>>,
    /// Answers that come before the ordinary ones.
    first: Mutex<VecDeque<Result<(u16, Json)>>>,
    /// Changes an ordinary answer.
    change: Mutex<Option<fn(&mut Json)>>,
}

impl Google {
    pub(crate) fn new() -> Arc<Self> {
        Arc::default()
    }

    pub(crate) fn answer(&self, answers: impl IntoIterator<Item = Result<(u16, Json)>>) {
        self.first.lock().unwrap().extend(answers);
    }

    fn change(&self, change: fn(&mut Json)) {
        *self.change.lock().unwrap() = Some(change);
    }

    /// The operations that were asked for, with the credential of each.
    pub(crate) fn calls(&self) -> Vec<(String, String)> {
        let short = |request: &HttpRequest| {
            let end = request.url.rsplit(['/', ':']).next().unwrap().to_owned();
            let token = request.header("authorization").unwrap_or_default();
            (end, token.to_owned())
        };
        self.requests.lock().unwrap().iter().map(short).collect()
    }

    fn count(&self, operation: &str) -> usize {
        self.calls()
            .iter()
            .filter(|call| call.0 == operation)
            .count()
    }

    fn encryption(key: &str, version: u32) -> RandomizedNonceKey {
        let mut bytes = [version as u8; 32];
        bytes[0] = key.len() as u8;
        RandomizedNonceKey::new(&AES_256_GCM, &bytes).unwrap()
    }

    fn encrypt(&self, key: &str, body: &Json) -> (u16, Json) {
        let version = *self.primary.lock().unwrap().get(key).unwrap_or(&1);
        let plaintext = bytes(body, "plaintext");
        let aad = bytes(body, "additionalAuthenticatedData");
        let sums = [
            (&plaintext, "plaintextCrc32c"),
            (&aad, "additionalAuthenticatedDataCrc32c"),
        ];
        for (data, field) in sums {
            assert_eq!(body[field], crc32c(data).to_string(), "{field}");
        }
        let mut data = plaintext;
        let nonce = Self::encryption(key, version)
            .seal_in_place_append_tag(Aad::from(aad), &mut data)
            .unwrap();
        let ciphertext = [&version.to_be_bytes()[..], nonce.as_ref(), &data].concat();
        let answer = json!({
            "name": format!("{key}/cryptoKeyVersions/{version}"),
            "ciphertext": BASE64.encode(&ciphertext),
            "ciphertextCrc32c": crc32c(&ciphertext).to_string(),
            "verifiedPlaintextCrc32c": true,
            "verifiedAdditionalAuthenticatedDataCrc32c": true,
            "protectionLevel": "HSM",
        });
        (200, answer)
    }

    fn decrypt(key: &str, body: &Json) -> (u16, Json) {
        let ciphertext = bytes(body, "ciphertext");
        let (version, rest) = ciphertext.split_at(4);
        let (nonce, data) = rest.split_at(NONCE_LEN);
        let version = u32::from_be_bytes(version.try_into().unwrap());
        let nonce = Nonce::try_assume_unique_for_key(nonce).unwrap();
        let aad = Aad::from(bytes(body, "additionalAuthenticatedData"));
        let mut data = data.to_vec();
        match Self::encryption(key, version).open_in_place(nonce, aad, &mut data) {
            Ok(plaintext) => (
                200,
                json!({
                    "plaintext": BASE64.encode(&*plaintext),
                    "plaintextCrc32c": crc32c(plaintext).to_string(),
                    "usedPrimary": true,
                }),
            ),
            Err(_) => refusal(400, "INVALID_ARGUMENT").unwrap(),
        }
    }
}

fn bytes(body: &Json, field: &str) -> Vec<u8> {
    BASE64.decode(body[field].as_str().unwrap()).unwrap()
}

pub(crate) fn refusal(status: u16, code: &str) -> Result<(u16, Json)> {
    let message = "a text with details";
    let error = json!({ "code": status, "message": message, "status": code });
    Ok((status, json!({ "error": error })))
}

#[async_trait]
impl HttpTransport for Google {
    async fn send(&self, request: HttpRequest) -> Result<HttpResponse> {
        let first = self.first.lock().unwrap().pop_front();
        let ordinary = || {
            let body = || serde_json::from_slice::<Json>(&request.body).unwrap();
            if let Some(path) = request.url.strip_prefix(SERVICE) {
                assert_eq!(request.method, "POST");
                assert_eq!(request.header("content-type"), Some("application/json"));
                match path.rsplit_once(':').unwrap() {
                    (key, "encrypt") => self.encrypt(key, &body()),
                    (key, "decrypt") => Self::decrypt(key, &body()),
                    _ => panic!("unexpected operation {path}"),
                }
            } else {
                let number = self.requests.lock().unwrap().len();
                let answer = json!({
                    "access_token": format!("token-{number}"),
                    "expires_in": 3599,
                    "token_type": "Bearer",
                });
                (200, answer)
            }
        };
        let (status, mut json) = match first {
            Some(answer) => {
                self.requests.lock().unwrap().push(request);
                answer?
            }
            None => {
                let mut answer = ordinary();
                if let Some(change) = *self.change.lock().unwrap() {
                    change(&mut answer.1);
                }
                self.requests.lock().unwrap().push(request);
                answer
            }
        };
        let body = serde_json::to_vec(&json.take()).unwrap().into();
        Ok(HttpResponse { status, body })
    }
}

fn context(pod: &str) -> KeyContext {
    KeyContext {
        pod: pod.to_owned(),
        scheme: "solid".to_owned(),
    }
}

fn with_options(google: &Arc<Google>, options: GcpKmsOptions) -> GcpKmsKeyProvider {
    GcpKmsKeyProvider::with_transports(options, google.clone(), Box::new(google.clone())).unwrap()
}

fn provider(google: &Arc<Google>) -> GcpKmsKeyProvider {
    with_options(google, GcpKmsOptions::new(KEY))
}

#[tokio::test]
async fn a_data_key_comes_back_only_for_its_own_context() {
    let google = Google::new();
    let provider = provider(&google);
    let alice = context(POD);
    let (key, wrapped) = provider.generate_data_key(&alice).await.unwrap();
    let (other, _) = provider.generate_data_key(&alice).await.unwrap();
    assert_ne!(key.as_bytes(), other.as_bytes());
    assert_eq!(wrapped.provider_id, "gcp-kms");
    assert_eq!(wrapped.kek_id, format!("{KEY}/cryptoKeyVersions/1"));

    let stored = WrappedKey::from_bytes(&wrapped.to_bytes().unwrap()).unwrap();
    let again = provider.unwrap(&stored, &alice).await.unwrap();
    assert_eq!(again.as_bytes(), key.as_bytes());

    let mut lws = context(POD);
    lws.scheme = "lws".to_owned();
    for foreign in [context("https://pods.example/bob/"), lws] {
        let error = provider.unwrap(&stored, &foreign).await.unwrap_err();
        assert_eq!(error, Error::AuthenticationFailed);
    }
    let mut changed = stored;
    *changed.bytes.last_mut().unwrap() ^= 1;
    let error = provider.unwrap(&changed, &alice).await.unwrap_err();
    assert_eq!(error, Error::AuthenticationFailed);
}

#[tokio::test]
async fn requests_have_the_documented_form() {
    let google = Google::new();
    let provider = provider(&google);
    let (key, wrapped) = provider.generate_data_key(&context(POD)).await.unwrap();
    provider.unwrap(&wrapped, &context(POD)).await.unwrap();
    let requests = google.requests.lock().unwrap();
    let [token, encrypt, decrypt] = &requests[..] else {
        panic!("{requests:?}");
    };
    assert_eq!((token.method, token.url.as_str()), ("GET", METADATA_TOKEN));
    assert_eq!(token.header("metadata-flavor"), Some("Google"));
    assert_eq!(encrypt.url, format!("{SERVICE}{KEY}:encrypt"));
    assert_eq!(decrypt.url, format!("{SERVICE}{KEY}:decrypt"));
    for request in [encrypt, decrypt] {
        assert_eq!(request.header("authorization"), Some("Bearer token-0"));
    }
    let aad = context(POD).to_bytes().unwrap();
    let body = |request: &HttpRequest| serde_json::from_slice::<Json>(&request.body).unwrap();
    let expected = json!({
        "plaintext": BASE64.encode(key.as_bytes()),
        "plaintextCrc32c": crc32c(key.as_bytes()).to_string(),
        "additionalAuthenticatedData": BASE64.encode(&aad),
        "additionalAuthenticatedDataCrc32c": crc32c(&aad).to_string(),
    });
    assert_eq!(body(encrypt), expected);
    let expected = json!({
        "ciphertext": BASE64.encode(&wrapped.bytes),
        "additionalAuthenticatedData": BASE64.encode(&aad),
    });
    assert_eq!(body(decrypt), expected);
    // One buffer of the right size: growing it would leave copies of the data key behind.
    let long = [7; 100];
    let body = super::body(&[("a", Value::Bytes(&long)), ("b", Value::Checksum(u32::MAX))]);
    assert!(body.capacity() < body.len() + 16, "{}", body.capacity());
}

#[test]
fn the_checksum_is_crc32c() {
    // The check value of CRC-32/ISCSI, and a vector of RFC 3720, B.4.
    assert_eq!(crc32c(b"123456789"), 0xe306_9283);
    assert_eq!(crc32c(&[0; 32]), 0x8a91_36aa);
}

#[test]
fn only_a_full_key_name_is_accepted() {
    for name in [KEY, OLD] {
        let mut options = GcpKmsOptions::new(name);
        options.previous_key_name = Some(KEY.to_owned());
        options.validate().unwrap();
    }
    let ring = "projects/p/locations/l/keyRings/r";
    for name in [
        String::new(),
        ring.to_owned(),
        format!("{ring}/cryptoKeys/"),
        format!("{ring}/cryptoKeys/.."),
        format!("{ring}/cryptoKeys/a%2f"),
        format!("{ring}/cryptoKeys/a?b"),
        format!("{ring}/cryptoKeys/a/"),
        format!("{ring}/cryptoKeys/a/cryptoKeyVersions/1"),
        format!("/{KEY}"),
        format!("{SERVICE}{KEY}"),
        "projects/p/locations/l/keyrings/r/cryptoKeys/a".to_owned(),
    ] {
        let mut options = GcpKmsOptions::new(KEY);
        options.previous_key_name = Some(name.clone());
        for options in [GcpKmsOptions::new(&name), options] {
            assert_eq!(options.validate(), Err(Error::InvalidKeyName), "{name}");
            let google = Google::new();
            let built =
                GcpKmsKeyProvider::with_transports(options, google.clone(), Box::new(google));
            assert_eq!(built.unwrap_err(), Error::InvalidKeyName, "{name}");
        }
    }
}

#[tokio::test]
async fn records_of_other_keys_are_refused_without_a_request() {
    let google = Google::new();
    let provider = provider(&google);
    let record = |provider_id: &str, kek_id: String| WrappedKey {
        provider_id: provider_id.to_owned(),
        kek_id,
        bytes: vec![1],
    };
    for (record, error) in [
        (
            record("local", format!("{KEY}/cryptoKeyVersions/1")),
            Error::WrongProvider,
        ),
        (
            record("gcp-kms", format!("{OLD}/cryptoKeyVersions/1")),
            Error::WrongKek,
        ),
        (record("gcp-kms", KEY.to_owned()), Error::WrongKek),
        (
            record("gcp-kms", format!("{KEY}/cryptoKeyVersions/")),
            Error::WrongKek,
        ),
        (
            record("gcp-kms", format!("{KEY}/cryptoKeyVersions/1/x")),
            Error::WrongKek,
        ),
        (
            record("gcp-kms", format!("{KEY}2/cryptoKeyVersions/1")),
            Error::WrongKek,
        ),
    ] {
        assert_eq!(provider.check_kek(&record), Err(error));
        let refused = provider.unwrap(&record, &context(POD)).await;
        assert_eq!(refused.unwrap_err(), error);
        let refused = provider.rewrap(&record, &context(POD)).await;
        assert_eq!(refused.unwrap_err(), error);
    }
    let mut empty = record("gcp-kms", format!("{KEY}/cryptoKeyVersions/1"));
    provider.check_kek(&empty).unwrap();
    empty.bytes.clear();
    let refused = provider.unwrap(&empty, &context(POD)).await;
    assert_eq!(refused.unwrap_err(), Error::MalformedInput);
    assert!(google.calls().is_empty());
}

#[tokio::test]
async fn records_move_to_the_primary_version_and_to_a_new_key() {
    let google = Google::new();
    let alice = context(POD);
    let old = with_options(&google, GcpKmsOptions::new(OLD));
    let (key, first) = old.generate_data_key(&alice).await.unwrap();
    // Nothing to do.
    assert!(old.rewrap(&first, &alice).await.unwrap() == first);

    google.primary.lock().unwrap().insert(OLD.to_owned(), 2);
    let second = old.rewrap(&first, &alice).await.unwrap();
    assert_eq!(second.kek_id, format!("{OLD}/cryptoKeyVersions/2"));

    let mut options = GcpKmsOptions::new(KEY);
    options.previous_key_name = Some(OLD.to_owned());
    let new = with_options(&google, options);
    let third = new.rewrap(&second, &alice).await.unwrap();
    assert_eq!(third.kek_id, format!("{KEY}/cryptoKeyVersions/1"));
    for record in [first, second, third] {
        let again = new.unwrap(&record, &alice).await.unwrap();
        assert_eq!(again.as_bytes(), key.as_bytes());
        // Another pod cannot have a record moved.
        let refused = new
            .rewrap(&record, &context("https://pods.example/bob/"))
            .await;
        assert_eq!(refused.unwrap_err(), Error::AuthenticationFailed);
    }
}

#[tokio::test]
async fn a_new_record_that_cannot_be_read_does_not_replace_the_old_one() {
    let google = Google::new();
    let provider = provider(&google);
    let alice = context(POD);
    let (_, wrapped) = provider.generate_data_key(&alice).await.unwrap();
    google.primary.lock().unwrap().insert(KEY.to_owned(), 2);
    google.change(|answer| {
        // Another data key, with the right checksum, for what version 2 has wrapped.
        if answer["usedPrimary"] == true {
            static CALLS: Mutex<u8> = Mutex::new(0);
            let mut calls = CALLS.lock().unwrap();
            *calls += 1;
            if *calls == 2 {
                answer["plaintext"] = BASE64.encode([9; 32]).into();
                answer["plaintextCrc32c"] = crc32c(&[9; 32]).to_string().into();
            }
        }
    });
    let refused = provider.rewrap(&wrapped, &alice).await.unwrap_err();
    assert_eq!(refused, Error::AuthenticationFailed);
}

/// A change of the answer, the error for it, and how often the request is sent.
type Damage = (fn(&mut Json), Error, usize);

#[tokio::test(start_paused = true)]
async fn an_answer_that_was_damaged_or_is_for_another_key_is_not_used() {
    let alice = context(POD);
    let (_, wrapped) = provider(&Google::new())
        .generate_data_key(&alice)
        .await
        .unwrap();
    let sealed: [Damage; 7] = [
        (
            |a| a["ciphertextCrc32c"] = "1".into(),
            Error::ProviderUnavailable,
            4,
        ),
        (
            |a| a["ciphertextCrc32c"] = Json::Null,
            Error::ProviderUnavailable,
            4,
        ),
        (
            |a| a["verifiedPlaintextCrc32c"] = false.into(),
            Error::ProviderUnavailable,
            4,
        ),
        (
            |a| a["verifiedAdditionalAuthenticatedDataCrc32c"] = Json::Null,
            Error::ProviderUnavailable,
            4,
        ),
        (
            |a| a["name"] = format!("{OLD}/cryptoKeyVersions/1").into(),
            Error::WrongKek,
            1,
        ),
        (|a| a["name"] = Json::Null, Error::ProviderUnavailable, 1),
        (
            |a| {
                a["ciphertext"] = "".into();
                a["ciphertextCrc32c"] = "0".into();
            },
            Error::MalformedInput,
            1,
        ),
    ];
    for (change, error, tries) in sealed {
        let google = Google::new();
        google.change(change);
        let refused = provider(&google)
            .generate_data_key(&alice)
            .await
            .map(|_| ());
        assert_eq!((refused, google.count("encrypt")), (Err(error), tries));
    }
    let opened: [Damage; 4] = [
        (
            |a| a["plaintextCrc32c"] = "1".into(),
            Error::ProviderUnavailable,
            4,
        ),
        (
            |a| a["plaintextCrc32c"] = Json::Null,
            Error::ProviderUnavailable,
            4,
        ),
        (
            |a| a["plaintext"] = Json::Null,
            Error::ProviderUnavailable,
            1,
        ),
        (
            |a| {
                a["plaintext"] = BASE64.encode([1; 31]).into();
                a["plaintextCrc32c"] = crc32c(&[1; 31]).to_string().into();
            },
            Error::MalformedInput,
            1,
        ),
    ];
    for (change, error, tries) in opened {
        let google = Google::new();
        google.change(change);
        let refused = provider(&google).unwrap(&wrapped, &alice).await.map(|_| ());
        assert_eq!((refused, google.count("decrypt")), (Err(error), tries));
    }
}

#[tokio::test(start_paused = true)]
async fn only_an_invalid_ciphertext_counts_as_tampering() {
    let alice = context(POD);
    let google = Google::new();
    let provider = provider(&google);
    let (_, wrapped) = provider.generate_data_key(&alice).await.unwrap();
    for (status, code, on_encrypt, on_decrypt, tries) in [
        (
            400,
            "INVALID_ARGUMENT",
            Error::ProviderUnavailable,
            Error::AuthenticationFailed,
            1,
        ),
        // For example a key version that is disabled or destroyed.
        (
            400,
            "FAILED_PRECONDITION",
            Error::ProviderUnavailable,
            Error::ProviderUnavailable,
            1,
        ),
        (
            403,
            "PERMISSION_DENIED",
            Error::ProviderUnavailable,
            Error::ProviderUnavailable,
            1,
        ),
        (
            404,
            "NOT_FOUND",
            Error::ProviderUnavailable,
            Error::ProviderUnavailable,
            1,
        ),
        (
            429,
            "RESOURCE_EXHAUSTED",
            Error::ProviderUnavailable,
            Error::ProviderUnavailable,
            4,
        ),
        (
            503,
            "UNAVAILABLE",
            Error::ProviderUnavailable,
            Error::ProviderUnavailable,
            4,
        ),
    ] {
        let before = google.calls().len();
        google.answer((0..tries).map(|_| refusal(status, code)));
        let refused = provider.generate_data_key(&alice).await.map(|_| ());
        assert_eq!(refused, Err(on_encrypt), "{code}");
        google.answer((0..tries).map(|_| refusal(status, code)));
        let refused = provider.unwrap(&wrapped, &alice).await.map(|_| ());
        assert_eq!(refused, Err(on_decrypt), "{code}");
        assert_eq!(google.calls().len() - before, 2 * tries, "{code}");
    }
    // One lost connection and one busy answer do not matter.
    google.answer([Err(Error::ProviderUnavailable), refusal(503, "UNAVAILABLE")]);
    provider.unwrap(&wrapped, &alice).await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn the_service_accounts_token_is_used_until_shortly_before_it_ends() {
    let google = Google::new();
    let provider = provider(&google);
    let use_key = || async { provider.generate_data_key(&context(POD)).await.map(|_| ()) };
    use_key().await.unwrap();
    tokio::time::sleep(Duration::from_secs(3599 - 241)).await;
    use_key().await.unwrap();
    assert_eq!(google.count("token"), 1);
    tokio::time::sleep(Duration::from_secs(2)).await;
    use_key().await.unwrap();
    assert_eq!(google.count("token"), 2);
    assert_eq!(google.calls().last().unwrap().1, "Bearer token-3");

    // Without a token there is no request to Cloud KMS.
    let google = Google::new();
    let provider = with_options(&google, GcpKmsOptions::new(KEY));
    for (answer, tries) in [
        (Ok((404, json!({}))), 1),
        (
            Ok((200, json!({ "access_token": "", "expires_in": 100 }))),
            1,
        ),
        (Ok((200, json!({ "access_token": "a" }))), 1),
        (Ok((500, json!({}))), 4),
        (Err(Error::ProviderUnavailable), 4),
    ] {
        google.answer(std::iter::repeat_n(answer, tries));
        let refused = provider.generate_data_key(&context(POD)).await.map(|_| ());
        assert_eq!(refused, Err(Error::CredentialsUnavailable));
    }
    assert_eq!(google.calls().len(), google.count("token"));
}

#[test]
fn nothing_secret_is_printed() {
    let provider = provider(&Google::new());
    assert_eq!(format!("{provider:?}"), "GcpKmsKeyProvider([REDACTED])");
}
