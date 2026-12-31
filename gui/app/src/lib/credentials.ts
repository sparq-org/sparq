import { termToNTriples, type SparqlBinding, type SparqlTerm } from "@sparq/client";
import { bounded, iriToken, LABEL_PREDICATES, RDF_TYPE, RDFS_SUBCLASS_OF, triplePattern, valuesClause } from "./explore-query.js";
import { abbreviateIri } from "./iri-label.js";
import type { StoreReader } from "./store-reader";

const VC = "https://www.w3.org/2018/credentials#";
const SEC = "https://w3id.org/security#";
const CREDENTIAL = VC + "VerifiableCredential";
const PRESENTATION = VC + "VerifiablePresentation";
const PROOF = SEC + "proof";
const SUITE = SEC + "cryptosuite";
const ISSUER = VC + "issuer";
const SUBJECT = VC + "credentialSubject";
const STATUS = VC + "credentialStatus";
const NAMES = [VC + "name", ...LABEL_PREDICATES.slice(1), LABEL_PREDICATES[0]];
const DATES = ["issuanceDate", "validFrom", "expirationDate", "validUntil"];
const LIMIT = 200;
const DETAILS = 10000;

export const STATES = [
  "Not yet in its validity period",
  "In its validity period",
  "Validity period over",
  "No dates given",
  "Dates not readable",
  "Dates contradict each other",
] as const;

export interface CredentialDate {
  field: string;
  text: string;
  instant: number;
  assumedUTC: boolean;
}

export function readDate(field: string, text: string): CredentialDate {
  const date = { field, text, instant: NaN, assumedUTC: false };
  if (text.length > 64) return date;
  const match = /^(\d{4}-\d\d-\d\d)T([01]\d|2[0-3]):[0-5]\d:[0-5]\d(?:\.\d+)?(Z|[+-](?:(?:0\d|1[0-3]):[0-5]\d|14:00))?$/.exec(text);
  if (!match) return date;
  // Date.parse rolls impossible days into the following month.
  const day = new Date(match[1] + "T00:00:00Z");
  if (!Number.isFinite(day.getTime()) || !day.toISOString().startsWith(match[1])) return date;
  date.assumedUTC = !match[3];
  date.instant = Date.parse(date.assumedUTC ? text + "Z" : text);
  return date;
}

type Instant = Pick<CredentialDate, "instant" | "text">;

// Date.parse drops digits after milliseconds. Compare those digits on a tie.
function before(a: Instant, b: Instant) {
  if (a.instant !== b.instant) return a.instant < b.instant;
  const tail = (text: string) => /\.\d{3}(\d+)/.exec(text)?.[1].replace(/0+$/, "") ?? "";
  return tail(a.text) < tail(b.text);
}

export function period(dates: CredentialDate[], now: number) {
  if (!dates.length) return STATES[3];
  let start = { instant: -Infinity, text: "" };
  let end = { instant: Infinity, text: "" };
  for (const date of dates) {
    if (!Number.isFinite(date.instant)) return STATES[4];
    if (date.field === "issuanceDate" || date.field === "validFrom") {
      if (before(start, date)) start = date;
    } else if (before(date, end)) end = date;
  }
  if (before(end, start)) return STATES[5];
  const clock = { instant: now, text: "" };
  return before(clock, start) ? STATES[0] : before(clock, end) ? STATES[1] : STATES[2];
}

export function credentialQuery(iri: string) {
  return `SELECT DISTINCT ?predicate ?value WHERE {
  ${triplePattern({ kind: "all" })(iriToken(iri), "?predicate", "?value")}
}
ORDER BY ?predicate ?value`;
}

type Facts = Map<string, SparqlTerm[]>;
const values = (facts: Facts | undefined, p: string) => facts?.get(p) ?? [];

function group(rows: SparqlBinding[]) {
  const byNode = new Map<string, Facts>();
  for (const { s, p, o } of rows) {
    if (!s || p?.type !== "uri" || !o) continue;
    const id = termToNTriples(s);
    const facts = byNode.get(id) ?? new Map<string, SparqlTerm[]>();
    byNode.set(id, facts);
    const list = facts.get(p.value) ?? [];
    list.push(o);
    facts.set(p.value, list);
  }
  return byNode;
}

function name(facts?: Facts) {
  for (const p of NAMES) {
    const label = values(facts, p).find((v) => v.type === "literal" && v.value.trim());
    if (label?.type === "literal") return label.value;
  }
}

function caption(term: SparqlTerm) {
  if (term.type === "uri") return abbreviateIri(term.value);
  return term.type === "literal" ? term.value : termToNTriples(term);
}

function credential(node: SparqlTerm, facts: Facts | undefined, related: Map<string, Facts>) {
  const describe = (term: SparqlTerm) => {
    const label = name(related.get(termToNTriples(term)));
    const id = term.type === "bnode" ? "No id" : term.type === "uri" ? term.value : caption(term);
    return label ? `${label} (${id})` : id;
  };
  const types = values(facts, RDF_TYPE).flatMap((t) =>
    t.type === "uri" && t.value !== CREDENTIAL ? [t.value] : []);
  // Prefer a declared subclass over its parent when both types are present.
  const parents = new Set(types.flatMap((type) =>
    values(related.get(iriToken(type)), RDFS_SUBCLASS_OF).flatMap((t) => t.type === "uri" ? [t.value] : [])));
  const specific = types.find((type) => !parents.has(type)) ?? types[0];
  const id = node.type === "uri" ? node.value : termToNTriples(node);
  const proofs = values(facts, PROOF);
  const kinds = proofs.flatMap((proof) => {
    const data = related.get(termToNTriples(proof));
    const suites = values(data, SUITE);
    return (suites.length ? suites : values(data, RDF_TYPE)).map(caption);
  });
  return {
    detailsRead: !!facts,
    id, iri: node.type === "uri" ? node.value : null,
    name: name(facts) ?? (specific ? abbreviateIri(specific) : id),
    types,
    issuers: values(facts, ISSUER).map(describe),
    subjects: values(facts, SUBJECT).map(describe),
    dates: DATES.flatMap((field) => values(facts, VC + field).map((v) =>
      readDate(field, v.type === "literal" ? v.value : termToNTriples(v)))),
    proof: proofs.length > 0,
    kinds: [...new Set(kinds)],
    status: values(facts, STATUS).length > 0,
  };
}

export type Credential = ReturnType<typeof credential>;

export async function readCredentials(reader: StoreReader, signal: AbortSignal) {
  const triple = triplePattern({ kind: "all" });
  // MINUS scans presentations once across all proof graphs.
  const page = (limit: number) => `SELECT DISTINCT ?c WHERE {
    { ${triple("?c", "a", iriToken(CREDENTIAL))} }
    MINUS { ${triple("?c", "a", iriToken(PRESENTATION))} }
  } ORDER BY ?c LIMIT ${limit}`;
  const nodes = bounded(await reader.select(page(LIMIT + 1), signal), LIMIT);
  if (!nodes.rows.length) return { rows: [], truncated: false, partial: false };
  // Blank node labels cannot be written into VALUES.
  const ids = (rows: SparqlBinding[]) => {
    const iris = rows.flatMap(({ c }) => c.type === "uri" ? [c.value] : []);
    return iris.length === rows.length ? valuesClause("c", iris) : `{ ${page(rows.length)} }`;
  };
  // The display cap would discard the extra row that tells us details were cut.
  const select = async (query: string) =>
    bounded(await reader.select(`${query} LIMIT ${DETAILS + 1}`, signal, DETAILS + 1), DETAILS);
  const direct = await select(`SELECT DISTINCT (?c AS ?s) ?p ?o WHERE {
    ${ids(nodes.rows)}
    ${valuesClause("p", [RDF_TYPE, ...NAMES, ISSUER, SUBJECT, STATUS, PROOF, ...DATES.map((d) => VC + d)])}
    ${triple("?c", "?p", "?o")}
  } ORDER BY ?c`);
  const facts = group(direct.rows);
  // A cut in the middle of a row cannot establish an absent proof or date.
  if (direct.truncated) facts.delete(termToNTriples(direct.rows[DETAILS - 1].s));
  const complete = nodes.rows.filter(({ c }) => facts.has(termToNTriples(c)));
  // Bound and deduplicate links before joining labels and proof graphs.
  const related = complete.length ? await select(`SELECT DISTINCT ?s ?p ?o WHERE {
    { SELECT DISTINCT ?link ?s WHERE {
      ${ids(complete)}
      ${valuesClause("link", [ISSUER, SUBJECT, PROOF, RDF_TYPE])}
      ${triple("?c", "?link", "?s")}
    } LIMIT ${DETAILS} }
    ${valuesClause("p", [...NAMES, RDF_TYPE, SUITE, RDFS_SUBCLASS_OF])}
    { ${triple("?s", "?p", "?o")} } UNION {
      GRAPH ?s { ?proof ?p ?o }
    }
    FILTER(?link != ${iriToken(RDF_TYPE)} || ?p = ${iriToken(RDFS_SUBCLASS_OF)})
    FILTER(!BOUND(?proof) || ?link = ${iriToken(PROOF)})
  }`) : { rows: [], truncated: false };
  const links = group(related.rows);
  return {
    rows: nodes.rows.map(({ c }) => credential(c, facts.get(termToNTriples(c)), links)),
    truncated: nodes.truncated,
    partial: direct.truncated || related.truncated,
  };
}

export const samples = [
  {
    name: "observatory.jsonld",
    text: JSON.stringify({
      "@context": "https://www.w3.org/ns/credentials/v2",
      id: "https://aurora.example/observer/8",
      type: ["VerifiableCredential", "https://aurora.example/ObserverPass"],
      name: "Observatory pass",
      issuer: { id: "https://aurora.example/", name: "Aurora Sky Club" },
      credentialSubject: { id: "https://observer.example/8" },
      validFrom: "2025-01-01T00:00:00Z",
    }),
  },
  {
    name: "garden.ttl",
    text: `@prefix vc: <https://www.w3.org/2018/credentials#> .
<https://fern.example/pass> a vc:VerifiableCredential ;
  <https://schema.org/name> "Fern garden entry" ;
  vc:issuer <https://fern.example/> ;
  vc:credentialSubject <https://visitor.example/17> .`,
  },
];
