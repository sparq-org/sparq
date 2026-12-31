"use client";

import * as React from "react";
import {
  connectionSafetyWarnings, fetchPlanningDescriptors, hasBlockingWarning, loadFedClientModule,
} from "@sparq/client";
import { Plus, Telescope } from "lucide-react";

import { Button } from "@/components/ui/button";
import { message } from "@/components/workbench/dataset-tool";
import { PlanTree } from "@/components/workbench/plan-tree";
import { WorkbenchSparqlEditor } from "@/components/workbench/sparql-editor";
import { basePath } from "@/lib/base-path";
import {
  EMPTY_SOURCE, joinTree, mergeDescriptors, operations, planFederation, requestGroups, SAMPLE_QUERY, SAMPLE_SOURCES,
  type AskStep, type FederatedPlan, type Operation, type SourceDraft,
} from "@/lib/federated-plan";
import { formatCardinality } from "@/lib/plan-view";

const field = "mt-1 block w-full rounded-md border bg-background p-1.5 font-mono text-xs";
const interfaces = { sparql: "SPARQL", brtpf: "brTPF", tpf: "TPF" };
const maxSources = 32;

function SourceEditor({ draft, number, focus, change, remove }: {
  draft: SourceDraft;
  number: number;
  focus: boolean;
  change: (draft: SourceDraft) => void;
  remove: () => void;
}) {
  const [typed, setTyped] = React.useState(false);
  const [notice, setNotice] = React.useState("");
  const [reading, setReading] = React.useState(false);
  const request = React.useRef<AbortController | null>(null);
  const url = React.useRef<HTMLInputElement>(null);
  const warnings = draft.url ? connectionSafetyWarnings({ url: draft.url }) : [];
  const canRead = typed && draft.url.trim() !== "" && !hasBlockingWarning(warnings) && !reading;
  React.useEffect(() => {
    if (focus) url.current?.focus();
    return () => request.current?.abort();
  }, [focus]);

  function edit(patch: Partial<SourceDraft>) {
    request.current?.abort();
    setReading(false);
    setNotice("");
    change({ ...draft, ...patch });
  }
  async function read() {
    if (!canRead) return;
    const controller = new AbortController();
    request.current = controller;
    setReading(true);
    setNotice("");
    try {
      const documents = await fetchPlanningDescriptors(draft.url, controller.signal);
      if (controller.signal.aborted) return;
      const { source, notice } = mergeDescriptors(draft, documents);
      change(source);
      setNotice(notice);
    } catch (e) {
      if (!controller.signal.aborted) setNotice(message(e));
    } finally {
      if (!controller.signal.aborted) setReading(false);
    }
  }
  return (
    <fieldset className="min-w-0 space-y-2 rounded-md border p-2" data-fed-source={number}>
      <legend className="px-1 font-semibold">Source {number}</legend>
      <label className="block">Endpoint URL
        <input ref={url} type="url" spellCheck={false} className={field} value={draft.url}
          onChange={(e) => { setTyped(true); edit({ url: e.target.value }); }} />
      </label>
      <div className="grid grid-cols-2 gap-2">
        <label>Interface
          <select className={field} value={draft.interface}
            onChange={(e) => edit({ interface: e.target.value as SourceDraft["interface"] })}>
            {Object.entries(interfaces).map(([key, name]) => <option key={key} value={key}>{name}</option>)}
          </select>
        </label>
        {draft.interface === "brtpf" && (
          <label>Max bindings
            <input className={field} inputMode="numeric" placeholder="1" value={draft.maxBindings}
              onChange={(e) => edit({ maxBindings: e.target.value })} />
          </label>
        )}
      </div>
      <label className="block">Service description
        <textarea rows={3} className={field} value={draft.serviceDescription} spellCheck={false}
          onChange={(e) => edit({ serviceDescription: e.target.value })} />
      </label>
      <label className="block">VoID
        <textarea rows={4} className={field} value={draft.void} spellCheck={false}
          onChange={(e) => edit({ void: e.target.value })} />
      </label>
      {warnings.filter((w) => w.level !== "info").map((w) =>
        <p key={w.code} className="text-muted-foreground">{w.message}</p>,
      )}
      <div className="flex flex-wrap items-center justify-between gap-1">
        <Button size="sm" variant="outline" onClick={read} aria-disabled={!canRead}>
          {reading ? "Reading…" : "Read descriptors"}
        </Button>
        <Button size="sm" variant="ghost" onClick={remove} aria-label={`Remove source ${number}`}>Remove</Button>
      </div>
      <p role="status" className="break-words text-muted-foreground">
        {notice || (!typed && draft.url ? "Enter your own URL to read descriptors." : "")}
      </p>
    </fieldset>
  );
}

const rows = (n: number | null) => n === null ? "No statistics" : formatCardinality(n);
const numbers = (ids: number[]) => ids.length ? ids.map((id) => id + 1).join(", ") : "None";
const plural = (word: string, ids: number[]) => `${word}${ids.length === 1 ? "" : "s"} ${numbers(ids)}`;

function Operations({ list }: { list: Operation[] }) {
  return (
    <ol className="list-inside list-decimal space-y-1">
      {list.map(({ operator, inputs }, i) => {
        const steps = inputs.filter((input) => typeof input === "number");
        const simple = steps.length === inputs.length;
        return (
          <li key={i} className="[overflow-wrap:anywhere]">
            <span className="font-mono">{operator || "Result"}</span>
            {simple && steps.length > 0 && ` · ${plural("Step", steps)}`}
            {!simple && inputs.map((input, j) => (
              <div key={j} className="ml-4 mt-1 border-l pl-2">
                {typeof input === "number" ? `Step ${input + 1}` : <Operations list={input} />}
              </div>
            ))}
          </li>
        );
      })}
    </ol>
  );
}

function AskedSources({ step, number }: { step: AskStep; number: number }) {
  const { selection, filters, plan, values } = step;
  const requests = React.useMemo(() => requestGroups(step.requests), [step]);
  const missing = selection.flatMap(({ kept }, i) => kept.length ? [] : [i]);
  return (
    <>
      {values.length > 0 && (
        <p>Asked for the values of {values.map((v) => `?${v}`).join(", ")} from the steps before.</p>
      )}
      {step.repeated && <p>Repeated until there are no new values.</p>}
      <div className="overflow-auto rounded-md border">
        <table aria-label={`Source selection for step ${number}`} className="w-full text-left">
          <thead className="bg-muted">
            <tr>
              <th scope="col" className="p-2">Pattern</th>
              <th scope="col" className="p-2">Kept sources (estimated rows)</th>
              <th scope="col" className="p-2">Pruned sources</th>
            </tr>
          </thead>
          <tbody>
            {selection.map(({ text, kept, pruned }, i) => (
              <tr key={i} className="border-t align-top">
                <th scope="row" className="p-2 font-mono font-normal [overflow-wrap:anywhere]">{i + 1}. {text}</th>
                <td className="p-2">{kept.map((c) =>
                  `${c.source + 1} (${rows(c.estimatedRows)})`).join(", ") || "None"}</td>
                <td className="p-2">{numbers(pruned)}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      {plan && plan.joinOrder.length > 1 && (
        <>
          <h4 className="font-semibold">Join tree</h4>
          <p>{plan.estimatedCost === null ? "No statistics" : `Estimated cost ${formatCardinality(plan.estimatedCost)}`}
            {" · "}Pattern order {numbers(plan.joinOrder)}</p>
          <div className="overflow-auto rounded-md border">
            <div className="min-w-[42rem]">
              <PlanTree tree={joinTree(plan.root)} analyzed={false} source="federated" />
            </div>
          </div>
        </>
      )}
      {filters.length > 0 && (
        <>
          <h4 className="font-semibold">Filters</h4>
          <ol className="list-inside list-decimal font-mono [overflow-wrap:anywhere]">
            {filters.map((filter, i) => <li key={i}>{filter}</li>)}
          </ol>
        </>
      )}
      <h4 className="font-semibold">Requests</h4>
      {requests.length === 0 && (
        <p>{missing.length ? `No source has triples for ${plural("pattern", missing)}, so none is asked.` : "No requests."}</p>
      )}
      {requests.map((r, i) => (
        <div key={i} className="space-y-1" data-fed-request={r.sources.map((id) => id + 1).join(" ")}>
          <p>To {plural("source", r.sources)} · {!plan ? "Whole step"
            : r.fragment ? "Fragment" : r.exclusive ? "Exclusive group" : "Multi-source pattern"}
            {" · "}{plural("Pattern", r.patterns)}</p>
          <pre className="whitespace-pre-wrap rounded-md bg-muted/40 p-2 [overflow-wrap:anywhere]">
            {r.fragment ? selection[r.patterns[0]].text : r.query}
          </pre>
          {filters.length > 0 && (
            <p>Pushed filters · {numbers(r.pushedFilters)}. Filters kept local · {numbers(r.localFilters)}.</p>
          )}
        </div>
      ))}
    </>
  );
}

function PlanResult({ result }: { result: FederatedPlan }) {
  return (
    <section className="min-w-0 space-y-3 border-t pt-3" data-fed-result="" aria-label="Federated plan result">
      <p>Rows and costs are estimates. Sources without predicate partitions stay in consideration. A real
        run skips the steps for which no values are left.</p>
      <ul className="space-y-1">
        {result.sources.map((source, i) => (
          <li key={i} className="[overflow-wrap:anywhere]">
            <span className="font-medium">Source {i + 1} · {interfaces[source.interface]} · {source.url}</span>
            {!source.hasPartitions && " No predicate partitions provided."}
            {source.interface !== "sparql" && " One pattern per request."}
            {source.interface === "brtpf" && ` Up to ${source.bindBlockSize} bindings per request.`}
          </li>
        ))}
      </ul>
      {result.steps.map((step, i) => {
        const local = "local" in step;
        const asked = local ? [] : [...new Set(step.requests.map((r) => r.source))].sort((a, b) => a - b);
        const place = local ? "At the client" : asked.length ? plural("Source", asked) : "No source";
        return (
          <section key={i} className="min-w-0 space-y-2 rounded-md border p-2" data-fed-step={i + 1}>
            <h3 className="text-sm font-semibold">Step {i + 1} · {place}</h3>
            {local ? <Operations list={operations(step.local)} /> : <AskedSources step={step} number={i + 1} />}
          </section>
        );
      })}
    </section>
  );
}

export function FederatedPlanPanel() {
  const [query, setQuery] = React.useState(SAMPLE_QUERY);
  const [sources, setSources] = React.useState(() => SAMPLE_SOURCES.map((draft, id) => ({ draft, id })));
  const nextId = React.useRef(SAMPLE_SOURCES.length);
  const addButton = React.useRef<HTMLButtonElement>(null);
  const [running, setRunning] = React.useState(false);
  const [last, setLast] = React.useState<{ input: object; result?: FederatedPlan; error?: string }>();
  const input = React.useMemo(() => ({ sources, query }), [sources, query]);
  const current = last?.input === input ? last : undefined;
  async function plan() {
    if (running || !sources.length) return;
    setRunning(true);
    setLast(undefined);
    try {
      const api = await loadFedClientModule(basePath());
      const result = planFederation(api, query, sources.map((s) => s.draft));
      setLast({ input, result });
    } catch (e) {
      setLast({ input, error: message(e) });
    } finally {
      setRunning(false);
    }
  }
  function add() {
    if (sources.length >= maxSources) return;
    const id = nextId.current++;
    setSources((rows) => [...rows, { id, draft: EMPTY_SOURCE }]);
  }
  return (
    <div data-tool-panel="federated-plan" className="h-full space-y-3 overflow-auto p-3 text-xs">
      <h2 className="text-sm font-semibold">Federated plan</h2>
      <p>This tool plans a query locally and never executes it. The plan lists the steps in order, with the
        requests to each source.</p>
      <div className="flex h-44 min-h-28 resize-y flex-col overflow-hidden rounded-md border focus-within:ring-2 focus-within:ring-ring">
        <WorkbenchSparqlEditor
          ariaLabel="Federated query" tabIndents={false} value={query} onChange={setQuery}
          onKeyDown={(e) => {
            if ((e.ctrlKey || e.metaKey) && e.key === "Enter") { e.preventDefault(); void plan(); }
          }}
        />
      </div>
      <div className="flex flex-wrap items-center gap-2">
        <Button size="sm" onClick={plan} aria-disabled={running || !sources.length} data-fed-plan="">
          <Telescope aria-hidden /> Plan query
        </Button>
        <Button size="sm" ref={addButton} variant="outline" aria-disabled={sources.length >= maxSources} onClick={add}>
          <Plus aria-hidden /> Add source
        </Button>
        <span role="status">
          {running ? "Planning…" : sources.length >= maxSources ? `At most ${maxSources} sources.`
            : !sources.length ? "Add a source to plan a query." : current?.result ? "Plan ready below." : ""}
        </span>
      </div>
      {current?.error && <p role="alert" className="break-words text-destructive">{current.error}</p>}
      <p>The three sample sources are editable. Paste optional Turtle or N-Triples. Only Read descriptors
        contacts a URL you enter. It reads the service description and /.well-known/void into empty fields.</p>
      <div className="grid gap-2 md:grid-cols-2 xl:grid-cols-3">
        {sources.map(({ draft, id }, i) => (
          <SourceEditor
            key={id} draft={draft} number={i + 1} focus={id >= SAMPLE_SOURCES.length}
            change={(next) => setSources((rows) => rows.map((r) => r.id === id ? { id, draft: next } : r))}
            remove={() => {
              addButton.current?.focus();
              setSources((rows) => rows.filter((r) => r.id !== id));
            }}
          />
        ))}
      </div>
      {current?.result && <PlanResult result={current.result} />}
    </div>
  );
}
