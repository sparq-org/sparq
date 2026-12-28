"use client";

// The ODRL usage-control playground on /capabilities: an editable policy and an editable request,
// evaluated in the tab on every change by sparq-policy (src/lib/sparq-policy-wasm.ts). The presets
// come with their captured decisions (src/lib/policy.ts), shown, and labelled, only while there is
// no engine.

import * as React from "react";
import {
  CheckCircle2,
  FileLock2,
  ListChecks,
  Loader2,
  Plus,
  ShieldX,
  X,
  XCircle,
} from "lucide-react";
import Link from "next/link";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { cn } from "@/lib/utils";
import {
  LEFT_OPERANDS,
  SCENARIOS,
  formOf,
  requestLine,
  requestOf,
  type Decision,
  type PolicyScenario,
  type RequestContext,
  type RequestForm,
  type RequestVariant,
  type ValueKind,
} from "@/lib/policy";
import {
  PolicyEngineError,
  evaluatePolicy,
  loadPolicyEngine,
} from "@/lib/sparq-policy-wasm";

const LABEL = "text-[11px] font-semibold uppercase tracking-wide text-muted-foreground";
const FIELD =
  "w-full min-w-0 rounded-md border bg-muted/40 px-2.5 py-1.5 font-mono text-[12px] text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring/60";

const ACTIONS = ["read", "use", "distribute", "anonymize", "aggregate", "sell"];

const KINDS: { kind: ValueKind; label: string }[] = [
  { kind: "iri", label: "IRI" },
  { kind: "string", label: "string" },
  { kind: "number", label: "number" },
  { kind: "dateTime", label: "dateTime" },
];

interface Input {
  policy: string;
  form: RequestForm;
}

interface Outcome {
  /** What was evaluated: a result for anything else on screen is out of date. */
  input: Input;
  result: { decision: Decision } | { refusal: string } | { noEngine: true };
}

type Engine = "loading" | "ready" | "failed";

const inputOf = (scenario: PolicyScenario, variant: RequestVariant): Input => ({
  policy: scenario.turtle,
  form: formOf(variant),
});

export function PolicyPlayground() {
  const [scenario, setScenario] = React.useState(SCENARIOS[0]);
  const [variant, setVariant] = React.useState(SCENARIOS[0].variants[0]);
  const [input, setInput] = React.useState(() => inputOf(scenario, variant));
  const [outcome, setOutcome] = React.useState<Outcome | null>(null);
  const [engine, setEngine] = React.useState<Engine>("loading");

  // Evaluate what is on screen, a moment after the last edit. The first run loads the engine.
  React.useEffect(() => {
    let stale = false;
    const timer = setTimeout(async () => {
      let result: Outcome["result"];
      try {
        result = { decision: await evaluatePolicy(input.policy, requestOf(input.form)) };
      } catch (e) {
        result =
          e instanceof PolicyEngineError
            ? { noEngine: true }
            : { refusal: e instanceof Error ? e.message : String(e) };
      }
      if (stale) return;
      setEngine("noEngine" in result ? "failed" : "ready");
      setOutcome({ input, result });
    }, 150);
    return () => {
      stale = true;
      clearTimeout(timer);
    };
  }, [input]);

  const choose = (nextScenario: PolicyScenario, nextVariant: RequestVariant) => {
    setScenario(nextScenario);
    setVariant(nextVariant);
    setInput(inputOf(nextScenario, nextVariant));
  };
  // A request preset replaces the request only, so it can be tried on an edited policy.
  const chooseRequest = (next: RequestVariant) => {
    setVariant(next);
    setInput({ ...input, form: formOf(next) });
  };
  const retry = async () => {
    setEngine("loading");
    await loadPolicyEngine().catch(() => {});
    setInput((current) => ({ ...current }));
  };

  const policyIsPreset = input.policy === scenario.turtle;
  const requestIsPreset = JSON.stringify(input.form) === JSON.stringify(formOf(variant));
  const isPreset = policyIsPreset && requestIsPreset;
  const current = outcome?.input === input ? outcome.result : null;

  return (
    <div className="space-y-5">
      <Card>
        <CardHeader className="flex-row flex-wrap items-center justify-between gap-2 space-y-0">
          <CardTitle className="flex items-center gap-2 text-base">
            <FileLock2 className="size-4 shrink-0 text-primary" aria-hidden />
            May this party use this asset, and on what terms?
          </CardTitle>
          <EngineBadge engine={engine} />
        </CardHeader>
        <CardContent className="space-y-4">
          <Presets
            label="Policy"
            options={SCENARIOS.map((s) => ({ id: s.id, label: s.title }))}
            pressed={policyIsPreset ? scenario.id : null}
            onChoose={(id) => {
              const next = SCENARIOS.find((s) => s.id === id)!;
              choose(next, next.variants[0]);
            }}
          />
          <p className="text-sm text-muted-foreground">
            <span className="font-medium text-foreground">Preset:</span> {scenario.summary}
          </p>

          <div className="grid gap-5 lg:grid-cols-2">
            <div className="flex min-w-0 flex-col gap-1.5">
              <div className="flex items-baseline justify-between gap-2">
                <label htmlFor="odrl-policy" className={LABEL}>
                  ODRL policy (Turtle)
                </label>
                <span className="font-mono text-[11px] text-muted-foreground">
                  {policyIsPreset ? scenario.feature : "edited"}
                </span>
              </div>
              <textarea
                id="odrl-policy"
                value={input.policy}
                onChange={(e) => setInput({ ...input, policy: e.target.value })}
                rows={17}
                spellCheck={false}
                wrap="off"
                className={cn(FIELD, "flex-1 resize-y p-3 text-[11.5px] leading-relaxed")}
              />
            </div>

            <div className="min-w-0 space-y-4">
              <Presets
                label="Request"
                options={scenario.variants}
                pressed={requestIsPreset ? variant.id : null}
                onChoose={(id) => chooseRequest(scenario.variants.find((v) => v.id === id)!)}
              />
              <RequestFields form={input.form} onChange={(form) => setInput({ ...input, form })} />
              <div className="space-y-3 border-t pt-3" data-testid="policy-decision">
                <Result
                  result={current}
                  engine={engine}
                  captured={isPreset ? variant : null}
                  onRetry={() => void retry()}
                />
                <details className="text-[12px] text-muted-foreground">
                  <summary className="cursor-pointer rounded focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring/60">
                    The same request in Rust
                  </summary>
                  <code className="mt-1.5 block overflow-x-auto rounded-md bg-muted px-2.5 py-2 font-mono text-[11px] leading-relaxed text-foreground">
                    {requestLine(requestOf(input.form))}
                  </code>
                </details>
              </div>
            </div>
          </div>
        </CardContent>
      </Card>

      <p className="text-[13px] leading-relaxed text-muted-foreground">
        <span className="font-semibold text-foreground">From decision to enforcement:</span>{" "}
        <code className="font-mono text-[12px]">sparq-solid</code> applies these decisions to
        queries, as in the{" "}
        <Link
          href="/showcase/solid-pairs"
          className="text-primary underline underline-offset-4"
        >
          Solid (user, app) pairs
        </Link>{" "}
        showcase.
      </p>
    </div>
  );
}

function EngineBadge({ engine }: { engine: Engine }) {
  if (engine === "ready") {
    return (
      <Badge variant="success">
        <CheckCircle2 className="size-3" aria-hidden /> Runs in your tab
      </Badge>
    );
  }
  if (engine === "failed") return <Badge variant="warning">Engine not loaded</Badge>;
  return (
    <Badge variant="muted">
      <Loader2 className="size-3 animate-spin" aria-hidden /> Engine loading…
    </Badge>
  );
}

/** A labelled row of preset buttons. None is pressed once its text has been edited. */
function Presets({
  label,
  options,
  pressed,
  onChoose,
}: {
  label: string;
  options: { id: string; label: string }[];
  pressed: string | null;
  onChoose: (id: string) => void;
}) {
  return (
    <div role="group" aria-label={`${label} presets`} className="flex flex-wrap items-center gap-1.5">
      <span className={cn(LABEL, "mr-1")} aria-hidden>
        {label}
      </span>
      {options.map((o) => (
        <Button
          key={o.id}
          size="sm"
          variant={o.id === pressed ? "default" : "outline"}
          aria-pressed={o.id === pressed}
          onClick={() => onChoose(o.id)}
        >
          {o.label}
        </Button>
      ))}
    </div>
  );
}

function RequestFields({
  form,
  onChange,
}: {
  form: RequestForm;
  onChange: (form: RequestForm) => void;
}) {
  const add = React.useRef<HTMLButtonElement>(null);
  const setContext = (context: RequestContext[]) => onChange({ ...form, context });
  const editRow = (row: number, change: Partial<RequestContext>) =>
    setContext(form.context.map((c, i) => (i === row ? { ...c, ...change } : c)));

  return (
    <div className="space-y-3">
      <div className="grid gap-3 sm:grid-cols-2">
        <Field label="Action" id="odrl-action" value={form.action} list="odrl-actions"
          onChange={(action) => onChange({ ...form, action })} />
        <Field label="Asset" id="odrl-target" value={form.target} placeholder="not stated"
          onChange={(target) => onChange({ ...form, target })} />
        <Field label="Party" id="odrl-party" value={form.party} placeholder="not stated"
          onChange={(party) => onChange({ ...form, party })} />
        <Field label="Duties done" id="odrl-duties" value={form.discharged} list="odrl-actions"
          placeholder="none" onChange={(discharged) => onChange({ ...form, discharged })} />
      </div>
      <datalist id="odrl-actions">
        {ACTIONS.map((a) => (
          <option key={a} value={a} />
        ))}
      </datalist>
      <datalist id="odrl-operands">
        {Object.keys(LEFT_OPERANDS).map((o) => (
          <option key={o} value={o} />
        ))}
      </datalist>

      <fieldset className="space-y-2">
        <legend className={cn(LABEL, "mb-1")}>Evidence for constraints</legend>
        {form.context.map((c, i) => (
          <div key={i} className="flex flex-wrap gap-1.5 sm:flex-nowrap">
            <input
              aria-label={`Evidence ${i + 1}: dimension`}
              value={c.left}
              list="odrl-operands"
              placeholder="purpose"
              spellCheck={false}
              onChange={(e) => {
                const left = e.target.value;
                editRow(i, { left, kind: LEFT_OPERANDS[left] ?? c.kind });
              }}
              className={cn(FIELD, "sm:w-28 sm:shrink-0")}
            />
            <select
              aria-label={`Evidence ${i + 1}: kind of value`}
              value={c.kind}
              onChange={(e) => editRow(i, { kind: e.target.value as ValueKind })}
              className={cn(FIELD, "w-auto shrink-0 px-1.5")}
            >
              {KINDS.map(({ kind, label }) => (
                <option key={kind} value={kind}>
                  {label}
                </option>
              ))}
            </select>
            <input
              aria-label={`Evidence ${i + 1}: value`}
              value={c.value}
              spellCheck={false}
              onChange={(e) => editRow(i, { value: e.target.value })}
              className={cn(FIELD, "flex-1")}
            />
            <Button
              size="icon"
              variant="ghost"
              aria-label={`Remove evidence ${i + 1}`}
              onClick={() => {
                setContext(form.context.filter((_, j) => j !== i));
                add.current?.focus();
              }}
            >
              <X className="size-4" aria-hidden />
            </Button>
          </div>
        ))}
        <Button
          ref={add}
          size="sm"
          variant="outline"
          onClick={() => setContext([...form.context, { left: "purpose", kind: "iri", value: "" }])}
        >
          <Plus aria-hidden /> Add evidence
        </Button>
      </fieldset>
    </div>
  );
}

function Field({
  label,
  id,
  onChange,
  ...input
}: {
  label: string;
  id: string;
  value: string;
  list?: string;
  placeholder?: string;
  onChange: (value: string) => void;
}) {
  return (
    <div className="space-y-1">
      <label htmlFor={id} className={LABEL}>
        {label}
      </label>
      <input
        id={id}
        spellCheck={false}
        onChange={(e) => onChange(e.target.value)}
        className={FIELD}
        {...input}
      />
    </div>
  );
}

/** The outcome for what is on screen, or a preset's captured one while there is no engine. */
function Result({
  result,
  engine,
  captured,
  onRetry,
}: {
  result: Outcome["result"] | null;
  engine: Engine;
  captured: RequestVariant | null;
  onRetry: () => void;
}) {
  const decision =
    result && "decision" in result ? result.decision : engine !== "ready" && captured?.decision;
  return (
    <>
      <div aria-live="polite" className="space-y-3">
        {result && "refusal" in result ? (
          <div className="space-y-1.5">
            <p className="text-[13px] font-semibold text-destructive">
              No decision: the evaluator refused this input
            </p>
            <p className="break-words rounded bg-destructive/5 px-2 py-1 font-mono text-[11.5px] text-foreground">
              {result.refusal}
            </p>
          </div>
        ) : decision ? (
          <DecisionView decision={decision} />
        ) : (
          <p className="text-[13px] text-muted-foreground">
            {engine === "failed" ? "An edited policy or request needs the engine." : "Evaluating…"}
          </p>
        )}
        {captured && decision === captured.decision && (
          <p className="text-[12px] text-muted-foreground">
            Captured output, pinned by{" "}
            <code className="font-mono text-[11px]">{captured.test}</code>.
          </p>
        )}
      </div>
      {engine === "failed" && (
        <Button size="sm" variant="outline" onClick={onRetry}>
          Load the engine again
        </Button>
      )}
    </>
  );
}

function DecisionView({ decision }: { decision: Decision }) {
  const { allow, matched, unmet } = decision;
  return (
    <>
      <span
        className={cn(
          "inline-flex items-center gap-1.5 rounded-full px-3 py-1 text-[13px] font-semibold ring-1",
          allow
            ? "bg-[color-mix(in_oklch,var(--success)_15%,transparent)] text-[var(--success-on-tint)] ring-[var(--success)]/30"
            : "bg-destructive/10 text-destructive ring-destructive/30",
        )}
      >
        {allow ? (
          <CheckCircle2 className="size-4" aria-hidden />
        ) : (
          <ShieldX className="size-4" aria-hidden />
        )}
        {allow ? "PERMIT" : "DENY"}
      </span>
      <Lines
        icon={<ListChecks className="size-3.5 text-primary" aria-hidden />}
        title={matched.length > 1 ? "Matched rules" : "Matched rule"}
        lines={matched}
        className="bg-primary/5"
      />
      <Lines
        icon={<XCircle className="size-3.5 text-destructive" aria-hidden />}
        title="Why it did not grant"
        lines={unmet}
        className="bg-destructive/5"
      />
    </>
  );
}

function Lines({
  icon,
  title,
  lines,
  className,
}: {
  icon: React.ReactNode;
  title: string;
  lines: string[];
  className: string;
}) {
  if (lines.length === 0) return null;
  return (
    <div>
      <div className="mb-1 flex items-center gap-1.5 text-[12px] font-semibold text-foreground/90">
        {icon}
        {title}
      </div>
      <ul className="space-y-1">
        {lines.map((line, i) => (
          <li
            key={i}
            className={cn(
              "break-words rounded px-2 py-1 font-mono text-[11.5px] leading-snug text-foreground",
              className,
            )}
          >
            {line}
          </li>
        ))}
      </ul>
    </div>
  );
}
