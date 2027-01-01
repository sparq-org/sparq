// [OPUS-4.8] sq-3p0z (#822) — fixture data for the Verifiable-Credentials import-and-query
// surface (research/gui-design.md §2b "Verifiable-Credentials workspace").
//
// The demo imports RDF and JSON-LD and queries the claims in the browser.
// It does not verify credentials or decode JWT envelopes.

/** The engine format string each sample / import parses as (the wasm `load`/`loadDataset`). */
export type VcFormat = "jsonld" | "turtle" | "nquads" | "trig" | "ntriples";

export interface SampleCredential {
  /** Stable id + dropdown key. */
  id: string;
  /** Human label shown in the credentials list. */
  label: string;
  /** One-line description of what the credential asserts. */
  blurb: string;
  /** The RDF/JSON-LD source as the holder would receive it. */
  source: string;
  /** The engine format the source parses as. */
  format: VcFormat;
}

// This example uses an inline context because the demo does not fetch remote contexts.
const DEGREE_JSONLD = `{
  "@context": {
    "id": "@id",
    "type": "@type",
    "VerifiableCredential": "https://www.w3.org/2018/credentials#VerifiableCredential",
    "UniversityDegreeCredential": "https://example.org/vc#UniversityDegreeCredential",
    "issuer": { "@id": "https://www.w3.org/2018/credentials#issuer", "@type": "@id" },
    "credentialSubject": { "@id": "https://www.w3.org/2018/credentials#credentialSubject", "@type": "@id" },
    "degree": "https://example.org/vc#degree",
    "name": "https://schema.org/name",
    "alumniOf": "https://schema.org/alumniOf"
  },
  "id": "https://example.org/credentials/3732",
  "type": ["VerifiableCredential", "UniversityDegreeCredential"],
  "issuer": "https://university.example/issuers/565049",
  "credentialSubject": {
    "id": "did:example:ebfeb1f712ebc6f1c276e12ec21",
    "name": "Ada Lovelace",
    "degree": "BSc Computer Science",
    "alumniOf": "Example University"
  }
}`;

// A driving-licence VC as Turtle (the holder may receive a VC already serialised as RDF).
// It shares the same subject DID as the degree credential, so a join across the two
// imported credentials is queryable.
const LICENCE_TURTLE = `@prefix cred: <https://www.w3.org/2018/credentials#> .
@prefix sch:  <https://schema.org/> .
@prefix ex:   <https://example.org/vc#> .
@prefix xsd:  <http://www.w3.org/2001/XMLSchema#> .

<https://example.org/credentials/dl-9981> a cred:VerifiableCredential , ex:DrivingLicenceCredential ;
    cred:issuer    <https://dvla.example/issuers/1> ;
    cred:validFrom "2023-01-01T00:00:00Z"^^xsd:dateTime ;
    cred:credentialSubject [
        a sch:Person ;
        sch:identifier   "did:example:ebfeb1f712ebc6f1c276e12ec21" ;
        ex:licenceClass  "B" ;
        ex:validUntil    "2033-01-01"^^xsd:date ;
        ex:revoked       false
    ] .`;

/** The seeded sample credentials a reader sees before importing their own. */
export const SAMPLE_CREDENTIALS: SampleCredential[] = [
  {
    id: "degree",
    label: "University degree (JSON-LD VC)",
    blurb: "Sample university-degree claims in JSON-LD with an inline context.",
    source: DEGREE_JSONLD,
    format: "jsonld",
  },
  {
    id: "licence",
    label: "Driving licence (Turtle VC)",
    blurb: "A driving-licence credential serialised as Turtle, for the same subject DID.",
    source: LICENCE_TURTLE,
    format: "turtle",
  },
];

export interface SampleQuery {
  id: string;
  label: string;
  /** One-line description of what the query asks of the imported credentials. */
  blurb: string;
  sparql: string;
}

/** Starter SPARQL queries over the seeded credentials. The user can edit or replace them. */
export const SAMPLE_QUERIES: SampleQuery[] = [
  {
    id: "list",
    label: "List credentials with issuers",
    blurb: "Credentials in the default graph with a VerifiableCredential type and an issuer.",
    sparql: `PREFIX cred: <https://www.w3.org/2018/credentials#>
SELECT ?credential ?issuer WHERE {
  ?credential a cred:VerifiableCredential ;
              cred:issuer ?issuer .
}`,
  },
  {
    id: "claims",
    label: "Read the degree credential's claims",
    blurb: "The subject's name, degree and alma mater from the JSON-LD credential.",
    sparql: `PREFIX sch: <https://schema.org/>
PREFIX ex:  <https://example.org/vc#>
PREFIX cred: <https://www.w3.org/2018/credentials#>
SELECT ?name ?degree ?alumniOf WHERE {
  ?credential a ex:UniversityDegreeCredential ;
              cred:credentialSubject ?subject .
  ?subject sch:name ?name ;
           ex:degree ?degree ;
           sch:alumniOf ?alumniOf .
}`,
  },
  {
    id: "join",
    label: "Same subject across two credentials (ASK)",
    blurb: "Do the degree (JSON-LD) and the licence (Turtle) describe the same subject DID?",
    sparql: `PREFIX sch: <https://schema.org/>
PREFIX cred: <https://www.w3.org/2018/credentials#>
PREFIX ex: <https://example.org/vc#>
ASK {
  ?degree a ex:UniversityDegreeCredential ;
          cred:credentialSubject ?degreeSubject .
  ?licence a ex:DrivingLicenceCredential ;
           cred:credentialSubject ?licSubject .
  ?licSubject sch:identifier ?did .
  FILTER(STR(?degreeSubject) = ?did)
}`,
  },
];

// The import menu defaults to JSON-LD.
export const VC_FORMAT_OPTIONS: { value: VcFormat; label: string; exts: string[] }[] = [
  { value: "jsonld", label: "JSON-LD VC (.jsonld / .json)", exts: ["jsonld", "json-ld", "json"] },
  { value: "turtle", label: "Turtle (.ttl)", exts: ["ttl", "turtle"] },
  { value: "nquads", label: "N-Quads (.nq)", exts: ["nq", "nquads"] },
  { value: "trig", label: "TriG (.trig)", exts: ["trig"] },
  { value: "ntriples", label: "N-Triples (.nt)", exts: ["nt", "ntriples"] },
];

/** Best-effort engine format from a filename, defaulting to JSON-LD (the VC default). */
export function vcFormatFromName(name: string): VcFormat {
  const ext = name.split(/[?#]/)[0].split(".").pop()?.toLowerCase() ?? "";
  const hit = VC_FORMAT_OPTIONS.find((f) => f.exts.includes(ext));
  return hit?.value ?? "jsonld";
}

/**
 * Recognise a JWT-shaped VC envelope (`SD-JWT-VC` / `JWT-VC`): three base64url segments
 * separated by dots, optionally with SD-JWT disclosures appended after a `~`. These envelopes
 * are NOT plain RDF — the surface recognises them and explains they need decoding/verification
 * (the separate ZK/crypto estate) before their claims can be queried as triples. It never
 * pretends to parse or verify them.
 */
export function looksLikeJwtVc(text: string): boolean {
  const head = text.trim().split("~")[0];
  return /^[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+$/.test(head);
}
