// Research grade and not externally audited. Ephemeral software fixtures only.
import assert from 'node:assert/strict';
import { generateKeyPairSync, sign, webcrypto } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { deviceHolder } from '@sparq-org/zk-query/device-holder';

const { subtle } = webcrypto;
const algorithm = { name: 'ECDSA', hash: 'SHA-256' };
const fixture = () => JSON.parse(readFileSync(new URL('fixtures/authenticated.json', import.meta.url)));

async function softwareFixture() {
  const { privateKey, publicKey } = await subtle.generateKey(
    { name: 'ECDSA', namedCurve: 'P-256' }, false, ['sign', 'verify'],
  );
  assert.equal(privateKey.extractable, false);
  const messages = [];
  const approve = deviceHolder(publicKey, async bytes => {
    messages.push(Buffer.from(bytes));
    return new Uint8Array(await subtle.sign(algorithm, privateKey, bytes));
  });
  return { approve, messages };
}

test('signs the authenticated fixture locally and returns exactly its existing JSON', async () => {
  const { request, presentation } = fixture();
  const { approve, messages } = await softwareFixture();
  const json = JSON.stringify(presentation);
  assert.equal(await approve(request, presentation), json);
  assert.equal(await approve(request, presentation), json);
  assert.equal(messages.length, 2);
  const prefix = Buffer.from('sparq/zk-query/device-holder/v1\0');
  const hash = await subtle.digest('SHA-256', Buffer.from(json));
  const body = Buffer.concat([Buffer.from(request.digest, 'hex'), Buffer.from(hash)]);
  for (const message of messages) {
    assert.equal(message.length, prefix.length + 96);
    assert.deepEqual(message.subarray(0, prefix.length), prefix);
    assert.deepEqual(message.subarray(prefix.length + 32), body);
  }
  assert.notDeepEqual(messages[0], messages[1]);
});

test('the approved bytes are frozen before the asynchronous device prompt', async () => {
  const { request, presentation } = fixture();
  const { approve } = await softwareFixture();
  const expected = JSON.stringify(presentation);
  const pending = approve(request, presentation);
  presentation.result = { boolean: false };
  assert.equal(await pending, expected);
});

test('Node P1363 signatures interoperate with the local Web Crypto verifier', async () => {
  const { request, presentation } = fixture();
  const { privateKey, publicKey } = generateKeyPairSync('ec', { namedCurve: 'prime256v1' });
  const enrolled = publicKey.toCryptoKey({ name: 'ECDSA', namedCurve: 'P-256' }, true, ['verify']);
  const approve = deviceHolder(enrolled, async bytes =>
    sign('sha256', bytes, { key: privateKey, dsaEncoding: 'ieee-p1363' }));
  assert.deepEqual(JSON.parse(await approve(request, presentation)), presentation);
});

test('a cancelled prompt reports only a generic local failure', async () => {
  const { request, presentation } = fixture();
  const { publicKey } = await subtle.generateKey(
    { name: 'ECDSA', namedCurve: 'P-256' }, false, ['sign', 'verify'],
  );
  const approve = deviceHolder(publicKey, async () => { throw new Error('fixture cancelled'); });
  await assert.rejects(approve(request, presentation), { message: 'device approval unavailable' });
});

test('incomplete setup and a stale presentation are refused before prompting', async () => {
  assert.throws(() => deviceHolder(), TypeError);
  const { request, presentation } = fixture();
  const { approve, messages } = await softwareFixture();
  await assert.rejects(approve({ ...request, digest: '01'.repeat(32) }, presentation),
    /expected presentation for the stored request/);
  assert.equal(messages.length, 0);
});
