// Research grade and not externally audited. Ephemeral software fixtures only.
import assert from 'node:assert/strict';
import { webcrypto } from 'node:crypto';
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
  const body = Buffer.concat([Buffer.from(request.digest, 'hex'), Buffer.from(json)]);
  for (const message of messages) {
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
