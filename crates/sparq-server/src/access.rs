//! **Who may do what** (`--access FILE`): API keys, tokens of OpenID providers, roles, and the
//! graphs that each role reaches.
//!
//! [`AccessRules`] is read from a JSON file at startup. A role may `read`, `write` or `admin`,
//! in every graph or in the ones it lists. A caller has the roles of `everyone` and those of the
//! credential in the `Authorization: Bearer` header: an API key, of which the file has only the
//! hash, or, with the `access-openid` feature, a token signed by a provider the file names.
//!
//! [`guard`] runs before the handlers. It finds out who calls and settles what concerns the whole
//! store: a route that is not named in [`area`] needs `admin`, so a new one starts closed. For
//! the SPARQL and Graph Store routes the handler checks the operation and the graph:
//!
//! - a query runs in a view of the store that holds only the graphs its caller may read
//!   ([`readable`]), so any other graph looks as if it did not exist;
//! - an update runs in the same view, and is refused before it changes a graph that its caller
//!   may not write ([`LimitedUpdate`]).
//!
//! This is plain access control in one process. It is no encryption, and whoever can read the
//! data directory or the traffic reads everything.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use axum::extract::{MatchedPath, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::Response;
use oxrdf::{NamedNode, Term};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use spargebra::algebra::GraphTarget;
use spargebra::term::GraphName;
use spargebra::{GraphUpdateOperation, Update};
use sparq_core::Graph;
use sparq_engine::{DatasetView, DefaultGraphMode, FxHashSet, QueryBudget, UpdateEffect};

use crate::http::{
    bearer_token, constant_time_eq, json_error, subprotocol_bearer_token, unauthorized,
    ForbiddenBy, Operation,
};

#[cfg(feature = "access-openid")]
mod openid;

/// The graph list's name for the default graph. No graph IRI is a bare word.
const DEFAULT_GRAPH: &str = "default";

/// A shorter key is never accepted: the hash of a guessable one would give it away.
const MIN_KEY_LEN: usize = 32;

/// Marks the writer's refusal of an update that reaches for a graph its caller may not write.
const REFUSED: &str = "\u{1}access-refused\u{1}";

/// The parsed rules file of `--access`.
#[derive(Debug)]
pub struct AccessRules {
    everyone: Arc<Grants>,
    keys: Vec<Key>,
    #[cfg(feature = "access-openid")]
    providers: Vec<openid::Provider>,
}

#[derive(Debug)]
struct Key {
    name: String,
    sha256: [u8; 32],
    /// Seconds since 1970.
    expires: Option<i64>,
    grants: Arc<Grants>,
}

/// What a caller may do: the union of its roles. Whoever may write a graph may read it.
#[derive(Debug, Clone, Default)]
pub(crate) struct Grants {
    read: Graphs,
    write: Graphs,
    admin: bool,
}

impl Grants {
    fn add(&mut self, other: &Grants) {
        self.read.add(&other.read);
        self.write.add(&other.write);
        self.admin |= other.admin;
    }

    fn of(&self, op: Operation) -> &Graphs {
        match op {
            Operation::Read => &self.read,
            Operation::Write => &self.write,
        }
    }
}

/// A set of graphs of the store.
#[derive(Debug, Clone, Default)]
pub(crate) struct Graphs {
    all: bool,
    default: bool,
    named: Arc<FxHashSet<Term>>,
}

impl Graphs {
    fn all() -> Self {
        Self {
            all: true,
            ..Self::default()
        }
    }

    fn add(&mut self, other: &Graphs) {
        self.all |= other.all;
        self.default |= other.default;
        if !other.named.is_subset(&self.named) {
            Arc::make_mut(&mut self.named).extend(other.named.iter().cloned());
        }
    }

    fn is_empty(&self) -> bool {
        !self.all && !self.default && self.named.is_empty()
    }

    /// Whether the set has a graph, `None` being the default graph.
    fn has(&self, graph: Option<&Term>) -> bool {
        self.all || graph.map_or(self.default, |name| self.named.contains(name))
    }

    /// Runs `f` with these graphs as the whole dataset of every query.
    pub(crate) fn scope<T>(&self, f: impl FnOnce() -> T) -> T {
        if self.all {
            return f();
        }
        let view = DatasetView {
            // The view only takes the names from here. Each query brings its own store.
            base: &Graph::new(),
            named: Arc::clone(&self.named),
            default: if self.default {
                DefaultGraphMode::StoreDefault
            } else {
                DefaultGraphMode::Empty
            },
        };
        sparq_engine::with_view(&view, f)
    }
}

// --- the rules file ---------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RulesFile {
    roles: Vec<RoleEntry>,
    #[serde(default)]
    everyone: Vec<String>,
    #[serde(default)]
    keys: Vec<KeyEntry>,
    #[serde(default)]
    #[cfg(feature = "access-openid")]
    openid: Vec<openid::ProviderEntry>,
    #[serde(default)]
    #[cfg(not(feature = "access-openid"))]
    openid: Vec<serde::de::IgnoredAny>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RoleEntry {
    name: String,
    may: Level,
    graphs: Option<Vec<String>>,
}

#[derive(Deserialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Level {
    Read,
    Write,
    Admin,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct KeyEntry {
    name: String,
    sha256: String,
    roles: Vec<String>,
    expires: Option<String>,
}

/// The roles by name.
struct Roles(BTreeMap<String, Grants>);

impl Roles {
    fn new(entries: Vec<RoleEntry>) -> Result<Self, String> {
        let mut roles = BTreeMap::new();
        for RoleEntry { name, may, graphs } in entries {
            let graphs = match graphs {
                None => Graphs::all(),
                Some(_) if may == Level::Admin => {
                    return Err(format!(
                        "role {name:?}: admin covers the whole server, so it can't list graphs"
                    ))
                }
                Some(names) => named_graphs(&names).map_err(|e| format!("role {name:?}: {e}"))?,
            };
            let grants = Grants {
                write: if may == Level::Read {
                    Graphs::default()
                } else {
                    graphs.clone()
                },
                read: graphs,
                admin: may == Level::Admin,
            };
            if roles.insert(name.clone(), grants).is_some() {
                return Err(format!("role {name:?} is there twice"));
            }
        }
        Ok(Self(roles))
    }

    fn grants(&self, names: &[String]) -> Result<Grants, String> {
        let mut grants = Grants::default();
        for name in names {
            grants.add(
                self.0
                    .get(name)
                    .ok_or(format!("no role is called {name:?}"))?,
            );
        }
        Ok(grants)
    }
}

fn named_graphs(names: &[String]) -> Result<Graphs, String> {
    let mut graphs = Graphs::default();
    let mut named = FxHashSet::default();
    for name in names {
        if name == DEFAULT_GRAPH {
            graphs.default = true;
        } else {
            let iri = NamedNode::new(name).map_err(|e| {
                format!("graph {name:?} is neither {DEFAULT_GRAPH:?} nor an absolute IRI: {e}")
            })?;
            named.insert(Term::NamedNode(iri));
        }
    }
    graphs.named = Arc::new(named);
    if graphs.is_empty() {
        return Err("the list of graphs is empty; leave it out to mean every graph".into());
    }
    Ok(graphs)
}

fn sha256(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The start of a `YYYY-MM-DD` day in UTC, in seconds since 1970.
fn start_of_day(date: &str) -> Option<i64> {
    let day = (date.len() == 10).then(|| sparq_core::temporal::parse_civil_date(date))??;
    Some(day * 86_400)
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(i64::MAX, |d| d.as_secs() as i64)
}

impl AccessRules {
    /// Reads and checks a rules file. A path in it is relative to the file.
    pub fn load(path: &Path) -> Result<Self, String> {
        std::fs::read_to_string(path)
            .map_err(|e| e.to_string())
            .and_then(|text| Self::parse(&text, path.parent().unwrap_or(Path::new(""))))
            .map_err(|e| format!("access rules {}: {e}", path.display()))
    }

    fn parse(text: &str, dir: &Path) -> Result<Self, String> {
        let file: RulesFile = serde_json::from_str(text).map_err(|e| e.to_string())?;
        let roles = Roles::new(file.roles)?;
        let everyone = roles
            .grants(&file.everyone)
            .map_err(|e| format!("everyone: {e}"))?;
        if everyone.admin {
            return Err("everyone: a caller without a credential can't be an admin".into());
        }
        // Whoever signs in keeps what everyone may do.
        let grants = |names: &[String]| {
            let mut grants = roles.grants(names)?;
            grants.add(&everyone);
            Ok::<_, String>(Arc::new(grants))
        };
        let mut keys: Vec<Key> = Vec::new();
        for entry in file.keys {
            let key = Key::new(&entry, grants).map_err(|e| format!("key {:?}: {e}", entry.name))?;
            if let Some(other) = keys
                .iter()
                .find(|k| k.name == key.name || k.sha256 == key.sha256)
            {
                return Err(format!(
                    "keys {:?} and {:?} have the same name or hash",
                    other.name, key.name
                ));
            }
            keys.push(key);
        }
        #[cfg(not(feature = "access-openid"))]
        if !file.openid.is_empty() {
            return Err("openid: this server is built without the `access-openid` feature".into());
        }
        #[cfg(feature = "access-openid")]
        let providers = file
            .openid
            .into_iter()
            .map(|entry| {
                let issuer = entry.issuer.clone();
                openid::Provider::new(entry, dir, grants)
                    .map_err(|e| format!("openid provider {issuer:?}: {e}"))
            })
            .collect::<Result<_, _>>()?;
        #[cfg(not(feature = "access-openid"))]
        let _ = dir;
        Ok(Self {
            everyone: Arc::new(everyone),
            keys,
            #[cfg(feature = "access-openid")]
            providers,
        })
    }

    /// What a caller without a credential may do: read, and write.
    pub(crate) fn open_to_all(&self) -> (bool, bool) {
        (
            !self.everyone.read.is_empty(),
            !self.everyone.write.is_empty(),
        )
    }

    /// Who sent a request with these headers. Only a WebSocket handshake may carry its token as
    /// a subprotocol, because a browser can't set a header there.
    async fn identify(&self, headers: &HeaderMap, websocket: bool) -> Result<Caller, KeysMissing> {
        let mut values = headers.get_all(header::AUTHORIZATION).iter();
        let token = match (values.next(), values.next()) {
            (Some(_), None) => bearer_token(headers),
            // Two credentials, of which another part of the system may have checked the other one.
            (Some(_), Some(_)) => None,
            (None, _) => match subprotocol_bearer_token(headers).filter(|_| websocket) {
                Some((_, token)) => Some(token),
                None => {
                    return Ok(Caller {
                        grants: Arc::clone(&self.everyone),
                        ..Caller::default()
                    })
                }
            },
        };
        let Some(token) = token else {
            return Ok(Caller::default());
        };
        let hash = sha256(token.as_bytes());
        if let Some(key) = self
            .keys
            .iter()
            .find(|k| constant_time_eq(&k.sha256, &hash))
        {
            let valid = token.len() >= MIN_KEY_LEN && key.expires.is_none_or(|end| now() < end);
            return Ok(if valid {
                Caller::known(format!("key:{}", key.name), &key.grants)
            } else {
                Caller::default()
            });
        }
        #[cfg(feature = "access-openid")]
        if let Some((name, grants)) = openid::identify(&self.providers, token).await? {
            return Ok(Caller::known(name, &grants));
        }
        Ok(Caller::default())
    }
}

impl std::fmt::Display for AccessRules {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        #[cfg(feature = "access-openid")]
        let providers = self.providers.len();
        #[cfg(not(feature = "access-openid"))]
        let providers = 0;
        let open = match self.open_to_all() {
            (false, _) => "do nothing",
            (true, false) => "read",
            (true, true) => "read and write",
        };
        let keys = self.keys.len();
        write!(
            f,
            "{keys} API key(s), {providers} OpenID provider(s); without a credential a caller may {open}"
        )
    }
}

impl Key {
    fn new(
        entry: &KeyEntry,
        grants: impl Fn(&[String]) -> Result<Arc<Grants>, String>,
    ) -> Result<Self, String> {
        let digits = entry.sha256.as_bytes();
        let mut sha256 = [0; 32];
        if digits.len() != 64 || !digits.iter().all(u8::is_ascii_hexdigit) {
            return Err("sha256 must have 64 hexadecimal digits".into());
        }
        for (byte, pair) in sha256.iter_mut().zip(entry.sha256.as_bytes().chunks(2)) {
            let digit = |c: u8| (c as char).to_digit(16).unwrap_or_default() as u8;
            *byte = digit(pair[0]) << 4 | digit(pair[1]);
        }
        let expires = match &entry.expires {
            None => None,
            Some(date) => Some(start_of_day(date).ok_or("expires must be a day, YYYY-MM-DD")?),
        };
        Ok(Self {
            name: entry.name.clone(),
            sha256,
            expires,
            grants: grants(&entry.roles)?,
        })
    }
}

/// A new random API key and the hash that goes into the rules file.
pub fn new_key() -> Result<(String, String), String> {
    let mut random = [0; 32];
    getrandom::fill(&mut random).map_err(|e| format!("no randomness: {e}"))?;
    let key = format!("sparq_{}", hex(&random));
    let hash = hex(&sha256(key.as_bytes()));
    Ok((key, hash))
}

// --- requests ---------------------------------------------------------------------------------

/// The keys of the token's provider could not be fetched, so the token can't be checked.
#[cfg_attr(not(feature = "access-openid"), allow(dead_code))]
struct KeysMissing;

/// Who sent a request. The default is a caller whose credential was refused: it may do nothing.
#[derive(Clone, Default)]
struct Caller {
    /// `None` when nobody signed in.
    name: Option<Arc<str>>,
    grants: Arc<Grants>,
    /// Whether the route works on the store as a whole, so that it needs every graph.
    whole_store: bool,
}

tokio::task_local! {
    static CALLER: Caller;
}

impl Caller {
    fn known(name: String, grants: &Arc<Grants>) -> Self {
        Self {
            name: Some(name.into()),
            grants: Arc::clone(grants),
            whole_store: false,
        }
    }

    /// The caller of the request that this task serves. Outside [`guard`] nothing is allowed.
    fn current() -> Self {
        CALLER.try_with(Self::clone).unwrap_or_default()
    }

    /// `401` to sign in, `403` for whoever did.
    fn refuse(&self) -> Response {
        self.refuse_with("your roles do not allow this")
    }

    fn refuse_with(&self, message: &str) -> Response {
        if self.name.is_none() {
            return unauthorized();
        }
        let mut response = json_error(StatusCode::FORBIDDEN, message);
        let reason = ForbiddenBy("access-rules: no role allows it");
        response.extensions_mut().insert(reason);
        let headers = response.headers_mut();
        headers.insert(
            header::WWW_AUTHENTICATE,
            HeaderValue::from_static("Bearer error=\"insufficient_scope\""),
        );
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        response
    }
}

/// What a route works on.
#[derive(Clone, Copy, PartialEq)]
enum Area {
    /// Graph by graph: the handler checks the operation and the graph.
    Graphs,
    /// The whole store: it needs every graph, to read and, where the handler asks, to write.
    Store,
    /// The server, and what other callers do.
    Admin,
}

/// `None` for the liveness probe, which is open. A route that is not listed needs `admin`.
fn area(route: &str) -> Option<Area> {
    match route {
        "/health" => None,
        "/sparql" | "/sparql/graph" | "/graphs/{*path}" => Some(Area::Graphs),
        "/subscriptions" | "/subscriptions/sse" | "/metrics" | "/.well-known/void" | "/facets"
        | "/complete" | "/tpf" | "/shacl/validate" | "/terse/transpile" | "/streams"
        | "/templates" | "/templates/{*name}" | "/authz/decide" | "/authz/wac-allow"
        | "/authz/query" => Some(Area::Store),
        _ => Some(Area::Admin),
    }
}

/// The middleware in front of every route.
pub(crate) async fn guard(
    State(rules): State<Arc<AccessRules>>,
    request: Request,
    next: Next,
) -> Response {
    let route = request.extensions().get::<MatchedPath>();
    let route = route.map_or("", MatchedPath::as_str);
    let Some(area) = area(route) else {
        return next.run(request).await;
    };
    let websocket = route == "/subscriptions";
    let mut caller = match rules.identify(request.headers(), websocket).await {
        Ok(caller) => caller,
        Err(KeysMissing) => {
            return json_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "the keys of the token's issuer can't be fetched; retry later",
            )
        }
    };
    let allowed = match area {
        // Left to the handler, so that its audit record has the refusal too.
        Area::Graphs => true,
        Area::Store => caller.grants.read.all,
        Area::Admin => caller.grants.admin,
    };
    if !allowed {
        return caller.refuse();
    }
    caller.whole_store = area != Area::Graphs;
    let mut response = CALLER.scope(caller, next.run(request)).await;
    let vary = HeaderValue::from_static("Authorization");
    response.headers_mut().append(header::VARY, vary);
    response
}

/// The gate of the handlers. `None` lets the request go on.
pub(crate) fn check(op: Operation) -> Option<Response> {
    let caller = Caller::current();
    let graphs = caller.grants.of(op);
    let allowed = graphs.all || (!caller.whole_store && !graphs.is_empty());
    (!allowed).then(|| caller.refuse())
}

/// The gate for one graph, `None` being the default graph. The answer for a graph out of reach
/// does not tell whether it exists.
pub(crate) fn check_graph(op: Operation, graph: Option<&str>) -> Option<Response> {
    let caller = Caller::current();
    let name = graph.map(|iri| Term::NamedNode(NamedNode::new_unchecked(iri)));
    let allowed = caller.grants.of(op).has(name.as_ref());
    (!allowed).then(|| caller.refuse())
}

/// The refusal of a plan, which counts rows of the whole store.
pub(crate) fn refuse_plan() -> Response {
    Caller::current().refuse_with(
        "a plan tells about the whole store, so it needs a role that reads every graph",
    )
}

/// The graphs that the caller may read, or `None` for all of them.
pub(crate) fn readable() -> Option<Graphs> {
    let graphs = Caller::current().grants.read.clone();
    (!graphs.all).then_some(graphs)
}

/// What the caller may do, unless it may write every graph.
pub(crate) fn limits() -> Option<Arc<Grants>> {
    let grants = Caller::current().grants;
    (!grants.write.all).then_some(grants)
}

/// The caller's name for an audit record, `None` when nobody signed in.
#[cfg(any(feature = "audit-log", feature = "access-audit"))]
pub(crate) fn caller_name() -> Option<Arc<str>> {
    Caller::current().name
}

// --- updates ----------------------------------------------------------------------------------

/// An update by a caller that may not write every graph.
pub(crate) struct LimitedUpdate {
    pub(crate) text: String,
    update: Update,
    grants: Arc<Grants>,
}

impl LimitedUpdate {
    /// Parses an update and refuses it if it names a graph out of reach, before it runs. What a
    /// `DELETE`/`INSERT` template writes is known only then, see [`apply`](Self::apply).
    pub(crate) fn new(text: String, grants: Arc<Grants>) -> Result<Self, String> {
        let update = sparq_engine::parse_update_rec2013(&text)?;
        let write = &grants.write;
        let may = |graph: &GraphName| match graph {
            GraphName::DefaultGraph => write.has(None),
            GraphName::NamedNode(name) => write.has(Some(&name.clone().into())),
        };
        let allowed = update.operations.iter().all(|operation| match operation {
            GraphUpdateOperation::InsertData { data } => data.iter().all(|q| may(&q.graph_name)),
            GraphUpdateOperation::DeleteData { data } => data.iter().all(|q| may(&q.graph_name)),
            GraphUpdateOperation::DeleteInsert { .. } => true,
            GraphUpdateOperation::Load { destination, .. } => may(destination),
            GraphUpdateOperation::Create { graph, .. } => may(&graph.clone().into()),
            GraphUpdateOperation::Clear { graph, .. }
            | GraphUpdateOperation::Drop { graph, .. } => match graph {
                GraphTarget::NamedNode(name) => may(&name.clone().into()),
                GraphTarget::DefaultGraph => write.has(None),
                GraphTarget::NamedGraphs | GraphTarget::AllGraphs => false,
            },
        });
        if !allowed {
            return Err(REFUSED.into());
        }
        Ok(Self {
            text,
            update,
            grants,
        })
    }

    /// Applies the update. A `WHERE` sees the graphs the caller may read, and the update fails
    /// before a template changes a graph that the caller may not write. On an error `graph` can
    /// hold the operations before the failed one, so the caller of this must discard it.
    pub(crate) fn apply(
        &self,
        graph: &mut Graph,
        budget: &QueryBudget,
    ) -> Result<Vec<UpdateEffect>, String> {
        let write = &self.grants.write;
        let mut authorize = |deletes: &[Option<Term>], inserts: &[Option<Term>]| {
            let mut graphs = deletes.iter().chain(inserts);
            if graphs.all(|name| write.has(name.as_ref())) {
                Ok(())
            } else {
                Err(REFUSED.to_string())
            }
        };
        self.grants.read.scope(|| {
            sparq_engine::update_in_place_algebra_capturing(
                graph,
                &self.update,
                None,
                Some(&mut authorize),
                budget,
            )
        })
    }
}

/// The answer to an update that [`LimitedUpdate`] refused, if `error` is one.
pub(crate) fn rejection(error: &str) -> Option<Response> {
    error
        .starts_with(REFUSED)
        .then(|| Caller::current().refuse())
}
