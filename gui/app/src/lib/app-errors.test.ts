// Unit tests for app-errors.ts: nothing of the user's may survive redaction, and the buffer
// keeps redacted text only. Run via `npm run test:unit` (gui/app).
import { test } from "node:test";
import assert from "node:assert/strict";

import {
  MAX_APP_ERRORS,
  recentAppErrors,
  recordAppError,
  redactMessage,
  watchUnhandledErrors,
} from "./app-errors.js";

/** [what could leak, a message carrying it]. */
const LEAKS: [string, string][] = [
  ["acme", "Cannot load <https://data.acme.example/patients?id=7>"],
  ["acme", "SERVICE: endpoint https://sparql.acme.example:8890/sparql returned HTTP 500"],
  ["acme", "request to data.acme.example failed"],
  ["192", "SERVICE: request to 192.168.0.12 failed: connection refused"],
  ["::", "connection to [fe80::1] refused"],
  ["acme", "the prefix acme: has not been declared"],
  ["patient", "unexpected token ex:patient_7 at line 3"],
  ["alice", "cannot open /home/alice/data/file.ttl"],
  ["alice", "cannot open ~/alice/x.nq"],
  ["Alice", String.raw`cannot open C:\Users\Alice Smith\data.ttl`],
  ["share", String.raw`cannot open \\server\share\data.ttl`],
  ["Alice", 'unexpected literal "Alice \\"the boss\\" Smith" in object'],
  ["Alice", "unexpected token 'Alice Smith'"],
  ["Smith", "unexpected token 'Alice's friend Smith'"],
  ["Alice", "unexpected token `Alice Smith`"],
  ["Alice", "unexpected token “Alice Smith”"],
  ["Alice", 'unterminated string literal "Alice Smith at the end of the file'],
  ["Alice", "Alice is not a valid RDF object"],
  ["secret", "Expecting a datatype IRI after ^^, found secret"],
  ["Élodie", "Élodie is not a valid RDF object"],
  ["秘密", "秘密 is not a valid RDF object"],
  ["1985", "the value 1985 is not valid"],
  ["078", "literal 078-05-1120 is not valid"],
  ["ghp_", "request failed: token ghp_16C7e42F292c6912E7710c838347Ae178B4a"],
  ["eyJ", "Authorization: Bearer eyJhbGciOi.eyJzdWIi.c2ln is invalid"],
  ["hunter2", "invalid header password=hunter2"],
  ["alice", "no such user alice@acme.example"],
  ["secretVar", "The variable ?secretVar is unbound"],
  ["secretVar", 'subject: Variable(Variable { name: "secretVar" })'],
  ["Quarterly", "Workspace Quarterly layoffs could not be saved"],
  ["Smith", "unexpected token\nat line 3:\n  ex:a ex:name Smith"],
];

test("redactMessage – nothing of the user's survives", () => {
  for (const [secret, message] of LEAKS) {
    assert.ok(message.includes(secret), `the case must carry its secret: ${message}`);
    const out = redactMessage(message);
    assert.ok(!out.toLowerCase().includes(secret.toLowerCase()), `${message} -> ${out}`);
    assert.match(out, /\[removed\]/, "what was removed must be visible");
  }
});

test("redactMessage – the engine's own words, positions and status codes stay", () => {
  for (const [message, want] of [
    ["error at 1:21: expected WHERE", "error at 1:21: expected WHERE"],
    [
      "Parser error at line 1 between columns 27 and 32: Alice is not a valid RDF object",
      "Parser error at line 1 between columns 27 and 32: [removed] is not a valid RDF object",
    ],
    ["Turtle: unterminated string literal at byte 30", "Turtle: unterminated string literal at byte 30"],
    [
      "SERVICE: endpoint https://x.example/sparql returned HTTP 500",
      "SERVICE: endpoint [removed] returned HTTP 500",
    ],
    [
      "Cannot read properties of undefined (reading 'store')",
      "Cannot read properties of undefined (reading [removed]",
    ],
    ["query budget exceeded (max-rows)", "query budget exceeded (max-rows)"],
  ]) {
    assert.equal(redactMessage(message), want);
  }
});

test("redactMessage – a run of unknown words is one marker, so its length does not show", () => {
  assert.equal(redactMessage("found Alice Mary Smith here"), "found [removed]");
});

test("redactMessage – long messages are cut", () => {
  assert.ok(redactMessage("unexpected token ".repeat(500)).length <= 301);
});

test("the buffer holds the newest errors, redacted on the way in", () => {
  for (let i = 1; i <= MAX_APP_ERRORS + 3; i++) {
    recordAppError("query", `error at line ${i}: found Alice`);
  }
  const errors = recentAppErrors();
  assert.equal(errors.length, MAX_APP_ERRORS);
  assert.deepEqual(errors[0], { source: "query", message: "error at line 4: found [removed]" });
  assert.equal(errors.at(-1)?.message, `error at line ${MAX_APP_ERRORS + 3}: found [removed]`);
  recordAppError("import", new Error("file /tmp/x not found"));
  assert.deepEqual(recentAppErrors().at(-1), {
    source: "import",
    message: "file [removed] not found",
  });
});

test("watchUnhandledErrors – records errors and rejections until stopped", () => {
  const target = new EventTarget();
  const stop = watchUnhandledErrors(target);
  target.dispatchEvent(Object.assign(new Event("error"), { message: "unexpected error" }));
  target.dispatchEvent(
    Object.assign(new Event("unhandledrejection"), { reason: new Error("request failed") }),
  );
  assert.deepEqual(
    recentAppErrors().slice(-2),
    ["unexpected error", "request failed"].map((message) => ({ source: "app", message })),
  );
  stop();
  target.dispatchEvent(Object.assign(new Event("error"), { message: "after" }));
  assert.equal(recentAppErrors().at(-1)?.message, "request failed");
});
