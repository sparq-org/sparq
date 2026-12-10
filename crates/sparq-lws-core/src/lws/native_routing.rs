//! Opt-in base-path mount used by the native binary; the library router itself keeps accepting storage-relative paths.

use axum::extract::{Request, State};
use axum::http::{StatusCode, Uri};
use axum::middleware::{from_fn_with_state, Next};
use axum::response::{IntoResponse, Redirect, Response};
use axum::Router;
use tower::Layer;
use url::Url;

use super::{discovery, AS_METADATA_OAUTH_PATH, AS_METADATA_PATH};

const METADATA: &str = "/.well-known/oauth-protected-resource";

/// Parse the native mount switch; unset or empty values leave mounting disabled.
pub fn parse_mount_base_path(value: Option<&str>) -> Result<bool, String> {
    match value.map(str::trim) {
        None | Some("" | "0" | "false" | "False" | "FALSE") => Ok(false),
        Some("1" | "true" | "True" | "TRUE") => Ok(true),
        Some(value) => Err(format!(
            "invalid SOLID_SERVER_LWS_MOUNT_BASE_PATH value {value:?}: expected \
             1, true, True, TRUE, 0, false, False, FALSE, or an empty value"
        )),
    }
}

/// Opt in to native base-path mounting around a storage-relative LWS router.
///
/// Register storage-relative routes on `app`, then apply storage-scoped
/// [`Router::route_layer`] middleware before mounting. An enabled mount with a non-root
/// base path returns a router with only a fallback. Calling `route_layer` directly on
/// that router panics. Apply [`Router::layer`] to the mounted router for middleware
/// that should cover its fallback.
///
/// When enabled, the base must be an absolute HTTP(S) URL with its path in the
/// form clients send. Origin-level discovery includes issuer-scoped authorization-server
/// metadata. The origin's health and discovery paths are reserved where they overlap the
/// mount. Disabled mounts return the storage-relative router directly.
pub fn mount_lws_router(app: Router, base_url: &str, enabled: bool) -> Result<Router, String> {
    Ok(prepare_lws_mount(base_url, enabled)?(app))
}

/// Prepare a native mount before initializing the router's storage and services.
///
/// Register storage-relative routes, then apply storage-scoped [`Router::route_layer`]
/// middleware before calling the returned function. Apply [`Router::layer`] afterward
/// for middleware that should cover the mounted fallback. See [`mount_lws_router`].
pub fn prepare_lws_mount(
    base_url: &str,
    enabled: bool,
) -> Result<impl FnOnce(Router) -> Router, String> {
    let prefix = if enabled {
        mount_prefix(base_url)?
    } else {
        None
    };
    Ok(move |app: Router| match prefix {
        Some(prefix) => {
            // Rewrite before the inner router selects a route, including explicitly mounted services.
            Router::new().fallback_service(from_fn_with_state(prefix, strip_base_path).layer(app))
        }
        None => app,
    })
}

fn mount_prefix(base_url: &str) -> Result<Option<String>, String> {
    let public = Url::parse(base_url).map_err(|e| format!("invalid LWS mount base URL: {e}"))?;
    let base: Uri = base_url
        .parse()
        .map_err(|e| format!("invalid LWS mount base URL: {e}"))?;
    if !matches!(public.scheme(), "http" | "https")
        || !public.has_host()
        || base.authority().is_none_or(|a| a.as_str().contains('@'))
        || public.query().is_some()
        || public.fragment().is_some()
    {
        return Err(
            "invalid LWS mount base URL: expected an absolute HTTP(S) URL without \
                    user information, query or fragment"
                .into(),
        );
    }
    // Match the HTTP spelling clients use, including encoded octets and inner slashes.
    if base.path() != public.path() || base.path().starts_with("//") {
        return Err(
            "invalid LWS mount base URL: use a single leading slash and the encoded \
                    HTTP path without dot segments"
                .into(),
        );
    }
    // Storage provisioning requires an IRI. The URL and HTTP parsers accept malformed escapes.
    oxiri::Iri::parse(base_url).map_err(|e| format!("invalid LWS mount base URL: {e}"))?;
    let prefix = base.path().trim_end_matches('/');
    if matches!(prefix, "/livez" | "/readyz")
        || is_origin_metadata(prefix)
        || issuer_metadata_overlaps_mount(prefix)
    {
        return Err("invalid LWS mount base URL: path is reserved at the origin".into());
    }
    Ok((!prefix.is_empty()).then(|| prefix.to_owned()))
}

fn is_origin_metadata(path: &str) -> bool {
    path.strip_prefix(METADATA)
        .is_some_and(|suffix| suffix.is_empty() || suffix.starts_with('/'))
}

fn issuer_metadata_overlaps_mount(prefix: &str) -> bool {
    [AS_METADATA_PATH, AS_METADATA_OAUTH_PATH]
        .into_iter()
        .any(|metadata| {
            // Mounting at /.well-known can shadow children with issuer aliases.
            // An overlap is safe if both paths resolve to the same metadata handler.
            format!("{metadata}{prefix}")
                .strip_prefix(prefix)
                .is_some_and(|suffix| suffix.starts_with('/') && suffix != metadata)
        })
}

async fn strip_base_path(State(prefix): State<String>, mut req: Request, next: Next) -> Response {
    let path = req.uri().path();
    // RFC 9728 metadata lives at the origin, before the storage path. Forward it verbatim.
    if is_origin_metadata(path) {
        return next.run(req).await;
    }
    let suffix = match path.strip_suffix(&prefix) {
        // RFC 8414 inserts the well-known path before the issuer path. Match this issuer exactly.
        Some(metadata @ (AS_METADATA_PATH | AS_METADATA_OAUTH_PATH)) => metadata,
        _ => {
            let Some(suffix) = path.strip_prefix(&prefix) else {
                return StatusCode::NOT_FOUND.into_response();
            };
            if suffix.is_empty() {
                let location = match req.uri().query() {
                    Some(query) => format!("{prefix}/?{query}"),
                    None => format!("{prefix}/"),
                };
                return Redirect::permanent(&location).into_response();
            }
            if !suffix.starts_with('/')
                || suffix.starts_with(METADATA)
                || discovery::has_dot_segments(suffix)
            {
                return StatusCode::NOT_FOUND.into_response();
            }
            suffix
        }
    };
    // Preserve encoded octets, slash distinctions and the query.
    let path_and_query = match req.uri().query() {
        Some(query) => format!("{suffix}?{query}"),
        None => suffix.to_owned(),
    };
    let mut parts = req.uri().clone().into_parts();
    let Ok(path_and_query) = path_and_query.parse() else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    parts.path_and_query = Some(path_and_query);
    let Ok(uri) = Uri::from_parts(parts) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    *req.uri_mut() = uri;
    next.run(req).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{to_bytes, Body};
    use axum::http::header;
    use tower::ServiceExt;

    fn echo() -> Router {
        Router::new().fallback(|req: Request| async move { req.uri().to_string() })
    }

    async fn call(base: &str, enabled: bool, path: &str) -> Response {
        mount_lws_router(echo(), base, enabled)
            .unwrap()
            .oneshot(Request::builder().uri(path).body(Body::empty()).unwrap())
            .await
            .unwrap()
    }

    #[test]
    fn parse_mount_switch() {
        assert!(!parse_mount_base_path(None).unwrap());
        for value in ["", " ", "0", "false", "False", "FALSE", " false "] {
            assert!(!parse_mount_base_path(Some(value)).unwrap(), "{value:?}");
        }
        for value in ["1", "true", "True", "TRUE", " true "] {
            assert!(parse_mount_base_path(Some(value)).unwrap(), "{value:?}");
        }
        for value in ["on", "yes", "off", "no", "2", "tRuE", "fAlSe"] {
            let message = parse_mount_base_path(Some(value)).unwrap_err();
            assert!(message.contains("SOLID_SERVER_LWS_MOUNT_BASE_PATH"));
            assert!(message.contains(value));
            assert!(message.contains("expected"));
        }
    }

    #[test]
    fn parse_mount_base_url() {
        for base in ["", "https://[", "https://storage.example/\n"] {
            let result = mount_lws_router(echo(), base, true);
            assert!(
                matches!(result, Err(message) if message.contains("invalid LWS mount base URL"))
            );
        }
        assert!(mount_lws_router(echo(), "https://[", false).is_ok());
    }

    #[test]
    fn native_mount_rejects_unsupported_public_bases() {
        for base in [
            "/alice",
            "storage.example:443",
            "ftp://storage.example/alice",
            "https://user@storage.example/alice",
            "https://storage.example/alice?view=private",
            "https://storage.example/alice#fragment",
            "https://storage.example//",
            "https://storage.example//alice",
            "https://storage.example/team/../alice",
            "https://storage.example/team/%2e/alice/",
            "https://storage.example/ali%ZZce",
            "https://storage.example/alice%",
            "https://storage.example/livez/",
            "https://storage.example/readyz",
            "https://storage.example/.well-known",
            "https://storage.example/.well-known/",
            "https://storage.example/.well-known/oauth-protected-resource",
            "https://storage.example/.well-known/oauth-protected-resource/alice/",
            "https://storage.example/.well-known/lws-configuration/.well-known",
            "https://storage.example/.well-known/oauth-authorization-server/.well-known/",
        ] {
            let result = mount_lws_router(echo(), base, true);
            assert!(
                matches!(result, Err(message) if message.contains("invalid LWS mount base URL")),
                "{base}"
            );
            assert!(mount_lws_router(echo(), base, false).is_ok(), "{base}");
        }
    }

    #[tokio::test]
    async fn origin_and_disabled_mount_preserve_paths() {
        for (base, enabled) in [
            ("https://storage.example", true),
            ("https://storage.example/", true),
            ("https://storage.example/alice/", false),
        ] {
            let path = "/alice//child?q=a%2Fb";
            let response = call(base, enabled, path).await;
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(to_bytes(response.into_body(), 1024).await.unwrap(), path);
        }
    }

    #[tokio::test]
    async fn bare_mount_root_redirects_with_query_for_every_method() {
        for base in [
            "https://storage.example/alice",
            "https://storage.example/alice/",
        ] {
            for method in ["GET", "HEAD", "POST"] {
                for (path, location) in [
                    ("/alice", "/alice/"),
                    ("/alice?q", "/alice/?q"),
                    ("/alice?q=a%2Fb&x=1", "/alice/?q=a%2Fb&x=1"),
                ] {
                    let response = mount_lws_router(echo(), base, true)
                        .unwrap()
                        .oneshot(
                            Request::builder()
                                .method(method)
                                .uri(path)
                                .body(Body::empty())
                                .unwrap(),
                        )
                        .await
                        .unwrap();
                    assert_eq!(
                        response.status(),
                        StatusCode::PERMANENT_REDIRECT,
                        "{method} {path}"
                    );
                    assert_eq!(response.headers()[header::LOCATION], location);
                    assert!(!response.headers().contains_key(header::WWW_AUTHENTICATE));
                }
            }
        }
    }

    #[tokio::test]
    async fn mount_preserves_suffix_spelling_and_strips_once() {
        for (base, path, expected) in [
            ("https://storage.example/alice", "/alice/", "/"),
            ("https://storage.example/alice/", "/alice//child", "//child"),
            (
                "https://storage.example/alice",
                "/alice/alice/child",
                "/alice/child",
            ),
            (
                "https://storage.example/alice",
                "/alice/a%2Fb%20/?q=x%2Fy",
                "/a%2Fb%20/?q=x%2Fy",
            ),
            (
                "https://storage.example/%61lice/",
                "/%61lice/child",
                "/child",
            ),
            (
                "https://storage.example/team/alice/",
                "/team/alice/child",
                "/child",
            ),
            (
                "https://storage.example/.well-known/lws-configuration",
                "/.well-known/lws-configuration/child",
                "/child",
            ),
        ] {
            let response = call(base, true, path).await;
            assert_eq!(response.status(), StatusCode::OK, "{path}");
            assert_eq!(
                to_bytes(response.into_body(), 1024).await.unwrap(),
                expected
            );
        }
    }

    #[tokio::test]
    async fn mount_rejects_outside_and_reserved_suffixes() {
        for path in [
            "/",
            "/alicex",
            "/alicex/child",
            "/%61lice/child",
            "/alice/.well-known/oauth-protected-resource",
            "/alice/.well-known/oauth-protected-resource/alice/child",
            "/alice/.well-known/oauth-protected-resource-other",
            "/alice/./child",
            "/alice/../child",
            "/alice/child/..",
            "/alice/%2e/child",
            "/alice/.%2E/child",
            "/alice/%2e./child",
            "/alice/%2E%2e/child",
            "/alice//../child?q=1",
            "/.well-known/lws-configuration",
            "/.well-known/lws-configuration/bob",
            "/.well-known/lws-configuration/alice/",
            "/.well-known/oauth-authorization-server/ali%63e",
            "/.well-known/oauth-authorization-server/alice/child",
        ] {
            let response = call("https://storage.example/alice", true, path).await;
            assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
            assert!(!response.headers().contains_key(header::WWW_AUTHENTICATE));
        }
    }

    #[tokio::test]
    async fn origin_metadata_passes_unchanged_and_other_well_known_paths_mount() {
        for (path, expected) in [
            (
                "/.well-known/oauth-protected-resource",
                "/.well-known/oauth-protected-resource",
            ),
            (
                "/.well-known/oauth-protected-resource/alice/a%2Fb/?q=x",
                "/.well-known/oauth-protected-resource/alice/a%2Fb/?q=x",
            ),
            (
                "/alice/.well-known/lws-configuration",
                "/.well-known/lws-configuration",
            ),
            (
                "/.well-known/lws-configuration/alice?x=a%2Fb",
                "/.well-known/lws-configuration?x=a%2Fb",
            ),
            (
                "/.well-known/oauth-authorization-server/alice",
                "/.well-known/oauth-authorization-server",
            ),
        ] {
            let response = call("https://storage.example/alice", true, path).await;
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(
                to_bytes(response.into_body(), 1024).await.unwrap(),
                expected
            );
        }
    }
}
