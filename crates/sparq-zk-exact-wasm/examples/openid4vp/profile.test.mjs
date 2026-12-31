import test from 'node:test';
import assert from 'node:assert/strict';
import { start, readRequest, directPost, readPresentation } from './profile.mjs';

const uri = 'http://127.0.0.1:8000/answer';
const method = 'urn:sparq:vcq:method:exact-whir:v1';
for (const bound of [false, true]) {
  test('transport round trip with holder binding ' + bound, () => {
    const bytes = Buffer.from(JSON.stringify({
      challenge: 'uABC', domain: 'shop', ...(bound ? { holderBinding: {} } : {}),
      proofMethod: [{ method }], query: 'ASK { ?s ?p "é & +" }',
    }));
    const fields = new URLSearchParams(start(bytes, uri, 'session').toString());
    const [credential] = JSON.parse(fields.get('dcql_query')).credentials;
    assert.equal(credential.require_cryptographic_holder_binding, bound);
    assert.equal(credential.format, 'sparql_answer');
    assert.equal(credential.multiple, false);
    assert.equal(fields.get('response_type'), 'vp_token');
    assert.equal(fields.get('response_mode'), 'direct_post');
    assert.equal(fields.get('response_uri'), uri);
    assert.equal(fields.get('state'), 'session');
    assert.deepEqual(JSON.parse(fields.get('client_metadata')), {
      vp_formats_supported: { sparql_answer: { proofMethods: [method] } },
    });
    assert.equal(fields.get('nonce'), 'uABC');
    assert.equal(fields.get('client_id'), 'shop');
    assert.equal(Object.hasOwn(credential.meta.request, 'challenge'), false);
    assert.equal(Object.hasOwn(credential.meta.request, 'domain'), false);
    assert.deepEqual(readRequest(fields, 'shop', uri), bytes);
    const ap = Buffer.from('{"proof":{"proofValue":"uABC"},"result":{"boolean":true}}');
    const post = new URLSearchParams(directPost(ap, 'session').toString());
    assert.deepEqual(JSON.parse(post.get('vp_token')), { [credential.id]: [JSON.parse(ap)] });
    assert.deepEqual(readPresentation(post, 'session', ap.length), ap);
  });
}
