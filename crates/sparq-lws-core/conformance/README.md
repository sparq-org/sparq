<!-- [SONNET-4.6] sq-gg0qq.7: Solid CTH wire-conformance harness for sparq-lws-core, ported from
     jeswr/solid-server-rs@1e555b10 (the repo this crate was imported from — sq-gg0qq.2). -->

# Solid CTH conformance — `sparq-lws-core`

Runs the official [Solid Conformance Test Harness](https://github.com/solid-contrib/conformance-test-harness)
(CTH) against the `sparq-lws-core` binary, booted with the **in-memory store doubles**
(`CompositeStore` over `InMemorySparqClient` + `InMemoryBlobStore` — no S3, no live SPARQ; S3 is
explicitly out of scope for this baseline) terminating TLS in-process and seeded with the test users.

This is **wire-level** conformance against a running server. It is distinct from the *library-level*
conformance harnesses in `crates/sparq-solid/tests/conformance_*.rs`, which pin scenario floors
without a network. Both exist; neither subsumes the other.

The committed config lives in `config/`; the TLS SAN definition in `tls/`. The Java harness, the
`solid-contrib/specification-tests` manifests, the generated TLS pair, and generated reports are
**not** committed.

## What is tested

The harness loads the Solid Protocol + WAC manifests from `solid-contrib/specification-tests` and runs
the scenarios `config/test-subjects.ttl` claims, after the three skip tags (`acp`,
`wac-agent-group`, `http-redirect` — each with its rationale in that file).

The TestSubject claims the LDP/Solid surface the server implements: LDP CRUD including
intermediate-container creation + `ldp:contains` listing, Turtle/JSON-LD content negotiation,
conditional + Range requests, CORS, OPTIONS/`Allow`/`Accept-*`, `text/n3` + `application/sparql-update`
PATCH, storage description + `/.well-known/solid` discovery, WebSocketChannel2023 notifications, and
the full Web Access Control suite (the in-Rust engine in `src/authz`, evaluating `.acl` documents
through the `Store` seam).

**The score is generated, not written down here** — see [`SCORE.md`](./SCORE.md) and
[`baseline.json`](./baseline.json).

## Prerequisites

All three are **external to this repo** and must be present before `run.sh` will proceed (it
pre-flights each and fails with an actionable message):

1. **The `solid` Keycloak realm** at `http://localhost:8080/realms/solid`, with the
   `conformance-alice` / `conformance-bob` DPoP service-account clients
   (`serviceAccountsEnabled` + `dpop.bound.access.tokens`). `run.sh` never modifies it.
2. **An `ath`-patched CTH docker image** (default `pss-cth:ath`, override `CTH_IMAGE`). The published
   harness does not send the RFC 9449 DPoP `ath` claim on resource requests, so it cannot
   authenticate against a server that enforces `ath` — which this server does, via the verifier. This
   is an upstream harness bug; the image must be built from a patched harness clone.
3. **Docker** (for the harness and the `socat` sidecar) and network egress.

`run.sh` handles the fourth input itself: the `solid-contrib/specification-tests` manifests are
shallow-cloned into `.cache/` on first run (override `SPEC_TESTS` to reuse an existing clone).

## Running

```sh
cargo build --release -p sparq-lws-core
./crates/sparq-lws-core/conformance/run.sh
```

Reports land in `conformance/reports/` (`report.html`, `report.ttl` EARL, plus the Karate
`target/karate-reports/` inside the report dir). The booted server's log is `reports/server.log`.

### Keep the native EARL report

```sh
CTH_REVISION="$(git -C /path/to/patched/conformance-test-harness rev-parse HEAD)" \
  bash crates/sparq-lws-core/conformance/run.sh --keep-earl
```

`--keep-earl [OUT_DIR]` defaults to the workspace's `target/earl`, independently
of Cargo's build directory. It copies the CTH's Turtle unchanged to
`sparq-solid-cth-earl.ttl` and writes `sparq-solid-cth-revisions.tsv` with the
sparq, specification-tests and CTH commits, immutable image ID, backend and
harness exit status. `CTH_REVISION` defaults to the image's
`org.opencontainers.image.revision` label; otherwise it is required and must name
the actual patched source commit used to build that image. This records supplied
build provenance; it does not verify the image against the source checkout.
`SPEC_TESTS` must be a Git checkout. Use clean suite and source checkouts for a
reproducible report. The existing baseline remains enforced; a fresh report is
kept even when its score fails the ratchet. Old exports are removed before
preflight, so a startup failure leaves no previous report at the export path.
Durable runs additionally keep `sparq-solid-cth-post-term-earl.ttl` and
`sparq-solid-cth-post-kill-earl.ttl`, each with its own revisions file.

### W3C LDP suite

```sh
LDP_TESTSUITE=/path/to/ldp-testsuite \
  bash crates/sparq-lws-core/conformance/ldp.sh
```

`LDP_TESTSUITE` is required and names a `w3c/ldp-testsuite` Git source checkout.
Use Maven and JDK 8: upstream's POM targets Java 7. The script builds its shaded
JAR and the `sparq-lws-core` `ldp_conformance` example, starts a disposable
in-memory fixture on `127.0.0.1:3001`, and runs `--basic` and `--direct` with
`MUST SHOULD MAY` and non-RDF-source tests. The fixture uses the library's real
Solid/LDP router. Basic is the implemented container model. Direct is a probe
with explicit membership triples in the fixture: the current router advertises
BasicContainer and does not implement Direct membership maintenance. These runs
do not establish a DirectContainer conformance claim.

`ldp.sh [OUT_DIR]` defaults to `target/earl`. Upstream writes each native report
under `ldp-{basic,direct}/report/ldp-testsuite-execution-report-earl.ttl`.
The Basic run's native report is copied unchanged to `sparq-ldp-earl.ttl`.
The Direct probe's native report is copied unchanged to
`sparq-ldp-direct-probe-earl.ttl`. **The Direct probe file is not for submission.**
Both invocations include RDFSource and NonRDFSource tests, so the reports stay
separate to avoid duplicate test IRIs and unclaimed Direct assertions in the
submission report.
`ldp-revisions.tsv` records source commits, groups, probe scope and both exit
statuses. Logs and individual reports stay alongside it. A missing report fails
the run, and TestNG's nonzero status is preserved after exporting valid reports.
Docker, Maven downloads and TCP listeners are required outside restricted build
containers for the CTH or LDP runs as applicable.

Override knobs (all optional): `CTH_IMAGE`, `SPEC_TESTS`, `SPEC_TESTS_REPO`, `SERVER_BIN`, `ENV_FILE`,
`CTH_BASELINE`, `CTH_ENFORCE_BASELINE`, `PSS_SPARQ_BACKEND`. `run.sh` accepts no arguments
or `--keep-earl [OUT_DIR]`; other positional arguments are rejected.

`PSS_SPARQ_BACKEND=embedded` runs the same suite against the in-process engine over an ephemeral
in-memory graph. Unlike the source repo, no extra `--features` flag is needed — `embedded-sparq` is
default-on in this workspace (sq-gg0qq.3).

### Durable restart checks

`PSS_SPARQ_BACKEND=durable ./crates/sparq-lws-core/conformance/run.sh` selects the
data-directory contract: the driver creates a fresh temporary directory under `RUNNER_TEMP`
(falling back to `TMPDIR`, then `/tmp`) and passes `SOLID_SERVER_DATA_DIR` to the binary.
It leaves the binary's backend selection unset. This leg needs the filesystem blob and
data-directory startup changes from #7229 and #7232, including their final wiring; keep its
PR draft until those dependencies merge and both durable suites pass against the updated main.
Restart checks need Python 3, `curl` and `openssl` alongside each suite's existing prerequisites.

After the first full suite meets the unchanged `baseline.json`, the driver captures the
surviving resources under both users' configured `TEST_CONTAINER`, including container listings
and ACL documents. It also PUTs RDF and binary fixtures outside the suite's cleanup tree,
including an overwritten binary resource. Every captured readable resource must have an ETag.
The manifest stores the bytes and ETag returned before shutdown, with no access tokens or
private signing keys. Missing optional ACLs are recorded as absent.

The driver sends SIGTERM, waits for a successful graceful exit, then restarts on the same directory
without any seed flag or seed override. It GETs the captured resources and requires identical
bytes, ETags and absence results **before** another full CTH run can recreate state. That run
must meet the same baseline. It then captures fresh writes and repeats with SIGKILL while idle,
followed by another read-only check and full suite. The new writes after SIGTERM exercise recovery
from journals without depending on shutdown compaction. `SOLID_SERVER_WAIT_FOR_LOCK_SECS=10`
bounds startup's directory-lock wait. The seed opt-in is used only on the ephemeral first boot.
Durable mode refuses `CTH_ENFORCE_BASELINE=0`.

The Touchstone driver supports the same mode:

```sh
PSS_SPARQ_BACKEND=durable TOUCHSTONE=../touchstone \
  crates/sparq-lws-core/conformance/lws/touchstone.sh all
```

It uses `SOLID_SERVER_PROTOCOL=lws` and the same temporary-directory lifecycle, with the
secured storage owner and authorization key file retained across restarts. It reads successful
PUT targets from the current Touchstone `run.json`; surviving targets must retain their bytes
and ETags, and targets deleted by the suite must remain absent. The independent RDF and binary
fixtures ensure that cleanup cannot make the check empty. The unchanged `lws/floor.json` is
checked before restarting and after each full rerun. Durable mode requires `all`.
Its tests run serially so other tests cannot keep changing the root during its listing check.
The durable workflow leg has a separate job budget for its three full suite runs;
the memory leg retains its single-run budget.
Independent LWS probes are created by POST to the storage root, using the returned Location,
before PUT replaces their contents; LWS PUT does not create missing resources.
Only successful suite PUTs on the storage origin count as persistence evidence; writes to
the identity and webhook fixture host are excluded before any resources are read.

Set `SOLID_SERVER_CRYPT_PROVIDER=local` as well to run either durable driver with encrypted
bodies. The binary needs the `crypt` feature. The driver writes a random key-encryption key to a
temporary directory of its own, outside the data directory, and gives every boot the same key.
After the last suite it stops the server and checks the store at rest: `format.json` names the
envelope format, every stored body is an envelope, and neither the key nor a probe body appears
in the clear. Any other backend or provider is refused before boot. In CI this is the
`lws touchstone durable encrypted` leg and the `crypt_provider` input of `lws-cth.yml`.

Initial reports keep their usual location. Restart reports are separated into `post-term/` and
`post-kill/`, with distinct server logs. The drivers remove their temporary stores on exit and
only signal their own child process. Touchstone's generated key files and target configurations
contain private fixture keys and must stay out of uploaded artifacts.
Normal completion checks the final graceful shutdown explicitly. Its bounded wait allows index
compaction to finish; a shutdown failure fails the driver instead of being hidden by exit cleanup.

`python3 -B crates/sparq-lws-core/conformance/test-durable.py` exercises the HTTP capture/check
commands against a loopback fixture and both complete shell drivers with local process and suite
fixtures. These checks cover harness orchestration; the real suites against a binary with the
merged storage dependencies provide the durability evidence.

### Flip drill (single-writer handover)

```sh
cargo build -p sparq-lws-core
python3 crates/sparq-lws-core/conformance/flip-drill.py
```

[`flip-drill.py`](flip-drill.py) rehearses the handover in
[`deploy/lws-handover.md`](../../../deploy/lws-handover.md) with local processes in LWS open
mode. A seed boot writes fixtures to a fresh data directory and shuts down. A serves it under
reader and writer load. B starts with `SOLID_SERVER_WAIT_FOR_LOCK_SECS` and must report waiting
for the index lock. With one admitted write and one partly read response held open on A, the
drill drains A through `POST /admin/drain`. A new write sent straight to A must get `503` with
`Retry-After: 2`, and so must a write from each load writer. The drill then routes clients to B
and lets the held write finish. The rollback flip starts A again, waiting, and drains B with
`SIGTERM` under `SOLID_SERVER_DRAIN_ON_SIGTERM=1`.

Each flip requires:

- **Load:** every reader and writer is served by the old process before the drain and by the new
  one after it, including creates.
- **Reads:** none fails. As a front proxy must, clients retry a refused connection while the new
  process is not up yet or once the old one has compacted and closed its listener. A connection
  reset without a response as that listener closes is also retried, and counted separately. A
  truncated response, or a reset or refusal at any other time, fails the drill. So does a read
  slower than `--ready-bound` plus a small allowance; the drill prints the longest one.
- **Writes:** every one is `2xx`, or `503` then retry then `2xx`. A sent write with no response
  fails the drill.
- **Old process:** it compacts before it closes its listener, finishes the held response after
  that, and exits with status zero.
- **New process:** `/readyz` is 200 within `--ready-bound` seconds of that exit (the issue's bound
  by default), and every acknowledged write is readable with the same bytes and ETag and listed in
  its container.

A protocol subset (read, HEAD, create, conditional PUT and DELETE, `304`, container listing,
delete) runs on A and on each new process. Process logs land in `--out` (default
`target/lws-flip-drill`). `python3 crates/sparq-lws-core/conformance/test-flip-drill.py` checks
with misbehaving fake servers that these requirements can fail. The
[`lws-flip-drill`](../../../.github/workflows/lws-flip-drill.yml) workflow runs both after a
merge that changes the server or its storage. Dispatch it on a branch to run it before merging.

## LWS.net builtin ratchet

The builtin definitions run with `LWS_NET_EXPECTED_TOTAL=292` and
`LWS_NET_EXPECTED_FAILURES` pointing to
[`lws/lws-net-expected-failures.json`](lws/lws-net-expected-failures.json).
Both variables default to unset in the driver, which then uses the harness's exit status.
Each exact test name has an `intentional` or `runner` category and an evidence-based reason.
An unlisted failure, a listed pass or missing test, an unexpected total, an inconsistent or
unreadable TRX report, or a harness infrastructure error fails the step. Remove an entry
when it starts passing; a new failure cannot replace it. The report reader's `--self-test`
checks these outcomes. The separate `tests.yaml` step uses the harness's exit status.

## Auth wiring (Keycloak, the hard part)

The CTH logs its test users in to obtain access tokens. Identity is delegated to **Keycloak**; the
WebIDs are seeded by the server itself:

1. **Token path — client-credentials, DPoP-bound.** Each user (alice, bob) maps to a confidential
   Keycloak service-account client. The CTH exchanges `USERS_<U>_CLIENTID`/`CLIENTSECRET` for a token
   via the realm token endpoint and adds the DPoP proof itself (`Client.withDpopSupport`), so the
   token satisfies the verifier's DPoP requirement. The token is RFC-9068 `at+jwt`,
   `iss=http://localhost:8080/realms/solid`, `aud=["solid","https://localhost:3000"]`,
   `webid=https://localhost:3000/<u>/profile/card#me`, `cnf.jkt` present.
2. **WebID + container seeding (in lieu of a provisioner).** The server has no provisioner, so it
   seeds the test users at boot when `SOLID_SERVER_SEED_CONFORMANCE=1` (see `src/seed.rs`): the root
   container `/`, each user's `/{u}/`, `/{u}/profile/`, `/{u}/test/` containers, each WebID profile
   `/{u}/profile/card` whose `#me` subject carries `pim:storage` → the pod root and `solid:oidcIssuer`
   → the realm, plus the pod-root owner-default ACL and the public-read profile-card ACL so the
   harness can bootstrap under the enforced WAC engine. Profiles are built from `oxrdf` triples + the
   server's own Turtle serializer (never hand-concatenated).
3. **Trust + audience.** Booted with `SOLID_SERVER_TRUSTED_ISSUER` = the realm and
   `SOLID_SERVER_AUDIENCE=https://localhost:3000` (matching the token's mandatory `aud`).
   `SOLID_SERVER_BIDIRECTIONAL=off` skips the WebID↔issuer cross-check, keeping the in-memory
   baseline independent of WebID-fetch round-trips. `SOLID_SERVER_ALLOW_LOOPBACK=1` permits the
   `http:` localhost IdP (dev/IT escape hatch).

### Networking (load-bearing)

The token's `iss` is whatever host the harness used for OIDC discovery, because Keycloak echoes its
issuer from the request host. The verifier's SSRF guard permits an `http:` issuer **only if it
resolves to loopback**. So the token `iss` and the server's trusted issuer must BOTH be
`localhost:8080`. To make the harness mint a `localhost:8080`-issued token AND reach the server,
`run.sh`:

- runs the harness with **`--network host`** — on Docker Desktop this shares the Linux VM's network
  namespace, where Keycloak (a VM container) is reachable at `localhost:8080` and discovery returns
  `iss=http://localhost:8080/realms/solid`;
- **probes** whether a throwaway `--network host` container can already open a TCP connection to
  `localhost:3000`, and starts a **`--network host` `socat` sidecar** forwarding the VM's
  `localhost:3000` → the host's `:3000` (`host.docker.internal`) **only when it cannot**.

Net effect: harness, server, and Keycloak all agree on `localhost:3000` / `localhost:8080`, the DPoP
`htu` matches the server's reconstructed URL, and the http issuer resolves to loopback.

The probe is why `run.sh` is portable, and it replaced an unconditional sidecar that was wrong on one
of the two branches:

| engine | `--network host` means | forwarder |
| --- | --- | --- |
| Docker Desktop / colima (VM-backed) | the Linux VM's netns, which cannot reach a host-bound process via `localhost` | **started** — it is the load-bearing hop |
| native Linux | the literal host netns, which already reaches the server | **skipped** |

On native Linux the sidecar is *not* a harmless passthrough: the server holds `0.0.0.0:3000`, so
socat's `TCP-LISTEN:3000` fails with `EADDRINUSE` and the container dies immediately (`reuseaddr` is
`SO_REUSEADDR`, which does not permit a second listener on a live socket). Because `docker run -d`
exits 0 as soon as the container *starts*, that failure sailed past `set -e` and left a dead container
posing as the hop. When the forwarder *is* started, `run.sh` now re-probes and fails loudly (dumping
`docker logs`) if the server is still unreachable. `check-conformance-config.py` C7 keeps the start
gated on the probe.

### CORS

The CTH's CORS scenarios are why `src/ldp/cors.rs` is **hand-rolled** rather than `tower-http`'s
`CorsLayer`: the harness's `match header Vary contains 'Origin'` is case-**sensitive** and
`tower-http` emits a lowercased `vary`, and the harness also requires concrete (non-`*`)
expose-headers on the preflight. That middleware survived the crate import, and both properties are
pinned by the `#[cfg(test)] mod tests` in `cors.rs` — `preflight_returns_empty_204_with_reflected_origin_and_headers`
asserts a non-empty, non-`*` expose-header list and a capital-`Origin` `Vary` on the preflight, and
`merges_a_handler_set_vary_accept_with_vary_origin` pins that the middleware appends to the handler's
`Vary: Accept` instead of clobbering it. Do not swap it for the stock layer.

### TLS

The verifier requires the server reachable over **https** (the harness dereferences the https WebID).
The server terminates TLS in-process (rustls/aws-lc-rs). The source repo committed a self-signed
`server-cert.pem`/`server-key.pem` pair; **this port commits only `tls/san.cnf`** and generates the
pair on first run (both generated files are gitignored), so no long-lived private-key material enters
this repo and the SANs — `host.docker.internal`, `localhost`, `127.0.0.1` — stay single-sourced. The
harness trusts the result via `ALLOW_SELF_SIGNED_CERTS=true`.

## Upstream branch triage (sq-gg0qq.7)

The port task asked for a port-or-drop verdict on two upstream branches. **Verdict: nothing to port
and nothing to drop — both are already in the imported code**, established as follows.

| Branch | Tip | Ahead of `main` | Ancestor of `main@1e555b10` |
|---|---|---|---|
| `conformance/wire-cth-baseline` | `982cf7d` | 0 commits | yes |
| `conformance/protocol-fixes` | `f9ff60f` | 0 commits | yes |

The lineage is linear: `wire-cth-baseline` → `protocol-fixes` → `main@1e555b10`, and `1e555b10` is
exactly the commit `sparq-lws-core` was imported from (sq-gg0qq.2). So every commit on both branches
is in this crate's history by construction. The three commits `protocol-fixes` adds over
`wire-cth-baseline` are `f119f87` (Cluster-A protocol completeness), `1b3b0d9` (four review findings)
and `f9ff60f` (origin-exact public-read gate, an auth-bypass fix).

One honest caveat: *merged* is not the same as *present verbatim*. Roughly 140 further commits landed
on upstream `main` after `protocol-fixes`, and some of that code was refactored on the way — e.g.
`f9ff60f`'s `split_origin_and_path` / `origin_spoof_prefix_is_not_public_readable` no longer exist
under those names. The security property they added did survive, as `INV-6 ORIGIN-FAIL-CLOSED` in
`src/ldp/public_read_skip.rs`. What this crate carries is upstream `main`'s evolved version, which is
the correct thing to carry — but a reader should not expect a name-for-name match against the branch
diffs.

Related: `research/solid-cth-wire-conformance-feasibility.md` concludes that CTH wire conformance is
not worth building. That conclusion is scoped to **`sparq-server`**, which deliberately has no
accounts, pods or WAC enforcement, so the CTH grades the wrong subject there. It does not apply to
`sparq-lws-core`, which implements exactly the surface the CTH grades.

## CI

The [`lws-cth.yml`](../../../.github/workflows/lws-cth.yml) workflow is **opt-in**
(`workflow_dispatch` only) and declared advisory, because the harness needs Docker, network egress,
a Keycloak realm and a patched image that GitHub-hosted runners do not have. It never runs on
`pull_request` or `push`, so it adds no latency to the required gate and cannot contribute to CI
congestion. Its cheap `preflight` job (shellcheck + config/baseline validation) is hermetic and safe
to dispatch anywhere; the `harness` job needs a runner with the stack above.
