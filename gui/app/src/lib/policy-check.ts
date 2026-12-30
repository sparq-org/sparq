import type { Containment, Policy, PolicyModule } from "@sparq/client";
import { isQueryIri } from "./query-iri.js";

export interface PolicyRule {
  id: string;
  kind: "permission" | "prohibition";
  action: string;
  target: string | null;
  assignee: string | null;
  assigner: string | null;
  constraints: number;
  duties: number;
}

interface Conflict {
  permission: string;
  prohibition: string;
  action: string | null;
  target: string | null;
  overlap: "certain" | "possible";
}

export interface PolicyCheck {
  iri?: string;
  rules: PolicyRule[];
  conflicts: Conflict[];
  /** The text relates actions to each other, which the conflict check does not read. */
  hierarchy: boolean;
  refusal?: string;
  comparison?: { ab: Containment; ba: Containment; refusal?: string };
  compareError?: string;
}

export function checkPolicy(module: PolicyModule, text: string, compare: string): PolicyCheck {
  const a = new module.Policy(text, "turtle");
  let b: Policy | undefined;
  try {
    const check: PolicyCheck = {
      iri: a.iri,
      rules: JSON.parse(a.rules()),
      conflicts: JSON.parse(a.detectConflicts()),
      hierarchy: /includedIn|implies/.test(text),
      refusal: a.conflictAdmissibility(),
    };
    try {
      b = new module.Policy(compare, "turtle");
      check.comparison = {
        ab: a.contains(b), ba: b.contains(a), refusal: b.conflictAdmissibility(),
      };
    } catch (e) {
      check.compareError = e instanceof Error ? e.message : String(e);
    }
    return check;
  } finally {
    b?.free();
    a.free();
  }
}

const ODRL = "http://www.w3.org/ns/odrl/2/";

/** Full IRIs keep the appended statement independent of prefixes in the editor. */
export function appendRule(
  text: string,
  subject: string | undefined,
  rule: Pick<PolicyRule, "kind" | "action" | "target" | "assignee">,
): string {
  const iri = (value: string, name: string) => {
    if (!isQueryIri(value)) throw new Error(`Enter a full IRI for the ${name}.`);
    return `<${value}>`;
  };
  const policy = subject ? iri(subject, "policy") : `<urn:policy> a <${ODRL}Set> ;`;
  const predicate = rule.kind === "permission" ? "permission" : "prohibition";
  const terms = [`<${ODRL}action> ${iri(rule.action, "action")}`];
  if (rule.target) terms.push(`<${ODRL}target> ${iri(rule.target, "target")}`);
  if (rule.assignee) terms.push(`<${ODRL}assignee> ${iri(rule.assignee, "party")}`);
  // A trailing comment in the policy must end before the new statement starts.
  const separator = text && !text.endsWith("\n") ? "\n" : "";
  return `${text}${separator}${policy} <${ODRL}${predicate}> [ ${terms.join(" ; ")} ] .\n`;
}
