# Access Control Policy on the Solid surface

By default the Solid surface decides requests by Web Access Control (`.acl`). A server built with
the default-off `acp` feature can decide by [Access Control Policy](https://solidproject.org/TR/acp)
(`.acr`) instead:

```sh
SOLID_SERVER_ACCESS_CONTROL=acp cargo run -p sparq-lws-core --features acp
```

`SOLID_SERVER_ACCESS_CONTROL` takes `wac` (the default) or `acp`. Any other value stops the boot, and
so does `acp` in a build without the feature or together with `SOLID_SERVER_PROTOCOL=lws`, whose
surface has access control of its own. One server runs one system: no path falls back to the other.
Embedders call `LdpState::set_access_control(AccessControl::from_setting("acp", capacity, ttl_secs)?)`.

## Grant access

The access control resource (ACR) of `…/r` is `…/r.acr`, and of a container `…/c/` it is `…/c/.acr`.
Write it with `PUT` or `PATCH`, holding Control on the resource:

```turtle
@prefix acp: <http://www.w3.org/ns/solid/acp#>.
@prefix acl: <http://www.w3.org/ns/auth/acl#>.

<> acp:resource </alice/notes/>;
   acp:accessControl <#here>;          # the container itself
   acp:memberAccessControl <#below>.   # everything in it, at any depth

<#here> acp:apply <#readers>.
<#below> acp:apply <#readers>.
<#readers> acp:allow acl:Read; acp:anyOf <#team>.
<#team> acp:agent <https://bob.example/#me>, <https://carol.example/#me>.
```

- **Policies add up.** The resource's own `acp:accessControl` and the `acp:memberAccessControl` of
  every container above it apply together. An own ACR does not replace what is inherited, as an
  `.acl` would, and an `acp:deny` in any of them beats every `acp:allow`.
- A matcher may name `acp:agent` (a WebID, `acp:PublicAgent`, `acp:AuthenticatedAgent`),
  `acp:client` (a client identifier, `acp:PublicClient`) and `acp:issuer` (an issuer,
  `acp:PublicIssuer`). Client and issuer are those of the verified access token.
- A policy or matcher may live in another `.acr` of the same storage; up to 16 such documents are
  read for one decision.
- Whoever holds `acl:Write` may also append, unless a policy denies them `acl:Append`.
- A new storage grants nothing to anyone until an ACR is stored in it. The conformance seed writes
  one for each test user; the bench and demo seeds need `wac`.

`WAC-Allow`, the `401`/`403` rules, `/sparql`, notifications, collaboration and version history all
follow the ACRs. The trash is open to whoever holds Control over the storage root only. Under WAC a
deleter sees their own entries too; here they do not, because an entry does not record the client
and issuer that were used. An ODRL policy attached to the server (`odrl-authz`) can take Read away
but not add it: nothing overrides an `acp:deny`.

Every successful response about a resource names its ACR (`Link: <…>; rel="acl"`). A response about
an ACR also carries `rel="type"` `acp:AccessControlResource`, and `OPTIONS` on one lists the modes
and matcher attributes it may use (`rel` `acp:grant` and `acp:attribute`).

## What grants nothing

An ACR that this server cannot evaluate withholds the resource it governs and everything below: a
deny it may have held is never dropped. That is an ACR that is not RDF, names a policy or matcher
in a document that is missing, on another origin or not an ACR, or uses a matcher attribute or a
special value this server does not know. Annotations such as `dcterms:title` are ignored. A `PUT`
or `PATCH` that would store such a document is refused with `422` (`400` when its syntax is wrong).
Deleting an ACR that others take policies from withholds those.

- `acp:vc` matches nobody: requests carry no credentials to this server.
- `acp:CreatorAgent` and `acp:OwnerAgent` are not resolved: an allow that needs one does not apply,
  and a deny that names one does.
- When the store cannot say what the ACRs are, the answer is `503` with `Retry-After`, never a
  denial or a grant.

`.acr` and `.acl` documents both need Control to read, write or delete, and a `POST` whose `Slug`
names one is refused. Whether a document an ACR refers to exists as an ACR of this storage shows in
the answer (`422` if not) to whoever may write some ACR there.

## Change systems

Nothing is converted. Write the `.acr`s before switching a storage that has `.acl`s. Look first for
resources that already have names ending in `.acr`: they become ACRs with the switch. Under WAC,
creating or overwriting one needs Control, but reading and deleting it does not, and one stored by
an earlier version may have needed no Control at all.

`SOLID_SERVER_ACL_CACHE_CAPACITY` also bounds the evaluated ACRs kept in memory, in number and, in
proportion, in total size. Each is used only while the store reports the same version of every
document behind it. ACRs that changed are evaluated during the request that needs them, within the
engine's time limit; for a write that is while other writes wait.
