//! SPARQL queries over HTTP, answered from what the replica had after its last sync.

use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get};
use axum::Router;
use sparq_e2ee_ng::ids::Secret32;
use sparq_e2ee_ng::repo::FrontierLabel;
use sparq_e2ee_sync::{Client, Gaps, Store};
use sparq_server::http::{harden, router, AppState, ServerConfig};
use std::fmt::Write;
use std::sync::{Arc, PoisonError, RwLock};
use std::time::Duration;
use subtle::ConstantTimeEq;
use tower::ServiceExt;
use zeroize::Zeroizing;

/// Which state of the branch an answer comes from.
const BRANCH_STATE: HeaderName = HeaderName::from_static("sparq-branch-state");

/// Frontiers with more commits than this are left out of the header.
const MAX_FRONTIER: usize = 16;

/// Who may send queries, and with that read the branch.
#[derive(Debug)]
pub enum Callers {
    /// Everyone who can connect.
    Anyone,
    /// Those who send this token as `Authorization: Bearer <token>`.
    Token(Zeroizing<String>),
}

impl Callers {
    fn admit(&self, headers: &HeaderMap) -> bool {
        let Callers::Token(token) = self else {
            return true;
        };
        let sent = headers.get(header::AUTHORIZATION);
        let sent = sent.and_then(|value| value.to_str().ok());
        sent.and_then(|value| value.split_once(' '))
            .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
            .is_some_and(|(_, sent)| sent.as_bytes().ct_eq(token.as_bytes()).into())
    }
}

/// Limits on the queries. What they do not name is as in [`ServerConfig`].
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// The longest time that a query may take.
    pub query_timeout: Duration,
    /// Roughly the most memory that one query may use for its intermediate results.
    pub max_query_bytes: usize,
    /// Requests at once. Others are refused with 429.
    pub max_concurrent: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            query_timeout: Duration::from_secs(30),
            max_query_bytes: 512 << 20,
            max_concurrent: 32,
        }
    }
}

/// What there is to answer from.
enum Served {
    /// Nothing before the first sync.
    Starting,
    /// Members began an epoch that this server has no access to, or no commit of.
    Closed,
    Branch {
        at: FrontierLabel,
        dataset: Router,
        state: HeaderValue,
    },
}

/// A SPARQL endpoint that only answers queries. Clones share everything.
#[derive(Clone)]
pub struct Endpoint(Arc<Shared>);

struct Shared {
    callers: Callers,
    config: ServerConfig,
    served: RwLock<Served>,
}

impl Endpoint {
    /// An endpoint that answers nothing until the first [`Self::publish`].
    pub fn new(callers: Callers, limits: Limits) -> Self {
        // The SPARQL server refuses writes from everybody without this token, and nobody has it.
        let mut nobody = String::with_capacity(64);
        for byte in Secret32::random().expose() {
            let _ = write!(nobody, "{byte:02x}");
        }
        let config = ServerConfig {
            query_timeout: Some(limits.query_timeout),
            max_query_bytes: Some(limits.max_query_bytes),
            max_concurrent: limits.max_concurrent,
            auth_token: Some(nobody),
            auth_token_read: false,
            ..ServerConfig::default()
        };
        Endpoint(Arc::new(Shared {
            callers,
            config,
            served: RwLock::new(Served::Starting),
        }))
    }

    /// Answer from the dataset that `client` has now. `synced` is the unix time of the last
    /// sync that fetched everything; before the first one there are no answers.
    pub fn publish<S: Store>(&self, client: &Client<S>, synced: Option<u64>) {
        let gaps = client.gaps();
        let next = match (client.frontier(), synced) {
            (None, _) | (_, None) => Served::Starting,
            _ if gaps.epoch_closed => Served::Closed,
            (Some(at), Some(synced)) => Served::Branch {
                state: describe(at, &gaps, synced),
                dataset: self.dataset(client, at),
                at: at.clone(),
            },
        };
        *self
            .0
            .served
            .write()
            .unwrap_or_else(PoisonError::into_inner) = next;
    }

    /// The SPARQL server over the dataset. Requests that already run keep the one they have.
    fn dataset<S: Store>(&self, client: &Client<S>, now: &FrontierLabel) -> Router {
        let served = self.0.served.read();
        match &*served.unwrap_or_else(PoisonError::into_inner) {
            Served::Branch { at, dataset, .. } if at == now => dataset.clone(),
            _ => router(AppState::with_config(
                client.graph().fork(),
                self.0.config.clone(),
            )),
        }
    }

    /// The routes: `/sparql`, and `/health`, which is 200 while there are answers.
    pub fn router(&self) -> Router {
        let routes = Router::new()
            .route("/sparql", any(sparql))
            .route("/health", get(health))
            .with_state(self.clone());
        harden(routes, &self.0.config)
    }

    /// What to answer from, or why there is nothing.
    fn served(&self) -> Result<(Router, HeaderValue), &'static str> {
        let served = self.0.served.read();
        match &*served.unwrap_or_else(PoisonError::into_inner) {
            Served::Starting => Err("this server has not synced the branch yet"),
            Served::Closed => Err("members of the branch began a new epoch, and this server \
                                   was not invited to it or has not synced it yet"),
            Served::Branch { dataset, state, .. } => Ok((dataset.clone(), state.clone())),
        }
    }
}

async fn health(State(endpoint): State<Endpoint>) -> Response {
    match endpoint.served() {
        Ok(_) => "ok".into_response(),
        Err(why) => (StatusCode::SERVICE_UNAVAILABLE, why).into_response(),
    }
}

async fn sparql(State(endpoint): State<Endpoint>, request: Request) -> Response {
    if !endpoint.0.callers.admit(request.headers()) {
        let challenge = [(header::WWW_AUTHENTICATE, "Bearer")];
        return (StatusCode::UNAUTHORIZED, challenge, "a token is needed").into_response();
    }
    let (dataset, state) = match endpoint.served() {
        Ok(served) => served,
        Err(why) => return (StatusCode::SERVICE_UNAVAILABLE, why).into_response(),
    };
    let Ok(mut response) = dataset.oneshot(request).await;
    // Only writes need the token that nobody has.
    if response.status() == StatusCode::UNAUTHORIZED {
        let why = "this server only answers queries; edit the branch as one of its writers";
        return (StatusCode::FORBIDDEN, why).into_response();
    }
    let headers = response.headers_mut();
    headers.insert(BRANCH_STATE, state);
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// The value of the header: a dictionary as in RFC 9651.
fn describe(at: &FrontierLabel, gaps: &Gaps, synced: u64) -> HeaderValue {
    let (missing, skipped) = (gaps.missing.len(), gaps.skipped.len());
    let mut text = format!(
        "epoch={}, synced={synced}, missing={missing}, skipped={skipped}",
        at.epoch.0
    );
    if at.frontier.len() <= MAX_FRONTIER {
        text.push_str(", frontier=(");
        for (i, commit) in at.frontier.iter().enumerate() {
            text.push_str(if i == 0 { "\"" } else { " \"" });
            for byte in commit.0 {
                let _ = write!(text, "{byte:02x}");
            }
            text.push('"');
        }
        text.push(')');
    }
    HeaderValue::from_str(&text).expect("digits, letters and quotes")
}

#[cfg(test)]
mod tests {
    use super::*;
    use sparq_e2ee_ng::ids::{BranchId, CommitId, ContentId, Epoch, RepoId};

    #[test]
    fn the_state_header_counts_what_is_missing_and_stays_short() {
        let mut at = FrontierLabel {
            repo: RepoId::random(),
            branch: BranchId::random(),
            epoch: Epoch(3),
            frontier: [ContentId([0xab; 32]), ContentId([0x01; 32])].into(),
        };
        let gaps = Gaps {
            missing: [CommitId([1; 32]), CommitId([2; 32])].into(),
            skipped: [CommitId([3; 32])].into(),
            epoch_closed: false,
        };
        let (first, second) = ("01".repeat(32), "ab".repeat(32));
        let counts = "epoch=3, synced=9, missing=2, skipped=1";
        assert_eq!(
            describe(&at, &gaps, 9),
            format!("{counts}, frontier=(\"{first}\" \"{second}\")")
        );
        at.frontier = (0..16).map(|i| ContentId([i; 32])).collect();
        let longest = describe(&at, &gaps, 9);
        assert_eq!(longest.to_str().unwrap().matches("\"").count(), 32);
        at.frontier.insert(ContentId([16; 32]));
        assert_eq!(describe(&at, &gaps, 9), counts);
    }
}
