//! SERVICE federation egress allowlist — server configuration. (sq-4w18)
//!
//! SPARQL 1.1 federated query (`SERVICE <iri> { … }`) turns attacker-controlled
//! query text into an OUTBOUND HTTP request from the server host — a textbook SSRF
//! primitive (the worst case being the cloud-metadata endpoint
//! `169.254.169.254`). `sparq-server` is the network-exposed surface, so it locks
//! federation down by default and makes the operator opt specific hosts back in.
//!
//! ## Default policy: DENY ALL SERVICE
//!
//! With the `service` cargo feature on but NO allowlist configured, **every**
//! `SERVICE` clause is refused before any network call — federation is effectively
//! off. Rationale: the server accepts queries from the network, and a SERVICE clause
//! is a request to dial an arbitrary endpoint *from inside the deployment's network
//! boundary*; defaulting to "reach nothing" is the only safe posture for an
//! unauthenticated, network-facing process. An operator enables federation by
//! listing the hosts it is allowed to reach; nothing else becomes reachable. This
//! mirrors the server's other fail-closed defaults (loopback-only bind unless
//! `--allow-remote`; `LOAD file://` gated behind a base).
//!
//! This is STRICTER than the engine's standalone default (which allows public IPs
//! and only blocks private/internal ones): on the server, a host must be on the
//! allowlist to be reached *at all*, even a public one. The strictness is wired via
//! `sparq_engine::with_service_egress_policy` with `strict = true`.
//!
//! ## Allowlist syntax
//!
//! Each entry is one of:
//!   * an **exact host** — `sparql.example.org`, `192.0.2.10`, `localhost`
//!     (matched case-insensitively against the SERVICE IRI authority — every port);
//!   * a **port-scoped host** — `sparql.example.org:8443`, `192.0.2.10:8080`,
//!     `[::1]:8053` (sq-a7jw4): permits that host ONLY on that exact port and
//!     rejects every other port on the same host — strictly NARROWER than the bare host.
//!     This is the way to permit exactly one ephemeral loopback endpoint for in-process
//!     SERVICE federation without re-opening the whole host;
//!   * a **suffix wildcard** — `*.example.org` (optionally port-scoped,
//!     `*.example.org:443`), matching the apex `example.org` and any subdomain
//!     (`a.example.org`, `a.b.example.org`) but not `notexample.org`.
//!
//! Entries come from (union of all three, deduplicated):
//!   * the repeatable `--service-allow <entry>` CLI flag;
//!   * `--service-allow-file <path>` (one entry per line; `#` comments + blanks
//!     ignored);
//!   * the `SPARQ_SERVICE_ALLOW` env var (comma- and/or whitespace-separated).
//!
//! Precedence: env establishes a baseline, CLI flags ADD to it (the union — an
//! allowlist is additive, so there is no "override" that could silently *remove* a
//! host the env granted; CLI only ever widens). The file is loaded at startup and
//! merged in too.

use std::collections::BTreeSet;

/// The configured SERVICE egress allowlist. Empty = deny ALL SERVICE (the default).
/// `ServerConfig::load_allow`, the hosts for `LOAD <http://…>`, is a separate list of this type.
///
/// Stored as a normalised, deduplicated, sorted set so two configs built from the
/// same inputs in any order compare equal (handy for tests) and the startup log is
/// deterministic. Each stored entry is already lower-cased and validated.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ServiceAllowlist {
    /// Exact host entries (`sparql.example.org`).
    exact: BTreeSet<String>,
    /// Suffix-wildcard entries stored in the engine's leading-dot form
    /// (`*.example.org` -> `.example.org`).
    suffix: BTreeSet<String>,
}

impl ServiceAllowlist {
    /// True when no host is allowlisted — i.e. SERVICE federation is fully denied.
    pub fn is_empty(&self) -> bool {
        self.exact.is_empty() && self.suffix.is_empty()
    }

    /// Number of distinct entries (exact + suffix).
    pub fn len(&self) -> usize {
        self.exact.len() + self.suffix.len()
    }

    /// Adds one raw entry (CLI flag value, file line, or env token). Returns an
    /// error string for a malformed entry so the caller can fail fast at startup
    /// rather than silently dropping a host the operator meant to allow.
    ///
    /// Accepted forms: a bare host, a port-scoped `host:port`, or `*.suffix` (suffix
    /// wildcard, optionally port-scoped `*.suffix:port`). The entry is lower-cased;
    /// surrounding whitespace is trimmed. A `*` anywhere other than a leading `*.` is
    /// rejected (we deliberately support only the simple apex-and-subdomain suffix wildcard,
    /// not arbitrary globs).
    ///
    /// sq-4w18 / sq-a7jw4: exact-host entries are NORMALISED to the `host` /
    /// `host:port` form the engine actually compares against (see `Self::normalize_host`), so
    /// a copy-pasted endpoint like `example.org:443` or a bracketed IPv6 `[::1]` matches
    /// instead of silently never matching (which would make the allowlist look configured but
    /// be inert — a fail-open footgun). A `host:port` entry is **port-scoped** (exact port
    /// only); a bare host stays every-port.
    pub fn add(&mut self, raw: &str) -> Result<(), String> {
        let e = raw.trim().to_ascii_lowercase();
        if e.is_empty() {
            return Ok(()); // blank line / empty token — nothing to add
        }
        if let Some(suffix) = e.strip_prefix("*.") {
            if suffix.is_empty() || suffix.contains('*') {
                return Err(format!("invalid host pattern {raw:?}: expected '*.<suffix>'"));
            }
            // Engine form: leading dot. Matches the apex + any subdomain. A trailing
            // `:port` (sq-a7jw4) is carried through so the wildcard is
            // port-scoped too (`.suffix:port`); `split_entry` parses it on the engine side.
            let Some(suffix) = Self::normalize_host(suffix) else {
                return Err(Self::not_a_host(raw));
            };
            self.suffix.insert(format!(".{suffix}"));
            return Ok(());
        }
        if e.contains('*') {
            return Err(format!(
                "invalid host pattern {raw:?}: '*' is only supported as a leading '*.' suffix wildcard"
            ));
        }
        let Some(host) = Self::normalize_host(&e) else {
            return Err(Self::not_a_host(raw));
        };
        self.exact.insert(host);
        Ok(())
    }

    fn not_a_host(raw: &str) -> String {
        format!("invalid host {raw:?}: expected a host or host:port, not a URL")
    }

    /// The engine's form of an entry, or `None` for one that names no host.
    ///
    /// The engine compares the host of a SERVICE IRI without the brackets of an IPv6 address, and
    /// its port where the entry has one:
    ///
    ///   * `example.org`, `::1`: the host, on every port
    ///   * `[::1]`: the same as `::1`
    ///   * `example.org:443`, `[::1]:8053`: the host on this port only (sq-a7jw4)
    ///
    /// A port that is not a port is refused: without it the entry would allow the whole host, or
    /// none at all.
    fn normalize_host(entry: &str) -> Option<String> {
        let is_ipv6 = |address: &str| address.parse::<std::net::Ipv6Addr>().is_ok();
        let is_name = |host: &str| !host.is_empty() && !host.contains('/');
        let is_port = |port: &str| {
            port.bytes().all(|b| b.is_ascii_digit()) && port.parse::<u16>().is_ok()
        };
        if let Some(rest) = entry.strip_prefix('[') {
            let (address, after) = rest.split_once(']').filter(|(address, _)| is_ipv6(address))?;
            return match after.strip_prefix(':') {
                Some(port) if is_port(port) => Some(entry.to_string()),
                None if after.is_empty() => Some(address.to_string()),
                _ => None,
            };
        }
        let known = match entry.split_once(':') {
            None => is_name(entry),
            Some((host, port)) if !port.contains(':') => is_name(host) && is_port(port),
            Some(_) => is_ipv6(entry),
        };
        known.then(|| entry.to_string())
    }

    /// Builds an allowlist from the CLI flag values, an optional file, and the
    /// `SPARQ_SERVICE_ALLOW` env var. The union of all three (additive — CLI never
    /// removes an env/file entry). Returns an error if any entry is malformed or the
    /// file cannot be read.
    ///
    /// `cli` are the `--service-allow` values in order; `file` is the
    /// `--service-allow-file` path (if any). The env var is read here so a single
    /// call assembles the full effective allowlist.
    pub fn from_sources(cli: &[String], file: Option<&str>) -> Result<Self, String> {
        Self::from_sources_with_env(cli, file, std::env::var("SPARQ_SERVICE_ALLOW").ok())
    }

    /// sq-x4jy: the env-baseline-injected core of [`Self::from_sources`].
    /// Production passes the real `SPARQ_SERVICE_ALLOW` value; tests pass an explicit
    /// `Some`/`None` instead of mutating the process-global environment.
    ///
    /// WHY: the prior tests set/removed `SPARQ_SERVICE_ALLOW` via `std::env::set_var`/
    /// `remove_var`. `cargo test` runs a binary's tests on parallel THREADS, so that
    /// mutation raced every concurrent `std::env::var` reader in the same process — a
    /// libc `setenv`/`getenv` data race (UB; it reallocates `environ`) that can abort the
    /// whole test binary, surfacing as CI `build + test` exit 101 with no FAILED line (the
    /// recurring flake in sq-x4jy). Injecting the value removes the global mutation, so the
    /// tests are hermetic and cannot race.
    fn from_sources_with_env(
        cli: &[String],
        file: Option<&str>,
        env: Option<String>,
    ) -> Result<Self, String> {
        let mut out = Self::default();
        // 1. Env baseline.
        if let Some(v) = env {
            out.add_many(&v)?;
        }
        // 2. File (one entry per line; '#' comments and blanks ignored).
        if let Some(path) = file {
            let text = std::fs::read_to_string(path)
                .map_err(|e| format!("--service-allow-file {path}: {e}"))?;
            for line in text.lines() {
                let line = line.split('#').next().unwrap_or("").trim();
                out.add(line)?;
            }
        }
        // 3. CLI flags (additive — widen the union).
        for entry in cli {
            out.add(entry)?;
        }
        Ok(out)
    }

    /// Adds every comma- and/or whitespace-separated token in `s` (the
    /// `SPARQ_SERVICE_ALLOW` env-var grammar).
    pub fn add_many(&mut self, s: &str) -> Result<(), String> {
        for tok in s.split([',', ' ', '\t', '\n', '\r']) {
            self.add(tok)?;
        }
        Ok(())
    }

    /// The entries in the engine's allowlist representation: exact hosts verbatim,
    /// suffix wildcards as leading-dot strings (`.example.org`). Fed to
    /// `sparq_engine::with_service_egress_policy`.
    pub fn engine_entries(&self) -> Vec<String> {
        self.exact.iter().chain(self.suffix.iter()).cloned().collect()
    }

    /// A stable, human-readable rendering for the startup log (suffix entries shown
    /// in the user-facing `*.` form).
    pub fn display(&self) -> String {
        if self.is_empty() {
            return "deny-all (no SERVICE host allowlisted)".to_string();
        }
        let mut parts: Vec<String> = self.exact.iter().cloned().collect();
        parts.extend(self.suffix.iter().map(|s| format!("*{s}")));
        parts.join(", ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // sq-x4jy: tests that exercise the env baseline now call
    // `from_sources_with_env` with an explicit value rather than mutating the
    // process-global `SPARQ_SERVICE_ALLOW`. That removes the `setenv`/`getenv` data race
    // (parallel test threads + concurrent readers) that could abort the test binary
    // (CI `build + test` exit 101), so no RAII restore guard is needed any more.

    #[test]
    fn empty_is_deny_all() {
        let a = ServiceAllowlist::default();
        assert!(a.is_empty());
        assert_eq!(a.len(), 0);
        assert_eq!(a.engine_entries(), Vec::<String>::new());
        assert_eq!(a.display(), "deny-all (no SERVICE host allowlisted)");
    }

    #[test]
    fn exact_host_is_lowercased_and_deduped() {
        let mut a = ServiceAllowlist::default();
        a.add("Sparql.Example.ORG").unwrap();
        a.add("sparql.example.org").unwrap(); // dup
        a.add(" 192.0.2.10 ").unwrap(); // trimmed
        assert_eq!(a.len(), 2);
        let mut e = a.engine_entries();
        e.sort();
        assert_eq!(e, vec!["192.0.2.10".to_string(), "sparql.example.org".to_string()]);
    }

    #[test]
    fn exact_host_normalised_to_engine_host_form() {
        // sq-4w18 / sq-a7jw4: `add` normalises to the engine's `host` (host-level)
        // or `host:port` / `[ipv6]:port` (port-scoped) form. A bare host has its IPv6 brackets
        // stripped; a `host:port` PRESERVES the port (sq-a7jw4 — exact port only, NOT widened
        // to every port the way sq-4w18 used to strip it).
        for (raw, want) in [
            // host-level (no port): brackets stripped, bare IPv6 untouched.
            ("[::1]", "::1"),                       // bracketed ipv6 -> bare ipv6
            ("example.org", "example.org"),         // already bare -> unchanged
            ("::1", "::1"),                          // bare (unbracketed) ipv6 -> NOT mangled
            ("2001:db8::1", "2001:db8::1"),          // bare full ipv6 -> NOT mangled
            // port-scoped: port PRESERVED.
            ("example.org:443", "example.org:443"), // host:port -> port preserved
            ("192.0.2.10:8080", "192.0.2.10:8080"), // ipv4:port -> port preserved
            ("[::1]:443", "[::1]:443"),             // bracketed ipv6 + port -> kept bracketed
            ("[2001:db8::1]:80", "[2001:db8::1]:80"), // full bracketed ipv6 + port
        ] {
            let mut a = ServiceAllowlist::default();
            a.add(raw).unwrap();
            assert_eq!(
                a.engine_entries(),
                vec![want.to_string()],
                "{raw:?} should normalise to the engine form {want:?}",
            );
        }
    }

    #[test]
    fn port_scoped_entry_is_distinct_from_bare_host() {
        // sq-a7jw4: `host` and `host:port` are DIFFERENT entries — the port-scoped
        // one does not subsume or collapse into the bare host, so the operator's intent
        // (exact port) survives all the way to the engine.
        let mut a = ServiceAllowlist::default();
        a.add("127.0.0.1").unwrap();
        a.add("127.0.0.1:8053").unwrap();
        assert_eq!(a.len(), 2);
        let mut e = a.engine_entries();
        e.sort();
        assert_eq!(e, vec!["127.0.0.1".to_string(), "127.0.0.1:8053".to_string()]);
    }

    #[test]
    fn port_scoped_suffix_wildcard_carries_port() {
        // sq-a7jw4: `*.example.org:443` -> `.example.org:443` (engine form), and
        // display round-trips to the user-facing `*.example.org:443`.
        let mut a = ServiceAllowlist::default();
        a.add("*.example.org:443").unwrap();
        assert_eq!(a.engine_entries(), vec![".example.org:443".to_string()]);
        assert_eq!(a.display(), "*.example.org:443");
    }

    #[test]
    fn suffix_wildcard_normalised_to_leading_dot() {
        let mut a = ServiceAllowlist::default();
        a.add("*.example.org").unwrap();
        assert_eq!(a.engine_entries(), vec![".example.org".to_string()]);
        assert_eq!(a.display(), "*.example.org");
    }

    #[test]
    fn blank_entries_ignored() {
        let mut a = ServiceAllowlist::default();
        a.add("   ").unwrap();
        a.add("").unwrap();
        assert!(a.is_empty());
    }

    #[test]
    fn malformed_wildcards_rejected() {
        let mut a = ServiceAllowlist::default();
        assert!(a.add("ex*mple.org").is_err()); // '*' not leading
        assert!(a.add("*.").is_err()); // empty suffix
        assert!(a.add("*.a.*.b").is_err()); // extra '*'
    }

    #[test]
    fn add_many_splits_on_comma_and_whitespace() {
        let mut a = ServiceAllowlist::default();
        a.add_many("a.example.org, b.example.org  c.example.org\nd.example.org").unwrap();
        assert_eq!(a.len(), 4);
    }

    #[test]
    fn from_sources_unions_cli_file_env() {
        // sq-x4jy: inject the env baseline (hermetic — no process-global mutation).
        let a = ServiceAllowlist::from_sources_with_env(
            &["cli.example.org".to_string(), "*.cli.example.org".to_string()],
            None,
            Some("env.example.org, *.env.example.org".to_string()),
        )
        .unwrap();
        assert!(a.engine_entries().contains(&"env.example.org".to_string()));
        assert!(a.engine_entries().contains(&".env.example.org".to_string()));
        assert!(a.engine_entries().contains(&"cli.example.org".to_string()));
        assert!(a.engine_entries().contains(&".cli.example.org".to_string()));
        assert_eq!(a.len(), 4);
    }

    #[test]
    fn from_sources_reads_file_with_comments_and_blanks() {
        // sq-x4jy: hermetic — no env baseline, unique temp file keyed by PID.
        let dir = std::env::temp_dir();
        let path = dir.join(format!("sparq-svc-allow-{}.txt", std::process::id()));
        std::fs::write(
            &path,
            "# a comment\nfile.example.org\n\n  *.file.example.org   # trailing comment\n",
        )
        .unwrap();
        let a = ServiceAllowlist::from_sources_with_env(&[], Some(path.to_str().unwrap()), None).unwrap();
        std::fs::remove_file(&path).ok();
        assert_eq!(a.len(), 2);
        assert!(a.engine_entries().contains(&"file.example.org".to_string()));
        assert!(a.engine_entries().contains(&".file.example.org".to_string()));
    }

    #[test]
    fn from_sources_missing_file_errors() {
        // sq-x4jy: hermetic — no env baseline.
        let err = ServiceAllowlist::from_sources_with_env(&[], Some("/no/such/sparq-allow-file"), None)
            .unwrap_err();
        assert!(err.contains("service-allow-file"));
    }

    /// A mistyped entry must not allow more than was meant, or silently nothing.
    #[test]
    fn an_entry_without_a_proper_host_and_port_is_refused() {
        for entry in [
            "[::1]:abc",
            "[::1]:",
            "[::1]:+80",
            "[::1]:65536",
            "[::1]8053",
            "[::1",
            "example.org:",
            "example.org:80x",
            "example.org:+80",
            "example.org:65536",
            "*.example.org:80x",
            "[example.org]:80",
            "a:b:80",
            ":80",
            "example.org/sparql",
            "example.org/a:80",
            "https://example.org",
            "https://example.org:8443/sparql",
        ] {
            let mut allowed = ServiceAllowlist::default();
            assert_eq!(
                allowed.add(entry).unwrap_err(),
                format!(
                    "invalid host {entry:?}: expected a host or host:port, not a URL"
                )
            );
            assert!(allowed.is_empty());
        }
    }

    #[test]
    fn from_sources_wrapper_delegates_to_from_sources_with_env() {
        // sq-qcnn.37: `from_sources` is a thin wrapper that reads the real
        // SPARQ_SERVICE_ALLOW env var. The env var is NOT set in this test (the real
        // env baseline is absent), so the result is the union of the CLI args only.
        // This exercises the `from_sources` function body (lines 177–179).
        let a = ServiceAllowlist::from_sources(
            &["direct.example.org".to_string()],
            None,
        )
        .expect("from_sources with valid CLI entry must succeed");
        assert!(a.engine_entries().contains(&"direct.example.org".to_string()));
    }
}
