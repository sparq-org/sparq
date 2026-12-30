// Checks on the encryption spec and on the replication section of SPARQL-CRDT: requirement ids are
// unique and resolvable, "implemented" labels name real crates, and the statements that keep the
// documents honest stay in them.
import { test } from "node:test";
import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";
import { createPublicKey, verify } from "node:crypto";

import { specBySlug } from "../src/data/specs.ts";

const SITE = dirname(fileURLToPath(import.meta.url)).replace(/\/test$/, "");
const read = (name) => readFileSync(join(SITE, "specs", name), "utf8").replace(/\s+/g, " ");
const e2ee = read("e2ee-sparql.typ");
const crdt = read("sparql-crdt.typ");

test("the encryption spec is registered as an unofficial proposal", () => {
  const spec = specBySlug("e2ee-sparql");
  assert.equal(spec.source, "e2ee-sparql.typ");
  assert.equal(spec.status, "unofficial");
});

test("requirement ids are unique, and every id the text mentions is defined", () => {
  const ids = [...e2ee.matchAll(/#req\("([A-Z0-9-]+)"/g)].map((m) => m[1]);
  assert.ok(ids.length > 30);
  assert.equal(new Set(ids).size, ids.length);
  const mentioned = [
    ...e2ee.matchAll(/`((?:CORE|CS-[A-Z]+|BR|RL|POD|QS|ED|SEC|PRIV|STMT)-\d+)`/g),
  ].map((m) => m[1]);
  assert.ok(mentioned.length > 5);
  for (const id of mentioned) assert.ok(ids.includes(id), `undefined requirement ${id}`);
});

test("an implemented requirement names an existing crate", () => {
  const crates = {
    ng: "sparq-e2ee-ng",
    broker: "sparq-e2ee-ng-broker",
    client: "sparq-e2ee-sync",
    queryd: "sparq-e2ee-queryd",
  };
  for (const [name, crate] of Object.entries(crates)) {
    assert.ok(e2ee.includes(`#let ${name} = "${crate}"`));
    assert.ok(existsSync(join(SITE, "..", "crates", crate, "Cargo.toml")));
  }
  const states = [...e2ee.matchAll(/#req\("[A-Z0-9-]+", ([^)]+)\)\[/g)].map((m) => m[1]);
  for (const s of states) assert.ok(s === '"proposal"' || s in crates, `unknown state ${s}`);
});

test("the encryption spec states its limits", () => {
  assert.match(e2ee, /No external cryptographic review of this design or of its implementation exists/);
  assert.match(e2ee, /No known practical construction evaluates general SPARQL on a server/);
  assert.match(e2ee, /It #mustnot claim proven security, forward secrecy or recovery from compromise/);
  assert.match(e2ee, /can see a persistent pseudonym for every replica/);
  assert.match(e2ee, /exports that contain Skolem IRIs carry the pseudonym/);
  assert.match(e2ee, /#mustnot re-encode, reorder or normalise them/);
  assert.match(e2ee, /are one counter/);
});

test("the encryption spec fixes what decides which commits count", () => {
  assert.match(e2ee, /a transition commit is its own epoch root, any other commit has the epoch root of its parents/);
  assert.match(e2ee, /compete exactly if their parents have the same epoch root/);
  assert.match(e2ee, /The publisher set of an epoch #mustnot change/);
  assert.match(e2ee, /The client #must skip an operation object that fails a check of @sec-objects/);
  assert.match(e2ee, /an envelope that `CRDT-WIRE-4` or `CRDT-UPD-RETRY-1` requires to be rejected/);
  assert.match(e2ee, /Only the exact number of blocks and the sums in field 4 of the nodes are checked when it holds all blocks/);
  assert.match(e2ee, /#must stop the replay there and report it, and #mustnot skip the envelope/);
  assert.match(e2ee, /opens under none of the read secrets that the client holds is unread, not rejected/);
  assert.match(e2ee, /A commit with any other content token is invalid/);
  assert.match(e2ee, /the one whose digest is in the transition record of\s+the commit's epoch root/);
  assert.match(e2ee, /A commit that\s+opens under another secret is invalid, for that commit identifier only/);
  assert.match(e2ee, /Valid commits with the same content digest/);
  assert.match(e2ee, /A rejection #must apply to the rejected commit\s+identifier only/);
});

test("a read secret is accepted only if the administrator signed its digest", () => {
  assert.match(e2ee, /before it opens or seals anything with a secret from it/);
  assert.match(e2ee, /each read secret against its digest in field 20/);
  assert.match(e2ee, /the secret against field 11/);
  assert.match(e2ee, /#must come from a source other than the capability/);
  assert.match(e2ee, /no protection against a stolen administrator key/);
});

test("the encryption spec fixes which objects and signatures are accepted", () => {
  assert.match(e2ee, /its decrypted length equals its field 9 and is one of the classes/);
  assert.match(e2ee, /operation object has a level of at most 64/);
  assert.match(e2ee, /A receiver #must accept every other object/);
  assert.match(e2ee, /Any other octets match no digest/);
  assert.match(e2ee, /any integer key and negative integers are allowed there/);
  assert.match(e2ee, /These are rules for the sender only/);
  assert.match(e2ee, /The equation multiplied by the cofactor #mustnot be used/);
});

test("the rejected example signature has a small-order R and satisfies the equation", () => {
  const hex = (name) => e2ee.match(new RegExp(` ${name} ([0-9a-f]{64}) `))[1];
  const key = createPublicKey({
    key: Buffer.from(`302a300506032b6570032100${hex("A")}`, "hex"),
    format: "der",
    type: "spki",
  });
  assert.equal(BigInt(`0x${hex("R")}`), 1n << 248n);
  // OpenSSL does not look at the order of R.
  assert.ok(verify(null, Buffer.from("E2EE-SPARQL"), key, Buffer.from(hex("R") + hex("S"), "hex")));
});

test("a sealed block or wrapped secret opens under one key only", () => {
  const rule = e2ee.slice(e2ee.indexOf('#req("CORE-6"'), e2ee.indexOf("= Profile CS"));
  assert.match(rule, /Before decrypting, a\s+receiver #must derive the key commitment from its own key/);
  assert.match(rule, /the receiver #must reject the block or wrapped\s+secret/);
  const block = e2ee.match(/ block = \{[^}]*\}/)[0];
  const associated = e2ee.match(/ associated-data = \{[^}]*\}/)[0];
  const wrapped = e2ee.match(/ wrapped-secret = \{[^}]*\}/)[0];
  assert.match(block, /10: bstr \.size 32 +; block key commitment/);
  assert.match(associated, /12: bstr \.size 32 +; block key commitment/);
  assert.match(wrapped, /5: bstr \.size 32 +; wrap key commitment/);
  assert.match(e2ee, /`block-key-commitment v0`\], \[object key\], \[block identifier, block position\]/);
  assert.match(e2ee, /`recipient-wrap-commitment v0`\], \[X25519 shared secret\]/);
});

test("a read secret is for the epoch of its grant only", () => {
  assert.match(e2ee, /are for the epoch in field 4 only\. The client #mustnot use them in\s+any other epoch/);
});

test("replication is an optional feature of a SPARQL service", () => {
  const section = crdt.slice(crdt.indexOf("<sec-service>"));
  assert.match(section, /CRDT-SVC-1/);
  assert.match(section, /remains fully conformant to the SPARQL 1\.1 Protocol/);
  assert.match(section, /no dot in `removes` is live at the service under another quad/);
  assert.match(section, /`removes` that is not in the service's causal context/);
  assert.match(section, /E2EE-SPARQL/);
});
