/**
 * Usage control with ODRL 2.2 policies: whether a party may do something with an asset, given a
 * purpose, a time and other evidence. The evaluator is `sparq-policy`, compiled to its OWN wasm
 * bundle (`wasm-policy/`, built from `crates/sparq-policy-wasm`), which the first
 * {@link openOdrlPolicy} call loads.
 *
 * A constraint is true, false or unknown, and unknown never allows: it lets a prohibition apply
 * and keeps a permission from applying. Evidence that would silently count as a "no" when it is
 * left out is asked for instead, see {@link OdrlRequest.partyMemberships}.
 */

import { lazyBundle } from './lazy-bundle.js';
import { plainObject } from './plain-object.js';

type PolicyModule = typeof import('../wasm-policy/sparq_policy_wasm.js');
type WasmPolicy = InstanceType<PolicyModule['Policy']>;
type WasmRequest = InstanceType<PolicyModule['Request']>;

const loadPolicyBundle = lazyBundle<PolicyModule>(
  () => import('../wasm-policy/sparq_policy_wasm.js'),
  () => new URL('../wasm-policy/sparq_policy_wasm_bg.wasm', import.meta.url),
);

const ODRL = 'http://www.w3.org/ns/odrl/2/';

/** The RDF syntaxes {@link openOdrlPolicy} reads. */
export type OdrlFormat = 'turtle' | 'ntriples' | 'nquads' | 'trig';

/**
 * The value of a left operand. A string stands for an IRI or a string literal, which the
 * evaluator compares by their text. A `Date` stands for an `xsd:dateTime`.
 */
export type OdrlValue = string | number | Date;

/** `[member, collection]`: the member is `odrl:partOf` the collection. */
export type OdrlMembership = readonly [member: string, collection: string];

/**
 * Who wants to do what, with which evidence. IRIs are absolute, and `odrl:` abbreviates the ODRL
 * namespace in them, as in `odrl:read`. It does not in `purpose`, `taxonomy` and the values of
 * `context`, which may also be plain strings. An unknown key is a TypeError.
 */
export interface OdrlRequest {
  /** The action, such as `odrl:read`. */
  action: string;
  /** The asset. A rule about one asset does not apply to a request that names none. */
  target?: string;
  /**
   * The party that asks. Leave it out only for an anonymous request: a rule for a named party
   * then does not apply, a prohibition included. Also the `odrl:recipient`, unless `context`
   * gives another.
   */
  party?: string;
  /** The `odrl:purpose`. */
  purpose?: string;
  /** The `odrl:dateTime`. There is no default, so a time window is unknown without it. */
  requestTime?: Date | string;
  /** Values of other left operands, such as `{ 'odrl:spatial': 'urn:region/EU', 'odrl:count': 3 }`. */
  context?: Readonly<Record<string, OdrlValue>>;
  /** Actions of the duties that were carried out. */
  dischargedDuties?: readonly string[];
  /**
   * Every party collection that the party or the recipient belongs to. Needed when a rule names
   * one of {@link OdrlPolicy.partyCollections}: without this list, `evaluate` and `audit` throw,
   * as they can't know whether that rule applies. An empty list says that there are none.
   */
  partyMemberships?: readonly OdrlMembership[];
  /** Asset collections the target belongs to, besides those the policy document states. */
  assetMemberships?: readonly OdrlMembership[];
  /**
   * `[narrower, broader]` pairs of purposes and of regions. A constraint on `urn:research` then
   * also covers the narrower `urn:clinical-research`. A pair you leave out counts as not true.
   */
  taxonomy?: readonly (readonly [narrower: string, broader: string])[];
}

/** The answer to a request: deny, unless a permission grants it and no prohibition applies. */
export interface OdrlDecision {
  allow: boolean;
  /** Ids of the rules behind the answer: the granting permission, or the prohibitions. */
  matchedRules: string[];
  /** Why the request was denied, for a person to read. Empty when it is allowed. */
  unmetConstraints: string[];
}

/** One permission or prohibition of a policy. */
export interface OdrlRule {
  kind: 'permission' | 'prohibition';
  /** The rule's IRI or blank node label. Decisions, conflicts and audits name rules by it. */
  id: string;
  action: string;
  target: string | null;
  assignee: string | null;
  assigner: string | null;
  /** The number of constraints. */
  constraints: number;
  /** The number of duties. */
  duties: number;
}

/** A permission and a prohibition that overlap. */
export interface OdrlConflict {
  permission: string;
  prohibition: string;
  /** The action they share, and the target; null for every target. */
  action: string | null;
  target: string | null;
  /** `certain`: the prohibition covers the whole permission. `possible`: it may. */
  overlap: 'certain' | 'possible';
}

/** The result of {@link OdrlPolicy.conflicts}. */
export interface OdrlConflicts {
  /** False if the policy's `odrl:conflict` strategy can't be honoured; it then allows nothing. */
  admissible: boolean;
  /** Why not. */
  reason: string | null;
  conflicts: OdrlConflict[];
}

/** How a request stands against a constraint. */
export type OdrlConstraintState = 'satisfied' | 'unsatisfied' | 'unknown';

/** How a request stands against one rule. A dimension that the rule does not constrain is null. */
export interface OdrlRuleAudit {
  kind: 'permission' | 'prohibition';
  id: string;
  purpose: OdrlConstraintState | null;
  recipient: OdrlConstraintState | null;
  dateTime: OdrlConstraintState | null;
  spatial: OdrlConstraintState | null;
  /** The number of `odrl:and`, `odrl:or` and `odrl:xone` constraints, which the above leave out. */
  compound: number;
  duties: { action: string; discharged: boolean }[];
}

/** The result of {@link OdrlPolicy.audit}. */
export interface OdrlAudit {
  /** `unknown`: no prohibition surely applies, but one may, so `evaluate` denies. */
  prohibition: 'applies' | 'doesNotApply' | 'unknown';
  /** Permissions first, in the order of {@link OdrlPolicy.rules}. */
  rules: OdrlRuleAudit[];
}

const REQUEST_KEYS = [
  'action',
  'target',
  'party',
  'purpose',
  'requestTime',
  'context',
  'dischargedDuties',
  'partyMemberships',
  'assetMemberships',
  'taxonomy',
] as const satisfies readonly (keyof OdrlRequest)[];

function text(value: unknown, what: string): string {
  if (typeof value !== 'string' || value === '') throw new TypeError(`OdrlPolicy: ${what} must be a non-empty string`);
  return value;
}

/** An absolute IRI. A relative one would match no rule, a prohibition of the action meant included. */
function iri(value: unknown, what: string): string {
  const s = text(value, what);
  const full = s.startsWith('odrl:') ? ODRL + s.slice('odrl:'.length) : s;
  if (!/^[A-Za-z][A-Za-z0-9+.-]*:[^\s<>"{}|\\^`]+$/.test(full)) {
    throw new TypeError(`OdrlPolicy: ${what} must be an absolute IRI, not ${JSON.stringify(s)}`);
  }
  return full;
}

function list(value: unknown, what: string): readonly unknown[] {
  if (value === undefined) return [];
  if (!Array.isArray(value)) throw new TypeError(`OdrlPolicy: ${what} must be an array`);
  return value;
}

function pairs(value: unknown, what: string, part: (v: unknown, what: string) => string): [string, string][] {
  return list(value, what).map((pair, i) => {
    if (!Array.isArray(pair) || pair.length !== 2) {
      throw new TypeError(`OdrlPolicy: ${what}[${i}] must be a pair`);
    }
    return [part(pair[0], `${what}[${i}][0]`), part(pair[1], `${what}[${i}][1]`)];
  });
}

function isDate(value: unknown): value is Date {
  return Object.prototype.toString.call(value) === '[object Date]';
}

/** The kind and the text of a value, as the bundle's `Request.with` takes them. */
type Evidence = readonly [kind: 'string' | 'number' | 'dateTime', value: string];

function evidence(value: unknown, what: string): Evidence {
  if (typeof value === 'string') return ['string', value];
  if (typeof value === 'number' && Number.isFinite(value)) return ['number', String(value)];
  if (isDate(value) && !Number.isNaN(value.getTime())) return ['dateTime', value.toISOString()];
  throw new TypeError(`OdrlPolicy: ${what} must be a string, a finite number or a valid Date`);
}

/**
 * A parsed ODRL policy, from {@link openOdrlPolicy}. It lives in the memory of the wasm bundle:
 * call {@link OdrlPolicy.free}, or declare it with `using`.
 */
export class OdrlPolicy {
  readonly #bundle: PolicyModule;
  #policy: WasmPolicy | undefined;
  /** The policy's IRI, or null for a blank node. */
  readonly iri: string | null;
  /** The permissions, then the prohibitions. */
  readonly rules: readonly OdrlRule[];
  /**
   * The party collections that a rule names: those the document declares with
   * `a odrl:PartyCollection` or gives a member with `odrl:partOf`, and the groups of ODRL
   * itself, such as `odrl:AllConnections`. Any other collection reads as a single party.
   */
  readonly partyCollections: readonly string[];

  /** @internal */
  constructor(bundle: PolicyModule, policy: WasmPolicy) {
    this.#bundle = bundle;
    this.#policy = policy;
    this.iri = policy.iri ?? null;
    this.rules = JSON.parse(policy.rules()) as OdrlRule[];
    this.partyCollections = policy.partyCollections;
  }

  #live(): WasmPolicy {
    if (!this.#policy) throw new TypeError('OdrlPolicy: used after free()');
    return this.#policy;
  }

  /**
   * Decides `request`. Throws on a malformed request, on one that says nothing about
   * {@link OdrlRequest.partyMemberships} where that matters, and for a document that uses the
   * terms for part of a graph (`sparq:PatternAsset`), which has no answer for the whole graph.
   */
  evaluate(request: OdrlRequest): OdrlDecision {
    return this.#with(request, (policy, req) => {
      const decision = policy.evaluate(req);
      try {
        const { allow, matchedRules, unmetConstraints } = decision;
        return { allow, matchedRules, unmetConstraints };
      } finally {
        decision.free();
      }
    });
  }

  /** Explains how `request` stands against each rule. Throws where `evaluate` does. */
  audit(request: OdrlRequest): OdrlAudit {
    return this.#with(request, (policy, req) => JSON.parse(policy.audit(req)) as OdrlAudit);
  }

  /** Finds permissions and prohibitions that overlap, without a request. */
  conflicts(): OdrlConflicts {
    const policy = this.#live();
    const reason = policy.conflictAdmissibility() ?? null;
    return {
      admissible: reason === null,
      reason,
      conflicts: JSON.parse(policy.detectConflicts()) as OdrlConflict[],
    };
  }

  /**
   * Whether this policy allows every request that `other` allows. Unknown also where the two
   * documents state different members of their targets, or use the terms for part of a graph.
   */
  contains(other: OdrlPolicy): 'contains' | 'notContained' | 'unknown' {
    return this.#live().contains(other.#live()) as 'contains' | 'notContained' | 'unknown';
  }

  /** Releases the memory in the bundle; the policy cannot be used afterwards. */
  free(): void {
    this.#policy?.free();
    this.#policy = undefined;
  }

  [Symbol.dispose](): void {
    this.free();
  }

  #with<T>(input: OdrlRequest, use: (policy: WasmPolicy, request: WasmRequest) => T): T {
    const policy = this.#live();
    if (policy.patternAssets) {
      throw new Error('OdrlPolicy: the policy has rules about part of a graph (sparq:PatternAsset)');
    }
    const r = plainObject('OdrlPolicy', input, 'request', REQUEST_KEYS);
    const request = new this.#bundle.Request(iri(r.action, 'action'));
    try {
      if (r.target !== undefined) request.on(iri(r.target, 'target'));
      if (r.party !== undefined) request.by(iri(r.party, 'party'));

      const stated = new Set<string>();
      const state = (leftOperand: string, [kind, value]: Evidence): void => {
        if (stated.has(leftOperand)) throw new TypeError(`OdrlPolicy: the request states ${leftOperand} twice`);
        stated.add(leftOperand);
        request.with(leftOperand, kind, value);
      };
      if (r.purpose !== undefined) state(`${ODRL}purpose`, ['string', text(r.purpose, 'purpose')]);
      if (r.requestTime !== undefined) {
        const time = r.requestTime;
        state(`${ODRL}dateTime`, isDate(time) ? evidence(time, 'requestTime') : ['dateTime', text(time, 'requestTime')]);
      }
      if (r.context !== undefined) {
        for (const [key, value] of Object.entries(plainObject('OdrlPolicy', r.context, 'context'))) {
          state(iri(key, 'a key of context'), evidence(value, `context.${key}`));
        }
      }

      if (
        r.partyMemberships === undefined &&
        this.partyCollections.length > 0 &&
        (r.party !== undefined || stated.has(`${ODRL}recipient`))
      ) {
        throw new TypeError(
          `OdrlPolicy: the policy names party collections (${this.partyCollections.join(', ')}), so the ` +
            'request needs partyMemberships, [] if there are none',
        );
      }
      const parties = pairs(r.partyMemberships, 'partyMemberships', iri);
      if (r.partyMemberships !== undefined && parties.length === 0) request.noPartyMembership();
      for (const [m, c] of parties) request.partyMembership(m, c);
      for (const [m, c] of pairs(r.assetMemberships, 'assetMemberships', iri)) request.assetMembership(m, c);
      for (const [n, b] of pairs(r.taxonomy, 'taxonomy', text)) request.subsumption(n, b);
      for (const duty of list(r.dischargedDuties, 'dischargedDuties')) request.discharge(iri(duty, 'a discharged duty'));
      return use(policy, request);
    } finally {
      request.free();
    }
  }
}

/**
 * Parses the ODRL policy in the RDF document `policy`, loading the policy bundle on first use.
 * Rejects if the document does not parse, is above the size limits of the bundle, or states a
 * policy that is ambiguous or malformed. A document without rules denies every request.
 */
export async function openOdrlPolicy(policy: string, options?: { format?: OdrlFormat }): Promise<OdrlPolicy> {
  if (typeof policy !== 'string') throw new TypeError('openOdrlPolicy: policy must be a string');
  const { format = 'turtle' } = options === undefined ? {} : plainObject('openOdrlPolicy', options, 'options', ['format']);
  const bundle = await loadPolicyBundle();
  return new OdrlPolicy(bundle, new bundle.Policy(policy, format as OdrlFormat));
}
