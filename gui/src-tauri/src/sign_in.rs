// The way back from a sign-in in the user's own browser (RFC 8252, section 7.3).
//
// An identity provider ends a sign-in by sending the browser to an address of the app. For the
// desktop app that is `http://127.0.0.1:<port>/`, where this module listens only while a sign-in is
// under way. It takes one request, the one with the random `state` that the webview made up for
// this sign-in, and hands its query to the webview. Other programs on this computer can connect
// too, but do not know the state, and the code in the query is worthless without the secret that
// only the webview has (PKCE).

use std::collections::HashMap;
use std::io::{ErrorKind, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tauri::State;

/// Long enough to find a password, create an account or read an e-mail.
const TIME_LIMIT: Duration = Duration::from_secs(15 * 60);
const PAUSE: Duration = Duration::from_millis(50);
/// For one browser request, so that a silent connection does not block the right one for long.
const REQUEST_TIME_LIMIT: Duration = Duration::from_secs(2);
const MAX_REQUEST: usize = 16 * 1024;

const PAGE: &str = "<!doctype html><html lang=\"en\"><meta charset=\"utf-8\"><title>sparq</title>\
<style>:root{color-scheme:light dark}body{font:16px/1.5 system-ui,sans-serif;margin:20vh auto;max-width:24rem;text-align:center}</style>\
<p>Go back to sparq: you can close this page.</p>\
<script>history.replaceState(null,\"\",\"/\")</script></html>";

struct Waiting {
    listener: Option<TcpListener>,
    ended: Arc<AtomicBool>,
}

/// The sign-ins under way, by their state.
#[derive(Default)]
pub struct SignIns(Mutex<HashMap<String, Waiting>>);

impl SignIns {
    fn entries(&self) -> std::sync::MutexGuard<'_, HashMap<String, Waiting>> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn begin(&self, state: String) -> Result<u16, String> {
        // It stands in a query as it is, and nobody may guess it.
        if state.len() < 32
            || !state
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
        {
            return Err("The sign-in has no proper state.".to_string());
        }
        let listen = || {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
            listener.set_nonblocking(true)?;
            let port = listener.local_addr()?.port();
            Ok((listener, port))
        };
        let (listener, port) = listen()
            .map_err(|e: std::io::Error| format!("The app cannot listen for the sign-in: {e}"))?;
        let waiting = Waiting {
            listener: Some(listener),
            ended: Arc::default(),
        };
        if let Some(earlier) = self.entries().insert(state, waiting) {
            earlier.ended.store(true, Ordering::Relaxed);
        }
        Ok(port)
    }

    fn end(&self, state: &str) {
        if let Some(waiting) = self.entries().remove(state) {
            waiting.ended.store(true, Ordering::Relaxed);
        }
    }

    /// The listener of a sign-in, for the one who waits for it.
    fn take(&self, state: &str) -> Result<(TcpListener, Arc<AtomicBool>), String> {
        let mut entries = self.entries();
        let waiting = entries.get_mut(state).ok_or("There is no such sign-in.")?;
        let listener = waiting
            .listener
            .take()
            .ok_or("Somebody waits for this sign-in already.")?;
        Ok((listener, waiting.ended.clone()))
    }
}

/// Wait for the request with `state`, and return its query.
fn wait(
    listener: &TcpListener,
    ended: &AtomicBool,
    state: &str,
    limit: Duration,
) -> Result<String, String> {
    let until = Instant::now() + limit;
    while !ended.load(Ordering::Relaxed) {
        if Instant::now() >= until {
            return Err("Nobody signed in for a long time. Start again.".to_string());
        }
        match listener.accept() {
            Ok((stream, _)) => {
                if let Some(query) = serve(stream, state) {
                    return Ok(query);
                }
            }
            Err(e) if e.kind() == ErrorKind::WouldBlock => std::thread::sleep(PAUSE),
            Err(e) => {
                return Err(format!(
                    "The app cannot listen for the sign-in any more: {e}"
                ))
            }
        }
    }
    Err("The sign-in was ended.".to_string())
}

/// Answer one request. Returns its query if it is the one that ends the sign-in.
fn serve(mut stream: TcpStream, state: &str) -> Option<String> {
    let head = read_head(&mut stream);
    let query = head.as_deref().and_then(|head| query_of(head, state));
    let (status, page) = if query.is_some() {
        ("200 OK", PAGE)
    } else {
        ("404 Not Found", "")
    };
    let answer = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n{page}",
        page.len()
    );
    // The query has arrived, whether or not the browser still takes the page.
    let _ = stream
        .write_all(answer.as_bytes())
        .and_then(|()| stream.flush());
    query.map(ToString::to_string)
}

/// The request up to the empty line, or `None` if it does not arrive in time or is too long.
fn read_head(stream: &mut TcpStream) -> Option<String> {
    let until = Instant::now() + REQUEST_TIME_LIMIT;
    stream.set_nonblocking(false).ok()?;
    let mut head = Vec::new();
    let mut piece = [0; 2048];
    while !head.windows(4).any(|end| end == b"\r\n\r\n") {
        let left = until.checked_duration_since(Instant::now())?;
        stream.set_read_timeout(Some(left.max(PAUSE))).ok()?;
        let read = stream.read(&mut piece).ok()?;
        if read == 0 || head.len() + read > MAX_REQUEST {
            return None;
        }
        head.extend_from_slice(&piece[..read]);
    }
    String::from_utf8(head).ok()
}

/// The query of `GET /?…` with this `state`.
fn query_of<'a>(head: &'a str, state: &str) -> Option<&'a str> {
    let mut request = head.lines().next()?.split(' ');
    let (method, target) = (request.next()?, request.next()?);
    let query = target.strip_prefix("/?").filter(|_| method == "GET")?;
    let given = query
        .split('&')
        .find_map(|part| part.strip_prefix("state="))?;
    (given == state).then_some(query)
}

/// Start to listen. Returns the port.
#[tauri::command]
pub fn begin_sign_in(sign_ins: State<'_, SignIns>, state: String) -> Result<u16, String> {
    sign_ins.begin(state)
}

/// Wait until the browser comes back, and return the query it brings.
#[tauri::command]
pub async fn await_sign_in(sign_ins: State<'_, SignIns>, state: String) -> Result<String, String> {
    let (listener, ended) = sign_ins.take(&state)?;
    let expected = state.clone();
    let waited = tauri::async_runtime::spawn_blocking(move || {
        wait(&listener, &ended, &expected, TIME_LIMIT)
    });
    let answer = waited.await.map_err(|e| format!("The sign-in failed: {e}"));
    sign_ins.end(&state);
    answer?
}

/// Stop listening. Does nothing if the sign-in is over.
#[tauri::command]
pub fn end_sign_in(sign_ins: State<'_, SignIns>, state: String) {
    sign_ins.end(&state);
}

#[cfg(test)]
mod tests {
    use super::*;

    const STATE: &str = "0123456789abcdefghijklmnopqrstuvwxyz-_ABCDE";
    const SHORT: Duration = Duration::from_secs(20);

    fn request(port: u16, text: &str) -> String {
        let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        stream.write_all(text.as_bytes()).unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).unwrap();
        answer
    }

    fn waiting(sign_ins: &SignIns) -> (u16, std::thread::JoinHandle<Result<String, String>>) {
        let port = sign_ins.begin(STATE.to_string()).unwrap();
        let (listener, ended) = sign_ins.take(STATE).unwrap();
        let thread = std::thread::spawn(move || wait(&listener, &ended, STATE, SHORT));
        (port, thread)
    }

    #[test]
    fn only_the_request_with_the_state_ends_the_sign_in() {
        let sign_ins = SignIns::default();
        let (port, answer) = waiting(&sign_ins);
        for other in [
            "GET / HTTP/1.1\r\n\r\n".to_string(),
            "GET /favicon.ico HTTP/1.1\r\n\r\n".to_string(),
            "GET /?code=x HTTP/1.1\r\n\r\n".to_string(),
            "GET /?code=x&state=other HTTP/1.1\r\n\r\n".to_string(),
            format!("GET /?code=x&state={STATE}x HTTP/1.1\r\n\r\n"),
            format!("GET /?code=x&xstate={STATE} HTTP/1.1\r\n\r\n"),
            format!("GET /other?state={STATE} HTTP/1.1\r\n\r\n"),
            format!("POST /?state={STATE} HTTP/1.1\r\n\r\n"),
        ] {
            assert!(
                request(port, &other).starts_with("HTTP/1.1 404 "),
                "{other}"
            );
            assert!(!answer.is_finished(), "{other}");
        }
        let page = request(
            port,
            &format!("GET /?code=a%20b&state={STATE}&iss=x HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n"),
        );
        assert!(
            page.starts_with("HTTP/1.1 200 OK\r\n") && page.ends_with(PAGE),
            "{page}"
        );
        assert_eq!(
            answer.join().unwrap().unwrap(),
            format!("code=a%20b&state={STATE}&iss=x")
        );
    }

    #[test]
    fn a_silent_or_endless_connection_does_not_keep_the_right_one_out() {
        let sign_ins = SignIns::default();
        let (port, answer) = waiting(&sign_ins);
        let _silent = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        let mut endless = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        // The app may hang up before all of it is written.
        let _ = endless.write_all(&vec![b'x'; MAX_REQUEST * 2]);
        request(port, &format!("GET /?state={STATE} HTTP/1.1\r\n\r\n"));
        assert!(answer.join().unwrap().is_ok());
    }

    #[test]
    fn the_user_can_stop_and_time_can_run_out() {
        let sign_ins = SignIns::default();
        let (port, answer) = waiting(&sign_ins);
        sign_ins.end(STATE);
        assert_eq!(
            answer.join().unwrap().unwrap_err(),
            "The sign-in was ended."
        );
        assert!(
            TcpStream::connect((Ipv4Addr::LOCALHOST, port)).is_err(),
            "nobody listens any more"
        );

        sign_ins.begin(STATE.to_string()).unwrap();
        let (listener, ended) = sign_ins.take(STATE).unwrap();
        let late = wait(&listener, &ended, STATE, Duration::ZERO).unwrap_err();
        assert!(late.contains("long time"), "{late}");
    }

    #[test]
    fn a_state_that_could_be_guessed_is_refused() {
        let sign_ins = SignIns::default();
        for state in ["", "short", &"a b".repeat(20), &"&".repeat(40)] {
            assert!(sign_ins.begin(state.to_string()).is_err(), "{state}");
        }
        assert!(sign_ins.take(STATE).is_err(), "no sign-in was started");
        sign_ins.begin(STATE.to_string()).unwrap();
        assert!(sign_ins.take(STATE).is_ok());
        assert!(sign_ins.take(STATE).is_err(), "only one may wait");
    }
}
