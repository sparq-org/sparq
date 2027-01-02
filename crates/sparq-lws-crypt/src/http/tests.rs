use std::{
    io::{Read, Write},
    net::TcpListener,
    sync::{Arc, Mutex},
};

use super::*;

/// A transport that replays scripted answers in order, repeats the last one, and
/// records when each request arrived.
#[cfg(any(feature = "aws-kms", feature = "azure-kv"))]
pub(crate) struct Script {
    answers: Mutex<Vec<Result<(u16, &'static str)>>>,
    seen: Mutex<Vec<tokio::time::Instant>>,
    /// How long each answer takes.
    latency: Duration,
}

#[cfg(any(feature = "aws-kms", feature = "azure-kv"))]
impl Script {
    pub(crate) fn new(answers: &[(u16, &'static str)]) -> Arc<Self> {
        Self::slow(answers.iter().copied().map(Ok).collect(), Duration::ZERO)
    }

    /// `Err` answers stand for a timeout or a broken connection.
    pub(crate) fn slow(
        mut answers: Vec<Result<(u16, &'static str)>>,
        latency: Duration,
    ) -> Arc<Self> {
        answers.reverse();
        Arc::new(Self {
            answers: Mutex::new(answers),
            seen: Mutex::new(Vec::new()),
            latency,
        })
    }

    pub(crate) fn calls(&self) -> usize {
        self.seen.lock().unwrap().len()
    }
}

#[cfg(any(feature = "aws-kms", feature = "azure-kv"))]
#[async_trait]
impl HttpTransport for Script {
    async fn send(&self, _request: HttpRequest) -> Result<HttpResponse> {
        self.seen.lock().unwrap().push(tokio::time::Instant::now());
        tokio::time::sleep(self.latency).await;
        let mut answers = self.answers.lock().unwrap();
        let answer = if answers.len() > 1 {
            answers.pop().unwrap()
        } else {
            match &answers[0] {
                Ok(answer) => Ok(*answer),
                Err(_) => Err(Error::ProviderUnavailable),
            }
        };
        answer.map(|(status, body)| HttpResponse {
            status,
            body: body.as_bytes().to_vec().into(),
        })
    }
}

fn get(url: String) -> HttpRequest {
    HttpRequest {
        method: "GET",
        url,
        headers: vec![("x-identity-header".to_owned(), "secret".to_owned())],
        body: Zeroizing::new(b"plaintext key".to_vec()),
    }
}

/// Answer every connection with `response` and count the connections.
fn serve(response: impl Fn(&str) -> Vec<u8> + Send + 'static) -> (String, Arc<Mutex<usize>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let count = Arc::new(Mutex::new(0));
    let (seen, own) = (count.clone(), origin.clone());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            *seen.lock().unwrap() += 1;
            let _ = stream.read(&mut [0; 4096]);
            let _ = stream.write_all(&response(&own));
        }
    });
    (origin, count)
}

fn transport() -> ReqwestTransport {
    ReqwestTransport::metadata(Duration::from_secs(10)).unwrap()
}

#[tokio::test]
async fn redirects_are_returned_and_never_followed() {
    let (origin, count) = serve(|own| {
        format!("HTTP/1.1 307 Temporary Redirect\r\nlocation: {own}/elsewhere\r\ncontent-length: 0\r\nconnection: close\r\n\r\n").into_bytes()
    });
    let response = transport().send(get(origin)).await.unwrap();
    assert_eq!(response.status, 307);
    assert_eq!(*count.lock().unwrap(), 1);
}

#[tokio::test]
async fn response_bodies_are_capped() {
    for (length, accepted) in [(65_536, true), (65_537, false)] {
        // No content-length: the limit has to hold for a body of unknown size.
        let (origin, _) = serve(move |_| {
            let mut response = b"HTTP/1.1 200 OK\r\nconnection: close\r\n\r\n".to_vec();
            response.resize(response.len() + length, b'a');
            response
        });
        let result = transport().send(get(origin)).await;
        assert_eq!(
            result.map(|response| response.body.len()).ok(),
            accepted.then_some(length)
        );
    }
}

#[tokio::test(start_paused = true)]
async fn transient_failures_are_retried_a_few_times_with_growing_jittered_waits() {
    let mut second = std::collections::BTreeSet::new();
    for _ in 0..32 {
        let mut starts = Vec::new();
        let result: Result<()> = with_retries(Duration::from_secs(10), || {
            starts.push(tokio::time::Instant::now());
            async { Err(Failure::Transient(Error::CredentialsUnavailable)) }
        })
        .await;
        assert_eq!(result, Err(Error::CredentialsUnavailable));
        let waits: Vec<_> = starts.windows(2).map(|pair| pair[1] - pair[0]).collect();
        assert_eq!(waits.len(), 3);
        for (wait, longest) in waits.iter().zip([200, 400, 800]) {
            // The timer rounds up to a whole millisecond.
            let allowed = Duration::from_millis(longest / 2)..=Duration::from_millis(longest + 1);
            assert!(allowed.contains(wait), "{:?} of {}", wait, longest);
        }
        second.insert(waits[0]);
    }
    assert!(second.len() > 1, "waits are not jittered: {:?}", second);
}

#[tokio::test(start_paused = true)]
async fn a_final_failure_or_a_success_ends_the_tries() {
    for (outcome, expected) in [(false, Err(Error::WrongKek)), (true, Ok(2))] {
        let mut calls = 0;
        let result = with_retries(Duration::from_secs(10), || {
            calls += 1;
            let call = calls;
            async move {
                match (call, outcome) {
                    (1, _) => Err(Failure::Transient(Error::ProviderUnavailable)),
                    (_, true) => Ok(call),
                    (_, false) => Err(Failure::Final(Error::WrongKek)),
                }
            }
        })
        .await;
        assert_eq!((result, calls), (expected, 2));
    }
}

/// The limit covers the whole operation, so slow tries cannot add up, and it also
/// ends a try whose transport never returns.
#[tokio::test(start_paused = true)]
async fn all_tries_together_end_within_twice_the_request_timeout() {
    for (latency, tries) in [(9, 3), (3600, 1)] {
        let start = tokio::time::Instant::now();
        let mut calls = 0;
        let result: Result<()> = with_retries(Duration::from_secs(10), || {
            calls += 1;
            async move {
                tokio::time::sleep(Duration::from_secs(latency)).await;
                Err(Failure::Transient(Error::ProviderUnavailable))
            }
        })
        .await;
        assert_eq!(result, Err(Error::ProviderUnavailable));
        assert_eq!(calls, tries);
        assert_eq!(start.elapsed().as_secs(), 20);
    }
}

#[test]
fn only_throttling_timeouts_and_server_errors_are_transient() {
    for status in [408, 429, 500, 502, 503, 504] {
        assert_eq!(
            Failure::from_status(status, Error::ProviderUnavailable),
            Failure::Transient(Error::ProviderUnavailable),
            "{}",
            status
        );
    }
    for status in [301, 400, 401, 403, 404, 409] {
        assert_eq!(
            Failure::from_status(status, Error::ProviderUnavailable),
            Failure::Final(Error::ProviderUnavailable),
            "{}",
            status
        );
    }
}

#[test]
fn only_short_words_are_logged_as_service_codes() {
    for code in ["AccessDeniedException", "invalid_request"] {
        assert_eq!(printable_code(code), code);
    }
    for value in ["", "a b", "c2VjcmV0MTIz", "eyJ.eyJ.sig", &"a".repeat(65)] {
        assert_eq!(printable_code(value), "unrecognised", "{}", value);
    }
}

#[test]
fn parsed_secrets_are_erased() {
    let mut value = serde_json::json!({"Plaintext": "key", "nested": [{"token": "t"}], "n": 1});
    erase(&mut value);
    assert_eq!(
        value,
        serde_json::json!({"Plaintext": "", "nested": [{"token": ""}], "n": 1})
    );
}

#[test]
fn request_diagnostics_show_only_the_method_and_origin() {
    let rendered = format!(
        "{:?}",
        get("http://169.254.170.2/v2/credentials/abc".to_owned())
    );
    assert!(rendered.contains("http://169.254.170.2"), "{}", rendered);
    for hidden in ["credentials", "secret", "plaintext"] {
        assert!(!rendered.contains(hidden), "{}", rendered);
    }
}

#[test]
fn response_diagnostics_show_only_the_status() {
    let response = HttpResponse {
        status: 403,
        body: Zeroizing::new(b"secret".to_vec()),
    };
    assert_eq!(format!("{response:?}"), "HttpResponse { status: 403, .. }");
    assert_eq!(format!("{:?}", transport()), "ReqwestTransport");
}
