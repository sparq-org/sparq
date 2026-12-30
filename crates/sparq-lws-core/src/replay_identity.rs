//! A random identifier in the same logical Redis database as the proof marks.
//! A connection URL can have many aliases and may contain credentials.

use super::{apply_timeouts, RedisReplayStore, ReplayBackendError, ReplayJob};
use std::time::Duration;

impl RedisReplayStore {
    /// Resolve the database identity once at startup through the replay workers.
    /// All instances sharing this database see the same value, including two
    /// instances which start simultaneously against an empty database.
    pub fn shipping_identity(&self) -> Result<String, ReplayBackendError> {
        let (tx, rx) = std::sync::mpsc::channel();
        self.enqueue(ReplayJob::Identity(tx), "identity")?;
        self.await_reply(rx, "identity")
    }
}

pub(super) fn identity(
    pool: &r2d2::Pool<redis::Client>,
    timeout: Duration,
) -> Result<String, ReplayBackendError> {
    const KEY: &str = "sparq:lws:replay-store-id";
    let unavailable = || ReplayBackendError("cannot establish Redis replay store identity".into());
    let mut random = [0; 16];
    getrandom::getrandom(&mut random).map_err(|_| unavailable())?;
    let candidate = format!("{:032x}", u128::from_be_bytes(random));
    let mut conn = pool.get().map_err(|_| unavailable())?;
    apply_timeouts(&mut conn, timeout).map_err(|_| unavailable())?;
    let _: Option<String> = redis::cmd("SET")
        .arg(KEY)
        .arg(candidate)
        .arg("NX")
        .query(&mut *conn)
        .map_err(|_| unavailable())?;
    let id: String = redis::cmd("GET")
        .arg(KEY)
        .query(&mut *conn)
        .map_err(|_| unavailable())?;
    if id.len() != 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(unavailable());
    }
    Ok(id)
}
