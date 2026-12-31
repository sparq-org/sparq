// #1974: the typed ODRL interface over the policy bundle (crates/sparq-policy-wasm, shipped as
// wasm-policy/), through the BUILT dist/ in a real wasm runtime.
import assert from 'node:assert/strict';
import { readdirSync, readFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { after, test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { openOdrlPolicy } from '../dist/index.js';

const distDir = resolve(dirname(fileURLToPath(import.meta.url)), '..', 'dist');
const ODRL = 'http://www.w3.org/ns/odrl/2/';
const PRE = `
@prefix odrl: <${ODRL}> .
@prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
`;
const opened = [];
const open = async (body) => {
  const policy = await openOdrlPolicy(PRE + body);
  opened.push(policy);
  return policy;
};
after(() => opened.forEach((policy) => policy[Symbol.dispose]()));

const RESEARCH = `
<urn:policy> a odrl:Set ; odrl:permission <urn:may> ; odrl:prohibition <urn:not-mallory> .
<urn:may> odrl:action odrl:read ; odrl:target <urn:x> ; odrl:duty [ odrl:action odrl:anonymize ] ;
  odrl:constraint
    [ odrl:leftOperand odrl:dateTime ; odrl:operator odrl:lteq ;
      odrl:rightOperand "2026-12-31T23:59:59Z"^^xsd:dateTime ] ,
    [ odrl:leftOperand odrl:purpose ; odrl:operator odrl:eq ; odrl:rightOperand <urn:research> ] .
<urn:not-mallory> odrl:action odrl:read ; odrl:target <urn:x> ; odrl:assignee <urn:mallory> .
`;
const READ = {
  action: 'odrl:read',
  target: 'urn:x',
  party: 'urn:alice',
  purpose: 'urn:research',
  requestTime: new Date('2026-06-16T09:00:00Z'),
  dischargedDuties: ['odrl:anonymize'],
};

test('no module imports the policy bundle statically, and one loads it', () => {
  const loaders = [];
  for (const f of readdirSync(distDir).filter((f) => f.endsWith('.js'))) {
    const src = readFileSync(resolve(distDir, f), 'utf8');
    assert.doesNotMatch(src, /\bfrom\s*['"][^'"]*wasm-policy|\bimport\s*['"][^'"]*wasm-policy/, `dist/${f}`);
    if (/\bimport\(\s*['"]\.\.\/wasm-policy\/sparq_policy_wasm\.js['"]\s*\)/.test(src)) loaders.push(f);
  }
  assert.deepEqual(loaders, ['odrl-policy.js']);
});

test('a permission grants on full evidence, and each missing or wrong piece denies', async () => {
  const policy = await open(RESEARCH);
  assert.deepEqual(policy.evaluate(READ), { allow: true, matchedRules: ['urn:may'], unmetConstraints: [] });
  assert.ok(policy.evaluate({ ...READ, action: `${ODRL}read`, dischargedDuties: [`${ODRL}anonymize`] }).allow);
  for (const [change, reason] of [
    [{ purpose: 'urn:marketing' }, /urn:research/],
    [{ purpose: undefined }, /urn:research/],
    [{ requestTime: undefined }, /dateTime/],
    [{ requestTime: new Date('2027-01-01T00:00:00Z') }, /dateTime/],
    [{ requestTime: 'yesterday' }, /dateTime/],
    [{ dischargedDuties: [] }, /anonymize/],
    [{ target: 'urn:y' }, /urn:x/],
    [{ target: undefined }, /urn:x/],
    [{ action: 'odrl:write' }, /write/],
  ]) {
    const decision = policy.evaluate({ ...READ, ...change });
    assert.equal(decision.allow, false, JSON.stringify(change));
    assert.match(decision.unmetConstraints.join(), reason);
  }
  const prohibited = policy.evaluate({ ...READ, party: 'urn:mallory' });
  assert.deepEqual([prohibited.allow, prohibited.matchedRules], [false, ['urn:not-mallory']]);
});

test('times compare as instants, and context takes numbers, strings and dates', async () => {
  const policy = await open(RESEARCH);
  assert.ok(policy.evaluate({ ...READ, requestTime: '2027-01-01T00:59:59+01:00' }).allow);
  assert.ok(!policy.evaluate({ ...READ, requestTime: '2027-01-01T01:00:00+01:00' }).allow);

  const limits = await open(`<urn:p> odrl:permission [ odrl:action odrl:read ; odrl:constraint
    [ odrl:leftOperand odrl:count ; odrl:operator odrl:lt ; odrl:rightOperand 3 ] ,
    [ odrl:leftOperand odrl:event ; odrl:operator odrl:gt ; odrl:rightOperand "2026-01-01T00:00:00Z"^^xsd:dateTime ] ,
    [ odrl:leftOperand odrl:language ; odrl:operator odrl:isAnyOf ; odrl:rightOperand ( "en" "nl" ) ] ] .`);
  const context = { 'odrl:count': 2, [`${ODRL}event`]: new Date('2026-02-01'), 'odrl:language': 'nl' };
  assert.ok(limits.evaluate({ action: 'odrl:read', context }).allow);
  for (const [key, value] of [['odrl:count', 3], ['odrl:count', new Date()], ['odrl:language', 'de']]) {
    assert.ok(!limits.evaluate({ action: 'odrl:read', context: { ...context, [key]: value } }).allow, key);
  }
});

test('a prohibition with an unknown constraint applies', async () => {
  const policy = await open(`<urn:p> odrl:permission [ odrl:action odrl:read ] ; odrl:prohibition <urn:no> .
    <urn:no> odrl:action odrl:read ; odrl:constraint
      [ odrl:leftOperand odrl:purpose ; odrl:operator odrl:eq ; odrl:rightOperand <urn:marketing> ] .`);
  const state = (request) => [policy.evaluate(request).allow, policy.audit(request).prohibition];
  assert.deepEqual(state({ action: 'odrl:read' }), [false, 'unknown']);
  assert.deepEqual(state({ action: 'odrl:read', purpose: 'urn:marketing' }), [false, 'applies']);
  assert.deepEqual(state({ action: 'odrl:read', purpose: 'urn:research' }), [true, 'doesNotApply']);
});

test('a policy that names a party collection asks for the memberships', async () => {
  const anyoneButStaff = `<urn:staff> a odrl:PartyCollection .
    <urn:p> odrl:permission [ odrl:action odrl:read ] ; odrl:prohibition <urn:no> . <urn:no> odrl:action odrl:read`;
  const policy = await open(`${anyoneButStaff} ; odrl:assignee <urn:staff> .`);
  assert.deepEqual(policy.partyCollections, ['urn:staff']);
  const request = { action: 'odrl:read', party: 'urn:alice' };
  for (const ask of ['evaluate', 'audit']) {
    assert.throws(() => policy[ask](request), { name: 'TypeError', message: /urn:staff.*partyMemberships/ });
  }
  const member = (...partyMemberships) => policy.evaluate({ ...request, partyMemberships }).allow;
  assert.equal(member(['urn:alice', 'urn:staff']), false);
  assert.equal(member(['urn:alice', 'urn:other']), true);
  assert.equal(member(), true);
  assert.equal(policy.evaluate({ action: 'odrl:read' }).allow, true, 'an anonymous request has no memberships');

  const recipient = await open(`${anyoneButStaff} ; odrl:constraint
    [ odrl:leftOperand odrl:recipient ; odrl:operator odrl:isAnyOf ; odrl:rightOperand <urn:staff> ] .`);
  const disclose = { action: 'odrl:read', context: { 'odrl:recipient': 'urn:bob' } };
  assert.throws(() => recipient.evaluate(disclose), /partyMemberships/);
  assert.equal(recipient.evaluate({ ...disclose, partyMemberships: [['urn:bob', 'urn:staff']] }).allow, false);

  // A member makes a collection without a declaration.
  const lab = await open('<urn:p> odrl:permission [ odrl:action odrl:read ; odrl:assignee <urn:lab> ] . <urn:eve> odrl:partOf <urn:lab> .');
  assert.deepEqual(lab.partyCollections, ['urn:lab']);
});

test('asset memberships come from the document and from the request', async () => {
  const policy = await open(`<urn:notes> a odrl:AssetCollection . <urn:n1> odrl:partOf <urn:notes> .
    <urn:p> odrl:permission [ odrl:action odrl:read ] ; odrl:prohibition [ odrl:action odrl:read ; odrl:target <urn:notes> ] .`);
  const read = (target, assetMemberships) => policy.evaluate({ action: 'odrl:read', target, assetMemberships }).allow;
  assert.equal(read('urn:n1'), false);
  assert.equal(read('urn:n2'), true);
  assert.equal(read('urn:n2', [['urn:n2', 'urn:notes']]), false);
});

test('a taxonomy widens purposes and regions', async () => {
  const policy = await open(`<urn:p> odrl:permission [ odrl:action odrl:read ; odrl:constraint
    [ odrl:leftOperand odrl:purpose ; odrl:operator odrl:isA ; odrl:rightOperand <urn:research> ] ,
    [ odrl:leftOperand odrl:spatial ; odrl:operator odrl:isPartOf ; odrl:rightOperand <urn:EU> ] ] .`);
  const request = { action: 'odrl:read', purpose: 'urn:trial', context: { 'odrl:spatial': 'urn:Berlin' } };
  const taxonomy = [['urn:trial', 'urn:research'], ['urn:Berlin', 'urn:DE'], ['urn:DE', 'urn:EU']];
  assert.equal(policy.evaluate(request).allow, false);
  assert.equal(policy.evaluate({ ...request, taxonomy }).allow, true);
  assert.equal(policy.evaluate({ ...request, taxonomy: taxonomy.slice(0, 2) }).allow, false);
});

test('rules about part of a graph have no answer for the whole graph', async () => {
  const policy = await open(`<urn:p> odrl:permission [ odrl:action odrl:read ] ;
      odrl:prohibition [ odrl:action odrl:read ; odrl:target <urn:phones> ] .
    <urn:phones> <https://sparq.dev/ns/odrl-pattern-profile#sourceGraph> <urn:a> .`);
  for (const ask of ['evaluate', 'audit']) {
    assert.throws(() => policy[ask]({ action: 'odrl:read', target: 'urn:a' }), /PatternAsset/);
  }
  assert.equal(policy.conflicts().conflicts.length, 1);
});

test('a malformed request is refused', async () => {
  // `use` permits any action but selling and the like, so an action misread as another is granted.
  const policy = await open(`<urn:p> odrl:permission [ odrl:action odrl:use ] ; odrl:prohibition [ odrl:action odrl:read ] .`);
  assert.ok(!policy.evaluate({ action: 'odrl:read' }).allow);
  for (const [request, message] of [
    [undefined, /request must be a plain object/],
    [{}, /action must be a non-empty string/],
    [{ action: 'read' }, /action must be an absolute IRI, not "read"/],
    [{ action: ' odrl:read' }, /absolute IRI/],
    [{ action: 'odrl:' + ' read' }, /absolute IRI/],
    [{ action: 'odrl:use', prty: 'urn:mallory' }, /unknown request key prty/],
    [{ action: 'odrl:use', party: null }, /party must be a non-empty string/],
    [{ action: 'odrl:use', target: '/notes' }, /target must be an absolute IRI/],
    [{ action: 'odrl:use', purpose: '' }, /purpose must be a non-empty string/],
    [{ action: 'odrl:use', requestTime: Date.now() }, /requestTime must be a non-empty string/],
    [{ action: 'odrl:use', requestTime: new Date('x') }, /requestTime must be .* a valid Date/],
    [{ action: 'odrl:use', context: { count: 1 } }, /a key of context must be an absolute IRI/],
    [{ action: 'odrl:use', context: { 'odrl:count': NaN } }, /context\.odrl:count must be .* a finite number/],
    [{ action: 'odrl:use', context: { 'odrl:count': true } }, /context\.odrl:count must be a string/],
    [{ action: 'odrl:use', context: { 'odrl:count': 1, [`${ODRL}count`]: 2 } }, /count twice/],
    [{ action: 'odrl:use', purpose: 'a', context: { 'odrl:purpose': 'b' } }, /purpose twice/],
    [{ action: 'odrl:use', dischargedDuties: 'odrl:inform' }, /dischargedDuties must be an array/],
    [{ action: 'odrl:use', dischargedDuties: ['inform'] }, /a discharged duty must be an absolute IRI/],
    [{ action: 'odrl:use', partyMemberships: ['urn:staff'] }, /partyMemberships\[0\] must be a pair/],
    [{ action: 'odrl:use', assetMemberships: [['urn:a', 'b']] }, /assetMemberships\[0\]\[1\] must be an absolute IRI/],
    [{ action: 'odrl:use', taxonomy: [['a', 1]] }, /taxonomy\[0\]\[1\] must be a non-empty string/],
  ]) {
    for (const ask of ['evaluate', 'audit']) {
      assert.throws(() => policy[ask](request), { name: 'TypeError', message }, JSON.stringify(request));
    }
  }
});

test('rules, conflicts, containment and the audit describe the policy', async () => {
  const policy = await open(RESEARCH);
  assert.equal(policy.iri, 'urn:policy');
  assert.deepEqual(policy.rules, [
    { kind: 'permission', id: 'urn:may', action: `${ODRL}read`, target: 'urn:x', assignee: null, assigner: null, constraints: 2, duties: 1 },
    { kind: 'prohibition', id: 'urn:not-mallory', action: `${ODRL}read`, target: 'urn:x', assignee: 'urn:mallory', assigner: null, constraints: 0, duties: 0 },
  ]);
  const conflict = { permission: 'urn:may', prohibition: 'urn:not-mallory', action: `${ODRL}read`, target: 'urn:x', overlap: 'possible' };
  assert.deepEqual(policy.conflicts(), { admissible: true, reason: null, conflicts: [conflict] });
  const none = { recipient: null, spatial: null, compound: 0 };
  assert.deepEqual(policy.audit({ ...READ, requestTime: undefined, purpose: 'urn:marketing' }), {
    prohibition: 'doesNotApply',
    rules: [
      { ...none, kind: 'permission', id: 'urn:may', purpose: 'unsatisfied', dateTime: 'unknown', duties: [{ action: `${ODRL}anonymize`, discharged: true }] },
      { ...none, kind: 'prohibition', id: 'urn:not-mallory', purpose: null, dateTime: null, duties: [] },
    ],
  });
  const refused = await open(RESEARCH.replace('a odrl:Set', 'odrl:conflict odrl:perm'));
  assert.equal(refused.conflicts().admissible, false);
  assert.match(refused.conflicts().reason, /perm/);
  assert.equal(refused.evaluate(READ).allow, false);

  const broad = await open('<urn:p> odrl:permission [ odrl:action odrl:use ] .');
  const empty = await open('');
  assert.deepEqual([broad.contains(empty), empty.contains(broad), broad.contains(refused)], ['contains', 'notContained', 'unknown']);
  assert.equal(empty.evaluate(READ).allow, false);
  assert.equal(empty.iri, null);

  // One document says that urn:x is in the set, the other does not.
  const set = '<urn:p> odrl:permission [ odrl:action odrl:read ; odrl:target <urn:set> ] . <urn:set> a odrl:AssetCollection .';
  const [without, withX] = [await open(set), await open(`${set} <urn:x> odrl:partOf <urn:set> .`)];
  assert.deepEqual([without.contains(withX), without.contains(without), withX.contains(withX)], ['unknown', 'contains', 'contains']);
});

test('a policy that does not parse or is ambiguous is refused, and a freed one is unusable', async () => {
  await assert.rejects(open('<urn:p> odrl:permission ['));
  await assert.rejects(openOdrlPolicy(PRE, { format: 'docx' }));
  await assert.rejects(openOdrlPolicy(PRE, { fromat: 'trig' }), /unknown options key fromat/);
  await assert.rejects(openOdrlPolicy(new Uint8Array()), /policy must be a string/);
  await assert.rejects(open('<urn:p> odrl:prohibition [ odrl:action [] ] .'));
  const triples = `<urn:p> <${ODRL}permission> <urn:r> .\n<urn:r> <${ODRL}action> <${ODRL}read> .`;
  const policy = await openOdrlPolicy(triples, { format: 'ntriples' });
  assert.ok(policy.evaluate({ action: 'odrl:read' }).allow);
  policy.free();
  policy.free();
  for (const use of [() => policy.evaluate(READ), () => policy.audit(READ), () => policy.conflicts(), () => policy.contains(policy)]) {
    assert.throws(use, /used after free/);
  }
});
