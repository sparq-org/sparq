"use client";

import * as React from "react";
import {
  askValue, formatTerm, resultRows, resultVars,
  type DatasetConstructor, type SparqlBinding, type SparqlResults,
} from "@sparq/client";
import { Play } from "lucide-react";

import { Button } from "@/components/ui/button";
import { WorkbenchSparqlEditor } from "@/components/workbench/sparql-editor";
import { PanelVisible } from "@/components/workbench/workbench-context";
import { basePath } from "@/lib/base-path";
import { useEngine } from "@/lib/engine-context";
import { useWorkspace } from "@/lib/workspace-context";
import { cn } from "@/lib/utils";

type Loaded<T> = { key: string; data: T; error?: never } | { key: string; data?: never; error: string };

export function message(e: unknown) {
  return e instanceof Error ? e.message : String(e);
}

/** Parse once per store revision. Discard old results even on a same-size edit. */
export function useWorkspaceDataset<D extends { free(): void }, T>(
  load: (base: string) => Promise<DatasetConstructor<D>>,
  inspect: (dataset: D) => T,
) {
  const { status, storeEpoch, serializeStore } = useEngine();
  const { workspace } = useWorkspace();
  const visible = React.useContext(PanelVisible);
  const snapshot = React.useRef<D | null>(null);
  const [attempt, setAttempt] = React.useState(0);
  const [loaded, setLoaded] = React.useState<Loaded<T>>();
  const key = status.kind === "ready" && workspace ? `${workspace.id}:${storeEpoch}:${attempt}` : null;
  // Keep a current snapshot across tab switches, but release it on an edit or close.
  React.useEffect(() => () => {
    snapshot.current?.free();
    snapshot.current = null;
  }, [key]);
  React.useEffect(() => {
    if (!visible || !key || snapshot.current) return;
    let closed = false;
    let dataset: D | undefined;
    load(basePath()).then((Dataset) => {
      if (closed) return;
      const text = serializeStore();
      if (text === null) throw new Error("Could not read the workspace as TriG.");
      dataset = new Dataset(text, "trig");
      const data = inspect(dataset);
      snapshot.current = dataset;
      setLoaded({ key, data });
    }).catch((e) => {
      if (closed) return;
      dataset?.free();
      setLoaded({ key, error: message(e) });
    });
    return () => { closed = true; };
  }, [visible, key, load, inspect, serializeStore]);
  const current = loaded?.key === key ? loaded : undefined;
  return {
    data: current?.data,
    error: current?.error,
    retry: () => setAttempt((n) => n + 1),
  };
}

export function DatasetHeader({
  title, ready, error, retry, sample, sampleFormat = "turtle", children,
}: {
  title: string;
  ready: boolean;
  error?: string;
  retry: () => void;
  sample?: string;
  sampleFormat?: "turtle" | "trig";
  children: React.ReactNode;
}) {
  const { importRdf, recordImport } = useWorkspace();
  const { snapshotStore } = useEngine();
  const heading = React.useRef<HTMLHeadingElement>(null);
  const [busy, setBusy] = React.useState(false);
  const [notice, setNotice] = React.useState("");
  async function addSample() {
    if (!sample || busy) return;
    heading.current?.focus();
    setBusy(true);
    setNotice("");
    const label = `${title} sample`;
    try {
      const { format, bytes } = await importRdf({
        kind: "paste", mode: "add", preserveGraphs: true, format: sampleFormat, label, text: sample,
      });
      await recordImport({ kind: "local", label, format, bytes, importedAt: Date.now() }, snapshotStore());
      setNotice("Sample added to the workspace.");
    } catch (e) {
      setNotice(message(e));
    } finally {
      setBusy(false);
    }
  }
  return (
    <header className="space-y-2 border-b pb-3">
      <h2 ref={heading} tabIndex={-1} className="text-sm font-semibold">{title}</h2>
      <div className="text-muted-foreground">{children}</div>
      {error ? (
        <div className="space-y-2">
          <p role="alert" className="break-words">{title} unavailable. {error}</p>
          <Button variant="outline" size="sm" onClick={() => { heading.current?.focus(); retry(); }}>Retry</Button>
        </div>
      ) : !ready ? <p role="status">Loading {title} for this workspace…</p> : null}
      {sample && ready && (
        <Button size="sm" variant="outline" disabled={busy} onClick={addSample}>Add sample data</Button>
      )}
      <p role="status">{notice}</p>
    </header>
  );
}

const PAGE_SIZE = 25;

export interface ResultPage {
  rows: SparqlBinding[];
  offset: number;
  selected: number | null;
  select: (row: number) => void;
}

export function DatasetQuery({
  title, text, setText, run, source, map,
}: {
  title: string;
  text: string;
  setText: (query: string) => void;
  run: () => string;
  source: object;
  map?: (page: ResultPage) => React.ReactNode;
}) {
  const [last, setLast] = React.useState<{ source: object; text: string; answer?: SparqlResults; error?: string }>();
  const [offset, setOffset] = React.useState(0);
  const [selected, select] = React.useState<number | null>(null);
  const current = last?.source === source && last.text === text ? last : undefined;
  const answer = current?.answer;
  const bool = answer ? askValue(answer) : null;
  const vars = answer ? resultVars(answer) : [];
  const count = answer ? resultRows(answer).length : 0;
  const rows = React.useMemo(
    () => answer ? resultRows(answer).slice(offset, offset + PAGE_SIZE) : [],
    [answer, offset],
  );
  function submit() {
    setOffset(0);
    select(null);
    try {
      setLast({ source, text, answer: JSON.parse(run()) });
    } catch (e) {
      setLast({ source, text, error: message(e) });
    }
  }
  return (
    <div className="min-w-0 space-y-2">
      <div className="flex h-52 flex-col overflow-hidden rounded-md border">
        <WorkbenchSparqlEditor
          value={text}
          ariaLabel={`${title} query`}
          tabIndents={false}
          onChange={(value) => { setText(value); setLast(undefined); }}
          onKeyDown={(e) => {
            if ((e.ctrlKey || e.metaKey) && e.key === "Enter") {
              e.preventDefault();
              submit();
            }
          }}
        />
      </div>
      <div className="flex flex-wrap items-center gap-2">
        <Button size="sm" onClick={submit}><Play aria-hidden /> Run query</Button>
        <span className="text-muted-foreground">SELECT or ASK · Ctrl or ⌘ + Enter</span>
      </div>
      {current?.error && <p role="alert" className="break-words text-destructive">{current.error}</p>}
      {answer && (
        <p role="status" className="font-medium">
          {bool !== null ? `ASK returned ${bool}` : `${count} ${count === 1 ? "row" : "rows"}`}
        </p>
      )}
      {count > PAGE_SIZE && (
        <div className="flex items-center gap-2">
          <Button size="sm" variant="outline" aria-disabled={offset === 0} onClick={() => {
            if (offset > 0) { setOffset(offset - PAGE_SIZE); select(null); }
          }}>Previous</Button>
          Rows {offset + 1}–{offset + rows.length}
          <Button size="sm" variant="outline" aria-disabled={offset + rows.length >= count} onClick={() => {
            if (offset + rows.length < count) { setOffset(offset + PAGE_SIZE); select(null); }
          }}>Next</Button>
        </div>
      )}
      {rows.length > 0 && (
        <div className={cn("grid min-w-0 items-start gap-3", map && "xl:grid-cols-2")}>
          {map?.({ rows, offset, selected, select })}
          <div className="max-h-96 min-w-0 overflow-auto rounded-md border">
            <table className="w-full text-left text-xs" aria-label={`${title} results`}>
              <thead className="sticky top-0 bg-muted">
                <tr>
                  {map && <th scope="col" className="p-2">Row</th>}
                  {vars.map((v) => <th scope="col" className="p-2" key={v}>?{v}</th>)}
                </tr>
              </thead>
              <tbody>
                {rows.map((row, i) => (
                  <tr
                    key={i}
                    className={cn("border-t", map && "cursor-pointer hover:bg-accent/40", selected === i && "bg-primary/10")}
                    data-selected={selected === i}
                    onClick={map ? () => select(i) : undefined}
                  >
                    {map && (
                      <th scope="row" className="p-1">
                        <Button
                          size="sm"
                          variant={selected === i ? "default" : "outline"}
                          aria-label={`Select row ${offset + i + 1}`}
                          aria-pressed={selected === i}
                          onClick={() => select(i)}
                        >{offset + i + 1}</Button>
                      </th>
                    )}
                    {vars.map((v) => (
                      <td className="p-2 font-mono [overflow-wrap:anywhere]" key={v}>
                        {Object.hasOwn(row, v) ? formatTerm(row[v]) : ""}
                      </td>
                    ))}
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </div>
      )}
    </div>
  );
}
