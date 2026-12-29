# sparq-policy-wasm

[`sparq-policy`](../sparq-policy/README.md) in the browser: parse an **ODRL** policy, build an
access request and get the fail-closed decision, in the tab.

It is a separate bundle from the lean [`sparq-wasm`](../sparq-wasm/README.md) triplestore, which
carries no policy code. The site's `/capabilities` page loads it when a visitor opens the usage
control demo.

> Not on crates.io (`publish = false`) and not an npm package: the site builds it with `js/`'s
> `build:policy-wasm` and serves it.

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
  `with(leftOperand, kind, value)` and `discharge(dutyAction)`. `kind` is `"iri"`, `"string"`,
  `"number"` or `"dateTime"`, and must be the kind the policy's right operand has.
- **`policy.evaluate(request)`** gives a `Decision` with `allow`, `matchedRules` and
  `unmetConstraints`.

Collection membership, purpose taxonomies, usage counters and the security-property profile of
`sparq-policy` are not exposed.

`Policy`, `Request` and `Decision` hold wasm memory; call `free()` when done with many of them.

## 📚 Learn more

- [`skills/usage-control-policy`](../../skills/usage-control-policy/SKILL.md): how to use the
  evaluator, and what it does and does not decide.
- [`AGENTS.md`](../../AGENTS.md): contributing.

## License

[MIT](../../LICENSE).
