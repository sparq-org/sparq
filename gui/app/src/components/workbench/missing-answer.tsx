"use client";

import * as React from "react";
import { loadProvModule } from "@sparq/client";
import { CircleHelp } from "lucide-react";

import { Button } from "@/components/ui/button";
import { message } from "@/components/workbench/dataset-tool";
import { WorkbenchSparqlEditor } from "@/components/workbench/sparql-editor";
import { basePath } from "@/lib/base-path";
import { useEngine } from "@/lib/engine-context";
import { expectedValues, explainMissing, MISSING_QUERY } from "@/lib/missing-answer";

type Answer = { input: object; epoch: number; error?: string; reason?: string };

/** Says why a query over the workspace is empty, or lacks an answer that the person expects. */
export function MissingAnswer() {
  const { status, storeEpoch, snapshotStore } = useEngine();
  const [query, setQuery] = React.useState(MISSING_QUERY);
  const [values, setValues] = React.useState("");
  const [last, setLast] = React.useState<Answer>();
  const [busy, setBusy] = React.useState(false);
  const input = React.useMemo(() => ({ query, values }), [query, values]);
  const current = last?.input === input ? last : undefined;
  const ready = status.kind === "ready";

  async function run() {
    if (!ready || busy) return;
    setBusy(true);
    setLast(undefined);
    try {
      const expected = expectedValues(values);
      const data = snapshotStore();
      if (data === null) throw new Error("Could not snapshot the workspace.");
      const api = await loadProvModule(basePath());
      setLast({ input, epoch: storeEpoch, reason: explainMissing(api, data, query, expected) });
    } catch (e) {
      setLast({ input, epoch: storeEpoch, error: message(e) });
    } finally {
      setBusy(false);
    }
  }

  return (
    <section aria-labelledby="missing-answer" data-missing-answer="" className="space-y-3 border-t pt-3">
      <h2 id="missing-answer" className="text-sm font-semibold">Missing answer</h2>
      <p>Enter a query on the workspace that returns nothing, or lacks an answer that you expect.
        The reason names the part of the query that keeps the answer out.</p>
      <div className="grid items-start gap-3 lg:grid-cols-2">
        <div className="min-w-0 space-y-1">
          <label htmlFor="missing-query" className="font-medium">Query</label>
          <div className="flex h-36 min-h-28 resize-y flex-col overflow-hidden rounded-md border focus-within:ring-2 focus-within:ring-ring">
            <WorkbenchSparqlEditor
              id="missing-query" value={query} ariaLabel="Query" tabIndents={false}
              textareaData={{ "data-missing-query": "" }} onChange={setQuery}
              onKeyDown={(e) => {
                if ((e.ctrlKey || e.metaKey) && e.key === "Enter") { e.preventDefault(); void run(); }
              }}
            />
          </div>
        </div>
        <label className="block min-w-0">Expected values (optional, one per line, with the prefixes of the query)
          <textarea
            value={values} data-missing-values="" spellCheck={false} placeholder={'?name = "Alice"'}
            className="mt-1 block h-28 w-full rounded-md border bg-background p-2 font-mono"
            onChange={(e) => setValues(e.target.value)}
          />
        </label>
      </div>
      <Button size="sm" data-missing-run="" aria-disabled={!ready || busy} onClick={run}>
        <CircleHelp aria-hidden /> Explain
      </Button>
      <div role="status" className="space-y-1">
        {busy && <p>Looking for the reason…</p>}
        {current && !current.error && (
          <>
            <p data-missing-reason="" className="whitespace-pre-wrap rounded-md border bg-muted/30 p-2 font-mono [overflow-wrap:anywhere]">
              {current.reason}
            </p>
            {current.epoch !== storeEpoch && (
              <p className="text-muted-foreground">
                This is from an earlier snapshot. Explain again to use the current workspace.
              </p>
            )}
          </>
        )}
      </div>
      {current?.error && <p className="break-words text-destructive" role="alert">{current.error}</p>}
    </section>
  );
}
