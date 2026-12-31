# sparq-policy-wasm

[`sparq-policy`](../sparq-policy/README.md) in the browser: parse an **ODRL** policy, build an
access request and get the fail-closed decision, in the tab.

It is a separate bundle from the lean [`sparq-wasm`](../sparq-wasm/README.md) triplestore, which
carries no policy code. The npm package `@sparq-org/sparq`, the site's usage control demo and the
workbench Policies tool load it on demand.

> **For applications, use `openOdrlPolicy` of [`@sparq-org/sparq`](../../js/README.md).** It wraps
> the classes below, checks the request and frees the memory. This crate is not on crates.io
> (`publish = false`); `npm run build:policy-wasm` in `js/` builds it for all three.

## 🚀 Quickstart

```sh
wasm-pack build crates/sparq-policy-wasm --target web --release
```

```js
import init, { Policy, Request } from "./sparq_policy_wasm.js";
await init();

const odrl = "http://www.w3.org/ns/odrl/2/";
const policy = new Policy(`
  @prefix odrl: <http://www.w3.org/ns/odrl/2/> .
  <urn:policy> a odrl:Set ; odrl:permission <urn:may-read> .
  <urn:may-read> odrl:action odrl:read ; odrl:target <urn:asset/x> ;
    odrl:constraint [ odrl:leftOperand odrl:purpose ; odrl:operator odrl:eq ;
                      odrl:rightOperand <urn:purpose/research> ] .`, "turtle");

const request = new Request(odrl + "read");
request.on("urn:asset/x");
request.with(odrl + "purpose", "iri", "urn:purpose/research");

const { allow, matchedRules, unmetConstraints } = policy.evaluate(request);
// true, ["urn:may-read"], []
```

## ✨ Features

- **`new Policy(rdf, format)`** throws when the RDF does not parse or `sparq-policy` refuses the
  policy. `format` is `"turtle"`, `"ntriples"`, `"nquads"` or `"trig"`.
- **`new Request(action)`** takes full IRIs, and so do its setters: `on(target)`, `by(party)`,
  `with(leftOperand, kind, value)`, `discharge(dutyAction)`, `partyMembership(party, collection)`,
  `noPartyMembership()`, `assetMembership(asset, collection)` and `subsumption(narrower, broader)`
  for purposes and regions. `kind` is `"iri"`, `"string"`, `"number"` or `"dateTime"`. IRIs and strings compare by
  their text; the other two only match a right operand of their own kind.
- **`policy.evaluate(request)`** gives a `Decision` with `allow`, `matchedRules` and
  `unmetConstraints`. It adds the asset memberships that the document states.
- **`policy.audit(request)`** gives JSON: whether a prohibition applies, and per rule the state of
  its purpose, recipient, time and region constraints and of its duties.
- **`policy.partyCollections`** lists the party collections that a rule names. State every one that
  the party is in, or `noPartyMembership()`. If a request does neither, membership is unknown:
  a prohibition on the collection applies, and a permission for it does not.
  **`policy.patternAssets`** is true if a rule is about part of a graph, which `evaluate` ignores
  in its answer about the whole graph. `openOdrlPolicy` checks both.
- **`policy.iri`** is the subject IRI if known. Parse `policy.rules()` and
  `policy.detectConflicts()` with `JSON.parse`. Each conflict names the permission and
  prohibition by rule id, the action, target and `certain` or `possible` overlap.
- **`policy.conflictAdmissibility()`** returns the refusal reason or `undefined`.
  **`policy.contains(other)`** returns `contains`, `notContained` or `unknown`.
- **`wrapForView(query)`** applies the Solid default-graph rewrite. The caller must
  first restrict the dataset to graphs granted to that requester. This is a preview.

The bundle accepts up to 256 KiB of policy, 64 bytes for the format name, 96 rules,
4096 bytes per rule id, action or target, and 64 KiB for the query rewrite.

Usage counters, `DutyMode::UnlessViolated` and the security-property profile of `sparq-policy`
are not exposed.

Call `free()` on each `Policy`, `Request` and `Decision` after use.

## 📚 Learn more

- [`skills/usage-control-policy`](../../skills/usage-control-policy/SKILL.md): how to use the
  evaluator, and what it does and does not decide.
- [`AGENTS.md`](../../AGENTS.md): contributing.

## License

[MIT](../../LICENSE).
