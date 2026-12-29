//! Bearer credentials for the native operator routes (`/admin/drain`, `/admin/handover`,
//! `/admin/ship`, `/admin/snapshot`).

use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

/// One operator token. Each route checks its own minimum strength before building this.
#[doc(hidden)]
#[derive(Clone)]
pub struct OperatorToken([u8; 32]);

impl OperatorToken {
    pub fn new(token: &str) -> Self {
        Self(Sha256::digest(token.as_bytes()).into())
    }

    /// Accept exactly one `Authorization: Bearer <token>` header, compared in constant time.
    /// Anything else gets the 401 to return.
    #[allow(clippy::result_large_err)]
    pub fn authorize(&self, headers: &HeaderMap) -> Result<(), Response> {
        let mut auth = headers.get_all(header::AUTHORIZATION).iter();
        let bearer = auth
            .next()
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split_once(' '))
            .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("Bearer"));
        let matches = bearer
            .is_some_and(|(_, value)| bool::from(self.0.ct_eq(&Sha256::digest(value.as_bytes()))));
        if matches && auth.next().is_none() {
            return Ok(());
        }
        Err((
            StatusCode::UNAUTHORIZED,
            [(header::WWW_AUTHENTICATE, "Bearer")],
        )
            .into_response())
    }
}
