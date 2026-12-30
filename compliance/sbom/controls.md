<!-- [OPUS-4.8] SBOM control table — epic sq-toze / bead sq-toze.12. -->
# SBOM + supply-chain — controls

The full control spine (control → status → evidence → owner, one row per applicable control) lives at
[`controls/sbom.md`](controls/sbom.md) — that is the table the SBOM auditor checks. It is grouped:

- **A. NTIA minimum elements** (the 7 baseline SBOM data fields) — N1..N7.
- **B. CycloneDX completeness** — CDX-1..4.
- **C. VEX** — VEX-1..4.
- **D. Signed / attested SBOM** — SIG-1..3.
- **E. Per-release publication** — PUB-1..4.
- **F. Dependency transparency & gating** — DEP-1..6.
- **G. SBOM-to-artifact integrity** — INT-1..4.
- **H. JS / npm SBOM** — JS-1..3.

Corroborating commands + the recorded `cargo cyclonedx` probe are in [`evidence.md`](evidence.md);
open gaps + remediation beads are in [`gap-register.md`](gap-register.md).

**Headline:** **35 control rows — 33 implemented & verified, 1 partial, 1 gap.** The release-gated rows
(SIG-1/2/3, PUB-1/2, VEX-4) are checked on the files of v0.1.10 ([`evidence.md`](evidence.md) §5). The
**partial** row is PUB-1/GS-8: no release so far has an SBOM for the Solid server binary
`sparq-lws-core` (fixed by #8120). The **gap** row is INT-3/GS-2 (reproducible build). GS-1, GS-3, GS-4,
GS-5, GS-6 and GS-7 are resolved; [`gap-register.md`](gap-register.md) says how. No control is overclaimed.
