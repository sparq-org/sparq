use std::{
    io::{Read, Write},
    net::TcpListener,
    sync::{Arc, Mutex},
};

use super::*;

/// Records the fields of every event, so a test can check what is logged.
#[derive(Clone, Default)]
pub(crate) struct Log(Arc<Mutex<String>>);

impl Log {
    pub(crate) fn text(&self) -> String {
        self.0.lock().unwrap().clone()
    }
}

impl tracing::Subscriber for Log {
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
                let mut log = self.0.lock().unwrap();
                log.push_str(&format!("{}={:?} ", field, value));
            },
        );
    }
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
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
    for (length, accepted) in [(MAX_RESPONSE_BYTES, true), (MAX_RESPONSE_BYTES + 1, false)] {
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
