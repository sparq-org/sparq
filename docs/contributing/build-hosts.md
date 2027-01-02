# Build hosts and images

Check which machine you are using. A persistent work host can be an EC2 instance. Use
`systemd-detect-virt --vm` to check. A kernel suffix alone cannot identify the provider.

- Treat local benchmark timings as advisory. Assert deterministic counts instead. Use
  a quiet controlled host or a clean CI runner for authoritative measurements. Never put
  work-host timings in Markdown or expected values.
- Never terminate the work host. Self-termination and orphan checks apply only to disposable
  instances launched for measurement.
- Local benchmark and conformance runs are verification only. CI runs on clean ephemeral runners.

## Build profiles

**Build-profile honesty guard.** The `release-fast` Cargo profile exists only for optimized
correctness/smoke lanes and local iteration. Never use it for a measured lane: canonical
EC2 benchmarks, perf-gate ratchets, published performance numbers, benchmark gatherers,
and shipped artifacts must use the shipping `release` profile (or the explicitly shipping
`release-wasm` / `python-release` profile). Results produced with `release-fast` are not
valid performance claims.

## Deployment images

**Deploy-image hygiene.** Build the published `sparq-server` container (`ghcr.io`, SHA-pinned
base — see [workflow permissions and supply chain](ci.md#workflow-permissions-and-supply-chain)) from a **minimal, artifact-only build context**
— the compiled server binary plus its runtime config — never the repository root, so source
and any local secrets cannot ride into the published image layers. (The release workflow's
`docker buildx` job already scopes its context this way; keep it that way.)
