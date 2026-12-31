"use client";

import * as React from "react";
import dynamic from "next/dynamic";
import { loadProvModule } from "@sparq/client";
import { Copy, Download, Play, Plus } from "lucide-react";

import { Button } from "@/components/ui/button";
import { message } from "@/components/workbench/dataset-tool";
import { MissingAnswer } from "@/components/workbench/missing-answer";
import { WorkbenchSparqlEditor } from "@/components/workbench/sparql-editor";
import { TermTable } from "@/components/workbench/term-table";
import { basePath } from "@/lib/base-path";
import { downloadText } from "@/lib/download";
import { useEngine } from "@/lib/engine-context";
import {
  deriveGraph, LINEAGE_QUERY, lineageDataset, lineageOptions, namedInputs, type Derivation,
} from "@/lib/lineage";
import { useWorkspace } from "@/lib/workspace-context";

const GraphView = dynamic(() => import("./graph-view").then((m) => m.GraphView));

function RecordView({ result }: { result: Derivation }) {
  const [notice, setNotice] = React.useState("");
  async function copy() {
    try {
      await navigator.clipboard.writeText(result.turtle);
      setNotice("Turtle copied.");
    } catch {
      setNotice("Clipboard unavailable. Select and copy the Turtle below.");
    }
  }
  return (
    <section aria-label="PROV-O record" className="space-y-2">
      <h3 className="text-sm font-medium">PROV-O record</h3>
      <p>The activity label gives the query form. Follow the association to the plan for the query text.</p>
      <dl className="grid grid-cols-[auto_1fr] gap-x-2 gap-y-1 [overflow-wrap:anywhere]">
        <dt>Activity</dt><dd className="font-mono" data-lineage-activity="">{result.activity}</dd>
        <dt>Entity</dt><dd className="font-mono" data-lineage-entity="">{result.entity}</dd>
      </dl>
      <div className="h-80 rounded-md border">
        <GraphView ntriples={result.nquads} />
      </div>
      <div className="flex flex-wrap items-center gap-2">
        <Button size="sm" variant="outline" onClick={copy}><Copy aria-hidden /> Copy Turtle</Button>
        <Button size="sm" variant="outline" onClick={() => downloadText("lineage.ttl", result.turtle, "text/turtle")}>
          <Download aria-hidden /> Download Turtle
        </Button>
        <span role="status">{notice}</span>
      </div>
      <pre data-lineage-turtle="" tabIndex={0} role="region" aria-label="Provenance as Turtle" className="max-h-72 overflow-auto whitespace-pre-wrap rounded-md border bg-muted/30 p-2 [overflow-wrap:anywhere]">
        {result.turtle}
      </pre>
    </section>
  );
}

export function LineageTool() {
  const { workspace } = useWorkspace();
  return <LineageEditor key={workspace?.id} />;
}

type Run = {
  input: object;
  epoch: number;
  error?: string;
  result?: Derivation;
};

function LineageEditor() {
  const { status, storeEpoch, graphs, snapshotStore } = useEngine();
  const { importRdf, recordImport } = useWorkspace();
  const [query, setQuery] = React.useState(LINEAGE_QUERY);
  const [edited, setEdited] = React.useState<string>();
  const [agent, setAgent] = React.useState("");
  const [last, setLast] = React.useState<Run>();
  const [busy, setBusy] = React.useState<"running" | "adding">();
  const [notice, setNotice] = React.useState("");
  const inputs = edited ?? namedInputs(graphs);
  const input = React.useMemo(() => ({ query, inputs, agent }), [query, inputs, agent]);
  const current = last?.input === input ? last : undefined;
  const result = current?.result;
  const ready = status.kind === "ready";
  const stale = current?.epoch !== storeEpoch;
  const heading = React.useRef<HTMLHeadingElement>(null);

  async function run() {
    if (!ready || busy) return;
    setBusy("running");
    setNotice("");
    setLast(undefined);
    try {
      const options = lineageOptions(inputs, agent);
      const data = snapshotStore();
      if (data === null) throw new Error("Could not snapshot the workspace.");
      const api = await loadProvModule(basePath());
      const result = deriveGraph(api, data, query, options);
      setLast({ input, epoch: storeEpoch, result });
    } catch (e) {
      setLast({ input, epoch: storeEpoch, error: message(e) });
    } finally {
      setBusy(undefined);
    }
  }

  async function add() {
    if (!result || busy || stale || !ready) return;
    // Keep the record visible when its new named graph changes the suggested inputs.
    setEdited(inputs);
    heading.current?.focus();
    setBusy("adding");
    setNotice("");
    const label = `Lineage · ${result.entity}`;
    try {
      const { format, bytes } = await importRdf({
        kind: "paste", mode: "add", preserveGraphs: true, format: "nquads", label,
        text: lineageDataset(result),
      });
      const saved = await recordImport(
        { kind: "local", label, format, bytes, importedAt: Date.now() }, snapshotStore(),
      );
      const count = result.triples.length;
      const what = count
        ? `Added ${count} ${count === 1 ? "triple" : "triples"} to <${result.entity}> and the record to the default graph.`
        : "Added the record to the default graph. There were no derived triples.";
      setNotice(saved ? what : `${what} Could not persist the workspace.`);
    } catch (e) {
      setNotice(message(e));
    } finally {
      setBusy(undefined);
    }
  }

  return (
    <div data-tool-panel="lineage" className="h-full space-y-3 overflow-auto p-3 text-xs">
      <h2 ref={heading} tabIndex={-1} className="text-sm font-semibold">Lineage</h2>
      <p>Run a CONSTRUCT or DESCRIBE query on the workspace. The record names the inputs you list.
        It does not trace which input a triple came from.</p>
      <div className="grid items-start gap-3 lg:grid-cols-2">
        <div className="min-w-0 space-y-1">
          <label htmlFor="lineage-query" className="font-medium">CONSTRUCT or DESCRIBE</label>
          <div className="flex h-48 min-h-28 resize-y flex-col overflow-hidden rounded-md border focus-within:ring-2 focus-within:ring-ring">
            <WorkbenchSparqlEditor
              id="lineage-query" value={query} ariaLabel="CONSTRUCT or DESCRIBE" tabIndents={false}
              textareaData={{ "data-lineage-query": "" }} onChange={setQuery}
              onKeyDown={(e) => {
                if ((e.ctrlKey || e.metaKey) && e.key === "Enter") { e.preventDefault(); void run(); }
              }}
            />
          </div>
        </div>
        <div className="min-w-0 space-y-2">
          <label className="block">Inputs (one IRI per line)
            <textarea
              value={inputs} data-lineage-inputs="" spellCheck={false}
              className="mt-1 block h-28 w-full rounded-md border bg-background p-2 font-mono"
              onChange={(e) => setEdited(e.target.value)}
            />
          </label>
          <label className="block">Agent IRI (optional)
            <input
              value={agent} data-lineage-agent="" spellCheck={false}
              className="mt-1 block w-full rounded-md border bg-background p-2 font-mono"
              onChange={(e) => setAgent(e.target.value)}
            />
          </label>
        </div>
      </div>
      <div className="flex flex-wrap items-center gap-2">
        <Button size="sm" data-lineage-run="" aria-disabled={!ready || !!busy} onClick={run}>
          <Play aria-hidden /> Run
        </Button>
        <span role="status" className="break-all" data-lineage-status="">
          {!ready ? "Waiting for the workspace…" : busy === "running" ? "Deriving graph…"
            : busy ? "Adding to workspace…" : notice}
        </span>
      </div>
      {current?.error && <p className="break-words text-destructive" role="alert">{current.error}</p>}
      {result && (
        <>
          <section aria-label="Derived graph" className="space-y-2">
            <div className="flex flex-wrap items-center gap-2">
              <h3 className="text-sm font-medium">Derived graph</h3>
              <span role="status" data-lineage-count="">
                {result.triples.length} derived {result.triples.length === 1 ? "triple" : "triples"}
              </span>
              <Button size="sm" variant="outline" onClick={add} aria-disabled={!ready || !!busy || stale}>
                <Plus aria-hidden /> Add to workspace
              </Button>
            </div>
            <p className="text-muted-foreground">
              {stale ? "This result is from an earlier snapshot. Run again to use the current workspace."
                : "Adding puts the triples in the graph named by the entity IRI and the record in the default graph."}
            </p>
            <TermTable label="Derived triples" columns={["Subject", "Predicate", "Object"]}
              count={result.triples.length} row={(i) => result.triples[i]} />
          </section>
          <RecordView key={result.activity} result={result} />
        </>
      )}
      <MissingAnswer />
    </div>
  );
}
