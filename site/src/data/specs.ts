// [OPUS-4.8] sq-rvgr2.1 — the spec-factory registry, the /specs analogue of src/data/papers.ts.
// ONE source of truth for the /specs index, the per-spec static routes
// (generateStaticParams), the Cmd-K palette entry, and the build step
// (scripts/build-specs.mjs reads slug/source/title/shortName/status/date/editors from this
// file via parallel-array regexes — keep every field a SINGLE-LINE string literal).
//
// To register a new draft: add an entry here + a site/specs/<source>.typ authored with the
// helpers in site/specs/_lib/spec.typ. Everything else (index card, route, ToC, PDF + HTML
// build) is data-driven off this list.
//
// HONESTY: every draft in this series is a W3C-style *Unofficial Proposal Draft* — it has NO
// W3C standing and is NOT a standard (the Status-of-This-Document box on each page states this
// plainly, and the `status` label below never claims otherwise).

export type SpecStatus = "unofficial" | "cg-draft" | "draft";

export interface Spec {
  /** URL slug AND the basename of the built PDF/HTML artifacts. */
  slug: string;
  /** The .typ source under site/specs/ (relative path). */
  source: string;
  /** Document title — also injected into the doc header so it can't drift from this card. */
  title: string;
  /** ReSpec-style short name (a stable identifier for the draft). */
  shortName: string;
  /** Readiness/standing. NONE of these is a W3C standard. */
  status: SpecStatus;
  /** ISO date the draft was last built/edited. */
  date: string;
  /** Editors line, rendered in the doc header. */
  editors: string;
  /** One-line summary for the index card + page subtitle (not parsed by the build step). */
  blurb: string;
}

export const STATUS_LABEL: Record<SpecStatus, string> = {
  unofficial: "Unofficial Proposal Draft",
  "cg-draft": "Draft Community Group Report",
  draft: "Editor's Draft",
};

export const STATUS_VARIANT: Record<
  SpecStatus,
  "success" | "warning" | "muted" | "default"
> = {
  unofficial: "muted",
  "cg-draft": "warning",
  draft: "default",
};

export const SPECS: Spec[] = [
  {
    slug: "zksparql",
    source: "zksparql.typ",
    title: "zkSPARQL: Zero-Knowledge Query Proofs over SPARQL",
    shortName: "zksparql",
    status: "unofficial",
    date: "2026-07-25",
    editors: "Jesse Wright · the sparq project",
    blurb:
      "Archived design, replaced by SPARQL Query Answers over Verifiable Credentials: its implementation is not sound and is no longer part of sparq. Proving SPARQL query answers over committed RDF graphs in zero knowledge — an explicit threat model, the committed data model (RDFC-1.0 + Poseidon2/BN254 sponge, Schnorr/Baby-Jubjub attestation), a scoped query fragment and circuit family with a per-construct disposition table plus phase-gated property-path and expression extensions, the ProofManifest member schema, and the fail-closed verifier obligations and four audit gates. Research-grade and NOT externally audited (sq-qhy4).",
  },
  {
    slug: "zksparql-answers",
    source: "zksparql-answers.typ",
    title: "SPARQL Query Answers over Verifiable Credentials",
    shortName: "zksparql-answers",
    status: "unofficial",
    date: "2026-12-24",
    editors: "Jesse Wright · the sparq project",
    blurb:
      "A verifier service asks a holder service for the answer to a SPARQL 1.2 query over the holder's verifiable credentials; the holder returns the answer with a proof that it is the exact answer, a contained result or authenticated matches over credentials from the issuers the request accepts. Defines the query request, the answer presentation, issuance profiles that turn W3C-secured credentials into RDF, the statement and its formal semantics, the verifier's algorithms and the obligations every proof method meets. Proof methods are specified in their own documents.",
  },
  {
    slug: "zksparql-disclosure-methods",
    source: "zksparql-disclosure-methods.typ",
    title: "Disclosure Proof Methods for SPARQL Query Answers",
    shortName: "zksparql-disclosure-methods",
    status: "unofficial",
    date: "2026-12-24",
    editors: "Jesse Wright · the sparq project",
    blurb:
      "Two proof methods in which the verifier evaluates the query itself: full disclosure, which hands over whole credentials, and selective disclosure, which hands over derived ecdsa-sd-2023 or bbs-2023 views; each over a registry of W3C cryptosuites, with its security properties against a classical and a quantum adversary.",
  },
  {
    slug: "zksparql-circuit-method",
    source: "zksparql-circuit-method.typ",
    title: "Circuit Proof Method for SPARQL Query Answers",
    shortName: "zksparql-circuit-method",
    status: "unofficial",
    date: "2026-12-24",
    editors: "Jesse Wright · the sparq project",
    blurb:
      "A zero-knowledge proof method that compiles the query into an arithmetic circuit over Merkle-root credentials; configurable by input cryptosuite, in-circuit hash and proving backend (Noir with UltraHonk, direct ACIR), with a security table per configuration against a classical and a quantum adversary.",
  },
  {
    slug: "zksparql-query-plan",
    source: "zksparql-query-plan.typ",
    title: "Query Plans for Zero-Knowledge SPARQL Proofs",
    shortName: "zksparql-query-plan",
    status: "unofficial",
    date: "2026-12-24",
    editors: "Jesse Wright · the sparq project",
    blurb:
      "The mapping from the text of a SPARQL query to the plan that a circuit proof evaluates: a graph of bounded tables with capacities and a release record, and the canonical bytes and BLAKE3 hash that identify it.",
  },
  {
    slug: "zksparql-zkvm-method",
    source: "zksparql-zkvm-method.typ",
    title: "zkVM Proof Method for SPARQL Query Answers",
    shortName: "zksparql-zkvm-method",
    status: "unofficial",
    date: "2026-12-24",
    editors: "Jesse Wright · the sparq project",
    blurb:
      "A zero-knowledge proof method that evaluates the query inside a RISC-V zkVM guest over Data Integrity or Merkle-root credentials; configurable by credential suite and receipt kind, with a security table per configuration against a classical and a quantum adversary.",
  },
  {
    slug: "zksparql-circuit-opened-scans",
    source: "zksparql-circuit-opened-scans.typ",
    title: "Opened Scans: an Extension of the Circuit Proof Method for Indexed Merkle-Root Credentials",
    shortName: "zksparql-circuit-opened-scans",
    status: "unofficial",
    date: "2026-12-24",
    editors: "Jesse Wright · the sparq project",
    blurb:
      "An extension of the circuit proof method for the indexed Merkle-root member: the prover opens only the quads a scan needs, by authentication paths or by a complete sorted interval, instead of the whole credential, under a provisional method identifier.",
  },
  {
    slug: "zksparql-tee-method",
    source: "zksparql-tee-method.typ",
    title: "Trusted Execution Proof Method for SPARQL Query Answers",
    shortName: "zksparql-tee-method",
    status: "unofficial",
    date: "2026-12-24",
    editors: "Jesse Wright · the sparq project",
    blurb:
      "A proof method in which a measured program evaluates the query inside a trusted execution environment and the platform signs an attestation document that binds the statement; runs the zkVM method's relation natively, on AWS Nitro Enclaves or Google Confidential Space, and states what the verifier trusts and its security against a classical and a quantum adversary.",
  },
  {
    slug: "zksparql-implementation-report",
    source: "zksparql-implementation-report.typ",
    title: "Implementation Report for SPARQL Query Answers over Verifiable Credentials",
    shortName: "zksparql-implementation-report",
    status: "unofficial",
    date: "2026-12-24",
    editors: "Jesse Wright · the sparq project",
    blurb:
      "A non-normative record of the implementation status, code differences, repository tests and test-vector plans for the SPARQL query answers specification, its Merkle-root cryptosuites and its proof methods.",
  },
  {
    slug: "zksparql-zkrdf-method",
    source: "zksparql-zkrdf-method.typ",
    title: "zkRDF Proof Method for SPARQL Query Answers",
    shortName: "zksparql-zkrdf-method",
    status: "unofficial",
    date: "2026-12-24",
    editors: "Jesse Wright · the sparq project",
    blurb:
      "Zero-knowledge proof methods for ASK, SELECT and CONSTRUCT queries over BBS-signed RDF credentials with hidden terms and range proofs, after the zkRDF construction; with its security properties against a classical and a quantum adversary.",
  },
  {
    slug: "zksparql-answers-oid4vp",
    source: "zksparql-answers-oid4vp.typ",
    title: "Zero-Knowledge SPARQL Answers over OpenID for Verifiable Presentations",
    shortName: "zksparql-answers-oid4vp",
    status: "unofficial",
    date: "2026-12-24",
    editors: "Jesse Wright · the sparq project",
    blurb:
      "Informative companion to the zero-knowledge SPARQL answers data model: how OpenID for Verifiable Presentations 1.0 carries the query request and answer presentation under one deployment-defined credential format.",
  },
  {
    slug: "zksparql-answers-implementation",
    source: "zksparql-answers-implementation.typ",
    title: "Zero-Knowledge SPARQL Answers: Implementation Status",
    shortName: "zksparql-answers-implementation",
    status: "unofficial",
    date: "2026-12-24",
    editors: "Jesse Wright · the sparq project",
    blurb:
      "Retired. Names the documents that now hold the implementation status, the method descriptions and the trusted-issuer sources.",
  },
  {
    slug: "zk-merkle-cryptosuite",
    source: "zk-merkle-cryptosuite.typ",
    title: "Merkle-Root Cryptosuites for RDF Verifiable Credentials",
    shortName: "zk-merkle-cryptosuite",
    status: "unofficial",
    date: "2026-12-24",
    editors: "Jesse Wright · the sparq project",
    blurb:
      "Data Integrity cryptosuites whose issuer signs a salted Merkle root over a credential's typed quad leaves, so zero-knowledge proofs of SPARQL answers skip in-proof canonicalization; members combine SHA-256 or Poseidon2 trees with Ed25519, ML-DSA-44 or the Poseidon2 signature algorithms, plus a provisional indexed member, with a security table against a classical and a quantum adversary.",
  },
  {
    slug: "zk-term-encodings",
    source: "zk-term-encodings.typ",
    title: "RDF Term Encodings and Primitive Profiles for Zero-Knowledge Proofs",
    shortName: "zk-term-encodings",
    status: "unofficial",
    date: "2026-12-24",
    editors: "Jesse Wright · the sparq project",
    blurb:
      "The encodings that the Merkle-root cryptosuites and the proof methods share: the byte encoding of an RDF term, order-preserving comparison keys for numbers, date-times and strings, hashing to the BN254 field with Poseidon2, one registry of domain-separation labels, and strict profiles of Ed25519 and ECDSA P-256 verification.",
  },
  {
    slug: "zk-columnar-credentials",
    source: "zk-columnar-credentials.typ",
    title: "Columnar Credentials for Zero-Knowledge Proofs over RDF",
    shortName: "zk-columnar-credentials",
    status: "unofficial",
    date: "2026-12-24",
    editors: "Jesse Wright · the sparq project",
    blurb:
      "A companion credential that an issuer signs over a fixed columnar projection of an RDF credential, so a proof reads the columns a query needs instead of opening and decoding individual triples.",
  },
  {
    slug: "zksparql-exact-method",
    source: "zksparql-exact-method.typ",
    title: "Exact Proof Method for SPARQL Query Answers",
    shortName: "zksparql-exact-method",
    status: "unofficial",
    date: "2026-12-24",
    editors: "Jesse Wright · the sparq project",
    blurb:
      "A proof method that compiles a bounded SPARQL query over columnar credentials into one Groth16 statement, proving the exact answer while keeping the credentials hidden.",
  },
  {
    slug: "zksparql-exact-pq-method",
    source: "zksparql-exact-pq-method.typ",
    title: "Post-Quantum Exact Proof Method for SPARQL Query Answers",
    shortName: "zksparql-exact-pq-method",
    status: "unofficial",
    date: "2026-12-24",
    editors: "Jesse Wright · the sparq project",
    blurb:
      "The exact method with ML-DSA-44 signed credential registries and a transparent hash-based argument in place of Schnorr signatures and Groth16.",
  },
  {
    slug: "zksparql-security",
    source: "zksparql-security.typ",
    title: "Security Analysis of the ZK-SPARQL Specifications",
    shortName: "zksparql-security",
    status: "unofficial",
    date: "2026-12-24",
    editors: "Jesse Wright · the sparq project",
    blurb:
      "The informative security and privacy analysis behind the ZK-SPARQL specifications: premises, adversaries, and the per-configuration arguments for soundness, binding, zero knowledge and unlinkability, before and after quantum computers.",
  },
  {
    slug: "zk-signature-algorithms",
    source: "zk-signature-algorithms.typ",
    title: "Poseidon2 Signature Algorithms for Verifiable Credentials",
    shortName: "zk-signature-algorithms",
    status: "unofficial",
    date: "2026-12-24",
    editors: "Jesse Wright · the sparq project",
    blurb:
      "Two signature algorithms that are cheap to verify inside a zero-knowledge proof: a Schnorr signature over Baby Jubjub with a Poseidon2 challenge and a stateful hash-based signature built from Poseidon2, with their key encodings, Multikey codes and security against a classical and a quantum adversary.",
  },
  {
    slug: "mpc-sparql",
    source: "mpc-sparql.typ",
    title:
      "MPC-SPARQL: Secure Multi-Party Federated SPARQL — Requirements and Reference Architecture",
    shortName: "mpc-sparql",
    status: "unofficial",
    date: "2026-07-01",
    editors: "Jesse Wright · the sparq project",
    blurb:
      "A requirements and reference-architecture draft (not yet a protocol specification — the interoperable byte formats are explicitly open) for evaluating federated SPARQL across mutually distrusting sources under secure multi-party computation, with conformance categories separating what is built (M0–M3) from what is designed-not-built. Nothing is production-claimable today: the planned external audit clears the single-prover ZK layer only, and the MPC layer needs its own.",
  },
  {
    slug: "proposed-specifications-template",
    source: "proposed-specifications-template.typ",
    title: "SPARQ Proposed Specifications — Template",
    shortName: "sparq-spec-template",
    status: "unofficial",
    date: "2026-07-01",
    editors: "Jesse Wright · the sparq project",
    blurb:
      "The template and worked example every sparq Unofficial Proposal Draft follows — status notice, numbered sections, an RFC 2119 conformance section, a worked example, and references. Proves the single-source PDF + in-site render pipeline.",
  },
  {
    slug: "sparql-vector-genai",
    source: "sparql-vector-genai.typ",
    title: "SPARQL Vector & GenAI Extension",
    shortName: "sparql-vec-genai",
    status: "unofficial",
    date: "2026-07-01",
    editors: "Jesse Wright · the sparq project",
    blurb:
      "The vec: vector-search extension to SPARQL — magic-predicate k-NN patterns with score bindings, answer-exact vs approximate modes, filtered-search answer-safety, the persisted store format and its staleness contract, embedding acquisition, and grounded-generation obligations — plus a normative embedding-provenance record (model, version, metric, normalisation, dimension) with a MUST-reject compatibility rule and a deterministic tie-break. Every normative assertion carries a testable ID; an informative report states which requirements the sparq build satisfies today.",
  },
  {
    slug: "solid-vector-api",
    source: "solid-vector-api.typ",
    title: "Solid Vector Search API",
    shortName: "solid-vector-api",
    status: "unofficial",
    date: "2026-12-24",
    editors: "Jesse Wright · the sparq project",
    blurb:
      "An optional extension of the Solid SPARQL query specification: vector indexes as Solid resources, an HTTP interface for embeddings computed outside the server, and the vec: patterns evaluated only over entries the requester can read. Exact top-k is mandatory; approximate search is requested per query and carries a recall disclosure. A proposal: the end-to-end design is not implemented in sparq.",
  },
  {
    slug: "trust-graph-authz",
    source: "trust-graph-authz.typ",
    title:
      "Trust-Graph Authorisation for Solid/LWS: Pod-Side Admission of Certified Issuers",
    shortName: "trust-graph-authz",
    status: "unofficial",
    date: "2026-07-12",
    editors: "Jesse Wright · the sparq project",
    blurb:
      "Pod-side admission of certified issuers for Solid/LWS: a normative, fail-closed derivation from Control-gated anchor rules over signed, time-windowed, scope-attenuating certification edges to an effective trust-rule set, its five safety invariants (attenuation-only, no ambient edges, meta-scope non-escalation, deny-by-absence, strict additivity), and a stateless trust block on a WAC/ACP decision endpoint. Clear-path only — no ZK, privacy, or unlinkability claim; the signature estate is not externally audited (open gate sq-qhy4).",
  },
  {
    slug: "mcp-solid",
    source: "mcp-solid.typ",
    title: "MCP for Solid: Model Context Protocol Access to Solid Storages",
    shortName: "mcp-solid",
    status: "unofficial",
    date: "2026-12-24",
    editors: "Jesse Wright · the sparq project",
    blurb:
      "How a Model Context Protocol server gives an AI application access to a Solid storage: discovery of the endpoint from the storage description, tool names and JSON Schemas, access decisions that take both the user's WebID and the client identifier, audience-bound tokens that are never passed on, optional etag preconditions on writes, and errors that do not reveal unreadable resources. Reading is mandatory; writing, concurrency control, SPARQL query, SPARQL Update and notifications are optional classes. A proposal: sparq-mcp implements parts of it and claims no conformance.",
  },
  // [GPT-5.6] sq-tag1q.4 — publish the greenfield SPARQL-CRDT proposal through /specs.
  {
    slug: "sparql-crdt",
    source: "sparql-crdt.typ",
    title: "SPARQL-CRDT: Conflict-Free Replicated RDF Datasets under SPARQL Update",
    shortName: "sparql-crdt",
    status: "unofficial",
    date: "2026-07-15",
    editors: "Jesse Wright · the sparq project",
    blurb:
      "A proposal, partly implemented by the opt-in sparq-crdt crate, for named-graph-aware replicated RDF datasets: dotted add-wins observed-remove state, mandatory origin skolemisation, evaluate-at-origin SPARQL Update compilation, a canonical out-of-band delta journal, precisely scoped dataset convergence, and separate replica, delta-relay, and origin-evaluator conformance classes.",
  },
  // Issue #2722. Its examples and grammar are run by crates/sparq-shaclc/tests/spec_examples.rs.
  {
    slug: "shacl-compact-extended",
    source: "shacl-compact-extended.typ",
    title: "SHACL Compact Syntax 1.2, Extended",
    shortName: "shacl-compact-extended",
    status: "unofficial",
    date: "2026-12-29",
    editors: "Jesse Wright · the sparq project",
    blurb:
      "A complete grammar for the SHACL Compact Syntax, the triples each production states, and what a writer guarantees. It adds triple terms, directional language strings and reifier constraints to the W3C Editor's Draft, and four extensions that a strict parser rejects.",
  },
  {
    slug: "e2ee-sparql",
    source: "e2ee-sparql.typ",
    title: "E2EE-SPARQL: Querying End-to-End Encrypted RDF on the Client",
    shortName: "e2ee-sparql",
    status: "unofficial",
    date: "2026-12-24",
    editors: "Jesse Wright · the sparq project",
    blurb:
      "End-to-end encrypted RDF that clients decrypt and query locally: a mandatory profile for encrypted files on ordinary storage, an optional relay profile for several writers, the encryption of SPARQL-CRDT deltas, and a table of what each party learns. No external cryptographic review exists, and no server evaluates SPARQL over ciphertext.",
  },
  {
    slug: "trust-expression",
    source: "trust-expression.typ",
    title:
      "Trust Expression: A Verifier-Holder Contract for Framework-Anchored Attestation Queries",
    shortName: "trust-expression",
    status: "unofficial",
    date: "2026-07-06",
    editors: "Jesse Wright · the sparq project",
    blurb:
      "The minimal verifier-holder contract for trust-framework-anchored questions — one SPARQL query, one RDF trust-requirements document, one nonce — with two trust modes (enumerated issuers; framework-certified issuers with certification-scope conformance, e.g. eIDAS 2.0 / UK DIATF), non-revocation and certification as positive time-windowed attestations (OWA-monotone, fail-closed), a normative RDF 1.2 reifier response encoding with a fixed named-graph mapping, and a reference rewrite into plain SPARQL that doubles as the conformance oracle. Framework trust bottoms out in a trust anchor, not cryptography; the ZK realisation is research-grade and NOT externally audited (sq-qhy4).",
  },
];

export function specBySlug(slug: string): Spec | undefined {
  return SPECS.find((s) => s.slug === slug);
}
