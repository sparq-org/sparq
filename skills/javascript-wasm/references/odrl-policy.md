# ODRL usage control from JavaScript (`openOdrlPolicy`)

`openOdrlPolicy(policy, { format? })` parses an ODRL 2.2 policy and returns an `OdrlPolicy` that
decides requests, explains them and analyses the policy. The evaluator is `sparq-policy`; what a
policy means is in the [usage-control-policy](../../usage-control-policy/SKILL.md) skill.

```js
import { openOdrlPolicy } from '@sparq-org/sparq';

const policy = await openOdrlPolicy(`
  @prefix odrl: <http://www.w3.org/ns/odrl/2/> .
  <urn:policy> a odrl:Set ; odrl:permission <urn:may-read> .
  <urn:may-read> odrl:action odrl:read ; odrl:target <urn:asset/x> ;
    odrl:constraint [ odrl:leftOperand odrl:purpose ; odrl:operator odrl:eq ;
                      odrl:rightOperand <urn:purpose/research> ] .`);

const request = {
  action: 'odrl:read',
  target: 'urn:asset/x',
  party: 'https://alice.example/me',
  purpose: 'urn:purpose/research',
  requestTime: new Date(),
};
policy.evaluate(request); // { allow: true, matchedRules: ['urn:may-read'], unmetConstraints: [] }
policy.free();
```

`format` is `turtle` (the default), `ntriples`, `nquads` or `trig`. The promise rejects if the
document does not parse, or if the policy is ambiguous or malformed. A document without rules
denies everything. The bundle reads up to 256 KiB and 96 rules, and refuses more.

## The request

| Key | Meaning |
|---|---|
| `action` | Required. An absolute IRI. `odrl:` abbreviates the ODRL namespace here, and wherever else an IRI is required: not in `purpose`, `taxonomy` or the values of `context`, which may also be plain strings. |
| `target` | The asset. A rule about one asset does not apply without it. |
| `party` | Who asks, also the `odrl:recipient` unless `context` gives one. Leave it out only for an anonymous request: rules for a named party then do not apply, prohibitions included. |
| `purpose` | The `odrl:purpose`. |
| `requestTime` | The `odrl:dateTime`, a `Date` or an `xsd:dateTime` string. It has no default; a string that is no time is unknown, like one left out. |
| `context` | Values of other left operands: `{ 'odrl:spatial': 'urn:region/DE', 'odrl:count': 3 }`. A string stands for an IRI or a string, a `Date` for an `xsd:dateTime`. |
| `dischargedDuties` | The actions of the duties that were carried out. |
| `partyMemberships` | `[party, collection]` pairs. |
| `assetMemberships` | `[asset, collection]` pairs, besides those that the policy document states. |
| `taxonomy` | `[narrower, broader]` pairs of purposes and regions. |

A malformed request throws: an unknown key, a relative IRI, a left operand stated
twice. Were `read` accepted for `odrl:read`, a prohibition on reading would not apply to it.

## What is left out

Each constraint is true, false or unknown. A left operand you leave out is unknown, which never
allows: a prohibition applies and a permission does not. Memberships are lists, and what a list
leaves out counts as not true:

- If a rule names a party collection (`policy.partyCollections` lists them), a request with a
  party or recipient needs `partyMemberships`, or `evaluate` and `audit` throw. Look up the
  memberships and pass all of them, `[]` if there are none.
- That check knows the collections that the document declares with `a odrl:PartyCollection` or
  gives a member with `odrl:partOf` (unless declared an `odrl:AssetCollection`), and the groups
  of ODRL itself, such as `odrl:AllConnections`. Any other IRI reads as a single party.
- An absent `taxonomy` pair or asset membership counts as not true, without a warning. Pass
  what applies to the purpose, region and asset of the request.

Rules about part of a graph (`sparq:PatternAsset`) have no answer for the whole graph, so
`evaluate` and `audit` throw for every document that uses the terms for such a target.

## Explaining and analysing

- `policy.audit(request)` returns `{ prohibition, rules }`. `prohibition` is `applies`,
  `doesNotApply` or `unknown`; only `doesNotApply` leaves room for an allow. Each rule reports
  `purpose`, `recipient`, `dateTime` and `spatial` as `satisfied`, `unsatisfied` or `unknown`
  (`null` if the rule does not constrain it), and per duty whether it is `discharged`. The
  states cover the rule's own constraints; `compound` counts its `odrl:and`, `odrl:or` and
  `odrl:xone` constraints, which they leave out. The decision is always that of `evaluate`.
- `policy.rules` lists the permissions, then the prohibitions, with the ids that decisions,
  audits and conflicts use. `policy.iri` is the policy's IRI or `null`.
- `policy.conflicts()` returns `{ admissible, reason, conflicts }`. A conflict names a
  permission and a prohibition that overlap, `certain` or `possible`. If `admissible` is false,
  the policy declares a conflict strategy that cannot be honoured, and allows nothing.
- `a.contains(b)` answers whether A allows everything B allows: `contains`, `notContained` or
  `unknown`. It is `unknown` where the documents state different members of their targets.

## Scope

The answer is a decision, not enforcement: code in the browser can be changed by its user.
Usage counters (`count-enforcement`) stay native, because browser tabs share no atomic store.
`odrl:count` still works as a number that the caller supplies. The mode in which duties do not
stop a grant (`DutyMode::UnlessViolated`) is native only as well.

## Loading and memory

The evaluator is its own wasm bundle (`wasm-policy/`, built from `crates/sparq-policy-wasm`).
The first `openOdrlPolicy` call imports and initialises it, so a page that never calls it never
fetches it. A failed initialisation is retried on the next call. Call `policy.free()` when done,
or declare it with `using`. The raw glue is exported as `@sparq-org/sparq/wasm-policy/*`; it has
none of the checks above, so prefer the wrapper.
