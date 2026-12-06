use super::*;
use risc0_zkvm::ProveInfo;
#[cfg(target_os = "linux")]
use risc0_zkvm::{ApiClient, Asset, ProverOpts};
#[cfg(target_os = "linux")]
use std::fs;
#[cfg(target_os = "linux")]
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
#[cfg(target_os = "linux")]
use std::sync::atomic::{AtomicUsize, Ordering};
#[cfg(target_os = "linux")]
use std::time::Duration;

pub(super) const RSS_SCOPE: &str = "Linux wait4 ru_maxrss of the external r0vm process, including its threads; excludes the host and launcher";

#[derive(serde::Deserialize)]
#[cfg(target_os = "linux")]
struct Usage {
    peak_rss_kib: u64,
    exit_code: i32,
    timeout: bool,
    oom_kill_observed: bool,
}

#[cfg(target_os = "linux")]
struct Scratch(PathBuf);

#[cfg(target_os = "linux")]
impl Scratch {
    fn create() -> std::io::Result<Self> {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "paper-sweep-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed),
        ));
        fs::DirBuilder::new().mode(0o700).create(&path)?;
        Ok(Self(path))
    }
}

#[cfg(target_os = "linux")]
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub(super) struct Failure {
    pub stage: &'static str,
    pub reason: &'static str,
    pub detail: String,
    pub peak_rss_kib: Option<u64>,
}

impl Failure {
    pub(super) fn new(stage: &'static str, reason: &'static str, detail: impl ToString) -> Self {
        Self {
            stage,
            reason,
            detail: detail.to_string(),
            peak_rss_kib: None,
        }
    }
}

pub(super) fn genuine_mode() -> Result<(), Failure> {
    if std::env::var_os("RISC0_DEV_MODE").is_some() {
        return Err(Failure::new(
            "setup",
            "dev_mode_environment",
            "unset RISC0_DEV_MODE",
        ));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
pub(super) fn prove(
    env: &ExecutorEnv<'_>,
    deadline: Option<Instant>,
) -> Result<(ProveInfo, u128, u64), Failure> {
    genuine_mode()?;
    let setup = |error: std::io::Error| Failure::new("setup", "prover_setup", error);
    let r0vm = std::env::var_os("RISC0_SERVER_PATH")
        .ok_or_else(|| Failure::new("setup", "prover_setup", "RISC0_SERVER_PATH must name r0vm"))?;
    let r0vm = fs::canonicalize(r0vm).map_err(setup)?;
    let dir = Scratch::create().map_err(setup)?;
    let launcher = dir.0.join("r0vm");
    fs::write(&launcher, include_str!("r0vm_measured.py")).map_err(setup)?;
    fs::set_permissions(&launcher, fs::Permissions::from_mode(0o700)).map_err(setup)?;
    let timeout = deadline.map(|end| end.saturating_duration_since(Instant::now()));
    if timeout.is_some_and(|remaining| remaining.is_zero()) {
        return Err(Failure::new(
            "prove",
            "timeout",
            "configuration budget exhausted",
        ));
    }
    fs::write(
        dir.0.join("config.json"),
        json!({"r0vm": r0vm, "timeout_seconds": timeout.map(|left| left.as_secs_f64())})
            .to_string(),
    )
    .map_err(setup)?;

    // Use the same SDK subprocess protocol as ExternalProver. The timed
    // independent verification below checks the receipt against the guest pin.
    let start = Instant::now();
    let outcome = ApiClient::new_sub_process(&launcher).and_then(|client| {
        client.prove(
            env,
            &ProverOpts::succinct().with_dev_mode(false),
            Asset::Inline(guest_artifact().to_vec().into()),
        )
    });
    let elapsed = start.elapsed().as_nanos();
    let usage_path = dir.0.join("usage.json");
    // On an SDK error the socket may close just ahead of the launcher's report.
    let report_deadline = Instant::now() + Duration::from_secs(2);
    let usage: Option<Usage> = loop {
        match fs::read(&usage_path) {
            Ok(bytes) => break serde_json::from_slice(&bytes).ok(),
            Err(_) if outcome.is_err() && Instant::now() < report_deadline => {
                std::thread::sleep(Duration::from_millis(20))
            }
            Err(_) => break None,
        }
    };
    let code = usage.as_ref().map(|usage| usage.exit_code);
    match (outcome, usage) {
        (Ok(info), Some(usage)) if code == Some(0) => Ok((info, elapsed, usage.peak_rss_kib)),
        (outcome, usage) => {
            let diagnostic = outcome
                .err()
                .map(|error| format!("{error:#}"))
                .unwrap_or_default();
            let log = fs::read_to_string(dir.0.join("r0vm.log")).unwrap_or_default();
            let tail = log.lines().rev().take(12).collect::<Vec<_>>();
            let tail = tail.into_iter().rev().collect::<Vec<_>>().join("\n");
            let detail = format!("{diagnostic}\nr0vm exit: {code:?}\n{tail}");
            let lower = detail.to_ascii_lowercase();
            let reason = if usage.as_ref().is_some_and(|u| u.timeout) {
                "timeout"
            } else if usage.as_ref().is_some_and(|u| u.oom_kill_observed)
                || lower.contains("out of memory")
                || lower.contains("memory allocation of")
            {
                "oom"
            } else if lower.contains("session limit") || lower.contains("sessionlimit") {
                "session_limit"
            } else if detail.contains(GUEST_ABORT) || lower.contains("guest panicked") {
                "guest_rejection"
            } else if code.is_some_and(|code| code < 0) {
                "prover_signal"
            } else if diagnostic.is_empty() {
                "missing_prover_usage"
            } else {
                "prover_error"
            };
            let mut failure = Failure::new("prove", reason, detail);
            failure.peak_rss_kib = usage.map(|u| u.peak_rss_kib);
            Err(failure)
        }
    }
}

#[cfg(not(target_os = "linux"))]
pub(super) fn prove(
    _: &ExecutorEnv<'_>,
    _: Option<Instant>,
) -> Result<(ProveInfo, u128, u64), Failure> {
    Err(Failure::new(
        "setup",
        "prover_setup",
        "measured proving requires Linux wait4",
    ))
}
