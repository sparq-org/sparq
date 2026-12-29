"use client";

// [FABLE-5] sq-ixc3.15 — the ODRL policy tool: author/validate a policy, evaluate a request,
// and preview the access-controlled result set per requester NEXT TO the ungated rows.
//
import * as React from "react";
import { Scale, Loader2, Play } from "lucide-react";

import { Button } from "@/components/ui/button";
import { Badge } from "@/components/ui/badge";
import { cn } from "@/lib/utils";
import { TIER_META } from "@/data/tools";
import { basePath } from "@/lib/base-path";
import { PolicyAnalysis } from "@/components/workbench/policy-analysis";
import { TermTable } from "@/components/workbench/term-table";
import { WorkbenchSparqlEditor } from "@/components/workbench/sparql-editor";
import { WorkbenchTurtleEditor } from "@/components/workbench/turtle-editor";
import { recordAppError } from "@/lib/app-errors";
import { useEngine } from "@/lib/engine-context";
import { queryUsesService } from "@/lib/federation";
import { isTauriRuntime, nativeOdrlPreview } from "@/lib/tauri-ipc";
import {
  ODRL_ACTIONS,
  SAMPLE_DATASET_TRIG,
  SAMPLE_POLICY_TTL,
  SAMPLE_TARGET,
  SAMPLE_REQUESTERS,
  SAMPLE_QUERY,
  hiddenGraphs,
  describeMalformedPolicy,
  type OdrlPreviewResult,
  type OdrlPane,
} from "@/lib/odrl";
import { isAskResult, loadPolicyModule, loadSparq, termValue, type SparqlResults } from "@sparq/client";

// [FABLE-5] sq-qgkwy.2 — the override lives in the sibling `.meta.ts` (eagerly bundled for the
// rail/tab honesty read path) so THIS panel module can stay behind a lazy dynamic import().
// Re-exported here so the panel file remains the tool's single import surface.
export { ODRL_TOOL_OVERRIDE } from "@/components/workbench/odrl-tool.meta";

// ---------------------------------------------------------------------------
// State shapes.
// ---------------------------------------------------------------------------

type RunState =
  | { kind: "idle" }
  | { kind: "running" }
  | { kind: "result"; preview: OdrlPreviewResult }
  | { kind: "error"; message: string };

type DatasetSource = "sample" | "store";

/** Parse a pane's SPARQL-JSON, or `null` when it is not a SELECT document. */
function parseSelect(json: string): SparqlResults | null {
  try {
    const parsed = JSON.parse(json) as SparqlResults;
    return isAskResult(parsed) ? null : parsed;
  } catch {
    return null;
  }
}

// ---------------------------------------------------------------------------
// Small render helpers.
// ---------------------------------------------------------------------------

/** A highlighting editor sized as one resizable field of the form. */
function LabeledEditor({
  editor: Editor,
  label,
  value,
  onChange,
  hook,
  height,
}: {
  editor: typeof WorkbenchTurtleEditor | typeof WorkbenchSparqlEditor;
  label: string;
  value: string;
  onChange: (v: string) => void;
  hook: `data-${string}`;
  /** Tailwind height class for the initial size. */
  height: string;
}) {
  return (
    <div className="flex flex-col gap-1">
      <span className="text-xs font-medium text-muted-foreground">{label}</span>
      <Editor
        value={value}
        onChange={onChange}
        ariaLabel={label}
        textareaData={{ [hook]: "" }}
        tabIndents={false}
        className={cn(
          "min-h-16 flex-none resize-y overflow-hidden rounded-md border focus-within:ring-2 focus-within:ring-ring",
          height,
        )}
      />
    </div>
  );
}

/** A compact bindings table for one pane (fail-closed: renders exactly what came back). */
function PaneTable({ results }: { results: SparqlResults }) {
  const vars = results.head?.vars ?? [];
  const rows = results.results?.bindings ?? [];
  return (
    <TermTable
      label="Preview results"
      columns={vars.map((v) => `?${v}`)}
      count={rows.length}
      row={(i) => vars.map((v) => termValue(rows[i][v]) ?? "")}
    />
  );
}

/** One requester's gated pane: decision, hidden-graph diff, and the gated rows. */
function RequesterPane({
  pane,
  ungated,
  index,
}: {
  pane: OdrlPane;
  ungated: SparqlResults | null;
  index: number;
}) {
  const gated = parseSelect(pane.results_json);
  const hidden = ungated && gated ? hiddenGraphs(ungated, gated) : [];
  const suffix = index === 0 ? "a" : index === 1 ? "b" : String(index);
  return (
    <div
      className="flex min-w-0 flex-1 flex-col rounded-md border"
      {...{ [`data-odrl-pane-${suffix}`]: "" }}
    >
      <div className="flex items-center gap-2 border-b bg-card px-2 py-1.5">
        <span className="min-w-0 flex-1 truncate font-mono text-xs" title={pane.requester}>
          {pane.requester}
        </span>
        <Badge
          variant={pane.allow ? "success" : "muted"}
          {...{ [`data-odrl-decision-${suffix}`]: pane.allow ? "allow" : "deny" }}
        >
          {pane.allow ? "Allow" : "Deny"}
        </Badge>
      </div>
      {(pane.matched_rules.length > 0 || pane.unmet_constraints.length > 0) && (
        <div className="space-y-0.5 border-b px-2 py-1.5 text-[11px] text-muted-foreground">
          {pane.matched_rules.map((r) => (
            <p key={r} className="truncate" title={r}>
              matched: <span className="font-mono">{r}</span>
            </p>
          ))}
          {pane.unmet_constraints.map((c) => (
            <p key={c}>unmet: {c}</p>
          ))}
        </div>
      )}
      {hidden.length > 0 && (
        <p
          className="border-b px-2 py-1.5 text-[11px] text-[var(--warning)]"
          {...{ [`data-odrl-hidden-${suffix}`]: "" }}
        >
          Hidden vs ungated: {hidden.map((g) => `<${g}>`).join(", ")}
        </p>
      )}
      <div className="min-h-0 overflow-auto">
        {gated ? (
          <PaneTable results={gated} />
        ) : (
          <pre className="whitespace-pre-wrap p-2 font-mono text-[11px]">{pane.results_json}</pre>
        )}
      </div>
      {pane.bridge_notes.length > 0 && (
        <details className="border-t px-2 py-1 text-[11px] text-muted-foreground">
          <summary className="cursor-pointer">Per-graph verdicts ({pane.bridge_notes.length})</summary>
          <ul className="space-y-0.5 pt-1">
            {pane.bridge_notes.map((n, i) => (
              <li key={i} className="break-all font-mono">
                {n}
              </li>
            ))}
          </ul>
        </details>
      )}
    </div>
  );
}

// ---------------------------------------------------------------------------
// Main panel.
// ---------------------------------------------------------------------------

export function OdrlTool() {
  const native = isTauriRuntime();
  const { snapshotStore, storeEpoch } = useEngine();

  const [policy, setPolicy] = React.useState(SAMPLE_POLICY_TTL);
  const [compare, setCompare] = React.useState(
    "@prefix odrl: <http://www.w3.org/ns/odrl/2/> .\n<urn:b> a odrl:Set ; odrl:permission [ odrl:action odrl:read ] .",
  );
  const [datasetSource, setDatasetSource] = React.useState<DatasetSource>("sample");
  const [sampleDataset, setSampleDataset] = React.useState(SAMPLE_DATASET_TRIG);
  const [action, setAction] = React.useState(ODRL_ACTIONS[0].iri);
  const [target, setTarget] = React.useState(SAMPLE_TARGET);
  const [requesterA, setRequesterA] = React.useState<string>(SAMPLE_REQUESTERS[0]);
  const [requesterB, setRequesterB] = React.useState<string>(SAMPLE_REQUESTERS[1]);
  const [query, setQuery] = React.useState(SAMPLE_QUERY);
  const [last, setLast] = React.useState<{ input: object; state: RunState }>();
  const serial = React.useRef(0);
  const tier = TIER_META[native ? "live-native" : "live-new-wasm"];
  const dataset = datasetSource === "sample" ? sampleDataset : storeEpoch;
  const input = React.useMemo(() => ({
    policy, action, target, requesters: [requesterA, requesterB], query, dataset,
  }), [policy, action, target, requesterA, requesterB, query, dataset]);
  const run: RunState = last?.input === input ? last.state : { kind: "idle" };

  async function onRun() {
    if (run.kind === "running") return;
    const id = ++serial.current;
    setLast({ input, state: { kind: "running" } });
    try {
      const data = typeof dataset === "string" ? dataset : snapshotStore();
      if (data === null) throw new Error("Could not snapshot the workspace.");
      const args = { ...input, dataset: data, format: datasetSource === "sample" ? "trig" : "nquads" };
      let preview;
      if (native) {
        preview = await nativeOdrlPreview(args);
        if (!preview) throw new Error("The desktop preview command is unavailable.");
      } else {
        if (queryUsesService(query)) throw new Error("The browser cannot run SERVICE. Remove it from the query.");
        const [Store, module, { previewPolicy }] = await Promise.all([
          loadSparq({ basePath: basePath() }), loadPolicyModule(basePath()), import("@/lib/odrl-web"),
        ]);
        preview = previewPolicy(Store, module, args);
      }
      if (serial.current === id) setLast({ input, state: { kind: "result", preview } });
    } catch (err) {
      recordAppError("policy", err);
      if (serial.current === id) {
        const message = err instanceof Error ? err.message : String(err);
        setLast({ input, state: { kind: "error", message } });
      }
    }
  }

  return (
    <div data-tool-panel="odrl" className="h-full scroll-pt-32 overflow-auto">
      <div className="sticky top-0 z-20 flex flex-wrap items-center gap-2 border-b bg-card px-3 py-1.5">
        <Scale className="size-4 text-primary" aria-hidden />
        <h2 className="text-sm font-semibold">Policies (ODRL)</h2>
        {tier && (
          <span
            className="flex items-center gap-1.5 text-[11px] text-muted-foreground"
            data-odrl-tier=""
          >
            <span className={cn("size-2 rounded-full", tier.dot)} aria-hidden />
            {tier.label}
          </span>
        )}
        <span role="status" className="text-xs text-muted-foreground">
          {run.kind === "result" ? "Results below." : run.kind === "error" ? "Error below." : ""}
        </span>
        <Button
          size="sm"
          onClick={onRun}
          aria-disabled={run.kind === "running"}
          data-odrl-run=""
          className="ml-auto"
        >
          {run.kind === "running" ? <Loader2 className="animate-spin" /> : <Play />}
          Evaluate + preview
        </Button>
        <p className="w-full text-xs text-muted-foreground" data-odrl-verdict-note="">
          This preview shows the policy’s own verdict for each requester. It does not enforce access
          control. A server also applies its own access rules, so its answers can differ.
        </p>
      </div>

      <div className="grid gap-3 p-3 md:grid-cols-2">
        <LabeledEditor
          editor={WorkbenchTurtleEditor}
          label="ODRL policy A (Turtle)"
          value={policy}
          onChange={setPolicy}
          hook="data-odrl-policy"
          height="h-56"
        />
        <LabeledEditor
          editor={WorkbenchTurtleEditor}
          label="Compare with policy B (Turtle)"
          value={compare}
          onChange={setCompare}
          hook="data-odrl-compare"
          height="h-56"
        />
      </div>
      <PolicyAnalysis policy={policy} compare={compare} onChange={setPolicy} />

      <div className="grid gap-3 p-3 md:grid-cols-2">
        <div className="flex flex-col gap-2">
          <div className="flex items-center gap-3 text-xs">
            <span className="font-medium text-muted-foreground">Dataset</span>
            <label className="flex items-center gap-1">
              <input
                type="radio"
                name="odrl-dataset-source"
                checked={datasetSource === "sample"}
                onChange={() => setDatasetSource("sample")}
                data-odrl-source-sample=""
              />
              Sample (two named graphs)
            </label>
            <label className="flex items-center gap-1">
              <input
                type="radio"
                name="odrl-dataset-source"
                checked={datasetSource === "store"}
                onChange={() => setDatasetSource("store")}
                data-odrl-source-store=""
              />
              Live store snapshot
            </label>
          </div>
          {datasetSource === "sample" ? (
            <LabeledEditor
              editor={WorkbenchTurtleEditor}
              label="Sample dataset (TriG)"
              value={sampleDataset}
              onChange={setSampleDataset}
              hook="data-odrl-dataset"
              height="h-60"
            />
          ) : (
            <p className="rounded-md border bg-card p-2 text-xs text-muted-foreground">
              The preview reads a snapshot of the workspace when you run it. Each named graph
              needs a read grant. The gated default graph starts empty.
            </p>
          )}
        </div>
        <div className="space-y-3">
          <div className="grid gap-3 lg:grid-cols-2">
            <div className="flex flex-col gap-1">
              <label htmlFor="odrl-action" className="text-xs font-medium text-muted-foreground">
                Action
              </label>
              <select
                id="odrl-action"
                data-odrl-action=""
                value={action}
                onChange={(e) => setAction(e.target.value)}
                className="rounded-md border bg-background px-2 py-1.5 font-mono text-xs outline-none focus:ring-2 focus:ring-ring"
              >
                {ODRL_ACTIONS.map((a) => (
                  <option key={a.iri} value={a.iri}>
                    odrl:{a.label}
                  </option>
                ))}
              </select>
            </div>
            {(
              [
                ["Target (named graph IRI)", target, setTarget, "data-odrl-target"],
                ["Requester A (WebID)", requesterA, setRequesterA, "data-odrl-requester-a"],
                ["Requester B (WebID)", requesterB, setRequesterB, "data-odrl-requester-b"],
              ] as const
            ).map(([label, value, set, hook]) => (
              <div key={hook} className="flex flex-col gap-1">
                <span className="text-xs font-medium text-muted-foreground">{label}</span>
                <input
                  {...{ [hook]: "" }}
                  value={value}
                  onChange={(e) => set(e.target.value)}
                  spellCheck={false}
                  aria-label={label}
                  className="rounded-md border bg-background px-2 py-1.5 font-mono text-xs outline-none focus:ring-2 focus:ring-ring"
                />
              </div>
            ))}
          </div>

          <LabeledEditor
            editor={WorkbenchSparqlEditor}
            label="SPARQL query (run ungated + per requester through the gated view)"
            value={query}
            onChange={setQuery}
            hook="data-odrl-query"
            height="h-28"
          />
        </div>
      </div>

      {/* Results. */}
      <div className="flex min-h-0 flex-1 flex-col gap-3 border-t p-3">
        {run.kind === "idle" && (
          <p className="text-sm text-muted-foreground">
            Evaluate the request and preview the gated result set per requester.
          </p>
        )}
        {run.kind === "running" && <p className="text-sm text-muted-foreground">Running…</p>}
        {run.kind === "error" && (
          <pre
            data-odrl-error=""
            className="whitespace-pre-wrap font-mono text-xs text-destructive"
          >
            {run.message}
          </pre>
        )}
        {run.kind === "result" && <PreviewResult preview={run.preview} />}
      </div>
    </div>
  );
}

function PreviewResult({ preview }: { preview: OdrlPreviewResult }) {
  const ungated = parseSelect(preview.ungated_json);
  return (
    <>
      {/* Policy validation status — malformed ⇒ the deny-everything banner, reason verbatim. */}
      {preview.policy_ok ? (
        <p className="text-xs text-muted-foreground" data-odrl-policy-ok="">
          Policy parsed · {preview.permissions} permission(s), {preview.prohibitions} prohibition(s).
          {preview.refused && " Policy refused. Its conflict strategy cannot be honored. No graphs are granted."}
        </p>
      ) : (
        <pre
          data-odrl-policy-error=""
          className="whitespace-pre-wrap rounded-md border border-destructive/50 bg-card p-2 font-mono text-xs text-destructive"
        >
          {describeMalformedPolicy(preview.policy_error ?? "unknown parse error")}
        </pre>
      )}

      {/* The two gated panes, side by side. */}
      <div className="flex flex-col gap-3 lg:flex-row">
        {preview.panes.map((pane, i) => (
          <RequesterPane key={pane.requester + i} pane={pane} ungated={ungated} index={i} />
        ))}
      </div>

      {/* The ungated pane: what the raw dataset answers with no gating at all. */}
      <div className="rounded-md border" data-odrl-pane-ungated="">
        <p className="border-b bg-card px-2 py-1.5 text-xs font-medium text-muted-foreground">
          Ungated (no access control)
        </p>
        <div className="overflow-auto">
          {ungated ? (
            <PaneTable results={ungated} />
          ) : (
            <pre className="whitespace-pre-wrap p-2 font-mono text-[11px]">
              {preview.ungated_json}
            </pre>
          )}
        </div>
      </div>
    </>
  );
}
