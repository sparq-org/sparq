// Requests to other servers, made for the webview once the user has agreed to the server.
//
// The page itself can reach no other server: the CSP in tauri.conf.json allows only the app's own
// files and IPC, and `stay_in_the_app` below keeps the window from leaving for another address.
// The app replaces `fetch` for other servers (gui/app/src/lib/native-fetch.ts) with `http_request`.
//
// CONSENT. A webview script can invoke any command here, so the question is asked in Rust, in a
// dialog of the operating system that no script can answer. It is asked once per server (scheme,
// host and port), also for every server that a redirect leads to. `query_service` asks here too,
// for the entries of its allowlist. The answers are kept in a file outside `workspaces/`, the only
// directory that the webview may write (capabilities/default.json).
//
// These requests are not bound by the same-origin policy: after the user has agreed, the page may
// read any answer of that server, whether or not it sends CORS headers. No cookies are kept.

use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

use tauri::{AppHandle, Manager, Runtime, State, Url, WebviewWindow};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};

/// The file with the user's answers, in the app's local data directory.
const ALLOWED_SERVERS: &str = "allowed-servers.json";
/// What an answer is about, if not requests of the app to a server.
const SERVICE: &str = "SERVICE ";
const BROWSER: &str = "BROWSER ";
/// How many entries of a SERVICE allowlist one dialog shows.
const ENTRIES_PER_DIALOG: usize = 10;

/// Puts a question to the user and returns whether they agreed. Blocks, so never call it on the
/// main thread.
pub type Ask = dyn Fn(&str) -> bool + Send + Sync;

#[derive(Default)]
struct Answers {
    /// Where to keep the servers. `None` until the app has started, and in tests.
    file: Option<PathBuf>,
    allowed: BTreeSet<String>,
    /// When the user last refused a server. Not kept: the next request asks again.
    refused: HashMap<String, Instant>,
}

/// The servers that the user agreed to (Tauri managed state).
#[derive(Clone, Default)]
pub struct Consent {
    answers: Arc<Mutex<Answers>>,
    /// Held while a dialog is open, so that there is never more than one.
    asking: Arc<Mutex<()>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // No section leaves the data half changed, so a panic elsewhere does not spoil it.
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

impl Consent {
    /// Read the kept answers. A missing or damaged file counts as empty: the user is asked again.
    pub fn load(&self, file: PathBuf) {
        let mut answers = lock(&self.answers);
        answers.allowed = std::fs::read(&file)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        answers.file = Some(file);
    }

    fn allows(&self, server: &str) -> bool {
        lock(&self.answers).allowed.contains(server)
    }

    /// Make sure that the user agrees to all `servers`, with one question for those they were not
    /// asked about before. Requests that wait for the same dialog share its answer. Returns the
    /// servers that they refused.
    fn permit(
        &self,
        servers: &[String],
        question: impl FnOnce(&[String]) -> String,
        ask: &Ask,
    ) -> Result<Vec<String>, String> {
        let since = Instant::now();
        let unknown = || -> Vec<String> {
            let answers = lock(&self.answers);
            let known = |server: &&String| !answers.allowed.contains(*server);
            servers.iter().filter(known).cloned().collect()
        };
        if unknown().is_empty() {
            return Ok(Vec::new());
        }
        let _one_dialog = lock(&self.asking);
        let new = unknown();
        if new.is_empty() {
            return Ok(new);
        }
        let refused_meanwhile = |server| {
            let answers = lock(&self.answers);
            answers.refused.get(server).is_some_and(|at| *at >= since)
        };
        if new.iter().any(refused_meanwhile) {
            return Ok(new);
        }
        if !ask(&question(&new)) {
            let now = Instant::now();
            let refused = new.iter().map(|server| (server.clone(), now));
            lock(&self.answers).refused.extend(refused);
            return Ok(new);
        }
        self.change(|allowed| allowed.extend(new))?;
        Ok(Vec::new())
    }

    /// Change the kept answers, in memory and on disk.
    fn change(&self, change: impl FnOnce(&mut BTreeSet<String>)) -> Result<(), String> {
        let mut answers = lock(&self.answers);
        change(&mut answers.allowed);
        let Some(file) = &answers.file else {
            return Ok(());
        };
        let json = serde_json::to_vec_pretty(&answers.allowed).map_err(|e| e.to_string())?;
        file.parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::write(file, json))
            .map_err(|e| format!("The list of allowed servers could not be saved: {e}"))
    }

    /// Ask about the entries of a SERVICE allowlist (`host`, `host:port` or `*.suffix`).
    pub fn permit_service(&self, allowlist: &[String], ask: &Ask) -> Result<(), String> {
        let entries: Vec<String> = allowlist
            .iter()
            .map(|entry| entry.trim())
            .filter(|entry| !entry.is_empty())
            .map(|entry| {
                // Anything else could make the dialog say something other than what is allowed.
                let plain = |b: u8| b.is_ascii_alphanumeric() || b"*.:-_[]".contains(&b);
                if entry.len() <= 260 && entry.bytes().all(plain) {
                    Ok(format!("{SERVICE}{entry}"))
                } else {
                    Err("The list of allowed SERVICE endpoints has an entry that is not a host name.")
                }
            })
            .collect::<Result<_, _>>()?;
        entries.chunks(ENTRIES_PER_DIALOG).try_for_each(|entries| {
            let question = |new: &[String]| {
                let hosts: Vec<&str> = new.iter().filter_map(|e| e.strip_prefix(SERVICE)).collect();
                format!(
                    "Let queries with SERVICE connect to these servers?\n\n{}\n\nParts of the query and of your data are sent there.",
                    hosts.join("\n")
                )
            };
            no_refusal(&self.permit(entries, question, ask)?)
        })
    }

    /// Ask whether pages of the site of `url` may open in the user's browser. Returns the answer.
    /// A server that the app may connect to learns nothing new from it.
    pub fn permit_page(&self, url: &Url, ask: &Ask) -> Result<bool, String> {
        let site = server_of(url);
        if self.allows(&site) {
            return Ok(true);
        }
        let question = |_: &[String]| {
            format!("Open pages of this site in your browser?\n\n{site}\n\nThe address of a page can contain some of your data.")
        };
        let refused = self.permit(&[format!("{BROWSER}{site}")], question, ask)?;
        Ok(refused.is_empty())
    }

    /// Ask about the server of `url`. `sender` is the server that redirected the request there.
    #[cfg_attr(not(feature = "federation"), allow(dead_code))]
    fn permit_url(&self, url: &Url, sender: Option<&str>, ask: &Ask) -> Result<(), String> {
        let server = server_of(url);
        let question = |new: &[String]| {
            let mut text = format!("Let sparq connect to this server?\n\n{}", new.join("\n"));
            if let Some(sender) = sender {
                text += &format!("\n\n{sender} passes the request on to it.");
            }
            if url.scheme() == "http" && !is_loopback(url) {
                text += "\n\nThe connection is not encrypted. Others on the network can read it.";
            }
            text
        };
        no_refusal(&self.permit(&[server], question, ask)?)
    }

    /// The kept answers, in words.
    fn list(&self) -> Vec<String> {
        let in_words = |entry: &String| {
            if let Some(host) = entry.strip_prefix(SERVICE) {
                format!("{host} (queries with SERVICE)")
            } else if let Some(site) = entry.strip_prefix(BROWSER) {
                format!("{site} (pages in your browser)")
            } else {
                entry.clone()
            }
        };
        lock(&self.answers).allowed.iter().map(in_words).collect()
    }
}

fn no_refusal(refused: &[String]) -> Result<(), String> {
    if refused.is_empty() {
        return Ok(());
    }
    let refused = refused.join(", ");
    Err(format!("You did not allow a connection to {refused}."))
}

/// Scheme, host and port, with an international host name in its ASCII form.
fn server_of(url: &Url) -> String {
    url.origin().ascii_serialization()
}

#[cfg_attr(not(feature = "federation"), allow(dead_code))]
fn is_loopback(url: &Url) -> bool {
    let host = url.host_str().unwrap_or_default();
    let address = host.trim_matches(['[', ']']);
    host == "localhost"
        || host.ends_with(".localhost")
        || address
            .parse()
            .is_ok_and(|ip: std::net::IpAddr| ip.is_loopback())
}

/// A dialog of the operating system about a connection, in front of `window`.
pub fn system_dialog<R: Runtime>(window: WebviewWindow<R>) -> Arc<Ask> {
    dialog(window, "Connect to a server?", "Connect", "Don't connect")
}

/// The same with another title and other words on its buttons. Closing it means `no`.
pub fn dialog<R: Runtime>(
    window: WebviewWindow<R>,
    title: &'static str,
    yes: &'static str,
    no: &'static str,
) -> Arc<Ask> {
    Arc::new(move |question| {
        let buttons = MessageDialogButtons::OkCancelCustom(yes.into(), no.into());
        window
            .dialog()
            .message(question)
            .title(title)
            .kind(MessageDialogKind::Warning)
            .buttons(buttons)
            .parent(&window)
            .blocking_show()
    })
}

/// Show the servers that the user agreed to, and forget them if they want.
#[tauri::command(async)]
pub fn review_allowed_servers<R: Runtime>(
    app: AppHandle<R>,
    window: WebviewWindow<R>,
    consent: State<'_, Consent>,
) -> Result<(), String> {
    let _one_dialog = lock(&consent.asking);
    let servers = consent.list();
    let dialog = app.dialog().message(match servers.as_slice() {
        [] => "You have not allowed a connection to any server yet.".to_string(),
        _ => format!("sparq may connect to:\n\n{}", servers.join("\n")),
    });
    let dialog = dialog.title("Allowed connections").parent(&window);
    if servers.is_empty() {
        dialog.blocking_show();
        return Ok(());
    }
    // Closing the dialog counts as the second button, so that has to be the harmless one.
    let buttons = MessageDialogButtons::OkCancelCustom("Forget all".into(), "Keep".into());
    if dialog.buttons(buttons).blocking_show() {
        consent.change(BTreeSet::clear)?;
    }
    Ok(())
}

/// Read the kept answers when the app starts.
pub fn load_consent<R: Runtime>(app: &AppHandle<R>) {
    if let Ok(directory) = app.path().app_local_data_dir() {
        app.state::<Consent>().load(directory.join(ALLOWED_SERVERS));
    }
}

/// Keeps the window in the app. Without it a script could leave for another address and carry data
/// there, whatever the CSP says.
pub fn stay_in_the_app<R: Runtime>() -> tauri::plugin::TauriPlugin<R> {
    tauri::plugin::Builder::new("stay-in-the-app")
        .on_navigation(|_, url| is_app_page(url, cfg!(dev)))
        .build()
}

fn is_app_page(url: &Url, dev: bool) -> bool {
    match url.scheme() {
        "tauri" => url.host_str() == Some("localhost"),
        // Windows serves the app's files under this name.
        "http" | "https" if url.host_str() == Some("tauri.localhost") => true,
        // `devUrl` in tauri.conf.json.
        "http" => dev && url.host_str() == Some("localhost") && url.port() == Some(3001),
        // Files that the app offers for saving, and frames without an address.
        "blob" | "about" => true,
        _ => false,
    }
}

/// A request as `fetch` describes it.
#[derive(Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(not(feature = "federation"), allow(dead_code))]
pub struct HttpRequest {
    url: String,
    method: String,
    headers: Vec<(String, String)>,
    body: Option<String>,
    /// Whether to go where a redirect leads. If not, a redirect is an error.
    follow: bool,
}

/// The answer without its body, which follows in the channel.
#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HttpHead {
    status: u16,
    status_text: String,
    headers: Vec<(String, String)>,
    url: String,
}

// Both by `*`, because a command comes with hidden items that `generate_handler!` looks for.
#[cfg(feature = "federation")]
pub use exchange::*;
#[cfg(not(feature = "federation"))]
pub use stub::*;

#[cfg(feature = "federation")]
mod exchange {
    use std::future::{poll_fn, Future};
    use std::pin::pin;
    use std::sync::OnceLock;
    use std::task::Poll;
    use std::time::Duration;

    use reqwest::header::{HeaderMap, HeaderName, HeaderValue, CONTENT_TYPE, LOCATION};
    use reqwest::{Client, Method, Response, StatusCode};
    use tauri::async_runtime::{channel, spawn, spawn_blocking, JoinHandle};
    use tauri::ipc::{Channel, InvokeResponseBody};

    use super::*;

    const MAX_REDIRECTS: usize = 20;
    const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
    /// The body goes to the webview in pieces of about this size, or smaller if it comes slowly.
    const PIECE: usize = 256 * 1024;

    /// The requests in flight, by the id that the webview chose (Tauri managed state).
    #[derive(Clone, Default)]
    pub struct HttpRuns(Arc<Mutex<HashMap<String, JoinHandle<()>>>>);

    impl HttpRuns {
        pub(super) fn stop(&self, id: &str) {
            if let Some(run) = lock(&self.0).remove(id) {
                run.abort();
            }
        }

        #[cfg(test)]
        pub(super) fn is_idle(&self) -> bool {
            lock(&self.0).is_empty()
        }
    }

    /// Send `request` once the user has agreed to its server. The body arrives on `on_body`: raw
    /// pieces, then `{"done":true}` or `{"error":"…"}`.
    #[tauri::command]
    pub async fn http_request<R: Runtime>(
        window: WebviewWindow<R>,
        consent: State<'_, Consent>,
        runs: State<'_, HttpRuns>,
        id: String,
        request: HttpRequest,
        on_body: Channel<InvokeResponseBody>,
    ) -> Result<HttpHead, String> {
        let ask = system_dialog(window);
        let consent = consent.inner().clone();
        run(&runs, id, consent, ask, request, move |piece| {
            on_body.send(piece).is_ok()
        })
        .await
    }

    /// Stop a request, also in the middle of its body, and close its connection. An unknown or
    /// finished id is harmless.
    #[tauri::command]
    pub fn cancel_http_request(runs: State<'_, HttpRuns>, id: String) {
        runs.stop(&id);
    }

    /// The command body. `deliver` returns whether anyone still wants the rest.
    pub(super) async fn run(
        runs: &HttpRuns,
        id: String,
        consent: Consent,
        ask: Arc<Ask>,
        request: HttpRequest,
        deliver: impl Fn(InvokeResponseBody) -> bool + Send + Sync + 'static,
    ) -> Result<HttpHead, String> {
        let (tell, mut told) = channel(1);
        let table = runs.clone();
        let own_id = id.clone();
        let task = async move {
            match exchange(&consent, ask, request).await {
                Err(problem) => drop(tell.send(Err(problem)).await),
                Ok(response) => {
                    if tell.send(Ok(head(&response))).await.is_ok() {
                        let end = match pass_on(response, &deliver).await {
                            Ok(()) => serde_json::json!({ "done": true }),
                            Err(problem) => serde_json::json!({ "error": problem }),
                        };
                        deliver(InvokeResponseBody::Json(end.to_string()));
                    }
                }
            }
            lock(&table.0).remove(&own_id);
        };
        {
            // Held until the entry is in, so that a quick task can't look for it too early.
            let mut table = lock(&runs.0);
            if table.contains_key(&id) {
                return Err("A request with this id is already in flight.".to_string());
            }
            table.insert(id, spawn(task));
        }
        let answer = told.recv().await;
        answer.unwrap_or_else(|| Err("The request was cancelled.".to_string()))
    }

    fn client() -> Result<Client, String> {
        static CLIENT: OnceLock<Result<Client, String>> = OnceLock::new();
        let build = || {
            // The one that the engine's SERVICE client brings (ureq). The other choice, aws-lc-rs,
            // would add a C library to the build on every platform.
            #[allow(deprecated)]
            // An error means that a provider is installed already.
            let _ = rustls::crypto::ring::default_provider().install_default();
            Client::builder()
                .user_agent(concat!("sparq/", env!("CARGO_PKG_VERSION")))
                .connect_timeout(CONNECT_TIMEOUT)
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .map_err(|e| format!("The app can't make requests: {}", cause(&e)))
        };
        CLIENT.get_or_init(build).clone()
    }

    /// Send the request and follow its redirects, asking about every new server.
    async fn exchange(
        consent: &Consent,
        ask: Arc<Ask>,
        request: HttpRequest,
    ) -> Result<Response, String> {
        let client = client()?;
        let mut url = parse(&request.url)?;
        let mut method = method(&request.method)?;
        let mut headers = headers(&request.headers)?;
        let mut body = request.body;
        let mut sender = None;
        for _ in 0..=MAX_REDIRECTS {
            agree(consent, &ask, &url, sender.take()).await?;
            let mut attempt = client
                .request(method.clone(), url.clone())
                .headers(headers.clone());
            if let Some(body) = &body {
                attempt = attempt.body(body.clone());
            }
            let server = server_of(&url);
            let response = attempt
                .send()
                .await
                .map_err(|e| format!("{server} could not be reached: {}", cause(&e)))?;
            let Some(next) = redirect_of(&response, &url) else {
                return Ok(response);
            };
            if !request.follow {
                return Err(format!("{server} answered with a redirect."));
            }
            let next = parse(next?.as_str())?;
            // As `fetch` does: these turn into a GET, the others repeat the request.
            let status = response.status();
            let was_post = method == Method::POST;
            if status == StatusCode::SEE_OTHER && method != Method::HEAD
                || was_post && matches!(status, StatusCode::MOVED_PERMANENTLY | StatusCode::FOUND)
            {
                method = Method::GET;
                body = None;
                headers.remove(CONTENT_TYPE);
            }
            if next.origin() != url.origin() {
                headers = without_secrets(&headers);
                sender = Some(server);
            }
            url = next;
        }
        Err(format!("{} redirects too often.", server_of(&url)))
    }

    async fn agree(
        consent: &Consent,
        ask: &Arc<Ask>,
        url: &Url,
        sender: Option<String>,
    ) -> Result<(), String> {
        if consent.allows(&server_of(url)) {
            return Ok(());
        }
        let (consent, ask, url) = (consent.clone(), Arc::clone(ask), url.clone());
        // The dialog blocks its thread until the user answers.
        spawn_blocking(move || consent.permit_url(&url, sender.as_deref(), &*ask))
            .await
            .map_err(|e| format!("The question to the user failed: {e}"))?
    }

    fn parse(address: &str) -> Result<Url, String> {
        let url = Url::parse(address).map_err(|e| format!("{address} is not an address: {e}"))?;
        if !matches!(url.scheme(), "http" | "https") {
            return Err(format!(
                "The app does not open {}: addresses.",
                url.scheme()
            ));
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err("An address with a user name or password is not allowed.".to_string());
        }
        Ok(url)
    }

    fn method(name: &str) -> Result<Method, String> {
        match name {
            "GET" | "HEAD" | "POST" | "PUT" | "PATCH" | "DELETE" | "OPTIONS" => {
                Method::from_bytes(name.as_bytes()).map_err(|e| e.to_string())
            }
            _ => Err(format!("The app does not send {name} requests.")),
        }
    }

    /// The headers to send. The ones that frame the message or name the server are not for the
    /// page to choose: with another `Host`, a server that the user agreed to can stand for others.
    fn headers(given: &[(String, String)]) -> Result<HeaderMap, String> {
        let mut headers = HeaderMap::new();
        for (name, value) in given {
            let refused = || format!("The header {name} can't be sent.");
            let name = HeaderName::from_bytes(name.as_bytes()).map_err(|_| refused())?;
            let value = HeaderValue::from_str(value).map_err(|_| refused())?;
            let framing = matches!(
                name.as_str(),
                "connection"
                    | "content-length"
                    | "expect"
                    | "host"
                    | "keep-alive"
                    | "te"
                    | "trailer"
                    | "transfer-encoding"
                    | "upgrade"
            );
            if framing || name.as_str().starts_with("proxy-") {
                return Err(refused());
            }
            headers.append(name, value);
        }
        Ok(headers)
    }

    /// What may go to another server than the one the page named: a key can be in any header.
    fn without_secrets(headers: &HeaderMap) -> HeaderMap {
        let harmless = ["accept", "accept-language", "content-type", "user-agent"];
        let kept = headers
            .iter()
            .filter(|(name, _)| harmless.contains(&name.as_str()));
        kept.map(|(name, value)| (name.clone(), value.clone()))
            .collect()
    }

    fn redirect_of(response: &Response, from: &Url) -> Option<Result<Url, String>> {
        if !matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
            return None;
        }
        let target = response.headers().get(LOCATION)?;
        let joined = target.to_str().ok().and_then(|to| from.join(to).ok());
        Some(joined.ok_or_else(|| format!("{} redirects to nowhere.", server_of(from))))
    }

    fn head(response: &Response) -> HttpHead {
        let status = response.status();
        let text = |value: &HeaderValue| String::from_utf8_lossy(value.as_bytes()).into_owned();
        HttpHead {
            status: status.as_u16(),
            status_text: status.canonical_reason().unwrap_or_default().to_string(),
            headers: response
                .headers()
                .iter()
                .map(|(name, value)| (name.to_string(), text(value)))
                .collect(),
            url: response.url().to_string(),
        }
    }

    /// Hand the body on, in larger pieces when it comes in faster than it can be handed on.
    async fn pass_on(
        mut response: Response,
        deliver: &(impl Fn(InvokeResponseBody) -> bool + Sync),
    ) -> Result<(), String> {
        let server = server_of(response.url());
        let broken = |e| format!("The answer of {server} broke off: {}", cause(&e));
        while let Some(first) = response.chunk().await.map_err(broken)? {
            let mut piece = first.to_vec();
            while piece.len() < PIECE {
                let mut next = pin!(response.chunk());
                let ready = poll_fn(|context| {
                    Poll::Ready(match next.as_mut().poll(context) {
                        Poll::Ready(chunk) => Some(chunk),
                        Poll::Pending => None,
                    })
                });
                match ready.await {
                    Some(Ok(Some(more))) => piece.extend_from_slice(&more),
                    Some(Err(e)) => return Err(broken(e)),
                    Some(Ok(None)) | None => break,
                }
            }
            if !deliver(InvokeResponseBody::Raw(piece)) {
                break;
            }
        }
        Ok(())
    }

    /// The innermost reason, which is the one that says what went wrong.
    fn cause(error: &reqwest::Error) -> String {
        let mut reason: &dyn std::error::Error = error;
        while let Some(inner) = reason.source() {
            reason = inner;
        }
        reason.to_string()
    }
}

/// A build without an HTTP client still knows the commands, and says what is missing.
#[cfg(not(feature = "federation"))]
mod stub {
    use tauri::ipc::{Channel, InvokeResponseBody};

    use super::*;

    #[derive(Default)]
    pub struct HttpRuns {}

    #[tauri::command]
    pub fn http_request(
        id: String,
        request: HttpRequest,
        on_body: Channel<InvokeResponseBody>,
    ) -> Result<HttpHead, String> {
        let _ = (id, request, on_body);
        Err(
            "This build can't connect to other servers. Rebuild the desktop app with `cargo build \
             --features federation`."
                .to_string(),
        )
    }

    #[tauri::command]
    pub fn cancel_http_request(id: String) {
        let _ = id;
    }
}

#[cfg(test)]
mod tests;
