//! `LOAD <http://…>` in an update: reading its documents before the sequenced writer applies it,
//! and the response when that fails. Which hosts it may reach, and how much it may read, is up to
//! `--load-allow` and `--load-max-bytes`. The checks are the engine's ([`sparq_engine::LoadHttp`]).

use axum::http::StatusCode;
use axum::response::Response;
use sparq_engine::{DocumentError, LoadHttp, LoadedDocuments, QueryBudget};

use crate::http::{content_error, ServerConfig};

const REFUSED: &str = "\u{1}load-refused\u{1}";
const TOO_LARGE: &str = "\u{1}load-too-large\u{1}";
const TIMED_OUT: &str = "\u{1}load-timed-out\u{1}";
const FAILED: &str = "\u{1}load-failed\u{1}";

/// The documents that `update` names, or `None` if there are none. Reading them may take as long as
/// a query, or as long as the engine allows if the server has no limit for queries.
pub(crate) fn read_documents(
    config: &ServerConfig,
    update: &str,
) -> Result<Option<LoadedDocuments>, String> {
    let policy =
        LoadHttp::new(true, config.load_allow.engine_entries()).max_bytes(config.load_max_bytes);
    let policy = match config.query_timeout {
        Some(time) => policy.timeout(time),
        None => policy,
    };
    policy
        .read_documents(update, &QueryBudget::default())
        .map_err(|error| {
            let kind = match error {
                DocumentError::Refused(_) => REFUSED,
                DocumentError::TooLarge(_) => TOO_LARGE,
                DocumentError::TimedOut(_) => TIMED_OUT,
                _ => FAILED,
            };
            format!("{kind}{error}")
        })
}

/// The response for an error that [`read_documents`] made; `None` for any other. The client gets
/// no address and no answer of another server. They go to the log, as [`content_error`] does it.
pub(crate) fn rejection(error: &str, config: &ServerConfig) -> Option<Response> {
    [
        (
            REFUSED,
            StatusCode::FORBIDDEN,
            "load-refused",
            "LOAD refused: the server is not allowed to read from this host",
        ),
        (
            TOO_LARGE,
            StatusCode::PAYLOAD_TOO_LARGE,
            "load-too-large",
            "LOAD failed: the documents are longer than the server's limit (--load-max-bytes)",
        ),
        (
            TIMED_OUT,
            StatusCode::SERVICE_UNAVAILABLE,
            "load-timed-out",
            "LOAD failed: reading the documents timed out",
        ),
        (
            FAILED,
            StatusCode::BAD_REQUEST,
            "load-failed",
            "LOAD failed: a document could not be read, or is not RDF",
        ),
    ]
    .into_iter()
    .find_map(|(prefix, status, class, message)| {
        let detail = error.strip_prefix(prefix)?;
        Some(content_error(
            status,
            class,
            message,
            detail,
            config.redact_logs,
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A host with a public address isn't enough: it has to be in the list.
    #[test]
    fn only_listed_hosts_are_asked() {
        let error = read_documents(&ServerConfig::default(), "LOAD <http://127.0.0.1:1/>");
        let error = error.unwrap_err();
        assert!(
            error.starts_with(REFUSED) && error.ends_with("the host \"127.0.0.1\" is not allowed"),
            "{error:?}"
        );
    }
}
