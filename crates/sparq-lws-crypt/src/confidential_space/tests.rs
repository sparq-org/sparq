use std::{sync::Mutex, time::Duration};

use serde_json::{json, Value as Json};

use super::*;
use crate::{
    gcp_kms::tests::{refusal, Google, KEY, POD},
    AttestedKeyProvider,
};

const PROVIDER: &str = "projects/123/locations/global/workloadIdentityPools/pods/providers/lws";
const JWT: &[u8] = b"eyJhbGciOiJSUzI1NiJ9.eyJhdWQiOiJ4In0.c2lnbmF0dXJl";

/// Gives this evidence and remembers what was asked.
struct Source {
    answer: Result<&'static [u8]>,
    asked: Arc<Mutex<Vec<EvidenceRequest>>>,
}

#[async_trait]
impl EvidenceSource for Source {
    async fn evidence(&self, request: &EvidenceRequest) -> Result<Evidence> {
        self.asked.lock().unwrap().push(request.clone());
        self.answer.map(|token| Evidence::new(token.to_vec()))
    }
}

fn release(google: &Arc<Google>, answer: Result<&'static [u8]>) -> ConfidentialSpaceRelease {
    let source = Source {
        answer,
        asked: Arc::default(),
    };
    let options = GcpKmsOptions::new(KEY);
    ConfidentialSpaceRelease::with_parts(options, PROVIDER, Box::new(source), google.clone())
        .unwrap()
}

fn context() -> KeyContext {
    KeyContext {
        pod: POD.to_owned(),
        scheme: "lws".to_owned(),
    }
}

#[tokio::test]
async fn evidence_becomes_a_credential_that_is_tried_out() {
    let google = Google::new();
    let release = release(&google, Ok(b"  eyJh.eyJi.c2ln\n"));
    let grant = release.establish().await.unwrap();
    assert_eq!(grant.lifetime, Duration::from_secs(3599));
    assert_eq!(grant.provider.id(), release.id());
    let calls = google.calls();
    let bearer = || "Bearer token-0".to_owned();
    assert_eq!(
        calls,
        [
            ("token".to_owned(), String::new()),
            ("encrypt".to_owned(), bearer()),
            ("decrypt".to_owned(), bearer()),
        ]
    );
    let requests = google.requests.lock().unwrap();
    assert_eq!(
        (requests[0].method, requests[0].url.as_str()),
        ("POST", EXCHANGE)
    );
    assert_eq!(requests[0].header("content-type"), Some("application/json"));
    let body: Json = serde_json::from_slice(&requests[0].body).unwrap();
    let expected = json!({
        "audience": format!("//iam.googleapis.com/{PROVIDER}"),
        "grantType": "urn:ietf:params:oauth:grant-type:token-exchange",
        "requestedTokenType": "urn:ietf:params:oauth:token-type:access_token",
        "scope": "https://www.googleapis.com/auth/cloud-platform",
        "subjectToken": "eyJh.eyJi.c2ln",
        "subjectTokenType": "urn:ietf:params:oauth:token-type:jwt",
    });
    assert_eq!(body, expected);
}

#[tokio::test]
async fn the_source_is_asked_for_the_exchanges_audience() {
    let asked = Arc::default();
    let source = Source {
        answer: Ok(JWT),
        asked: Arc::clone(&asked),
    };
    let options = GcpKmsOptions::new(KEY);
    let release =
        ConfidentialSpaceRelease::with_parts(options, PROVIDER, Box::new(source), Google::new())
            .unwrap();
    release.establish().await.unwrap();
    release.establish().await.unwrap();
    let asked: std::sync::MutexGuard<'_, Vec<EvidenceRequest>> = asked.lock().unwrap();
    assert!(asked.iter().all(|request| {
        request.audience.as_deref() == Some("https://sts.googleapis.com")
            && request.public_key.is_none()
    }));
    assert_ne!(asked[0].nonce, asked[1].nonce);
}

#[tokio::test(start_paused = true)]
async fn a_refusal_is_a_denial_and_an_outage_is_not() {
    let oauth = |status, code: &str| Ok((status, json!({ "error": code })));
    let token = || Ok((200, json!({ "access_token": "t", "expires_in": 60 })));
    // The provider's condition refuses the evidence, or the key's policy the image.
    for answers in [
        vec![oauth(400, "invalid_grant")],
        vec![oauth(401, "invalid_client")],
        vec![oauth(403, "unauthorized_client")],
        vec![token(), refusal(403, "PERMISSION_DENIED")],
        vec![token(), refusal(401, "UNAUTHENTICATED")],
    ] {
        let google = Google::new();
        let asked = answers.len();
        google.answer(answers);
        let denied = release(&google, Ok(JWT)).establish().await.map(|_| ());
        assert_eq!(denied, Err(Error::ReleaseDenied));
        assert_eq!(google.calls().len(), asked);
    }
    // Encrypting alone is not enough: the server could not open its data keys.
    let google = Google::new();
    let release_check = release(&google, Ok(JWT));
    google.answer([token()]);
    let provider = release_check.establish().await.unwrap().provider;
    let (_, wrapped) = provider.generate_data_key(&context()).await.unwrap();
    google.answer([refusal(403, "PERMISSION_DENIED")]);
    let denied = provider.unwrap(&wrapped, &context()).await.map(|_| ());
    assert_eq!(denied, Err(Error::ReleaseDenied));

    for (answer, tries) in [
        (oauth(503, "temporarily_unavailable"), 4),
        (oauth(429, "slow_down"), 4),
        (Err(Error::ProviderUnavailable), 4),
        (Ok((200, json!({ "access_token": "t" }))), 1),
    ] {
        let google = Google::new();
        google.answer(std::iter::repeat_n(answer, tries));
        let failed = release(&google, Ok(JWT)).establish().await.map(|_| ());
        assert_eq!(failed, Err(Error::ProviderUnavailable));
        assert_eq!(google.calls().len(), tries);
    }
}

#[tokio::test]
async fn without_a_signed_token_nothing_is_sent() {
    for answer in [
        Err(Error::AttestationUnavailable),
        Ok(&b""[..]),
        Ok(b"\n"),
        Ok(b"a.b.c\",\"scope\":\"x"),
        Ok(b"a.b\nc"),
    ] {
        let google = Google::new();
        let failed = release(&google, answer).establish().await.map(|_| ());
        assert_eq!(failed, Err(Error::AttestationUnavailable));
        assert!(google.calls().is_empty());
    }
}

#[tokio::test]
async fn the_launchers_file_is_read_again_for_every_grant() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("token");
    let source = LauncherToken::from_file(&file);
    let mut request = EvidenceRequest::new().unwrap();
    request.audience = Some(AUDIENCE.to_owned());
    let missing = source.evidence(&request).await.unwrap_err();
    assert_eq!(missing, Error::AttestationUnavailable);
    for token in ["first", "second"] {
        std::fs::write(&file, token).unwrap();
        let evidence = source.evidence(&request).await.unwrap();
        assert_eq!(evidence.as_bytes(), token.as_bytes());
    }
    // It cannot carry these.
    let mut bound = request.clone();
    bound.public_key = Some(vec![1]);
    request.audience = Some("https://pods.example".to_owned());
    for request in [bound, request] {
        let refused = source.evidence(&request).await.unwrap_err();
        assert_eq!(refused, Error::AttestationUnavailable);
    }
    assert_eq!(LauncherToken::default().file.to_str(), Some(TOKEN_FILE));
}

#[test]
fn only_a_full_name_of_an_identity_provider_is_accepted() {
    let new = |name: &str| ConfidentialSpaceRelease::new(GcpKmsOptions::new(KEY), name).map(|_| ());
    new(PROVIDER).unwrap();
    for name in [
        "",
        "lws",
        "//iam.googleapis.com/projects/123/locations/global/workloadIdentityPools/p/providers/l",
        "projects/123/locations/global/workloadIdentityPools/pods",
        "projects/123/locations/global/workloadIdentityPools/pods/providers/l\"",
    ] {
        assert_eq!(new(name), Err(Error::InvalidKeyName), "{name}");
    }
    let options = GcpKmsOptions::new("blobs");
    let refused = ConfidentialSpaceRelease::new(options, PROVIDER).unwrap_err();
    assert_eq!(refused, Error::InvalidKeyName);
}

/// The whole path, with the wrapper that renews grants.
#[tokio::test(start_paused = true)]
async fn records_open_across_renewals_until_the_image_is_withdrawn() {
    let google = Google::new();
    let provider = AttestedKeyProvider::connect(release(&google, Ok(JWT)))
        .await
        .unwrap();
    assert_eq!(provider.id(), "gcp-kms");
    let (key, wrapped) = provider.generate_data_key(&context()).await.unwrap();
    // A renewal falls into this time.
    tokio::time::sleep(Duration::from_secs(3_400)).await;
    let again = provider.unwrap(&wrapped, &context()).await.unwrap();
    assert_eq!(again.as_bytes(), key.as_bytes());
    let calls = google.calls();
    let exchanges = calls.iter().filter(|call| call.0 == "token").count();
    assert_eq!(exchanges, 2);
    assert_eq!(
        calls.last().unwrap().1,
        format!("Bearer token-{}", calls.len() - 4)
    );

    google.answer((0..1_000).map(|_| refusal(403, "PERMISSION_DENIED")));
    tokio::time::sleep(Duration::from_secs(3_700)).await;
    let denied = provider.unwrap(&wrapped, &context()).await.map(|_| ());
    assert_eq!(denied, Err(Error::ReleaseDenied));
}
