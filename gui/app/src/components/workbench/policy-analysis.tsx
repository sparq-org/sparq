"use client";

import * as React from "react";
import { loadPolicyModule, loadSparq } from "@sparq/client";

import { Button } from "@/components/ui/button";
import { message } from "@/components/workbench/dataset-tool";
import { basePath } from "@/lib/base-path";
import { ODRL_ACTIONS, SAMPLE_TARGET } from "@/lib/odrl";
import { appendRule, checkPolicy, type PolicyCheck, type PolicyRule } from "@/lib/policy-check";
import { containmentLabels, plainLabels } from "@/lib/policy-containment";

function RuleTable({ check }: { check: PolicyCheck }) {
  const { rules, conflicts } = check;
  if (!rules.length) return <p>No rules. This policy grants nothing.</p>;
  const ids = new Map(rules.map((rule, i) => [`${rule.kind}:${rule.id}`, i + 1]));
  return (
    <>
      <div tabIndex={0} role="region" aria-label="Policy A rules" className="max-h-72 overflow-auto rounded-md border">
        <table aria-label="Policy A rules and conflicts" data-odrl-rules="" className="w-full text-left">
          <thead className="sticky top-0 bg-muted">
            <tr>
              {["Rule", "Action", "Target", "Party", "Conditions", "Conflicts"].map((title) =>
                <th className="p-2" scope="col" key={title}>{title}</th>,
              )}
            </tr>
          </thead>
          <tbody>
            {rules.map((rule, i) => {
              const other = rule.kind === "permission" ? "prohibition" : "permission";
              const pairs = conflicts.filter((pair) => pair[rule.kind] === rule.id);
              return (
                <tr key={i} className="border-t align-top [overflow-wrap:anywhere]">
                  <th className="p-2 font-medium" scope="row">
                    #{i + 1} {rule.kind}
                    <span className="block font-mono text-muted-foreground">{rule.id}</span>
                  </th>
                  <td className="p-2">{rule.action.replace(/^http:\/\/www\.w3\.org\/ns\/odrl\/2\//, "odrl:")}</td>
                  <td className="p-2">{rule.target ?? "Any target"}</td>
                  <td className="p-2">
                    {rule.assignee ?? "Any party"}
                    {rule.assigner && <span className="block">From {rule.assigner}</span>}
                  </td>
                  <td className="p-2">{rule.constraints} constraints · {rule.duties} duties</td>
                  <td className="p-2">
                    {pairs.length === 0 ? "None found" : pairs.map((pair, j) => (
                      <p key={j} data-odrl-conflict={pair.overlap}>
                        <strong>{pair.overlap}</strong> with #{ids.get(`${other}:${pair[other]}`)}
                        <span className="block text-muted-foreground">
                          {pair.action ?? "Any action"} · {pair.target ?? "Any target"}
                        </span>
                      </p>
                    ))}
                  </td>
                </tr>
              );
            })}
          </tbody>
        </table>
      </div>
      {conflicts.some((pair) => pair.overlap === "possible") && (
        <p>Possible means the rules may overlap for some requests, but the evaluator cannot prove a complete conflict.</p>
      )}
      {check.hierarchy && (
        <p>This policy relates actions with odrl:includedIn or odrl:implies. The conflict check does not use these statements.</p>
      )}
    </>
  );
}

const field = "block w-full rounded-md border bg-background p-1.5 font-mono text-xs";

function AddRule({ policy, check, onChange }: {
  policy: string;
  check?: PolicyCheck;
  onChange: (text: string) => void;
}) {
  const [kind, setKind] = React.useState<PolicyRule["kind"]>("permission");
  const [action, setAction] = React.useState(ODRL_ACTIONS[0].iri);
  const [target, setTarget] = React.useState(SAMPLE_TARGET);
  const [party, setParty] = React.useState("");
  const [error, setError] = React.useState("");
  return (
    <form className="space-y-1" aria-label="Add rule" onSubmit={(event) => {
      event.preventDefault();
      if (!check) return;
      try {
        onChange(appendRule(policy, check.iri, {
          kind, action: action.trim(), target: target.trim(), assignee: party.trim(),
        }));
        setError("");
      } catch (e) {
        setError(message(e));
      }
    }}>
      <div className="grid items-end gap-2 md:grid-cols-[auto_1fr_1fr_1fr_auto]">
        <label>Rule type
          <select className={field} value={kind} onChange={(e) => setKind(e.target.value as PolicyRule["kind"])}>
            <option value="permission">Permission</option>
            <option value="prohibition">Prohibition</option>
          </select>
        </label>
        <label>Action IRI
          <input className={field} list="odrl-actions" value={action} onChange={(e) => setAction(e.target.value)} />
          <datalist id="odrl-actions">
            {ODRL_ACTIONS.map(({ label, iri }) => <option key={iri} value={iri}>{label}</option>)}
          </datalist>
        </label>
        <label>Target IRI
          <input className={field} value={target} placeholder="Any target" onChange={(e) => setTarget(e.target.value)} />
        </label>
        <label>Party IRI
          <input className={field} value={party} placeholder="Any party" onChange={(e) => setParty(e.target.value)} />
        </label>
        <Button type="submit" size="sm" variant="outline" aria-disabled={!check}>Add rule</Button>
      </div>
      {error && <p role="alert" className="text-destructive">{error}</p>}
    </form>
  );
}

type Analysis = {
  policy: string;
  compare: string;
  check?: PolicyCheck;
  answers?: typeof plainLabels;
  error?: string;
};

export function PolicyAnalysis({ policy, compare, onChange }: {
  policy: string;
  compare: string;
  onChange: (text: string) => void;
}) {
  const [last, setLast] = React.useState<Analysis>();
  React.useEffect(() => {
    let closed = false;
    const timer = window.setTimeout(() => {
      loadPolicyModule(basePath()).then(async (module) => {
        if (closed) return;
        const check = checkPolicy(module, policy, compare);
        const { comparison } = check;
        const negative = comparison?.ab === "notContained" || comparison?.ba === "notContained";
        const answers = negative
          ? containmentLabels(await loadSparq({ basePath: basePath() }), policy, compare)
          : plainLabels;
        if (!closed) setLast({ policy, compare, check, answers });
      }).catch((e) => {
        if (!closed) setLast({ policy, compare, error: message(e) });
      });
    }, 300);
    return () => { closed = true; window.clearTimeout(timer); };
  }, [policy, compare]);
  const current = last?.policy === policy && last.compare === compare ? last : undefined;
  const check = current?.check;
  const comparison = check?.comparison;
  const answers = current?.answers;
  return (
    <section aria-label="Policy checks" className="space-y-2 border-b px-3 pb-3 text-xs">
      <AddRule policy={policy} check={check} onChange={onChange} />
      <div role="status" className="space-y-1 [overflow-wrap:anywhere]">
        {!current && <p>Checking policies…</p>}
        {current?.error && <p className="text-destructive">Policy A · {current.error}</p>}
        {check?.refusal && <p data-odrl-refusal="" className="text-destructive">Policy A refused. {check.refusal}</p>}
        {check?.compareError && <p className="text-destructive">Policy B · {check.compareError}</p>}
        {comparison?.refusal && <p className="text-destructive">Policy B refused. {comparison.refusal}</p>}
        {comparison && answers && (
          <div data-odrl-comparison="">
            <p>Does A allow everything B allows? <strong>{answers[comparison.ab]}</strong></p>
            <p>Does B allow everything A allows? <strong>{answers[comparison.ba]}</strong></p>
            {[comparison.ab, comparison.ba].includes("unknown") && (
              <p>Unknown means the evaluator can prove neither containment nor a counterexample.</p>
            )}
          </div>
        )}
      </div>
      {check && <RuleTable check={check} />}
    </section>
  );
}
