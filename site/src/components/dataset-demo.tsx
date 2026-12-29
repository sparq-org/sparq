"use client";

import * as React from "react";
import { Play } from "lucide-react";

import { SparqlEditor } from "@/components/sparql-editor";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { demoAnswer, type DemoAnswer, type DemoQuery, type RunQuery } from "@/lib/dataset-demo";

interface Demo {
  run: RunQuery;
  free: () => void;
}

export function DatasetDemo<T extends Demo>({
  name, load, queries, context, sample,
}: {
  name: "GeoSPARQL" | "Vector";
  load: () => Promise<T>;
  queries: DemoQuery[];
  context: (query: DemoQuery, answer: DemoAnswer | null, original: boolean) => React.ReactNode;
  sample: (demo: T | null) => React.ReactNode;
}) {
  const [live, setLive] = React.useState<T | null>(null);
  const [failed, setFailed] = React.useState(false);
  const [attempt, setAttempt] = React.useState(0);
  const [selected, setSelected] = React.useState(queries[0]);
  const [drafts, setDrafts] = React.useState<Record<string, string>>({});
  const [submitted, setSubmitted] = React.useState<{ query: DemoQuery; text: string } | null>(null);
  const status = React.useRef<HTMLDivElement>(null);
  const text = drafts[selected.id] ?? selected.sparql;

  React.useEffect(() => {
    let closed = false;
    let dataset: T | undefined;
    load().then((demo) => {
      if (closed) return demo.free();
      dataset = demo;
      setLive(demo);
    }).catch(() => {
      if (!closed) setFailed(true);
    });
    return () => {
      closed = true;
      dataset?.free();
    };
  }, [load, attempt]);

  const state = live ? "live" : failed ? "captured" : "loading";
  // A query run while loading gets a fresh answer when the bundle is ready.
  const { answer, error } = React.useMemo(() => {
    if (!submitted) return { answer: null, error: "" };
    try {
      return { answer: demoAnswer(submitted.query, submitted.text, live?.run), error: "" };
    } catch (e) {
      return { answer: null, error: e instanceof Error ? e.message : String(e) };
    }
  }, [submitted, live]);
  function edit(value: string) {
    setSubmitted(null);
    setDrafts({ ...drafts, [selected.id]: value });
  }
  function run() {
    setSubmitted({ query: selected, text });
  }

  return (
    <div className="min-w-0 space-y-4 text-sm">
      <div
        ref={status}
        tabIndex={-1}
        data-dataset-state={state}
        role="status"
        className="flex flex-wrap items-center gap-2"
      >
        <Badge variant={live ? "success" : "secondary"}>
          {live ? "Live in your browser" : "Captured output"}
        </Badge>
        {live ? "Edit a SELECT or ASK query and run it on the sample."
          : failed ? "The bundle did not load. Run shows saved answers for these examples."
          : "Loading the bundle. Run shows saved answers until it’s ready."}
        {failed && (
          <Button size="sm" variant="outline" onClick={() => {
            status.current?.focus();
            setFailed(false);
            setAttempt((n) => n + 1);
          }}>Retry</Button>
        )}
      </div>
      <div className="flex flex-wrap gap-2" role="group" aria-label={`${name} examples`}>
        {queries.map((q) => (
          <Button
            key={q.id}
            variant="outline"
            size="sm"
            className="h-auto min-h-8 max-w-full whitespace-normal py-1 text-left aria-pressed:border-primary aria-pressed:bg-primary/15"
            aria-pressed={q === selected}
            onClick={() => { setSelected(q); setSubmitted(null); }}
          >
            {q.caption}
          </Button>
        ))}
      </div>
      <div className="grid min-w-0 items-start gap-4 lg:grid-cols-[minmax(0,3fr)_minmax(0,2fr)]">
        <div className="min-w-0 space-y-3" onKeyDown={(e) => {
          if ((e.metaKey || e.ctrlKey) && e.key === "Enter") {
            e.preventDefault();
            run();
          }
        }}>
          {live ? (
            <SparqlEditor value={text} onChange={edit} ariaLabel={`${name} query`} />
          ) : (
            <pre className="whitespace-pre-wrap rounded-lg border bg-muted/30 p-3 text-xs [overflow-wrap:anywhere]">{text}</pre>
          )}
          <div className="flex flex-wrap items-center gap-2">
            <Button onClick={run}><Play aria-hidden /> Run</Button>
            {live && <>
              <Button variant="outline" onClick={() => edit(selected.sparql)}>Reset query</Button>
              <span className="text-xs text-muted-foreground">Ctrl or ⌘ + Enter</span>
            </>}
          </div>
        </div>
        <div className="order-last min-w-0 lg:order-none">
          {context(selected, answer, text === selected.sparql)}
        </div>
        <div className="min-w-0 space-y-2 lg:col-span-2">
          {error && <p role="alert" className="break-words text-destructive">{error}</p>}
          <p role="status" className="text-muted-foreground">
            {answer && (answer.boolean !== null ? `ASK returned ${answer.boolean}` :
              `${answer.count} ${answer.count === 1 ? "row" : "rows"}${answer.count > answer.rows.length ? ` · showing the first ${answer.rows.length}` : ""}`)}
          </p>
          {answer && answer.boolean === null && (
            <div
              data-geo-result={name === "GeoSPARQL" || undefined}
              data-vec-result={name === "Vector" || undefined}
              className="max-h-80 overflow-auto rounded-lg border"
            >
              <table className="w-full text-left font-mono text-xs" aria-label={`${name} results`}>
                <thead className="bg-muted">
                  <tr>{answer.vars.map((v) => <th scope="col" key={v} className="p-2">?{v}</th>)}</tr>
                </thead>
                <tbody>
                  {answer.rows.map((row, i) => (
                    <tr className="border-t" key={i}>
                      {row.map((cell, j) => <td className="p-2 [overflow-wrap:anywhere]" key={j}>{cell}</td>)}
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          )}
        </div>
      </div>
      <div className="space-y-3 border-t pt-4">{sample(live)}</div>
    </div>
  );
}
