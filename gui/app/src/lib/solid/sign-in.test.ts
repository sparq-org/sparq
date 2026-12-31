import { test, type TestContext } from "node:test";
import assert from "node:assert/strict";

import { identityProvider, type ProviderOptions } from "../../../test-support/identity-provider.js";
import { podFetch, podState, setPodState } from "./session.js";
import { signIn, type Redirect } from "./sign-in.js";

type Provider = Awaited<ReturnType<typeof identityProvider>>;

const POD: ProviderOptions["resources"] = {
  "/private/x": { body: `<> <https://v.example/for> "alice" .` },
  "/forbidden": { status: 403 },
  "/moved": { moved: "/private/x", public: true },
};

async function start(t: TestContext, options?: ProviderOptions): Promise<Provider> {
  const provider = await identityProvider({ resources: POD, ...options });
  t.after(() => provider.close());
  return provider;
}

/** A window for the provider's page, with a user who does `act` there. */
function window(act: (page: string) => URLSearchParams, uri = "https://sparq.example/signed-in.htm") {
  const pages: string[] = [];
  let closed = 0;
  const open = async (): Promise<Redirect> => {
    let done: (answer: URLSearchParams) => void;
    return {
      uri,
      native: false,
      visit(page) {
        pages.push(page);
        done(act(page));
      },
      answer: new Promise((resolve) => (done = resolve)),
      close: () => void closed++,
    };
  };
  return { open, pages, closed: () => closed };
}

const never = new AbortController().signal;
const enter = (provider: Provider, open = window(provider.agree).open) =>
  signIn(provider.origin, open, never);

async function status(response: Promise<Response>): Promise<number> {
  const { status, body } = await response;
  await body?.cancel();
  return status;
}

test("signs in, and reads what only the user may read", async (t) => {
  const provider = await start(t);
  const { open, pages, closed } = window(provider.agree);
  const session = await signIn(provider.origin, open, never);
  assert.equal(session.webId, `${provider.origin}/alice#me`);
  assert.equal(session.provider, `${provider.origin}/`);
  assert.equal(closed(), 1);

  const asked = new URL(pages[0]);
  assert.equal(asked.pathname, "/authorize");
  assert.equal(asked.searchParams.get("theme"), "solid", "what the provider put into its address stays");
  assert.equal(asked.searchParams.get("scope"), "openid webid offline_access");
  assert.equal(asked.searchParams.get("prompt"), "consent");
  assert.equal(provider.registered.length, 1);
  assert.deepEqual(
    { ...provider.registered[0] },
    {
      client_name: "sparq",
      redirect_uris: ["https://sparq.example/signed-in.htm"],
      grant_types: ["authorization_code", "refresh_token"],
      response_types: ["code"],
      application_type: "web",
      scope: "openid webid offline_access",
      token_endpoint_auth_method: "none",
    },
  );

  const secret = `${provider.origin}/private/x`;
  assert.equal(await status(session.fetch(secret)), 401, "no token for a server that nobody named");
  session.trusted.add(provider.origin);
  const response = await session.fetch(secret, { headers: { accept: "text/turtle" } });
  assert.match(await response.text(), /"alice"/);
  assert.equal(await status(session.fetch(`${provider.origin}/forbidden`)), 403);
  assert.deepEqual(provider.problems, []);
});

test("follows a redirect with a proof for the new address", async (t) => {
  const provider = await start(t);
  const session = await enter(provider);
  session.trusted.add(provider.origin);
  const response = await session.fetch(`${provider.origin}/moved`);
  assert.equal(response.status, 200);
  assert.equal(response.url, `${provider.origin}/private/x`);
  assert.deepEqual(provider.problems, []);
});

test("a token that runs out is replaced, once for all requests that need it", async (t) => {
  const provider = await start(t);
  const session = await enter(provider);
  session.trusted.add(provider.origin);
  const read = () => status(session.fetch(`${provider.origin}/private/x`));
  t.mock.method(Date, "now", ((now) => () => now + 301_000)(Date.now()));
  // The proofs carry the time of the app's clock, which is wrong now.
  provider.problems.length = 0;
  assert.deepEqual(await Promise.all([read(), read(), read()]), [200, 200, 200]);
  const renewals = provider.log.filter((line) => line === "POST /token").length;
  assert.ok(renewals <= 4, `${renewals} requests for tokens: two at sign-in, at most two now`);
});

test("a token that the server forgot is replaced", async (t) => {
  const provider = await start(t);
  const session = await enter(provider);
  session.trusted.add(provider.origin);
  provider.forget();
  const read = () => status(session.fetch(`${provider.origin}/private/x`));
  assert.equal(await read(), 401, "a fresh token that is refused is not worth another");
  t.mock.method(Date, "now", ((now) => () => now + 61_000)(Date.now()));
  assert.equal(await read(), 200);
});

test("a refresh token that the provider does not replace is used again", async (t) => {
  const provider = await start(t, { tokens: { refresh_token: "for good" } });
  const session = await enter(provider);
  session.trusted.add(provider.origin);
  delete provider.tokens.refresh_token;
  provider.state.replaceRefresh = false;
  const { now } = Date;
  for (const minutes of [6, 12]) {
    t.mock.method(Date, "now", () => now() + minutes * 60_000);
    assert.equal(await status(session.fetch(`${provider.origin}/private/x`)), 200, `after ${minutes} minutes`);
  }
});

test("a session that the provider ended signs the user out", async (t) => {
  const provider = await start(t);
  const session = await enter(provider);
  session.trusted.add(provider.origin);
  setPodState({ session });
  t.after(() => setPodState({ session: null }));
  assert.equal(await status(podFetch(`${provider.origin}/private/x`)), 200);
  provider.state.refuseRefresh = true;
  t.mock.method(Date, "now", ((now) => () => now + 301_000)(Date.now()));
  await assert.rejects(podFetch(`${provider.origin}/private/x`), /session is over/);
  assert.equal(podState().session, null);
  assert.equal(await status(podFetch(`${provider.origin}/private/x`)), 401, "as anyone");
});

test("signing out makes the session's tokens useless", async (t) => {
  const provider = await start(t);
  const session = await enter(provider);
  session.trusted.add(provider.origin);
  await session.end();
  assert.ok(provider.log.includes("POST /revoke"));
  t.mock.method(Date, "now", ((now) => () => now + 301_000)(Date.now()));
  await assert.rejects(session.fetch(`${provider.origin}/private/x`), /session is over/);
});

test("providers differ in how the app proves who it is, and in what they offer", async (t) => {
  for (const method of ["client_secret_basic", "client_secret_post"]) {
    const provider = await start(t, {
      metadata: { token_endpoint_auth_methods_supported: [method], scopes_supported: ["openid", "webid"] },
      registration: { client_secret: "hush", client_secret_expires_at: 0 },
    });
    const { open, pages } = window(provider.agree);
    await signIn(provider.origin, open, never);
    assert.deepEqual(provider.problems, []);
    assert.equal(provider.registered[0].token_endpoint_auth_method, method);
    assert.deepEqual(provider.registered[0].grant_types, ["authorization_code"]);
    assert.equal(new URL(pages[0]).searchParams.get("prompt"), null);
  }
});

test("a WebID can be the subject of the token", async (t) => {
  const me = "https://alice.example/#me";
  const provider = await start(t, { claims: { sub: me, webid: undefined } });
  assert.equal((await enter(provider)).webId, me);
});

test("what goes wrong has a reason, and closes the window", async (t) => {
  const cases: [ProviderOptions, RegExp, ((answer: URLSearchParams) => void)?][] = [
    [{ metadata: { issuer: "https://other.example/" } }, /does not answer as an identity provider/],
    [{ metadata: { registration_endpoint: undefined } }, /lets no app register/],
    [{ metadata: { authorization_endpoint: undefined } }, /Nobody can sign in/],
    [{ claims: { webid: undefined } }, /did not say what your WebID is/],
    [{ claims: { nonce: "other" } }, /not as it should be/],
    [{ claims: { aud: "another app" } }, /not as it should be/],
    [{ tokens: { token_type: "Bearer" } }, /not issue the tokens/],
    [{}, /access was denied/, (answer) => { answer.delete("code"); answer.set("error", "access_denied"); }],
    [{}, /server_error|broken/, (answer) => { answer.delete("code"); answer.set("error", "server_error"); }],
    [{}, /not as it should be/, (answer) => answer.set("state", "of another sign-in")],
    [{}, /The code is not yours/, (answer) => answer.set("code", "guessed")],
  ];
  for (const [options, message, change] of cases) {
    const provider = await start(t, options);
    const { open, closed } = window((page) => {
      const answer = provider.agree(page);
      change?.(answer);
      return answer;
    });
    await assert.rejects(signIn(provider.origin, open, never), message);
    assert.equal(closed(), 1, String(message));
  }
  const nobody = window(() => new URLSearchParams());
  await assert.rejects(signIn("http://localhost:9/", nobody.open, never), /No answer from localhost:9\. .*CORS/);
  await assert.rejects(signIn("http://id.example/", nobody.open, never), /https/);
  assert.equal(nobody.closed(), 2);
  assert.deepEqual(nobody.pages, []);
});

test("cancelling ends the wait for the user", async (t) => {
  const provider = await start(t);
  const stop = new AbortController();
  let closed = false;
  const open = async (): Promise<Redirect> => ({
    uri: "https://sparq.example/signed-in.htm",
    native: false,
    visit: () => void setTimeout(() => stop.abort(new Error("cancelled")), 20),
    answer: new Promise(() => {}),
    close: () => void (closed = true),
  });
  await assert.rejects(signIn(provider.origin, open, stop.signal), /cancelled/);
  assert.ok(closed);
  assert.ok(!provider.log.includes("POST /token"));
});
