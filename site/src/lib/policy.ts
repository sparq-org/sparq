// Data and plain helpers for the ODRL usage-control playground on /capabilities: the preset
// policies and requests, and how the request form becomes a request. The evaluator itself is
// `sparq-policy`, run in the tab by src/lib/sparq-policy-wasm.ts.
//
// Every preset carries its CAPTURED decision, which the playground shows, labelled as such, until
// the engine is ready or when it cannot load. Do not edit one by hand: site/test/policy.test.mjs
// sends each exact (policy, request) pair through the native `sparq_policy::evaluate` and compares
// the whole decision. The presets name their rules with IRIs so that the ids are stable; the cited
// crate test covers the same ODRL behaviour.
//
// Single node only: no ZK or MPC guarantee is claimed here. <!-- privacy-claims-allow: NEGATIVE; sq-qhy4 -->

/** The ODRL 2.2 namespace — every action / leftOperand IRI on this page expands from it. */
export const ODRL_NS = "http://www.w3.org/ns/odrl/2/";

/** What a piece of evidence is, as `sparq_policy::Value` tells them apart. */
export type ValueKind = "iri" | "string" | "number" | "dateTime";

/** The common left operands, with the kind of value a policy compares each one to. */
export const LEFT_OPERANDS: Record<string, ValueKind> = {
  dateTime: "dateTime",
  purpose: "iri",
  recipient: "string",
  spatial: "iri",
  count: "number",
};

/** A single `leftOperand` value the request supplies as evidence for one dimension. */
export interface RequestContext {
  /** The dimension: an `odrl:` local name (e.g. "dateTime") or a full IRI. */
  left: string;
  kind: ValueKind;
  /** The value the request states for it (display form). */
  value: string;
}

/** An access request. IRIs may be in display form; see {@link expandIri}. */
export interface AccessRequest {
  action: string;
  target?: string;
  party?: string;
  context?: RequestContext[];
  /** Discharged duty action IRIs, if any. */
  discharged?: string[];
}

/** The evaluator's Decision for one (policy, request) pair — verbatim shapes from
 *  `sparq_policy::Decision` (eval.rs). `matched` is non-empty iff a rule justifies the
 *  verdict; `unmet` carries the fail-closed explanation on a DENY (empty on a clean ALLOW). */
export interface Decision {
  allow: boolean;
  /** Rule id(s) justifying the verdict: the granting permission on ALLOW; the overriding
   *  prohibition on a deny-overrides DENY; empty when no permission matched at all. */
  matched: string[];
  /** Human-readable fail-closed explanation(s) on a DENY; empty on a clean ALLOW. */
  unmet: string[];
}

/** One request the visitor can send at a scenario's policy — with its captured decision. */
export interface RequestVariant extends AccessRequest {
  id: string;
  /** Short chip label (e.g. "In the window", "As Mallory", "No purpose stated"). */
  label: string;
  /** One line on what changes vs the other variants. */
  note: string;
  /** The real `evaluate` decision, captured (see the top of this file). */
  decision: Decision;
  /** The crate test function that asserts this verdict (provenance). */
  test: string;
}

/** One policy + the set of requests you can evaluate against it. */
export interface PolicyScenario {
  id: string;
  title: string;
  /** The usage-control question this policy answers, in one plain line. */
  summary: string;
  /** The ODRL 2.2 policy, in Turtle (the exact text the playground starts from). */
  turtle: string;
  /** Which ODRL feature this scenario exercises (a small badge). */
  feature: string;
  variants: RequestVariant[];
}

const alice = "https://alice.ex/me";
const mallory = "https://mallory.ex/me";

/** Verdict provenance points at `crates/sparq-policy/tests/odrl_eval.rs`. */
const T = (fn: string) => `odrl_eval.rs::${fn}`;

export const SCENARIOS: PolicyScenario[] = [
  {
    id: "time-window",
    title: "Time-boxed read",
    summary: "Anyone may read asset-x — but only on or before 2026-12-31. After that the grant lapses; with no time stated the request cannot prove it is in-window, so it fails closed.",
    feature: "odrl:dateTime constraint",
    turtle: `@prefix odrl: <http://www.w3.org/ns/odrl/2/> .
@prefix xsd:  <http://www.w3.org/2001/XMLSchema#> .

<urn:pol/win> a odrl:Set ; odrl:permission <urn:rule/read-until-2026> .

<urn:rule/read-until-2026>
    odrl:action odrl:read ;
    odrl:target <urn:asset/x> ;
    odrl:constraint [ odrl:leftOperand odrl:dateTime ;
                      odrl:operator    odrl:lteq ;
                      odrl:rightOperand "2026-12-31T23:59:59Z"^^xsd:dateTime ] .`,
    variants: [
      {
        id: "in-window",
        label: "In the window",
        note: "Reads at 2026-06-16 — before the upper bound.",
        action: "read",
        target: "urn:asset/x",
        context: [{ left: "dateTime", kind: "dateTime", value: "2026-06-16T09:00:00Z" }],
        decision: { allow: true, matched: ["urn:rule/read-until-2026"], unmet: [] },
        test: T("datetime_window_gates"),
      },
      {
        id: "after-window",
        label: "After the window",
        note: "Reads at 2027-03-01 — the grant has lapsed.",
        action: "read",
        target: "urn:asset/x",
        context: [{ left: "dateTime", kind: "dateTime", value: "2027-03-01T00:00:00Z" }],
        decision: {
          allow: false,
          matched: [],
          unmet: [
            'rule urn:rule/read-until-2026 constraint (http://www.w3.org/ns/odrl/2/dateTime Lteq "2026-12-31T23:59:59Z") unsatisfied',
          ],
        },
        test: T("datetime_window_gates"),
      },
      {
        id: "no-time",
        label: "No time stated",
        note: "Supplies no dateTime evidence — cannot prove it is in-window.",
        action: "read",
        target: "urn:asset/x",
        decision: {
          allow: false,
          matched: [],
          unmet: [
            'rule urn:rule/read-until-2026 constraint (http://www.w3.org/ns/odrl/2/dateTime Lteq "2026-12-31T23:59:59Z") unsatisfied',
          ],
        },
        test: T("datetime_window_gates"),
      },
    ],
  },
  {
    id: "deny-overrides",
    title: "Deny overrides permission",
    summary: "Everyone may read asset-x, EXCEPT Mallory, who is prohibited. A matching prohibition overrides any permission — the fail-closed deny-overrides carve-out.",
    feature: "odrl:prohibition (deny-overrides)",
    turtle: `@prefix odrl: <http://www.w3.org/ns/odrl/2/> .

<urn:pol/po> a odrl:Set ;
    odrl:permission  <urn:rule/anyone-read> ;
    odrl:prohibition <urn:rule/deny-mallory> .

<urn:rule/anyone-read>
    odrl:action odrl:read ; odrl:target <urn:asset/x> .

<urn:rule/deny-mallory>
    odrl:action odrl:read ; odrl:target <urn:asset/x> ;
    odrl:assignee <https://mallory.ex/me> .`,
    variants: [
      {
        id: "as-alice",
        label: "As Alice",
        note: "The permission applies; no prohibition names her.",
        action: "read",
        target: "urn:asset/x",
        party: alice,
        decision: { allow: true, matched: ["urn:rule/anyone-read"], unmet: [] },
        test: T("prohibition_overrides_permission"),
      },
      {
        id: "as-mallory",
        label: "As Mallory",
        note: "The prohibition carves her out — deny wins over the permission.",
        action: "read",
        target: "urn:asset/x",
        party: mallory,
        decision: {
          allow: false,
          matched: ["urn:rule/deny-mallory"],
          unmet: ["prohibition urn:rule/deny-mallory matches the request"],
        },
        test: T("prohibition_overrides_permission"),
      },
    ],
  },
  {
    id: "purpose",
    title: "Purpose-gated use",
    summary: "Alice may use asset-x only for research. A different purpose is denied; stating no purpose at all is unprovable, not a wildcard — fail-closed.",
    feature: "odrl:purpose constraint",
    turtle: `@prefix odrl: <http://www.w3.org/ns/odrl/2/> .

<urn:pol/purp> a odrl:Set ; odrl:permission <urn:rule/use-research> .

<urn:rule/use-research>
    odrl:action odrl:use ;
    odrl:target <urn:asset/x> ;
    odrl:assignee <https://alice.ex/me> ;
    odrl:constraint [ odrl:leftOperand odrl:purpose ;
                      odrl:operator    odrl:eq ;
                      odrl:rightOperand <urn:purpose/research> ] .`,
    variants: [
      {
        id: "research",
        label: "For research",
        note: "The stated purpose matches — and odrl:use subsumes the read/use subtree.",
        action: "use",
        target: "urn:asset/x",
        party: alice,
        context: [{ left: "purpose", kind: "iri", value: "urn:purpose/research" }],
        decision: { allow: true, matched: ["urn:rule/use-research"], unmet: [] },
        test: T("purpose_match_grants"),
      },
      {
        id: "marketing",
        label: "For marketing",
        note: "A different purpose — denied.",
        action: "use",
        target: "urn:asset/x",
        party: alice,
        context: [{ left: "purpose", kind: "iri", value: "urn:purpose/marketing" }],
        decision: {
          allow: false,
          matched: [],
          unmet: [
            // The evaluator formats the POLICY constraint's right operand (`c.right`,
            // eval.rs), not the request's supplied value — so a purpose-mismatch deny
            // still names the policy's bound <urn:purpose/research>.
            "rule urn:rule/use-research constraint (http://www.w3.org/ns/odrl/2/purpose Eq <urn:purpose/research>) unsatisfied",
          ],
        },
        test: T("purpose_mismatch_denies"),
      },
      {
        id: "no-purpose",
        label: "No purpose stated",
        note: "Missing purpose is unprovable — never treated as 'any purpose allowed'.",
        action: "use",
        target: "urn:asset/x",
        party: alice,
        decision: {
          allow: false,
          matched: [],
          unmet: [
            "rule urn:rule/use-research constraint (http://www.w3.org/ns/odrl/2/purpose Eq <urn:purpose/research>) unsatisfied",
          ],
        },
        test: T("missing_purpose_fails_closed"),
      },
    ],
  },
  {
    id: "recipient",
    title: "Disclose only to a recipient set",
    summary: "asset-x may be distributed only to nodeB or nodeC. A recipient outside that set is denied — the 'disclosing only to recipient R' dimension.",
    feature: "odrl:recipient isPartOf",
    turtle: `@prefix odrl: <http://www.w3.org/ns/odrl/2/> .

<urn:pol/r> a odrl:Set ; odrl:permission <urn:rule/distribute-nodes> .

<urn:rule/distribute-nodes>
    odrl:action odrl:distribute ;
    odrl:target <urn:asset/x> ;
    odrl:constraint [ odrl:leftOperand odrl:recipient ;
                      odrl:operator    odrl:isPartOf ;
                      odrl:rightOperand "nodeB|nodeC" ] .`,
    variants: [
      {
        id: "to-nodeb",
        label: "To nodeB",
        note: "A permitted recipient.",
        action: "distribute",
        target: "urn:asset/x",
        context: [{ left: "recipient", kind: "string", value: "nodeB" }],
        decision: { allow: true, matched: ["urn:rule/distribute-nodes"], unmet: [] },
        test: T("recipient_is_part_of_set"),
      },
      {
        id: "to-noded",
        label: "To nodeD",
        note: "Outside the permitted set — denied.",
        action: "distribute",
        target: "urn:asset/x",
        context: [{ left: "recipient", kind: "string", value: "nodeD" }],
        decision: {
          allow: false,
          matched: [],
          unmet: [
            'rule urn:rule/distribute-nodes constraint (http://www.w3.org/ns/odrl/2/recipient IsPartOf "nodeB|nodeC") unsatisfied',
          ],
        },
        test: T("recipient_is_part_of_set"),
      },
    ],
  },
  {
    id: "duty",
    title: "Read with a duty",
    summary: "Reading asset-x carries a duty: the data must be anonymized. Until that duty is discharged the permission does not grant — obligation, not just permission.",
    feature: "odrl:duty obligation",
    turtle: `@prefix odrl: <http://www.w3.org/ns/odrl/2/> .

<urn:pol/d> a odrl:Set ; odrl:permission <urn:rule/read-if-anonymized> .

<urn:rule/read-if-anonymized>
    odrl:action odrl:read ;
    odrl:target <urn:asset/x> ;
    odrl:duty [ odrl:action odrl:anonymize ] .`,
    variants: [
      {
        id: "not-discharged",
        label: "Duty not discharged",
        note: "No anonymize duty discharged — the permission is blocked.",
        action: "read",
        target: "urn:asset/x",
        decision: {
          allow: false,
          matched: [],
          unmet: [
            "permission urn:rule/read-if-anonymized requires undischarged duty http://www.w3.org/ns/odrl/2/anonymize",
          ],
        },
        test: T("duty_must_be_discharged"),
      },
      {
        id: "discharged",
        label: "Duty discharged",
        note: "The anonymize duty is discharged — the permission grants.",
        action: "read",
        target: "urn:asset/x",
        discharged: ["odrl:anonymize"],
        decision: { allow: true, matched: ["urn:rule/read-if-anonymized"], unmet: [] },
        test: T("duty_must_be_discharged"),
      },
    ],
  },
];

/** Expand a display action / leftOperand / duty token to the full IRI the evaluator uses: the
 *  `odrl:` prefix and bare local names both resolve against {@link ODRL_NS}; an already-absolute
 *  IRI (e.g. `urn:…`, `https:…`) is returned unchanged. */
export function expandIri(a: string): string {
  if (a.startsWith("odrl:")) return `${ODRL_NS}${a.slice("odrl:".length)}`;
  return a.includes(":") ? a : `${ODRL_NS}${a}`;
}

/** The editable form of a request: every field is text, and an empty one is not stated. */
export interface RequestForm {
  action: string;
  target: string;
  party: string;
  context: RequestContext[];
  /** Duty actions, separated by spaces or commas. */
  discharged: string;
}

export function formOf(request: AccessRequest): RequestForm {
  return {
    action: request.action,
    target: request.target ?? "",
    party: request.party ?? "",
    context: request.context ?? [],
    discharged: (request.discharged ?? []).join(" "),
  };
}

/** The engine keeps one value per expanded left operand. Never build a partial request. */
export function requestOf(form: RequestForm): {
  request: AccessRequest | null;
  errors: (string | undefined)[];
} {
  const seen = new Set<string>();
  const context: RequestContext[] = [];
  const errors = form.context.map((row) => {
    const left = row.left.trim();
    const value = row.value.trim();
    if (!value) return undefined; // Says nothing yet.
    if (!left) return "Enter a dimension for this value.";
    const iri = expandIri(left);
    if (seen.has(iri)) return "This dimension is already used. Choose another or remove this row.";
    seen.add(iri);
    context.push({ left, kind: row.kind, value });
    return undefined;
  });

  if (errors.some(Boolean)) return { request: null, errors };
  return {
    errors,
    request: {
      action: form.action.trim(),
      target: form.target.trim() || undefined,
      party: form.party.trim() || undefined,
      context,
      discharged: form.discharged.split(/[\s,]+/).filter(Boolean),
    },
  };
}

const VALUE_VARIANT = { iri: "Iri", string: "Str", dateTime: "DateTime" } as const;

function rustString(value: string): string {
  const escaped = value.replace(/["\\\p{Cc}]/gu, (c) =>
    c === '"' || c === "\\" ? `\\${c}` : `\\u{${c.charCodeAt(0).toString(16)}}`,
  );
  return `"${escaped}"`;
}

// Rust requires a decimal point or exponent for an f64 literal. Preserve all supplied digits.
function rustFloat(value: string): string | null {
  const match = /^([+-]?)(\d+(?:\.\d*)?|\.\d+)([eE][+-]?\d+)?$/.exec(value);
  if (!match || !Number.isFinite(Number(value))) return null;
  const [, sign, digits, exponent = ""] = match;
  const mantissa = digits.replace(/^\./, "0.").replace(/\.$/, ".0");
  const suffix = exponent || (mantissa.includes(".") ? "" : ".0");
  return (sign === "-" ? "-" : "") + mantissa + suffix;
}

/** Render the Rust builder expression, or omit it when a number has no finite f64 literal. */
export function requestLine(v: AccessRequest): string | null {
  let line = `Request::new(${rustString(expandIri(v.action))})`;
  if (v.target) line += `.on(${rustString(v.target)})`;
  if (v.party) line += `.by(${rustString(v.party)})`;
  for (const { left, kind, value } of v.context ?? []) {
    let rust: string;
    if (kind === "number") {
      const literal = rustFloat(value);
      if (literal === null) return null;
      rust = `Value::Num(${literal})`;
    } else {
      rust = `Value::${VALUE_VARIANT[kind]}(${rustString(value)}.into())`;
    }
    line += `.with(${rustString(expandIri(left))}, ${rust})`;
  }
  for (const d of v.discharged ?? []) line += `.discharge(${rustString(expandIri(d))})`;
  return line;
}
