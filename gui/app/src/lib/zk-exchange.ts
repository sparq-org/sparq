// The three parties of a zero-knowledge answer: an issuer signs facts, a verifier asks a
// question, a holder proves the answer. All of them run in one tab here, but each function
// below takes only what that party would receive.

import { formatTerm, type SparqlTerm } from "@sparq/client";

import { LINEAGE_QUERY } from "./lineage.js";

/** The part of `sparq-zk-exact-wasm` that this file uses. Its README describes the calls. */
export interface ZkModule {
  issueCredentials(schema: string, method: string, seed: Uint8Array, documents: string[]): string;
  explainTemplate(template: string): string;
  VerifierRequest: {
    create(template: string, session: Uint8Array): {
      carrier(): Uint8Array;
      verify(presentation: Uint8Array, domain: string, accept: AcceptOnce): Promise<string>;
      free(): void;
    };
  };
  HolderRequest: {
    read(carrier: Uint8Array, issuers: string): {
      present(
        origin: string, wallet: ZkWallet, credentials: Uint32Array, minRegistry: number,
        at: number, clock: { now(): number; waitUntil(second: number): void },
        consent: (answer: string) => boolean,
      ): Uint8Array;
      free(): void;
    };
  };
  Wallet: new () => ZkWallet;
}

interface ZkWallet {
  importCredential(credential: string, registration: string): number;
  free(): void;
}

type AcceptOnce = (challenge: Uint8Array, from: number, until: number) => "accepted" | "replay" | "window";

const SCHEMA = "LICENCE3";
const METHOD = "urn:sparq:zk-tool:key";
const DOMAIN = "https://verifier.invalid";
const LICENCE = "https://licensing.example/vocab#DrivingLicence";
const CRED = "https://www.w3.org/2018/credentials#";
const TYPE = "<http://www.w3.org/1999/02/22-rdf-syntax-ns#type>";
const ROOT = "<urn:sparq:zk-tool:credential>";

/** What turns a set of facts into a credential. A question can see these too. */
export const WRAPPER = [
  `${ROOT} ${TYPE} <${CRED}VerifiableCredential> .`,
  `${ROOT} ${TYPE} <${LICENCE}> .`,
  `${ROOT} <${CRED}issuer> <urn:sparq:zk-tool:issuer> .`,
  `${ROOT} <${CRED}credentialSubject> <urn:sparq:zk-tool:subject> .`,
];

/** A credential holds 64 facts. */
export const FACT_LIMIT = 64 - WRAPPER.length;
/** A request names how many rows an answer may have. The most that the proof has room for. */
const ROW_LIMITS = [32, 16, 8, 4, 2, 1];

export const FACTS_QUERY = `${LINEAGE_QUERY} LIMIT ${FACT_LIMIT}`;

const PREFIXES = `PREFIX ex: <http://example.org/>
PREFIX foaf: <http://xmlns.com/foaf/0.1/>`;

/** Questions about the sample graph that a new workspace starts with. */
export const QUESTIONS = [
  { label: "Alice is an adult", sparql: `${PREFIXES}
ASK { ex:alice foaf:age ?age FILTER(?age >= 18) }` },
  { label: "People in London", sparql: `${PREFIXES}
SELECT (COUNT(?person) AS ?people)
WHERE { ?person ex:city "London" }` },
  { label: "Average age", sparql: `${PREFIXES}
SELECT (AVG(?age) AS ?average)
WHERE { ?person foaf:age ?age }` },
  { label: "People per city", sparql: `${PREFIXES}
SELECT ?city (COUNT(?person) AS ?people)
WHERE { ?person ex:city ?city }
GROUP BY ?city` },
];

export type Step = "sign" | "ask" | "prove" | "check";

export interface ExchangeInput {
  /** N-Triples, one fact per line. */
  facts: string[];
  question: string;
}

export type Answer =
  | { kind: "ask"; value: boolean }
  | { kind: "table"; columns: string[]; rows: string[][] };

export interface ExchangeResult {
  answer: Answer;
  /** The facts that were signed. */
  signed: string[];
  /** The facts that this kind of credential cannot hold. */
  left: string[];
  /** Everything the holder sent, as JSON. */
  presentation: string;
  /** Milliseconds per step. */
  took: Record<Step, number>;
}

export interface Exchange {
  result: ExchangeResult;
  /** The verifier's reason to refuse the answer when it arrives once more. */
  resend(): Promise<string>;
  /** And when one character of the proof is different. */
  alter(): Promise<string>;
}

const text = (e: unknown) => e instanceof Error ? e.message : String(e);

/** Facts that `signs` accepts together. One unusable fact does not cost the others. */
export function selectFacts(facts: string[], signs: (facts: string[]) => boolean) {
  const signed: string[] = [];
  const left = facts.slice(FACT_LIMIT);
  const add = (part: string[]) => {
    if (!part.length) return;
    if (signs([...signed, ...part])) signed.push(...part);
    else if (part.length === 1) left.push(part[0]);
    else {
      const half = part.length >> 1;
      add(part.slice(0, half));
      add(part.slice(half));
    }
  };
  add(facts.slice(0, FACT_LIMIT));
  return { signed, left };
}

interface Issued { issuers: string; credentials: { credential: string; registration: string }[] }

function sign(api: ZkModule, facts: string[]) {
  const seed = crypto.getRandomValues(new Uint8Array(32));
  let issued: Issued | undefined;
  const { signed, left } = selectFacts(facts, (part) => {
    try {
      const document = `${[...WRAPPER, ...part].join("\n")}\n`;
      issued = JSON.parse(api.issueCredentials(SCHEMA, METHOD, seed, [document])) as Issued;
      return true;
    } catch (e) {
      if (text(e) === "Credential") return false;
      throw e;
    }
  });
  seed.fill(0);
  if (!issued) {
    throw new Error(facts.length ? "None of these facts can be signed." : "There are no facts to sign.");
  }
  return { issued, signed, left };
}

function ask(api: ZkModule, issuers: string, question: string) {
  let failure = "";
  for (const rows of ROW_LIMITS) {
    const template = JSON.stringify({
      query: question, domain: DOMAIN,
      // Everyone shares this tab, so nobody is misled by its clock: the request is valid in
      // seconds 1 to 3, and the holder answers in second 2 without waiting.
      from: 1, until: 3,
      maxBytes: 1 << 22, maxResults: rows, minCredentials: 1, maxCredentials: 1,
      allowedTypes: [LICENCE], issuers: JSON.parse(issuers) as unknown,
    });
    const { firstFailure } = JSON.parse(api.explainTemplate(template)) as { firstFailure: string | null };
    if (!firstFailure) {
      const session = crypto.getRandomValues(new Uint8Array(32));
      return { rows, verifier: api.VerifierRequest.create(template, session) };
    }
    if (firstFailure === "UnsupportedQuery") {
      throw new Error("The proof method does not support this kind of question yet.");
    }
    failure = firstFailure;
  }
  // With limits on the facts, some proofs get small enough. A verifier has to ask for these limits
  // by name, which this tool doesn't do.
  const needed = /^NeededConditions\((.*)\)$/.exec(failure);
  if (needed) {
    const names = (JSON.parse(needed[1]) as string[]).join(", ");
    throw new Error(`This question can only be proved for facts within certain limits (${names}), which this tool does not offer.`);
  }
  throw new Error(`This question needs a proof that is too big: ${failure}.`);
}

function prove(api: ZkModule, carrier: Uint8Array, issued: Issued, rows: number): Uint8Array {
  const wallet = new api.Wallet();
  const request = api.HolderRequest.read(carrier, issued.issuers);
  try {
    const [{ credential, registration }] = issued.credentials;
    const index = wallet.importCredential(credential, registration);
    let second = 1;
    const clock = { now: () => second, waitUntil: (until: number) => { second = until; } };
    // The person pressed the button for this question and sees the answer next.
    return request.present(DOMAIN, wallet, new Uint32Array([index]), 1, 2, clock, () => true);
  } catch (e) {
    if (text(e) !== "Refused") throw e;
    throw new Error(`The holder could not prove this answer. It may have too many rows: this question has room for ${rows}.`);
  } finally {
    wallet.free();
    request.free();
  }
}

interface JsonLdNode { "@id": string; [predicate: string]: unknown }
interface Accepted {
  answer?: boolean;
  select?: { head: { vars: string[] }; results: { bindings: Record<string, SparqlTerm>[] } };
  graph?: { "@graph": JsonLdNode[] };
}

function term(value: Record<string, string>): string {
  if (value["@id"] !== undefined) {
    const id = value["@id"];
    return formatTerm(id.startsWith("_:") ? { type: "bnode", value: id.slice(2) } : { type: "uri", value: id });
  }
  return formatTerm({
    type: "literal", value: value["@value"],
    ...(value["@language"] ? { "xml:lang": value["@language"] } : {}),
    ...(value["@type"] ? { datatype: value["@type"] } : {}),
  });
}

export function readAnswer(json: string): Answer {
  const { answer, select, graph } = JSON.parse(json) as Accepted;
  if (select) {
    const columns = select.head.vars;
    return {
      kind: "table", columns: columns.map((name) => `?${name}`),
      rows: select.results.bindings.map((row) => columns.map((name) => formatTerm(row[name]))),
    };
  }
  if (graph) {
    return {
      kind: "table", columns: ["Subject", "Predicate", "Object"],
      rows: graph["@graph"].flatMap(({ "@id": id, ...facts }) => Object.entries(facts).flatMap(
        ([predicate, values]) => (values as Record<string, string>[]).map(
          (value) => [term({ "@id": id }), `<${predicate}>`, term(value)],
        ),
      )),
    };
  }
  return { kind: "ask", value: answer === true };
}

/** Change one character inside the proof and leave the answer as it is. */
export function alterProof(presentation: Uint8Array): Uint8Array {
  const start = new TextDecoder().decode(presentation).indexOf('"proofValue"');
  if (start < 0) throw new Error("There is no proof in this answer.");
  const altered = presentation.slice();
  const at = start + 5000;
  altered[at] = altered[at] === 65 ? 66 : 65;
  return altered;
}

export async function exchange(
  api: ZkModule, input: ExchangeInput, report: (step: Step) => void = () => {},
): Promise<Exchange> {
  const took = { sign: 0, ask: 0, prove: 0, check: 0 };
  const timed = async <T>(step: Step, run: () => T | Promise<T>) => {
    report(step);
    const start = performance.now();
    const value = await run();
    took[step] = performance.now() - start;
    return value;
  };
  const { issued, signed, left } = await timed("sign", () => sign(api, input.facts));
  const { rows, verifier } = await timed("ask", () => ask(api, issued.issuers, input.question));
  const presentation = await timed("prove", () => prove(api, verifier.carrier(), issued, rows));
  const seen = new Set<string>();
  const check = (bytes: Uint8Array) => verifier.verify(bytes, DOMAIN, (challenge) => {
    const id = challenge.join();
    if (seen.has(id)) return "replay";
    seen.add(id);
    return "accepted";
  });
  const accepted = await timed("check", () => check(presentation));
  const refusal = (bytes: Uint8Array) => check(bytes).then(
    () => { throw new Error("The verifier accepted this answer."); }, text,
  );
  return {
    result: {
      answer: readAnswer(accepted), signed, left, took,
      presentation: new TextDecoder().decode(presentation),
    },
    resend: () => refusal(presentation),
    alter: () => refusal(alterProof(presentation)),
  };
}
