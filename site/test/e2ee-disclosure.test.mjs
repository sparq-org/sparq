// The disclosure statement on /surface/encrypted-sync says what site/specs/e2ee-sparql.typ requires.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";

import {
  HISTORY_POLICIES,
  PARTIES,
  QUERY_SERVER_WARNING,
  REPLICA_PSEUDONYMS,
} from "../src/data/e2ee-disclosure.ts";

const read = (path) =>
  readFileSync(join(import.meta.dirname, "..", path), "utf8").replace(/\s+/g, " ");
const draft = read("specs/e2ee-sparql.typ");
const page = read("src/app/surface/encrypted-sync/page.tsx");

/** The text between quotation marks in one requirement. */
function quotedIn(id) {
  const from = draft.indexOf(`#req("${id}"`);
  assert.ok(from >= 0, `${id} is not in the draft`);
  return /[:.] "([^"]+)"/.exec(draft.slice(from))[1];
}

test("the two texts that the draft fixes are on the page", () => {
  assert.equal(REPLICA_PSEUDONYMS, quotedIn("ED-12"));
  assert.equal(QUERY_SERVER_WARNING, quotedIn("QS-2"));
  assert.ok(page.includes("{REPLICA_PSEUDONYMS}</p>"));
  assert.ok(page.includes("{QUERY_SERVER_WARNING} </p>"));
});

// What the draft said about Profile BR when the words of the statement were last checked. After a change
// in the draft, check `learns` in src/data/e2ee-disclosure.ts, and then copy the new text here.
const CHECKED = {
  "Storage host or relay":
    "Topics and epochs; who publishes and subscribes, and how far each subscriber has read; a member's connected devices; time and order of commits, and the number of objects, blocks and size classes of each; blocks fetched; publisher and administrator public keys; that two topics are consecutive epochs of one branch, and whether old ciphertext is to be deleted",
  "Solid pod in the place of a relay (@sec-pod), its owner, and whoever runs the server":
    "What a relay sees, and also: the WebID of every member, with the publisher key and all requests that belong to it; the access rules, and so who may read and who may publish, whether or not they ever do; which member reads which upload, and when; who listens for changes. The names of topics are in the addresses of all requests, and so in the logs of the server",
  "Observer of the network, with TLS": "As CS",
  "Authorised reader": "The whole branch in the epochs they hold; authors; replica pseudonyms and counters",
  "Query server that was admitted as a reader (@sec-query-server), and whoever runs it": "As CS",
  "Future joiner":
    "The state at the snapshot or, with old capabilities, all history; pseudonyms and counters of all replicas since the branch began",
  "Removed member": "Everything they saw; old-epoch ciphertext if they can obtain it",
  "Host or relay together with a removed member":
    "Old ciphertext that the relay kept, under either policy; new content of clients from which the relay withholds the end of the epoch",
  "Host or relay together with a reader": "The same, with authors and replica pseudonyms",
};
// The cells for Profile CS that "As CS" refers to.
const CHECKED_CS = {
  "Observer of the network, with TLS": "Endpoints, times and traffic volume",
  "Query server that was admitted as a reader (@sec-query-server), and whoever runs it":
    "As an authorised reader; and all queries and answers, who asks, and when",
};

test("the statement covers everyone in the draft's table, as the table is now", () => {
  const start = draft.indexOf("[Observer][Profile CS][Profile BR]");
  const table = draft.slice(start, draft.indexOf("== What a storage host or relay can still do"));
  const cells = [...table.matchAll(/\[([^\]]+)\]/g)].map((m) => m[1]).slice(3);
  assert.equal(cells.length % 3, 0);
  const br = {};
  const cs = {};
  for (let i = 0; i < cells.length; i += 3) {
    cs[cells[i]] = cells[i + 1];
    br[cells[i]] = cells[i + 2];
  }
  assert.deepEqual(br, CHECKED);
  for (const [party, text] of Object.entries(CHECKED_CS)) assert.equal(cs[party], text);
  assert.deepEqual(
    PARTIES.map((party) => party.draftRow),
    Object.keys(CHECKED),
  );
  assert.ok(page.includes("{PARTIES.map("));
});

test("the statement has the other parts that STMT-1 asks for", () => {
  assert.ok(draft.includes("a statement that contains"));
  const statement = page.slice(page.indexOf('id="disclosure"'));
  for (const said of [
    /No external cryptographic review of the design or of the code exists/,
    /neither forward secrecy nor recovery/,
    /Profile BR of the draft/,
    /X25519, XChaCha20-Poly1305, HKDF-SHA-256 and Ed25519/,
    /Members fetch the whole branch/,
    /is not held back/,
    /keeps the plaintext, the encrypted data and the keys/,
    /protects only what is written by members who know of it/,
    /A read secret that leaks later opens all recorded data of its epoch/,
    /\{HISTORY_POLICIES\.map\(/,
  ]) {
    assert.match(statement, said);
  }
  for (const { id } of HISTORY_POLICIES) assert.ok(draft.includes(`\`${id}\``), id);
  assert.equal(HISTORY_POLICIES.length, 2);
  assert.match(PARTIES[0].learns, /more than a storage host learns under Profile CS/);
});
