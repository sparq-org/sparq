//! Tokens of OpenID providers: a signed JWT that a provider of the rules file issued for this
//! server. The provider's keys come from its discovery document, or from a file.

use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::Value;
use sparq_lws_authn::{check_times, fetch, jose::Jws, parse_jwt};

use super::{hex, now, sha256, Grants, KeysMissing};

/// Keys this old are fetched again, while they still count.
const REFRESH_AFTER: Duration = Duration::from_secs(60 * 60);
/// Keys this old no longer count, so that a withdrawn key ends here even if the provider can't be
/// reached.
const DROP_AFTER: Duration = Duration::from_secs(24 * 60 * 60);
/// The least time between two fetches, whatever tokens arrive, with keys at hand and without.
const RETRY_AFTER: [Duration; 2] = [Duration::from_secs(60), Duration::from_secs(5)];
/// A token is checked against no more keys than this.
const MAX_KEYS: usize = 8;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ProviderEntry {
    pub(super) issuer: String,
    audience: String,
    /// The claim that lists the caller's groups or roles: its name, or the path to it.
    claim: Option<ClaimPath>,
    grant: Vec<GrantEntry>,
    jwks_file: Option<PathBuf>,
    #[serde(default)]
    insecure_fetch: bool,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ClaimPath {
    Name(String),
    Path(Vec<String>),
}

/// Roles for the tokens whose claim has `value`, or for every token of the provider.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GrantEntry {
    value: Option<String>,
    roles: Vec<String>,
}

/// One provider of the rules file.
#[derive(Debug)]
pub(super) struct Provider {
    issuer: String,
    audience: String,
    /// The path to the claim that lists the caller's groups or roles.
    claim: Vec<String>,
    everyone: Arc<Grants>,
    /// The roles for each value of the claim, or, without a value, for every token.
    grants: Vec<(Option<String>, Arc<Grants>)>,
    keys: Keys,
}

/// A provider's signing keys, as JWKs.
#[derive(Debug)]
enum Keys {
    File(Arc<Vec<Value>>),
    Provider(Remote),
}

#[derive(Debug)]
struct Remote {
    policy: fetch::Policy,
    client: reqwest::Client,
    fetched: RwLock<Option<(Instant, Arc<Vec<Value>>)>>,
    /// When the last fetch began. Held while one runs, so there is one at a time.
    tried: tokio::sync::Mutex<Option<Instant>>,
}

impl Provider {
    pub(super) fn new(
        entry: ProviderEntry,
        dir: &Path,
        grants: impl Fn(&[String]) -> Result<Arc<Grants>, String>,
    ) -> Result<Self, String> {
        if entry.audience.is_empty() {
            return Err("the audience is empty".into());
        }
        let claim = match entry.claim {
            None => Vec::new(),
            Some(ClaimPath::Name(name)) => vec![name],
            Some(ClaimPath::Path(path)) => path,
        };
        if claim.is_empty() && entry.grant.iter().any(|g| g.value.is_some()) {
            return Err("grant: a value needs the claim to find it in".into());
        }
        let keys = match entry.jwks_file {
            Some(file) => {
                let file = dir.join(file);
                let keys = std::fs::read(&file).map_err(|e| e.to_string());
                let keys = keys.and_then(|text| signing_keys(&text));
                Keys::File(Arc::new(
                    keys.map_err(|e| format!("{}: {e}", file.display()))?,
                ))
            }
            None => {
                let policy = fetch::Policy {
                    allow_insecure_fetch: entry.insecure_fetch,
                };
                fetch::check_url_static(&policy, &entry.issuer)?;
                Keys::Provider(Remote {
                    client: fetch::fetch_client(&policy)?,
                    policy,
                    fetched: RwLock::default(),
                    tried: tokio::sync::Mutex::default(),
                })
            }
        };
        Ok(Self {
            issuer: entry.issuer,
            audience: entry.audience,
            claim,
            everyone: grants(&[])?,
            grants: entry
                .grant
                .into_iter()
                .map(|g| Ok((g.value, grants(&g.roles)?)))
                .collect::<Result<_, String>>()?,
            keys,
        })
    }

    /// What everyone may do, and the roles that the token's claim stands for.
    fn grants(&self, token: &Jws) -> Grants {
        let claim = self.claim.split_first().and_then(|(first, rest)| {
            let value = token.claims.get(first)?;
            rest.iter().try_fold(value, |value, name| value.get(name))
        });
        let has = |value: &str| match claim {
            // Like `scope`: words with spaces between them.
            Some(Value::String(words)) => words == value || words.split(' ').any(|w| w == value),
            Some(Value::Array(list)) => list.iter().any(|v| v.as_str() == Some(value)),
            _ => false,
        };
        let mut all = Grants::clone(&self.everyone);
        for (value, grants) in &self.grants {
            if value.as_deref().is_none_or(has) {
                all.add(grants);
            }
        }
        all
    }
}

/// The caller's name and roles, if `token` is a valid token of one of `providers`.
pub(super) async fn identify(
    providers: &[Provider],
    token: &str,
) -> Result<Option<(String, Arc<Grants>)>, KeysMissing> {
    let Ok(token) = parse_jwt(token) else {
        return Ok(None);
    };
    let (Some(issuer), Some(subject)) = (
        token.claim_str("iss"),
        token.claim_str("sub").filter(|sub| !sub.is_empty()),
    ) else {
        return Ok(None);
    };
    let audiences = token.audiences();
    let provider = providers
        .iter()
        .find(|p| p.issuer == issuer && audiences.contains(&p.audience));
    let Some(provider) = provider.filter(|_| is_plain_bearer(&token) && in_time(&token)) else {
        return Ok(None);
    };
    if !provider.keys.verify(&provider.issuer, &token).await? {
        return Ok(None);
    }
    let id = hex(&sha256(format!("{issuer}\n{subject}").as_bytes())[..8]);
    Ok(Some((
        format!("openid:{id}"),
        Arc::new(provider.grants(&token)),
    )))
}

fn in_time(token: &Jws) -> bool {
    check_times(token, now()).is_ok()
}

/// Whether whoever holds the token may use it here. Logout tokens and the like are signed with
/// the same keys and name their purpose in `typ`. A token with `cnf` counts only with a proof of
/// its key, which this server doesn't check.
fn is_plain_bearer(token: &Jws) -> bool {
    let typ = token.typ().unwrap_or("JWT").to_ascii_lowercase();
    matches!(
        typ.strip_prefix("application/").unwrap_or(&typ),
        "jwt" | "at+jwt"
    ) && !token.header.contains_key("crit")
        && !token.claims.contains_key("cnf")
}

impl Keys {
    async fn verify(&self, issuer: &str, token: &Jws) -> Result<bool, KeysMissing> {
        let remote = match self {
            Self::File(keys) => return Ok(candidates(keys, token).any(|k| token.verify_jwk(k))),
            Self::Provider(remote) => remote,
        };
        let keys = match remote.known() {
            Some((at, keys)) if candidates(&keys, token).next().is_some() => {
                if at.elapsed() < REFRESH_AFTER {
                    keys
                } else {
                    remote.refresh(issuer, true).await?
                }
            }
            _ => remote.refresh(issuer, false).await?,
        };
        let verified = candidates(&keys, token).any(|key| token.verify_jwk(key));
        Ok(verified)
    }
}

impl Remote {
    /// The keys of the last fetch that worked, unless they are too old.
    fn known(&self) -> Option<(Instant, Arc<Vec<Value>>)> {
        let fetched = self.fetched.read().unwrap_or_else(|e| e.into_inner());
        fetched.clone().filter(|(at, _)| at.elapsed() < DROP_AFTER)
    }

    /// Fetches the keys, unless that was tried a moment ago, and returns the newest ones. If
    /// the old ones are `usable`, a fetch by another request is not waited for.
    async fn refresh(&self, issuer: &str, usable: bool) -> Result<Arc<Vec<Value>>, KeysMissing> {
        let tried = if usable {
            self.tried.try_lock().ok()
        } else {
            Some(self.tried.lock().await)
        };
        if let Some(mut tried) = tried {
            let pause = RETRY_AFTER[usize::from(self.known().is_none())];
            if tried.is_none_or(|at| at.elapsed() >= pause) {
                *tried = Some(Instant::now());
                match self.fetch(issuer).await {
                    Ok(keys) => {
                        let mut fetched = self.fetched.write().unwrap_or_else(|e| e.into_inner());
                        *fetched = Some((Instant::now(), Arc::new(keys)));
                    }
                    Err(e) => tracing::warn!("the keys of {issuer} can't be fetched: {e}"),
                }
            }
        }
        self.known().map(|(_, keys)| keys).ok_or(KeysMissing)
    }

    async fn fetch(&self, issuer: &str) -> Result<Vec<Value>, String> {
        let get = |url: String| async move {
            let body = fetch::fetch(&self.policy, &self.client, &url, "application/json").await;
            body.map(|(_, body)| body)
        };
        let url = format!(
            "{}/.well-known/openid-configuration",
            issuer.trim_end_matches('/')
        );
        let discovery: Value = serde_json::from_slice(&get(url).await?)
            .map_err(|_| "its discovery document is not JSON")?;
        // OpenID Connect Discovery, section 4.3.
        if discovery.get("issuer").and_then(Value::as_str) != Some(issuer) {
            return Err("its discovery document names another issuer".into());
        }
        let url = discovery.get("jwks_uri").and_then(Value::as_str);
        let url = url.ok_or("its discovery document has no jwks_uri")?;
        signing_keys(&get(url.into()).await?)
    }
}

/// The keys of a JWK Set that can sign a token.
fn signing_keys(jwks: &[u8]) -> Result<Vec<Value>, String> {
    let jwks: Value = serde_json::from_slice(jwks).map_err(|_| "the key set is not JSON")?;
    let keys = jwks.get("keys").and_then(Value::as_array);
    let mut keys = keys.ok_or("the key set has no keys")?.clone();
    keys.retain(|key| {
        let usage = key.get("use").and_then(Value::as_str);
        // A symmetric key would be a secret that the provider and this server share.
        usage.is_none_or(|u| u == "sig") && key.get("kty").and_then(Value::as_str) != Some("oct")
    });
    Ok(keys)
}

/// The keys that may have signed `token`: the ones with its key id, if it has one.
fn candidates<'a>(keys: &'a [Value], token: &'a Jws) -> impl Iterator<Item = &'a Value> {
    let id = token.kid();
    keys.iter()
        .filter(move |key| id.is_none() || key.get("kid").and_then(Value::as_str) == id)
        .take(MAX_KEYS)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use sparq_lws_authn::jose::EcKey;

    fn ago(seconds: u64) -> Instant {
        Instant::now()
            .checked_sub(Duration::from_secs(seconds))
            .unwrap()
    }

    /// A provider's keys, fetched and last tried so many seconds ago.
    fn known(keys: Vec<Value>, fetched: u64, tried: u64) -> Keys {
        let policy = fetch::Policy {
            allow_insecure_fetch: true,
        };
        Keys::Provider(Remote {
            client: fetch::fetch_client(&policy).unwrap(),
            policy,
            fetched: RwLock::new(Some((ago(fetched), Arc::new(keys)))),
            tried: tokio::sync::Mutex::new(Some(ago(tried))),
        })
    }

    fn token(key: &EcKey) -> Jws {
        let header = json!({"alg": "ES256", "kid": key.kid()});
        let header = header.as_object().unwrap().clone();
        parse_jwt(&key.sign_jws(header, &json!({"sub": "someone"}))).unwrap()
    }

    #[tokio::test]
    async fn old_keys_count_for_a_day_without_the_provider() {
        const HOUR: u64 = 60 * 60;
        let key = EcKey::generate("one");
        for (fetched, tried, verified) in [
            (0, 0, Some(true)),
            (2 * HOUR, 2 * HOUR, Some(true)),
            (23 * HOUR, 1, Some(true)),
            (25 * HOUR, 1, None),
            (25 * HOUR, HOUR, None),
        ] {
            let keys = known(vec![key.public_jwk()], fetched, tried);
            let result = keys.verify("http://127.0.0.1:1", &token(&key)).await;
            assert_eq!(result.ok(), verified, "fetched {fetched} s ago");
        }
    }

    #[tokio::test]
    async fn a_key_of_another_name_or_owner_does_not_verify() {
        let (key, other) = (EcKey::generate("one"), EcKey::generate("one"));
        let stranger = EcKey::generate("two");
        let keys = known(vec![key.public_jwk()], 0, 0);
        for (signer, verified) in [(&key, true), (&other, false), (&stranger, false)] {
            let result = keys.verify("http://127.0.0.1:1", &token(signer)).await;
            assert_eq!(result.ok(), Some(verified));
        }
    }

    #[tokio::test]
    async fn keys_are_fetched_for_a_new_name_and_every_hour() {
        let (old, new) = (EcKey::generate("old"), EcKey::generate("new"));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let issuer = format!("http://{}", listener.local_addr().unwrap());
        // One document serves as the discovery document and as the key set.
        let document = json!({
            "issuer": issuer, "jwks_uri": issuer, "keys": [new.public_jwk()],
        });
        let app = axum::Router::new().fallback(move || async move { axum::Json(document) });
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        for (tried, new_key, old_key) in [(1, false, true), (61, true, false)] {
            let keys = known(vec![old.public_jwk()], tried, tried);
            for (key, verified) in [(&new, new_key), (&old, old_key)] {
                let result = keys.verify(&issuer, &token(key)).await;
                assert_eq!(result.ok(), Some(verified), "{} after {tried} s", key.kid());
            }
        }
        // The old key still has its name, but after an hour the keys are fetched again.
        for (age, verified) in [(3500, true), (3700, false)] {
            let keys = known(vec![old.public_jwk()], age, age);
            let result = keys.verify(&issuer, &token(&old)).await;
            assert_eq!(result.ok(), Some(verified), "after {age} s");
        }
    }

    #[test]
    fn only_keys_that_sign_are_kept() {
        let jwks = json!({"keys": [
            {"kty": "EC", "kid": "signs"},
            {"kty": "RSA", "kid": "too", "use": "sig"},
            {"kty": "RSA", "kid": "encrypts", "use": "enc"},
            {"kty": "oct", "kid": "shared"},
        ]});
        let keys = signing_keys(jwks.to_string().as_bytes()).unwrap();
        let names: Vec<_> = keys.iter().map(|k| k["kid"].as_str().unwrap()).collect();
        assert_eq!(names, ["signs", "too"]);
        assert!(signing_keys(b"{}").is_err() && signing_keys(b"<html>").is_err());
    }
}
