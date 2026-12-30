"use client";

// The federation demo on /capabilities: the real sparq-fedplan planner, run in the tab from
// its own lazily loaded wasm bundle (src/lib/sparq-fedplan-wasm.ts). Visitors edit what each
// endpoint declares and the plan options; source selection and the join plan follow each edit.
//
// It stops at the plan. Executing one means sending SERVICE requests to remote endpoints,
// which stays with the native crates.
//
// Until the bundle has loaded, or if it cannot load, the page shows the planner's captured
// answer for the sample (src/lib/federation.ts), says so, and keeps the inputs disabled.

import * as React from "react";
import {
  Database,
  Filter,
  ListTree,
  Loader2,
  Plus,
  RotateCcw,
  ShieldCheck,
  X,
} from "lucide-react";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader } from "@/components/ui/card";
import { cn } from "@/lib/utils";
import {
  DEFAULT_OPTIONS,
  FED_QUERY,
  PATTERNS,
  SCENARIOS,
  SELECTION,
  SOURCES,
  inputProblem,
  isAmount,
  isCount,
  missingPredicates,
  patternPredicate,
  pruneReason,
  scenarioFor,
  withoutPredicate,
  type CharSetRow,
  type Explanation,
  type FedSource,
  type JoinAlgo,
  type PlanOptions,
  type PredPartition,
} from "@/lib/federation";
import { loadPlanner, type Planner } from "@/lib/sparq-fedplan-wasm";

const fmt = (n: number) => n.toLocaleString("en-US", { maximumFractionDigits: 1 });

const ALGO_STYLE: Record<JoinAlgo, string> = {
  Bind: "bg-primary/10 text-primary ring-primary/30",
  Hash: "bg-[var(--warning)]/10 text-[var(--warning)] ring-[var(--warning)]/30",
  Streaming: "bg-[var(--success)]/10 text-[var(--success)] ring-[var(--success)]/30",
};

type PlannerState =
  | { kind: "loading" }
  | { kind: "live"; planner: Planner }
  | { kind: "captured"; reason: string };

const message = (e: unknown) => (e instanceof Error ? e.message : String(e));

/** The planner's answer to the current input, or why there is none. */
function explain(
  state: PlannerState,
  sources: FedSource[],
  options: PlanOptions,
): Explanation | string {
  if (state.kind !== "live") {
    // The inputs are disabled, so the options always match a preset here.
    return { selection: SELECTION, plan: (scenarioFor(options) ?? SCENARIOS[0]).plan };
  }
  const problem = inputProblem(sources, options);
  if (problem) return problem;
  try {
    return state.planner.explain(sources, options);
  } catch (e) {
    return message(e);
  }
}

/** A number the visitor can edit. An empty box is NaN, which `inputProblem` reports. */
function NumberField({
  label,
  value,
  onChange,
  whole = true,
  className,
}: {
  label: string;
  value: number;
  onChange: (value: number) => void;
  whole?: boolean;
  className?: string;
}) {
  return (
    <input
      type="number"
      min={0}
      step={whole ? 1 : "any"}
      aria-label={label}
      aria-invalid={!(whole ? isCount(value) : isAmount(value))}
      value={Number.isNaN(value) ? "" : value}
      onChange={(e) => onChange(e.target.valueAsNumber)}
      className={cn(
        "w-full min-w-0 rounded-md border bg-muted/40 px-1.5 py-1 font-mono text-[12px] text-foreground outline-none focus-visible:ring-2 focus-visible:ring-ring aria-invalid:border-destructive",
        className,
      )}
    />
  );
}

function RemoveButton({ label, onClick }: { label: string; onClick: () => void }) {
  return (
    <button
      type="button"
      aria-label={label}
      data-fed-remove
      title={label}
      onClick={onClick}
      className="inline-flex size-6 shrink-0 items-center justify-center rounded-md text-muted-foreground outline-none hover:bg-muted hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring"
    >
      <X className="size-3.5" aria-hidden="true" />
    </button>
  );
}

const COUNTS = [
  ["triples", "triples"],
  ["distinctSubjects", "subjects"],
  ["distinctObjects", "objects"],
] as const;

/** One endpoint's descriptor: everything the planner knows about it. */
function SourceCard({
  source,
  onChange,
}: {
  source: FedSource;
  onChange: (source: FedSource) => void;
}) {
  const card = React.useRef<HTMLDivElement>(null);
  const pendingFocus = React.useRef<number | "added" | null>(null);

  // Removing a predicate can also remove several sets. Find the next button
  // in the updated card, where it takes the removed button's place.
  React.useLayoutEffect(() => {
    const target = pendingFocus.current;
    if (target === null || !card.current) return;
    pendingFocus.current = null;
    const next =
      target === "added"
        ? card.current.querySelector<HTMLInputElement>(
            `[data-fed-partition="${source.partitions.length - 1}"] input`,
          )
        : card.current.querySelectorAll<HTMLButtonElement>("[data-fed-remove]")[target];
    (next ?? card.current.querySelector("h3"))?.focus();
  }, [source]);

  const setPartition = (i: number, patch: Partial<PredPartition>) =>
    onChange({
      ...source,
      partitions: source.partitions.map((p, j) => (j === i ? { ...p, ...patch } : p)),
    });
  const setCharSet = (i: number, patch: Partial<CharSetRow>) =>
    onChange({
      ...source,
      charSets: source.charSets.map((c, j) => (j === i ? { ...c, ...patch } : c)),
    });
  const addPredicate = (predicate: string) => {
    pendingFocus.current = "added";
    const declared = SOURCES.find((s) => s.endpoint === source.endpoint)?.partitions.find(
      (p) => p.predicate === predicate,
    );
    onChange({
      ...source,
      partitions: [
        ...source.partitions,
        declared ?? {
          predicate,
          triples: 1_000,
          distinctSubjects: 1_000,
          distinctObjects: 1_000,
        },
      ],
    });
  };

  return (
    <Card ref={card} data-fed-source={source.label}>
      <CardHeader className="flex-row items-center gap-2 space-y-0 pb-2">
        <Database className="size-4 shrink-0 text-primary" aria-hidden="true" />
        <h3 tabIndex={-1} className="min-w-0 text-sm leading-none font-semibold tracking-tight">
          <span className="font-mono">{source.label}</span>
          <span className="ml-2 break-all font-mono text-[11px] font-normal text-muted-foreground">
            {source.endpoint}
          </span>
        </h3>
      </CardHeader>
      <CardContent className="space-y-3 text-[12px]">
        <div className="font-mono text-muted-foreground">
          void:triples {fmt(source.totalTriples)}
        </div>
        {source.partitions.map((p, i) => (
          <div key={p.predicate} data-fed-partition={i} className="space-y-1">
            <div className="flex items-center justify-between gap-2">
              <span className="font-mono">{p.predicate}</span>
              <RemoveButton
                label={`Remove ${p.predicate} from ${source.label}`}
                onClick={() => {
                  pendingFocus.current = i;
                  onChange(withoutPredicate(source, p.predicate));
                }}
              />
            </div>
            <div className="grid grid-cols-3 gap-1.5">
              {COUNTS.map(([key, name]) => (
                <div key={key}>
                  <NumberField
                    label={`${source.label} ${p.predicate} ${name}`}
                    value={p[key]}
                    onChange={(n) => setPartition(i, { [key]: n })}
                  />
                  <span aria-hidden="true" className="text-[11px] text-muted-foreground">
                    {name}
                  </span>
                </div>
              ))}
            </div>
          </div>
        ))}
        {source.charSets.map((c, i) => {
          const set = `{${c.predicates.join(", ")}}`;
          return (
            <div key={set} className="space-y-1 border-t pt-2">
              <div className="flex items-center justify-between gap-2">
                <span className="text-muted-foreground">
                  characteristic set{" "}
                  <span className="font-mono text-foreground">{set}</span>
                </span>
                <RemoveButton
                  label={`Remove characteristic set ${set} from ${source.label}`}
                  onClick={() => {
                    pendingFocus.current = source.partitions.length + i;
                    onChange({
                      ...source,
                      charSets: source.charSets.filter((_, j) => j !== i),
                    });
                  }}
                />
              </div>
              <div className="grid grid-cols-3 gap-1.5">
                <div>
                  <NumberField
                    label={`${source.label} ${set} subjects`}
                    value={c.subjects}
                    onChange={(subjects) => setCharSet(i, { subjects })}
                  />
                  <span aria-hidden="true" className="text-[11px] text-muted-foreground">
                    subjects
                  </span>
                </div>
                {c.predicates.map((p, k) => (
                  <div key={p}>
                    <NumberField
                      label={`${source.label} ${set} ${p} per subject`}
                      whole={false}
                      value={c.avgMultiplicity[k]}
                      onChange={(n) =>
                        setCharSet(i, {
                          avgMultiplicity: c.avgMultiplicity.map((m, j) =>
                            j === k ? n : m,
                          ),
                        })
                      }
                    />
                    <span aria-hidden="true" className="text-[11px] text-muted-foreground">
                      {p.split(":")[1]} each
                    </span>
                  </div>
                ))}
              </div>
            </div>
          );
        })}
        {missingPredicates(source).length > 0 && (
          <div className="flex flex-wrap gap-1.5 border-t pt-2">
            {missingPredicates(source).map((p) => (
              <Button
                key={p}
                size="sm"
                variant="outline"
                aria-label={`Add ${p} to ${source.label}`}
                onClick={() => addPredicate(p)}
              >
                <Plus aria-hidden="true" />
                <span className="font-mono">{p}</span>
              </Button>
            ))}
          </div>
        )}
      </CardContent>
    </Card>
  );
}

/** Per pattern: the endpoints kept, with their estimates, and those pruned, with the reason. */
function SelectionTable({
  sources,
  selection,
}: {
  sources: FedSource[];
  selection: Explanation["selection"];
}) {
  return (
    <div
      role="region"
      aria-label="Endpoints kept for each pattern"
      tabIndex={0}
      className="overflow-x-auto rounded-lg border"
    >
      <table className="w-full border-collapse text-[12px]">
        <thead>
          <tr className="border-b bg-muted/60 text-left">
            <th className="px-3 py-1.5 font-semibold">triple pattern</th>
            <th className="px-3 py-1.5 font-semibold">retained (est. rows)</th>
            <th className="px-3 py-1.5 font-semibold">pruned: provably empty</th>
          </tr>
        </thead>
        <tbody className="font-mono">
          {selection.map((sel) => (
            <tr
              key={sel.pattern}
              data-fed-pattern={sel.pattern}
              className="border-b align-top last:border-0"
            >
              <td className="px-3 py-1.5 whitespace-nowrap">{PATTERNS[sel.pattern]}</td>
              <td className="px-3 py-1.5" data-fed-retained>
                {sel.retained.map((c) => (
                  <div key={c.source} className="whitespace-nowrap">
                    {sources[c.source].label}{" "}
                    <span className="text-muted-foreground">
                      ~{fmt(c.estimatedCardinality)}
                    </span>
                  </div>
                ))}
                {sel.retained.length === 0 && (
                  <span className="font-sans text-muted-foreground">
                    none
                  </span>
                )}
              </td>
              <td className="px-3 py-1.5 text-muted-foreground" data-fed-pruned>
                {sel.pruned.map((s) => (
                  <div key={s} title={pruneReason(sel.pattern, sources[s])}>
                    <s>{sources[s].label}</s>{" "}
                    <span className="font-sans text-[11px]">
                      no {patternPredicate(sel.pattern)} partition
                    </span>
                  </div>
                ))}
              </td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

/** The left-deep join plan, one line per join. */
function PlanView({ selection, plan }: Explanation) {
  if (selection.some((pattern) => pattern.retained.length === 0)) {
    return (
      <p role="status" className="text-sm">
        No endpoint matches one of the required patterns. The query has no results, so
        nothing would be sent to any endpoint.
      </p>
    );
  }
  const [start] = plan.joinOrder;
  return (
    <div className="space-y-3">
      <ol className="space-y-2 text-[12px]" data-fed-plan={plan.joinOrder.join()}>
        <li className="flex flex-wrap items-center gap-2">
          <span className="w-14 shrink-0 text-right font-mono text-muted-foreground">
            start
          </span>
          <span className="font-mono">{PATTERNS[start]}</span>
          <span className="text-muted-foreground">
            most selective pattern, ~{fmt(selection[start].total)} rows
          </span>
        </li>
        {plan.steps.map((st, i) => (
          <li
            key={st.right}
            data-fed-step={st.algo}
            className="flex flex-wrap items-center gap-2"
          >
            <span className="w-14 shrink-0 text-right font-mono text-muted-foreground">
              join {i + 1}
            </span>
            <span
              className={cn(
                "inline-flex items-center rounded-full px-2 py-0.5 font-mono text-[11px] font-semibold ring-1",
                ALGO_STYLE[st.algo],
              )}
            >
              {st.algo}
            </span>
            <span className="font-mono">{PATTERNS[st.right]}</span>
            <span className="text-muted-foreground">
              → ~{fmt(st.cardinality)} rows · cost {fmt(st.cost)}
            </span>
          </li>
        ))}
      </ol>
      <p className="text-xs text-muted-foreground" data-fed-total={plan.totalCost}>
        Total estimated cost <span className="font-mono">{fmt(plan.totalCost)}</span>{" "}
        (abstract planner units), about{" "}
        <span className="font-mono">{fmt(plan.rootCardinality)}</span> result rows.
      </p>
    </div>
  );
}

function PlannerBadge({
  state,
  ref,
}: {
  state: PlannerState["kind"];
  ref: React.Ref<HTMLSpanElement>;
}) {
  const badge = {
    loading: { variant: "muted", text: "Planner loading, captured output shown" },
    live: { variant: "success", text: "Planner running in this tab" },
    captured: { variant: "warning", text: "Captured output" },
  } as const;
  return (
    <Badge
      ref={ref}
      tabIndex={-1}
      role="status"
      variant={badge[state].variant}
      data-fed-state={state}
    >
      {state === "loading" && (
        <Loader2 className="size-3 animate-spin" aria-hidden="true" />
      )}
      {badge[state].text}
    </Badge>
  );
}

export function FederationPlayground() {
  const status = React.useRef<HTMLSpanElement>(null);
  const [state, setState] = React.useState<PlannerState>({ kind: "loading" });
  const [sources, setSources] = React.useState(SOURCES);
  const [options, setOptions] = React.useState(DEFAULT_OPTIONS);

  const load = React.useCallback(() => {
    loadPlanner().then(
      (planner) => setState({ kind: "live", planner }),
      (e: unknown) => setState({ kind: "captured", reason: message(e) }),
    );
  }, []);
  React.useEffect(load, [load]);

  const answer = React.useMemo(
    () => explain(state, sources, options),
    [state, sources, options],
  );
  const preset = scenarioFor(options);
  const edited = sources !== SOURCES || options !== DEFAULT_OPTIONS;

  const setSource = (i: number, next: FedSource) =>
    setSources((all) => all.map((s, j) => (j === i ? next : s)));

  return (
    <div className="space-y-8">
      <section className="space-y-3">
        <div className="flex flex-wrap items-center gap-2">
          <Database className="size-5 text-primary" aria-hidden="true" />
          <h2 className="text-xl font-semibold">Three endpoints, one query</h2>
          <PlannerBadge ref={status} state={state.kind} />
          <Button
            size="sm"
            variant="outline"
            className="ml-auto"
            disabled={!edited}
            onClick={() => {
              status.current?.focus();
              setSources(SOURCES);
              setOptions(DEFAULT_OPTIONS);
            }}
          >
            <RotateCcw aria-hidden="true" />
            Reset
          </Button>
        </div>
        {state.kind === "captured" && (
          <div className="flex flex-wrap items-center gap-3 rounded-lg border bg-muted/40 p-3 text-sm">
            <p className="min-w-0 flex-1 [overflow-wrap:anywhere]">
              The planner bundle did not load ({state.reason}). This is its captured output for
              the sample below, so the descriptors cannot be edited.
            </p>
            <Button
              size="sm"
              variant="outline"
              onClick={() => {
                status.current?.focus();
                setState({ kind: "loading" });
                load();
              }}
            >
              Try again
            </Button>
          </div>
        )}
        <p className="measure text-sm text-muted-foreground">
          By default, this query uses the triple counts for creator, name and knows, plus the
          numbers in the characteristic set that pairs name with knows.
        </p>
        <pre
          tabIndex={0}
          aria-label="The federated query"
          className="overflow-x-auto rounded-lg border bg-muted/40 p-3 font-mono text-[12.5px] leading-relaxed"
        >
          {FED_QUERY}
        </pre>
        <fieldset
          disabled={state.kind !== "live"}
          aria-label="Endpoint descriptors"
          className="grid gap-3 disabled:opacity-80 lg:grid-cols-3"
        >
          {sources.map((s, i) => (
            <SourceCard key={s.endpoint} source={s} onChange={(next) => setSource(i, next)} />
          ))}
        </fieldset>
      </section>

      <section className="space-y-3">
        <div className="flex flex-wrap items-center gap-2">
          <Filter className="size-5 text-primary" aria-hidden="true" />
          <h2 className="text-xl font-semibold">1 · Source selection: prune, never lose</h2>
        </div>
        <p className="measure text-sm text-muted-foreground">
          An endpoint is dropped for a pattern only when its descriptor{" "}
          <em>proves</em> it holds no match (HiBISCuS-style pruning). If several endpoints might
          hold matches, the pattern goes to all of them. The row estimates come from the declared
          counts.
        </p>
        {typeof answer === "string" ? (
          <p
            role="alert"
            className="rounded-lg border border-destructive/30 bg-destructive/5 p-3 text-sm text-destructive"
          >
            No plan: {answer}
          </p>
        ) : (
          <SelectionTable sources={sources} selection={answer.selection} />
        )}
      </section>

      <section className="space-y-3">
        <div className="flex flex-wrap items-center gap-2">
          <ListTree className="size-5 text-primary" aria-hidden="true" />
          <h2 className="text-xl font-semibold">2 · Join planning: bind, hash or stream</h2>
        </div>
        <p className="measure text-sm text-muted-foreground">
          The planner starts from the most selective pattern and prices each join two ways: a{" "}
          <strong className="text-foreground">bind join</strong> (one bound request per row) or a{" "}
          <strong className="text-foreground">hash join</strong> (scan both sides once, join
          locally). A large hash join can run as a streaming join.
        </p>
        <div role="group" aria-label="Cost model presets" className="flex flex-wrap gap-2">
          {SCENARIOS.map((sc) => (
            <button
              key={sc.id}
              type="button"
              aria-pressed={sc === preset}
              onClick={() => setOptions(sc.options)}
              className={cn(
                "rounded-full px-3 py-1.5 text-left text-[12.5px] ring-1 outline-none transition-colors focus-visible:ring-2 focus-visible:ring-ring",
                sc === preset
                  ? "bg-primary/10 text-primary ring-primary/30"
                  : "bg-muted/40 text-muted-foreground ring-foreground/10 hover:bg-muted",
              )}
            >
              {sc.label}
            </button>
          ))}
        </div>
        <fieldset
          disabled={state.kind !== "live"}
          aria-label="Plan options"
          className="flex flex-wrap items-end gap-4 text-[12px] disabled:opacity-80"
        >
          <div className="space-y-1">
            <span aria-hidden="true" className="block text-muted-foreground">
              Request cost
            </span>
            <NumberField
              label="Request cost"
              whole={false}
              className="w-28"
              value={options.requestCost}
              onChange={(requestCost) => setOptions((o) => ({ ...o, requestCost }))}
            />
          </div>
          <div className="space-y-1">
            <span aria-hidden="true" className="block text-muted-foreground">
              Streaming threshold (rows)
            </span>
            <NumberField
              label="Streaming threshold (rows)"
              whole={false}
              className="w-40"
              value={options.streamThreshold}
              onChange={(streamThreshold) => setOptions((o) => ({ ...o, streamThreshold }))}
            />
          </div>
          <label className="flex items-center gap-2 py-1">
            <input
              type="checkbox"
              checked={options.usePredicateSelectivity}
              onChange={(e) =>
                setOptions((o) => ({ ...o, usePredicateSelectivity: e.target.checked }))
              }
              className="size-4 accent-[var(--primary)]"
            />
            Use distinct subject and object counts for non-star joins
          </label>
        </fieldset>
        {typeof answer !== "string" && (
          <Card>
            <CardContent className="space-y-3">
              <PlanView {...answer} />
              {/* The captions describe the sample, so they go once its descriptors change. */}
              {preset && sources === SOURCES && (
                <p className="text-xs text-muted-foreground">{preset.caption}</p>
              )}
            </CardContent>
          </Card>
        )}
      </section>

      <section className="space-y-3">
        <div className="flex flex-wrap items-center gap-2">
          <ShieldCheck className="size-5 text-primary" aria-hidden="true" />
          <h2 className="text-xl font-semibold">Execution is not part of this demo</h2>
        </div>
        <p className="measure text-sm text-muted-foreground">
          The endpoints above are made up, and this page never contacts a remote endpoint: it
          stops at the plan. Running a plan is the native crates&rsquo; job.{" "}
          <code className="font-mono">sparq-engine-service</code> runs SPARQL 1.1{" "}
          <code className="font-mono">SERVICE</code> behind a deny-by-default egress allowlist
          checked on the resolved IP, and <code className="font-mono">sparq-fedclient</code>{" "}
          streams results from SPARQL, brTPF and TPF sources.
        </p>
      </section>
    </div>
  );
}
