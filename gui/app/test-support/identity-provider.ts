// A Solid identity provider and a pod that takes its tokens, as an HTTP server for tests, also those
// in gui/e2e-playwright. Strict: every request has to carry what the specifications ask for (PKCE,
// DPoP proofs with the server's nonce, tokens tied to the key), otherwise the answer is an error.

import { createHash, createPublicKey, generateKeyPairSync, randomUUID, sign, verify } from "node:crypto";
import { createServer, type IncomingMessage, type ServerResponse } from "node:http";
import type { AddressInfo } from "node:net";

import { podServer, type Resource } from "./pod.js";

const encode = (value: unknown) => Buffer.from(JSON.stringify(value)).toString("base64url");
const decode = (part: string) => JSON.parse(Buffer.from(part, "base64url").toString());
const sha256 = (text: string) => createHash("sha256").update(text).digest("base64url");

export interface ProviderOptions {
  metadata?: Record<string, unknown>;
  /** The answer to the registration of the app. */
  registration?: Record<string, unknown>;
  claims?: Record<string, unknown>;
  tokens?: Record<string, unknown>;
  /** The pod, by path. Only what is public can be read without a token. */
  resources?: Record<string, Resource & { public?: boolean }>;
}

const CORS = {
  "access-control-allow-origin": "*",
  "access-control-allow-headers": "accept, authorization, content-type, dpop",
  "access-control-expose-headers": "dpop-nonce, link, location, www-authenticate",
};

export async function identityProvider(options: ProviderOptions = {}) {
  const key = generateKeyPairSync("ec", { namedCurve: "P-256" }).privateKey;
  const log: string[] = [];
  const problems: string[] = [];
  const registered: Record<string, unknown>[] = [];
  /** What the user agreed to, by code. */
  const codes = new Map<string, URLSearchParams>();
  /** The key that each token is tied to. */
  const access = new Map<string, string>();
  const refresh = new Map<string, string>();
  const nonce = randomUUID();
  const proofs = new Set<string>();
  const state = { refuseRefresh: false, replaceRefresh: true };
  const resources = options.resources ?? {};
  const tokenClaims = options.claims ?? {};
  const tokens = options.tokens ?? {};

  /** Check the proof of a request. Returns the thumbprint of its key, or null after an answer. */
  function proven(request: IncomingMessage, response: ServerResponse, url: string, token?: string) {
    const [header, payload, signature] = String(request.headers.dpop).split(".");
    const { jwk, typ, alg } = decode(header) as { jwk: JsonWebKey; typ: string; alg: string };
    const claims = decode(payload);
    const valid = verify(
      "sha256",
      Buffer.from(`${header}.${payload}`),
      { key: createPublicKey({ key: jwk, format: "jwk" }), dsaEncoding: "ieee-p1363" },
      Buffer.from(signature, "base64url"),
    );
    const wrong = Object.entries({
      type: typ === "dpop+jwt" && alg === "ES256" && !("d" in jwk),
      signature: valid,
      method: claims.htm === request.method,
      address: claims.htu === url.replace(/[?#].*/, ""),
      token: claims.ath === (token && sha256(token)),
      time: Math.abs(claims.iat - Date.now() / 1000) < 60,
      reuse: !proofs.has(claims.jti),
    }).flatMap(([name, right]) => (right ? [] : [name]));
    proofs.add(claims.jti);
    if (wrong.length > 0) problems.push(`${request.method} ${url}: proof with wrong ${wrong.join(", ")}`);
    if (claims.nonce !== nonce) {
      response.writeHead(token ? 401 : 400, {
        "dpop-nonce": nonce,
        "content-type": "application/json",
        ...(token && { "www-authenticate": `DPoP error="use_dpop_nonce", algs="ES256"` }),
      });
      response.end(`{"error":"use_dpop_nonce"}`);
      return null;
    }
    return sha256(JSON.stringify({ crv: jwk.crv, kty: jwk.kty, x: jwk.x, y: jwk.y }));
  }

  const server = createServer(async (request, response) => {
    const { origin } = provider;
    const url = new URL(request.url!, origin);
    const chunks: Buffer[] = [];
    for await (const chunk of request) chunks.push(chunk);
    const body = Buffer.concat(chunks).toString();
    for (const [name, value] of Object.entries(CORS)) response.setHeader(name, value);
    if (request.method === "OPTIONS") return response.end();
    log.push(`${request.method} ${url.pathname}`);
    const json = (status: number, value: unknown) => {
      response.writeHead(status, { "content-type": "application/json", "cache-control": "no-store" });
      response.end(JSON.stringify(value));
    };
    try {
      switch (url.pathname) {
        case "/.well-known/openid-configuration":
          return json(200, {
            issuer: `${origin}/`,
            authorization_endpoint: `${origin}/authorize?theme=solid`,
            token_endpoint: `${origin}/token`,
            registration_endpoint: `${origin}/register`,
            revocation_endpoint: `${origin}/revoke`,
            jwks_uri: `${origin}/keys`,
            response_types_supported: ["code"],
            scopes_supported: ["openid", "webid", "offline_access"],
            token_endpoint_auth_methods_supported: ["client_secret_basic", "none"],
            id_token_signing_alg_values_supported: ["ES256"],
            dpop_signing_alg_values_supported: ["ES256"],
            ...options.metadata,
          });
        case "/register": {
          const metadata = JSON.parse(body);
          registered.push(metadata);
          return json(201, { ...metadata, client_id: "app-1", ...options.registration });
        }
        case "/token": {
          const holder = proven(request, response, url.href);
          if (!holder) return;
          const form = new URLSearchParams(body);
          const secret = options.registration?.client_secret;
          const method = registered.at(-1)?.token_endpoint_auth_method;
          const sent = {
            none: undefined,
            client_secret_post: form.get("client_secret"),
            client_secret_basic: request.headers.authorization && atob(request.headers.authorization.slice(6)).split(":")[1],
          }[method as "none"];
          if (sent !== secret) problems.push(`the app proved who it is in another way than ${method}`);
          if (form.get("grant_type") === "refresh_token") {
            const token = form.get("refresh_token")!;
            if (state.refuseRefresh || refresh.get(token) !== holder) return json(400, { error: "invalid_grant" });
            if (state.replaceRefresh) refresh.delete(token);
          } else {
            const asked = codes.get(form.get("code")!);
            codes.delete(form.get("code")!);
            if (
              !asked ||
              asked.get("redirect_uri") !== form.get("redirect_uri") ||
              asked.get("code_challenge") !== sha256(form.get("code_verifier") ?? "") ||
              asked.get("code_challenge_method") !== "S256"
            ) {
              return json(400, { error: "invalid_grant", error_description: "The code is not yours" });
            }
            provider.nonce = asked.get("nonce")!;
          }
          const now = Math.floor(Date.now() / 1000);
          const claims = {
            iss: `${origin}/`, sub: "alice", aud: "app-1", iat: now, exp: now + 60, nonce: provider.nonce,
            webid: `${origin}/alice#me`, ...tokenClaims,
          };
          const signed = `${encode({ alg: "ES256" })}.${encode(claims)}`;
          const signature = sign("sha256", Buffer.from(signed), { key, dsaEncoding: "ieee-p1363" });
          const granted: Record<string, unknown> = {
            access_token: randomUUID(), token_type: "DPoP", expires_in: 300,
            ...(state.replaceRefresh && { refresh_token: randomUUID() }),
            ...(form.has("code") && { id_token: `${signed}.${signature.toString("base64url")}` }),
            ...tokens,
          };
          access.set(String(granted.access_token), holder);
          refresh.set(String(granted.refresh_token), holder);
          return json(200, granted);
        }
        case "/revoke":
          refresh.delete(new URLSearchParams(body).get("token")!);
          return json(200, {});
        case "/authorize": {
          const back = `${url.searchParams.get("redirect_uri")}?${provider.agree(url.href)}`;
          response.writeHead(200, { "content-type": "text/html" });
          return response.end(`<title>Sign in</title><a href="${back.replaceAll("&", "&amp;")}">Agree</a>`);
        }
        default: {
          const resource = resources[url.pathname];
          if (!resource) {
            response.writeHead(404);
            return response.end();
          }
          const [scheme, token] = (request.headers.authorization ?? "").split(" ");
          if (!resource.public) {
            if (scheme !== "DPoP") {
              response.writeHead(401, { "www-authenticate": "DPoP" });
              return response.end();
            }
            const holder = proven(request, response, url.href, token);
            if (!holder) return;
            if (access.get(token) !== holder) {
              response.writeHead(401, { "www-authenticate": `DPoP error="invalid_token"` });
              return response.end();
            }
          }
          if (resource.moved) {
            response.writeHead(302, { location: resource.moved });
            return response.end();
          }
          const complete = Object.entries(resources).map(([path, value]) => [origin + path, value]);
          const answer = await podServer(Object.fromEntries(complete)).fetch(url);
          response.writeHead(answer.status, Object.fromEntries(answer.headers));
          return response.end(request.method === "HEAD" ? "" : await answer.text());
        }
      }
    } catch (error) {
      problems.push(String(error));
      json(500, { error: String(error) });
    }
  });
  await new Promise<void>((resolve) => server.listen(0, "localhost", resolve));

  const provider = {
    origin: `http://localhost:${(server.address() as AddressInfo).port}`,
    nonce: "",
    log,
    problems,
    registered,
    resources,
    claims: tokenClaims,
    tokens,
    state,
    /** The user signs in and agrees. Returns what the provider sends them back with. */
    agree(page: string): URLSearchParams {
      const asked = new URL(page).searchParams;
      const code = randomUUID();
      codes.set(code, asked);
      return new URLSearchParams({ code, state: asked.get("state")!, iss: `${provider.origin}/` });
    },
    /** Take back every access token, as after a restart of the server. */
    forget: () => access.clear(),
    close: () => new Promise((resolve) => { server.close(resolve); server.closeAllConnections(); }),
  };
  return provider;
}
