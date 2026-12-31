// Signs the user in to a Solid identity provider (https://solidproject.org/TR/oidc): OpenID Connect
// with PKCE, and tokens that are tied to a key of this session (DPoP). The provider shows its own
// page, so the app never sees a password. Tokens stay in memory: closing the app ends the session.
//
// Loaded on first use, like the OAuth library.

import * as oauth from "oauth4webapi";

import { withoutAnswer, type PodFetch } from "./pod.js";
import { SessionOver } from "./session.js";

const SCOPES = ["openid", "webid", "offline_access"];

/** Where the provider sends the user back to (redirect.ts). */
export interface Redirect {
  uri: string;
  /** Whether `uri` is on this computer and belongs to an installed app. */
  native: boolean;
  /** Show the provider's page. */
  visit(url: string): void;
  /** The parameters that the provider sent the user back with. */
  answer: Promise<URLSearchParams>;
  close(): void;
}

export interface Session {
  webId: string;
  provider: string;
  /**
   * `fetch` with the user's token, but only for the servers in `trusted`. Everything else is
   * requested as by anyone.
   */
  fetch: PodFetch;
  /** The origins of the pods that the user opened. */
  trusted: Set<string>;
  /** Tell the provider that the session is over. The tokens are gone in any case. */
  end(): Promise<void>;
}

/** For the tests, and for a server on this computer, `http` is fine. */
function options(url: URL, signal: AbortSignal) {
  const local = ["localhost", "127.0.0.1", "[::1]"].includes(url.hostname);
  return { signal, [oauth.allowInsecureRequests]: local };
}

export async function signIn(
  provider: string,
  openRedirect: (state: string) => Promise<Redirect>,
  signal: AbortSignal,
): Promise<Session> {
  const issuer = new URL(provider);
  const requests = options(issuer, signal);
  const state = oauth.generateRandomState();
  const redirect = await openRedirect(state);
  try {
    const server = await discover(issuer, requests);
    const scopes = SCOPES.filter((scope) => server.scopes_supported?.includes(scope) ?? true);
    const { client, authentication } = await register(server, redirect, scopes, requests);
    const verifier = oauth.generateRandomCodeVerifier();
    const nonce = oauth.generateRandomNonce();
    const page = new URL(server.authorization_endpoint!);
    const parameters = {
      client_id: client.client_id,
      redirect_uri: redirect.uri,
      response_type: "code",
      scope: scopes.join(" "),
      code_challenge: await oauth.calculatePKCECodeChallenge(verifier),
      code_challenge_method: "S256",
      state,
      nonce,
      // Without the user's consent there is no token for a longer session.
      ...(scopes.includes("offline_access") ? { prompt: "consent" } : {}),
    };
    for (const [name, value] of Object.entries(parameters)) page.searchParams.set(name, value);
    redirect.visit(page.href);

    const answer = oauth.validateAuthResponse(
      server,
      client,
      await withSignal(redirect.answer, signal),
      state,
    );
    // The key cannot be read, not even by this page.
    const DPoP = oauth.DPoP(client, await oauth.generateKeyPair("ES256"));
    const tokens = await withNonce(async () =>
      oauth.processAuthorizationCodeResponse(
        server,
        client,
        await oauth.authorizationCodeGrantRequest(
          server, client, authentication, answer, redirect.uri, verifier, { ...requests, DPoP },
        ),
        { expectedNonce: nonce, requireIdToken: true },
      ),
    );
    return createSession({ server, client, authentication, DPoP }, tokens);
  } catch (error) {
    throw readable(withoutAnswer(provider, error));
  } finally {
    redirect.close();
  }
}

type Requests = ReturnType<typeof options>;

interface Connection {
  server: oauth.AuthorizationServer;
  client: oauth.Client;
  authentication: oauth.ClientAuth;
  DPoP: oauth.DPoPHandle;
}

async function discover(issuer: URL, requests: Requests): Promise<oauth.AuthorizationServer> {
  if (issuer.protocol !== "https:" && !requests[oauth.allowInsecureRequests]) {
    throw new Error("The identity provider must have an address with https.");
  }
  const response = await oauth.discoveryRequest(issuer, requests);
  let server: oauth.AuthorizationServer;
  try {
    server = await oauth.processDiscoveryResponse(issuer, response);
  } catch (error) {
    requests.signal.throwIfAborted();
    console.warn("no identity provider", error);
    throw new Error(`${issuer.host} does not answer as an identity provider.`);
  }
  if (!server.authorization_endpoint || !server.token_endpoint) {
    throw new Error(`Nobody can sign in at ${issuer.host} with an app.`);
  }
  return server;
}

/** Introduce this app to the provider, which gives it an id for this one session. */
async function register(
  server: oauth.AuthorizationServer,
  redirect: Redirect,
  scopes: string[],
  requests: Requests,
): Promise<{ client: oauth.Client; authentication: oauth.ClientAuth }> {
  if (!server.registration_endpoint) {
    throw new Error("This identity provider lets no app register by itself, so sparq cannot sign you in there.");
  }
  const methods = server.token_endpoint_auth_methods_supported ?? ["client_secret_basic"];
  const method = ["none", "client_secret_basic", "client_secret_post"].find((m) => methods.includes(m));
  const metadata = {
    client_name: "sparq",
    redirect_uris: [redirect.uri],
    grant_types: ["authorization_code", ...(scopes.includes("offline_access") ? ["refresh_token"] : [])],
    response_types: ["code"],
    application_type: redirect.native ? "native" : "web",
    scope: scopes.join(" "),
    ...(method && { token_endpoint_auth_method: method }),
  };
  const registered = await oauth.processDynamicClientRegistrationResponse(
    await oauth.dynamicClientRegistrationRequest(server, metadata, requests),
  );
  // The clocks of the two computers may differ a little.
  const client: oauth.Client = { ...registered, [oauth.clockTolerance]: 60 };
  const secret = typeof registered.client_secret === "string" ? registered.client_secret : null;
  const used = registered.token_endpoint_auth_method ?? method;
  const authentication =
    secret === null || used === "none"
      ? oauth.None()
      : used === "client_secret_post"
        ? oauth.ClientSecretPost(secret)
        : oauth.ClientSecretBasic(secret);
  return { client, authentication };
}

function createSession(connection: Connection, first: oauth.TokenEndpointResponse): Session {
  const { server, client, authentication, DPoP } = connection;
  const claims = oauth.getValidatedIdTokenClaims(first)!;
  const webId = typeof claims.webid === "string" ? claims.webid : claims.sub;
  if (!/^https?:/.test(webId)) throw new Error("The identity provider did not say what your WebID is.");
  if (first.token_type !== "dpop") {
    throw new Error("This identity provider does not issue the tokens that Solid pods need.");
  }

  const received = (response: oauth.TokenEndpointResponse) => ({
    access: response.access_token,
    refresh: response.refresh_token,
    since: Date.now(),
    until: response.expires_in === undefined ? Infinity : Date.now() + response.expires_in * 1000,
  });
  let token = received(first);
  const requests = (url: string, signal: AbortSignal) => ({ ...options(new URL(url), signal), DPoP });

  let renewing: Promise<boolean> | null = null;
  /** Get a new token. False if the provider gives none. */
  const renew = () =>
    (renewing ??= (async () => {
      const { refresh } = token;
      if (!refresh) return false;
      const request = requests(server.issuer, AbortSignal.timeout(30_000));
      const response = await withNonce(async () =>
        oauth.processRefreshTokenResponse(
          server,
          client,
          await oauth.refreshTokenGrantRequest(server, client, authentication, refresh, request),
        ),
      );
      token = received(response);
      token.refresh ??= refresh;
      return true;
    })()
      .catch((error: unknown) => {
        console.warn("could not renew the session", error);
        return false;
      })
      .finally(() => (renewing = null)));

  const send = (url: URL, init: RequestInit): Promise<Response> =>
    withNonce(() =>
      oauth.protectedResourceRequest(token.access, init.method ?? "GET", url, new Headers(init.headers), null, {
        ...requests(url.href, init.signal ?? new AbortController().signal),
      }),
    ).catch((error: unknown) => {
      // The library throws for an answer that asks for (other) credentials. It is an answer.
      if (error instanceof oauth.WWWAuthenticateChallengeError) return error.response;
      throw error;
    });

  const trusted = new Set<string>();
  const request: PodFetch = async (address, init = {}) => {
    const url = new URL(address);
    if (!trusted.has(url.origin)) return fetch(address, init);
    if (Date.now() >= token.until && !(await renew())) throw new SessionOver();
    const { since } = token;
    const response = await send(url, init);
    // Servers also answer 401 to a token that they no longer take. Not worth a try for a new one.
    if (response.status !== 401 || Date.now() - since < 60_000 || !(await renew())) return response;
    await response.body?.cancel();
    return send(url, init);
  };

  return {
    webId,
    provider: server.issuer,
    trusted,
    async fetch(address, init) {
      const response = await request(address, init);
      const moved = response.type === "opaqueredirect" || [301, 302, 303, 307, 308].includes(response.status);
      if (!moved) return response;
      // A proof holds for one address only, so the new one needs its own.
      const { url } = await fetch(address, { method: "HEAD", signal: init?.signal });
      return url === address ? response : request(url, init);
    },
    async end() {
      const { refresh } = token;
      if (!refresh || !server.revocation_endpoint) return;
      const request = requests(server.issuer, AbortSignal.timeout(10_000));
      await oauth.processRevocationResponse(
        await oauth.revocationRequest(server, client, authentication, refresh, request),
      );
    },
  };
}

/** Do `work`, once more if the server first wants a proof with a number that it chose. */
async function withNonce<T>(work: () => Promise<T>): Promise<T> {
  try {
    return await work();
  } catch (error) {
    if (!oauth.isDPoPNonceError(error)) throw error;
    return work();
  }
}

function withSignal<T>(promise: Promise<T>, signal: AbortSignal): Promise<T> {
  return new Promise((resolve, reject) => {
    if (signal.aborted) return reject(signal.reason);
    signal.addEventListener("abort", () => reject(signal.reason), { once: true });
    promise.then(resolve, reject);
  });
}

/** What the library reports, in words for the user. */
function readable(error: unknown): unknown {
  if (error instanceof oauth.AuthorizationResponseError || error instanceof oauth.ResponseBodyError) {
    if (error.error === "access_denied") return new Error("You were not signed in: access was denied.");
    return new Error(`The identity provider refused the sign-in: ${error.error_description ?? error.error}`);
  }
  if (error instanceof oauth.OperationProcessingError || error instanceof oauth.UnsupportedOperationError) {
    return new Error(`The answer of the identity provider is not as it should be: ${error.message}`);
  }
  return error;
}
