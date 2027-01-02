import assert from "node:assert/strict";
import { test } from "node:test";
import type { WasmModule } from "@sparq/client";
import { wasm } from "../../test-support/wasm.js";
import { checkRepeatedAsk } from "../../test-support/public-ask.js";
import { SAMPLE_FORMAT, SAMPLE_TURTLE } from "../data/sample-graph.js";
import {
  alterProof, exchange, FACT_LIMIT, FACTS_QUERY, QUESTIONS, readAnswer, selectFacts, WRAPPER,
  type Step, type ZkModule,
} from "./zk-exchange.js";

const [{ Store }, api] = await Promise.all([wasm<WasmModule>("core"), wasm<ZkModule>("zk-exact")]);

function sampleFacts() {
  const store = Store.load(SAMPLE_TURTLE, SAMPLE_FORMAT);
  try {
    return store.queryQuads(FACTS_QUERY).split("\n").filter(Boolean);
  } finally {
    store.free();
  }
}

test("the example questions about the sample graph are proved, and the facts stay out of what is sent", async () => {
  const facts = sampleFacts();
  assert.equal(facts.length, 21);
  const names = /example\.org|xmlns\.com/;
  assert.ok(facts.every((fact) => names.test(fact)));
  const answers = [];
  for (const { sparql } of QUESTIONS) {
    const steps: Step[] = [];
    const { result } = await exchange(api, { facts, question: sparql }, (step) => steps.push(step));
    assert.deepEqual(steps, ["sign", "ask", "prove", "check"]);
    assert.deepEqual([result.signed.length, result.left], [21, []]);
    // The proof is base64, so names in it would only show after decoding.
    const { proof: { proofValue, ...proof }, ...open } = JSON.parse(result.presentation);
    const bytes = Buffer.from(proofValue.slice(1), "base64url").toString("latin1");
    assert.ok(bytes.length > 100_000);
    assert.doesNotMatch(JSON.stringify([open, proof, bytes]), names);
    answers.push(result.answer.kind === "ask" ? result.answer.value : result.answer.rows);
  }
  assert.deepEqual(answers, [
    true,
    [['"2"^^xsd:integer']],
    [['"28.75"^^xsd:decimal']],
    [['"Bristol"', '"1"^^xsd:integer'], ['"Cardiff"', '"1"^^xsd:integer'], ['"London"', '"2"^^xsd:integer']],
  ]);
});

test("the verifier refuses an answer that comes twice or with an altered proof", async () => {
  const [{ sparql: question }] = QUESTIONS;
  const done = await exchange(api, { facts: sampleFacts(), question });
  assert.equal(await done.alter(), "Proof");
  assert.equal(await done.resend(), "Replay");
  const sent = new TextEncoder().encode(done.result.presentation);
  const altered = alterProof(sent);
  assert.equal(altered.length, sent.length);
  assert.equal(altered.filter((byte, i) => byte !== sent[i]).length, 1);
});

test("facts that a credential cannot hold are named, and the others are still signed", async () => {
  const xsd = "http://www.w3.org/2001/XMLSchema#";
  const good = [
    '<urn:a> <urn:p> "text"@en .', `<urn:a> <urn:p> "1.5"^^<${xsd}decimal> .`,
    `<urn:a> <urn:p> "2020-01-02"^^<${xsd}date> .`, `<urn:a> <urn:p> "${"x".repeat(128)}" .`, "_:b <urn:p> _:c .",
  ];
  const bad = [
    `<urn:a> <urn:p> "1.5"^^<${xsd}double> .`, '<urn:a> <urn:p> "POINT(1 2)"^^<urn:wkt> .',
    `<urn:a> <urn:p> "${"x".repeat(129)}" .`, `<urn:a> <${"urn:sparq:p".padEnd(257, "p")}> <urn:b> .`,
    // Another credential inside this one.
    `<urn:a> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .`,
  ];
  const facts = bad.flatMap((line, i) => [good[i], line]);
  const question = "SELECT (COUNT(*) AS ?facts) WHERE { ?s ?p ?o }";
  const { result } = await exchange(api, { facts, question });
  assert.deepEqual([result.signed, result.left], [good, bad]);
  assert.deepEqual(result.answer, {
    kind: "table", columns: ["?facts"], rows: [[`"${good.length + WRAPPER.length}"^^xsd:integer`]],
  });
  await assert.rejects(exchange(api, { facts: bad, question }), /None of these facts/);
  await assert.rejects(exchange(api, { facts: [], question }), /no facts/);
});

test("a full credential is signed at once, and further facts are left out", () => {
  const facts = Array.from({ length: FACT_LIMIT + 2 }, (_, i) => `<urn:${i}> <urn:p> "${i}" .`);
  let calls = 0;
  const { signed, left } = selectFacts(facts, () => { calls += 1; return true; });
  assert.deepEqual([signed.length, left, calls], [FACT_LIMIT, facts.slice(FACT_LIMIT), 1]);
  const document = `${[...WRAPPER, ...signed].join("\n")}\n`;
  const issue = (text: string) => api.issueCredentials("LICENCE3", "urn:k", new Uint8Array(32).fill(1), [text]);
  assert.ok(issue(document));
  assert.throws(() => issue(`${document}${left[0]}\n`), /Credential/);
});

test("questions that cannot be proved say why", async () => {
  const facts = sampleFacts();
  const run = (question: string) => exchange(api, { facts, question });
  await assert.rejects(run("SELECT (MAX(?age) AS ?m) WHERE { ?p <http://xmlns.com/foaf/0.1/age> ?age }"), /does not support/);
  await assert.rejects(run(`PREFIX foaf: <http://xmlns.com/foaf/0.1/>
    SELECT * WHERE { ?a foaf:knows ?b . ?b foaf:knows ?c . ?c foaf:knows ?d }`), /within certain limits \(few-rows\)/);
  // The limits are about predicates that the question names.
  await assert.rejects(run("SELECT * WHERE { ?a ?p ?b . ?b ?q ?c . ?c ?r ?d }"), /too big: work/);
  // Four cities, and two columns that could both be blank nodes leave room for two rows.
  await assert.rejects(run("SELECT ?p ?city WHERE { ?p <http://example.org/city> ?city }"), /room for 2\./);
});

test("a proved graph reads as triples", async () => {
  const question = 'CONSTRUCT { ?p a <urn:Londoner> } WHERE { ?p <http://example.org/city> "London" }';
  const { result } = await exchange(api, { facts: sampleFacts(), question });
  assert.deepEqual(result.answer, {
    kind: "table", columns: ["Subject", "Predicate", "Object"],
    rows: ["alice", "carol"].map((name) => [
      `<http://example.org/${name}>`, "<http://www.w3.org/1999/02/22-rdf-syntax-ns#type>", "<urn:Londoner>",
    ]),
  });
  assert.deepEqual(readAnswer(JSON.stringify({ answer: true, graph: { "@graph": [
    { "@id": "_:c14n0", "urn:p": [{ "@id": "urn:a" }] }, { "@id": "urn:a", "urn:p": [{ "@value": "x", "@language": "en" }] },
    { "@id": "urn:a", "urn:p": [{ "@value": "1", "@type": "http://www.w3.org/2001/XMLSchema#integer" }] },
  ] } })), { kind: "table", columns: ["Subject", "Predicate", "Object"], rows: [
    ["_:c14n0", "<urn:p>", "<urn:a>"], ["<urn:a>", "<urn:p>", '"x"@en'], ["<urn:a>", "<urn:p>", '"1"^^xsd:integer'],
  ] });
});

test("fresh GUI exchanges of the same sample ASK respect public field boundaries", async () => {
  // Reuse one synthetic issuance so a new credential cannot explain fresh fields.
  let fixture: { documents: string[]; issued: string } | undefined;
  const sameCredential: ZkModule = {
    ...api,
    issueCredentials(schema, method, seed, documents) {
      fixture ??= { documents, issued: api.issueCredentials(schema, method, seed, documents) };
      assert.deepEqual(documents, fixture.documents);
      return fixture.issued;
    },
  };
  const input = { facts: sampleFacts(), question: QUESTIONS[0].sparql };
  const first = await exchange(sameCredential, input);
  const second = await exchange(sameCredential, input);
  checkRepeatedAsk(
    [first.result.presentation, second.result.presentation], "https://verifier.invalid", true,
  );
});
