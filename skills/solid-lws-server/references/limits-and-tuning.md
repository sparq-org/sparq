# Limits, timeouts and caches

Environment variables of the native `sparq-lws-core` server that bound its load or tune its
speed. They are read once at startup, and the startup log prints most of the values in use. A
number that does not parse gives the default, never "no limit". Both protocols use these
variables, except where a table says "Solid only".

Two points decide what protects a deployment. The limits on connections hold only when the server
terminates TLS itself. Behind a proxy, the rate limit per client does nothing until the proxy is
declared.

## Limits on requests

These apply with and without in-process TLS. `/livez` and `/readyz` are exempt from the limits on
concurrency and rate.

| Variable | Default | Effect |
|---|---|---|
| `SOLID_SERVER_MAX_CONCURRENCY` | `10000` | Requests handled at once. More get `503` with `Retry-After`. `0` gives the default. |
| `SOLID_SERVER_REQUEST_TIMEOUT_SECS` | `30` | A request that runs longer gets `504`. `0` turns the limit off. |
| `SOLID_SERVER_MAX_BODY_BYTES` | `2097152` | Largest request body in bytes. A larger one gets `413`. `0` gives the default, and there is no "unlimited". Bodies are held in memory, so the server can need this many bytes for each concurrent request. In LWS mode a few service routes, such as access requests, have smaller limits of their own. |
| `SOLID_SERVER_RATE_LIMIT_PER_IP` | `500` | Requests per second and client address, over a longer time. More get `429` with `Retry-After`, before any signature is checked. `off` or `disabled` removes the limiter. `0` gives the default. |
| `SOLID_SERVER_RATE_LIMIT_BURST` | `2000` | Requests that one address can make at once before the rate applies. |
| `SOLID_SERVER_TRUSTED_PROXY` | `0` | Number of proxies in front of the server. The client address is then that entry of `X-Forwarded-For`, counted from the right. `0` ignores the header, because a client can write anything into it. |
| `SOLID_SERVER_RATE_LIMIT_EXEMPT_INTERNAL` | on | No rate limit for loopback, private, link-local and unique-local addresses. `0`, `false`, `no` or `off` applies the limit to them. |
| `SOLID_SERVER_RATE_LIMIT_EXEMPT_LOOPBACK` | on | The same for loopback alone. It matters only when the setting above is off. |

**Behind a reverse proxy**, every request arrives from the proxy's address. That address is
usually internal and so exempt, which means that no client is rate limited. Set
`SOLID_SERVER_TRUSTED_PROXY` to the number of proxies, usually `1`. The limiter then sees the
address of the client. Each proxy must append the address it received the connection from to
`X-Forwarded-For`. Do not set the variable when clients can reach the server without the proxy:
they could then choose their own address.

## Limits on connections

These apply only when the server terminates TLS itself (`SOLID_SERVER_TLS_CERT` and
`SOLID_SERVER_TLS_KEY`). A server on plain HTTP does not apply them and says so at startup. Set
the equivalent limits in the proxy that terminates TLS.

| Variable | Default | Effect |
|---|---|---|
| `SOLID_SERVER_MAX_CONNECTIONS` | `10000` | Open connections. `0` gives the default. |
| `SOLID_SERVER_MAX_CONNECTIONS_PER_IP` | `512` | Open connections from one address. `0`, `off` or `disabled` removes this limit. It uses the address of the connection, not `X-Forwarded-For`. |
| `SOLID_SERVER_CONN_EXEMPT_INTERNAL` | on | No limit per address for internal addresses, as for the rate limit. `0`, `false`, `no` or `off` applies it to them. |
| `SOLID_SERVER_HANDSHAKE_TIMEOUT_SECS` | `10` | Time for the TLS handshake. `0` turns it off. |
| `SOLID_SERVER_HEADER_READ_TIMEOUT_SECS` | `15` | Time in which a client must send all request headers. `0` turns it off. |
| `SOLID_SERVER_KEEP_ALIVE_TIMEOUT_SECS` | `60` | Interval of the HTTP/2 pings, and the time to answer one. A connection whose peer is gone closes. `0` turns the pings off. |
| `SOLID_SERVER_IDLE_TIMEOUT_SECS` | `0` (off) | Closes a connection on which nothing was read or written for this long, except while a request is running. It would also close a quiet WebSocket, so leave it off when clients subscribe to notifications on this listener. |
| `SOLID_SERVER_MAX_REQUESTS_PER_CONN` | `0` (off) | Closes an HTTP/1.1 connection after this many requests. |
| `SOLID_SERVER_H2_MAX_CONCURRENT_STREAMS` | `256` | Open HTTP/2 streams per connection. `0` gives the default. |
| `SOLID_SERVER_H2_MAX_PENDING_RESET_STREAMS` | unset | Number of reset HTTP/2 streams that may wait before the server closes the connection. Unset or `0` keeps the limit of the HTTP library. |

## TLS and proof of possession

| Variable | Default | Effect |
|---|---|---|
| `SOLID_SERVER_TLS_SESSION_CACHE_SIZE` | `10240` | TLS sessions kept so that a returning client can skip the full handshake. `0` turns resumption off. Values above `1048576` count as `1048576`, because the memory is reserved at startup. |
| `SOLID_SERVER_TLS_STATELESS_TICKETS` | off | `1`, `true`, `yes` or `on` keeps the session in an encrypted ticket at the client instead. The key belongs to one process, so another instance needs a full handshake. |
| `SOLID_SERVER_MTLS_BOUND_TOKENS` | off | Solid only. `1`, `true`, `yes` or `on` asks TLS clients for a certificate, without requiring one, and checks access tokens that are bound to a certificate (RFC 8705). Needs in-process TLS. |
| `SOLID_SERVER_DPOP_SK` | off | Solid only. `1` or `true` offers session keys that replace the DPoP proof of each request with a cheaper check. The endpoint is `/.pop/session`. Plain DPoP keeps working. |
| `SOLID_SERVER_JWKS_CACHE_TTL_SECS` | `300` | Solid only. Seconds for which the signing keys of the token issuer are reused. Entries of the token cache and of the access control cache below live no longer than this either. A lower value reacts sooner to a withdrawn key and asks the issuer more often. |

None of these settings turns on TLS early data (0-RTT), which could be replayed.

## Caches

A cache never changes who may read what. `0` turns a cache off.

| Variable | Default | Effect |
|---|---|---|
| `SOLID_SERVER_TOKEN_CACHE_CAPACITY` | `4096` | Solid only. Access tokens whose signature is already verified. The DPoP proof is still checked on every request. |
| `SOLID_SERVER_ACL_CACHE_CAPACITY` | `4096` | Solid only. Parsed access control documents. A changed document is read again. |
| `SOLID_SERVER_BODY_CACHE_BYTES` | `268435456` | Memory in bytes for resource bodies. |
| `SOLID_SERVER_BODY_CACHE_MAX_ENTRY_BYTES` | an eighth of the cache | Largest body that is kept. Larger ones are read from storage each time. |

## Only for benchmarks

Do not set these in production.

- `SOLID_SERVER_REPLAY_MAX_ENTRIES` raises the number of DPoP proof identifiers that one instance
  remembers. Values up to the default of `100000` are ignored. A full store refuses further
  proofs, which is the safe answer. To serve more traffic, share the store with
  `SOLID_SERVER_REPLAY_REDIS_URL`.
- `SOLID_SERVER_SEED_BENCH_OWNER` sets the owner WebID of the pod that `SOLID_SERVER_SEED_BENCH`
  creates.
