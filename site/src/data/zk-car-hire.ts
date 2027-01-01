// [OPUS-4.8] sq-13rg / sq-4r4b — fixture data for the ZK car-hire flagship.
// The RDF credentials are the witness inputs; the SPARQL eligibility query is the
// public relation. This demo path is not designed to keep the compared age confidential.

/** The renter's two W3C Verifiable Credentials, as Turtle. These are the holder's
 *  witness data, shown here purely to make the demo concrete. This demo path is
 *  not designed to keep the compared age confidential. */
export const CREDENTIAL_TURTLE = `@prefix cred: <https://www.w3.org/2018/credentials#> .
@prefix sch:  <https://schema.org/> .
@prefix ex:   <https://example.org/vc/> .
@prefix xsd:  <http://www.w3.org/2001/XMLSchema#> .

# ── Gov-ID credential (issued by HM Passport Office) ──────────────
ex:govId a cred:VerifiableCredential ;
    cred:issuer    <https://gov.uk/issuers/hmpo> ;
    cred:holder    ex:holder ;
    sch:birthDate  "1994-04-02"^^xsd:date ;
    ex:age         "30"^^xsd:integer .          # ← the value compared    

# ── Driving-licence credential (issued by the DVLA) ───────────────
ex:licence a cred:VerifiableCredential ;
    cred:issuer        <https://gov.uk/issuers/dvla> ;
    cred:holder        ex:holder ;               # ← same holder as gov-ID
    ex:licenceNumber   "MORGA753116SM9IJ" ;      # ← stays private
    ex:licenceValid    true ;
    ex:statusListIndex "172"^^xsd:integer .    # ← revocation slot (hidden)`;

/** The eligibility query the car-hire desk asks. It is the PUBLIC relation: the
 *  desk receives its boolean answer, proven over the committed credentials. */
export const ELIGIBILITY_QUERY = `# Car-hire desk eligibility query.
PREFIX cred: <https://www.w3.org/2018/credentials#>
PREFIX ex:   <https://example.org/vc/>
ASK {
  ?id      ex:age          ?age ;
           cred:holder     ?person .
  ?licence cred:holder     ?person ;          # same holder across both VCs
           ex:licenceValid true .
  FILTER( ?age >= 25 )                         # ← the age predicate: ≥ 25
}`;

export interface DisclosureRow {
  /** What the verifier (the car-hire desk) learns. */
  reveals: string;
  /** What stays private on the holder's device. */
  hides: string;
}

/** The reveal-vs-hide contract, grounded in the real circuit family
 *  (filter_int / join_eq / hidden_issuer / revoke_unset). */
export const DISCLOSURE: DisclosureRow[] = [
  {
    reveals: "Eligible: true — the holder may hire a car",
    hides: "The date of birth (this demo path is not designed to keep the compared age confidential)",
  },
  {
    reveals: "The predicates asked (age ≥ 25; a valid licence; one shared holder)",
    hides: "The licence number and every other undisclosed credential field",
  },
  {
    reveals: "Commitments C(G) to both credential graphs + a freshness nonce, and a hash of each value in the rows that the query uses",
    hides: "The plain values. But a hash can be recognised by anyone who can guess the value, such as an age or a known holder",
  },
  {
    reveals: "That both credentials were signed by issuers in the desk’s trusted set",
    hides: "Which specific issuer key signed (on the hidden-issuer path)",
  },
];

/** The circuit family that composes the full manifest. `name` is the compiled member, and
 *  the page looks its gate count up in zk-circuit-costs.json. The age-gate member
 *  (`filter_int`) is the one this page proves LIVE in your tab. */
export interface CircuitRow {
  name: string;
  role: string;
  live: boolean;
}

export const CIRCUIT_FAMILY: CircuitRow[] = [
  {
    name: "filter_int_d2",
    role: "age ≥ 25 over the hidden integer age — proven live on this page",
    live: true,
  },
  {
    name: "scan_k1_n16_r4",
    role: "BGP scan over each committed credential graph",
    live: false,
  },
  {
    name: "join_eq_na16_nb16",
    role: "both credentials share one holder, without disclosing who",
    live: false,
  },
  {
    name: "hidden_issuer_d4",
    role: "signed by a trusted issuer, without revealing which key",
    live: false,
  },
  {
    name: "revoke_unset_d10",
    role: "the licence is not revoked, at a hidden status-list index",
    live: false,
  },
  {
    name: "holder_pok",
    role: "the presenter possesses the bound holder key",
    live: false,
  },
];

/** The proofs of a whole car-hire presentation, in the order of the captured ones in
 *  `public/zk/car-hire-manifest.json` (test/zk-captured-manifest.test.mjs compares them).
 *  Each entry is one row of the progress list.
 *
 *  A row gets a green tick only for a check that ran in the reader's tab. */
export interface CompositionMember {
  /** Stable row key (unique even where a circuit repeats, such as the 4 scans). */
  key: string;
  /** Operator-family label shown to the reader. */
  label: string;
  /** The compiled circuit, which also finds the gate count in zk-circuit-costs.json. */
  snapshot: string;
  /** What this proof says in the car-hire presentation. */
  proves: string;
  /** True only for the proof that the browser can make itself (filter_int). */
  live: boolean;
}

export const COMPOSITION_MEMBERS: CompositionMember[] = [
  {
    key: "scan-age",
    label: "Scan · age in the gov-ID",
    snapshot: "scan_k1_n16_r4",
    proves: "the committed gov-ID has this row for the age, and no other",
    live: false,
  },
  {
    key: "scan-govid-holder",
    label: "Scan · holder in the gov-ID",
    snapshot: "scan_k1_n16_r4",
    proves: "the committed gov-ID has this row for its holder, and no other",
    live: false,
  },
  {
    key: "scan-licence-holder",
    label: "Scan · holder in the licence",
    snapshot: "scan_k1_n16_r4",
    proves: "the committed licence has this row for its holder, and no other",
    live: false,
  },
  {
    key: "scan-licence-valid",
    label: "Scan · valid licence",
    snapshot: "scan_k1_n16_r4",
    proves: "the committed licence says that it is valid",
    live: false,
  },
  {
    key: "filter-age",
    label: "Filter · age ≥ 25",
    snapshot: "filter_int_d2",
    proves: "the age satisfies ≥ 25 (this demo path does not keep the age confidential)",
    live: true,
  },
  {
    key: "join",
    label: "Join · same holder",
    snapshot: "join_eq_na16_nb16",
    proves: "both credentials name the same holder",
    live: false,
  },
  {
    key: "issuer-govid",
    label: "Hidden issuer · gov-ID",
    snapshot: "hidden_issuer_d4",
    proves: "the gov-ID was signed by a trusted issuer, without revealing which key",
    live: false,
  },
  {
    key: "issuer-licence",
    label: "Hidden issuer · licence",
    snapshot: "hidden_issuer_d4",
    proves: "the licence was signed by a trusted issuer, without revealing which key",
    live: false,
  },
  {
    key: "revoke",
    label: "Revocation · not revoked",
    snapshot: "revoke_unset_d10",
    proves: "the credentials are not revoked, at a hidden status-list index",
    live: false,
  },
  {
    key: "holder-pok",
    label: "Holder · proof of possession",
    snapshot: "holder_pok",
    proves: "the presenter has the key that the licence was issued to",
    live: false,
  },
];

/** Human labels for the public-input vector of the age-gate circuit. The age is
 *  NOT in this list — that is the whole point. */
export const PUBLIC_INPUT_LABELS = [
  "challenge (freshness nonce)",
  "operand_enc (committed age-term anchor)",
  "op = 3 (≥)",
  "bound = 25",
  "expected = true (the claim)",
];

/** [OPUS-4.8] sq-1s2 — the plain-language "what each circuit-family member proves"
 *  explainer. Mirrors the live-vs-designed table in research/zk-verification-and-costs.md
 *  (the public-inputs / hidden columns are lifted from §"Live vs designed"). The
 *  `proves` / `primitive` text and the gate counts come from the snapshot JSON; this
 *  table adds only the PUBLIC-vs-HIDDEN framing + status, never a fabricated number.
 *
 *  STATUS values are deliberately honest (privacy-claims gate, sq-qhy4):
 *   - "live"     → your browser makes the proof and checks it (only the age-gate).
 *   - "captured" → the native prover made the proof ahead of time; your browser checks it. */
export type FamilyStatus = "live" | "captured";

export interface CircuitFamilyExplainer {
  /** The operator-family label shown to a reader. */
  family: string;
  /** A representative compiled member id in the snapshot JSON (binds the gate count). */
  representative: string;
  /** One-line statement of what this family verifies. */
  proves: string;
  /** What the verifier (the car-hire desk) learns — the PUBLIC side. */
  publicInputs: string;
  /** What stays the holder's secret — the HIDDEN / private witness. */
  hidden: string;
  /** The cryptographic primitive underneath. */
  primitive: string;
  /** Honest deployment status — see FamilyStatus. */
  status: FamilyStatus;
  /** A short honest qualifier shown next to the status. */
  statusNote: string;
}

export const CIRCUIT_FAMILY_EXPLAINER: CircuitFamilyExplainer[] = [
  {
    family: "filter",
    representative: "filter_int_d2",
    proves:
      "A committed value satisfies a predicate — here, that the renter’s age is ≥ 25.",
    publicInputs: "challenge, operand_enc, op, bound, expected (the verdict)",
    hidden: "not designed to be confidential on this demo path",
    primitive: "range / comparison over a committed integer (in-circuit blake3 token binding)",
    status: "live",
    statusNote:
      "the only proof that your browser makes itself; the captured presentation has one too",
  },
  {
    family: "scan",
    representative: "scan_k1_n16_r4",
    proves:
      "Every disclosed row genuinely came from a committed credential graph — and no matching row was hidden (completeness).",
    publicInputs: "challenge, per-graph commitments, the BGP pattern, the disclosed rows, row_count, attribution",
    hidden: "the per-graph row counts and the term encodings",
    primitive: "set-membership + completeness (BGP triple-pattern scan over committed graphs)",
    status: "captured",
    statusNote: "four captured proofs, one for each triple pattern of the query",
  },
  {
    family: "join",
    representative: "join_eq_na16_nb16",
    proves:
      "Two credentials share one value at the join slots (one holder across both VCs) — without disclosing who.",
    publicInputs: "challenge, the two graph commitments, a hiding join_commitment, the join slots",
    hidden: "both graphs’ encodings, the two joined rows, the shared join value, and a blinder",
    primitive: "equality-join over committed graphs (single-prover; the joined entity never appears in a public input)",
    status: "captured",
    statusNote: "one captured proof; two of the scans in this presentation also show a hash of the holder, so here the join does not hide who it is",
  },
  {
    family: "issuer",
    representative: "hidden_issuer_d4",
    proves:
      "A trusted issuer signed the credential — without revealing which authority’s key signed it.",
    publicInputs: "challenge, the signed message m, the trusted-issuer key-set root",
    hidden: "the issuer public key, the signature, and which key-set member it is",
    primitive: "in-circuit signature verification + set-membership (Schnorr over Baby-JubJub + hidden-key Merkle membership)",
    status: "captured",
    statusNote: "two captured proofs, one for each credential; the soundness audit is still open",
  },
  {
    family: "holder",
    representative: "holder_pok",
    proves:
      "The presenter possesses the holder key the credential was issued to (proof of possession).",
    publicInputs: "challenge, the issuer-attested holder_pk_digest",
    hidden: "the holder secret key and the holder public-key point",
    primitive: "proof-of-possession / proof-of-knowledge (Baby-JubJub key-pair PoK)",
    status: "captured",
    statusNote: "one captured proof, from a second presentation of the licence: the verifier can’t yet check a hidden issuer and a holder key on the same credential, so that presentation names its issuer",
  },
  {
    family: "revoke",
    representative: "revoke_unset_d10",
    proves:
      "The licence is NOT revoked, at a hidden status-list index (non-revocation).",
    publicInputs: "challenge, the status-list root, the index_commitment",
    hidden: "the status-list index, the status bit (= 0), the blinding, and the Merkle siblings",
    primitive: "non-membership / hidden-index status (Merkle inclusion + bit-unset + index cross-binding)",
    status: "captured",
    statusNote: "one captured proof for both credentials, which share one place in the list; the desk sees which list it is",
  },
];
