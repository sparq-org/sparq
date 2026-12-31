"use client";

import * as React from "react";
import { Download, FileUp, Loader2, Play, Plus, RotateCcw } from "lucide-react";

import { Button } from "@/components/ui/button";
import { type Cell, type Output, type ResultTable, readTable, writeNotebook } from "@/lib/notebook";
import { type Manifest, PythonSession } from "@/lib/python-session";
import { cn } from "@/lib/utils";

const OUTPUT_CLASS =
  "overflow-x-auto whitespace-pre rounded-md px-3 py-2 font-mono text-[12.5px] leading-relaxed focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring/50";

/** The Markdown that the example uses: a heading or a paragraph, with `code`. */
function Markdown({ source }: { source: string }) {
  return source.split(/\n{2,}/).map((block, i) => {
    const heading = block.startsWith("# ");
    const words = (heading ? block.slice(2) : block)
      .split(/`([^`]+)`/)
      .map((text, j) => (j % 2 ? <code key={j} className="font-mono text-[0.92em] text-foreground">{text}</code> : text));
    return heading ? (
      <h2 key={i} className="text-lg font-semibold">{words}</h2>
    ) : (
      <p key={i} className="measure text-sm text-muted-foreground">{words}</p>
    );
  });
}

function Table({ table: { caption, head, rows } }: { table: ResultTable }) {
  return (
    <table className="border-collapse font-mono text-[12.5px]">
      <caption className="pb-1 text-left text-xs text-muted-foreground">{caption}</caption>
      <thead>
        <tr>{head.map((name) => <th key={name} scope="col" className="border-b px-3 py-1 text-left font-semibold">{name}</th>)}</tr>
      </thead>
      <tbody>
        {rows.map((row, i) => (
          <tr key={i} className="border-b last:border-0">
            {row.map(({ value, tag }, j) => (
              <td key={j} dir="auto" className="px-3 py-1 text-start align-top">
                {value}
                {tag && <span className="ms-0.5 text-[11px] text-muted-foreground">{tag}</span>}
              </td>
            ))}
          </tr>
        ))}
      </tbody>
    </table>
  );
}

function OutputView({ output, label }: { output: Output; label: string }) {
  if (output.output_type === "execute_result") {
    const table = readTable(output.data["text/html"] ?? "");
    if (table)
      return <div tabIndex={0} role="group" aria-label={label} className={cn(OUTPUT_CLASS, "whitespace-normal")}><Table table={table} /></div>;
  }
  const failed = output.output_type === "error";
  const text =
    output.output_type === "stream" ? output.text
    : output.output_type === "execute_result" ? output.data["text/plain"]
    : output.traceback.length > 0 ? output.traceback.join("\n")
    : `${output.ename}: ${output.evalue}`;
  return (
    <pre tabIndex={0} role="group" aria-label={label} className={cn(OUTPUT_CLASS, failed && "bg-destructive/5 text-destructive")}>
      {text}
    </pre>
  );
}

type Status = "off" | "starting" | "ready" | "running" | "failed";

/** The example notebook, whose cells can be changed and run. `manifest` is null in a build without Python. */
export function PythonNotebook({ example, manifest }: { example: Cell[]; manifest: Manifest | null }) {
  const [cells, setCells] = React.useState(example);
  const [status, setStatus] = React.useState<Status>("off");
  const [running, setRunning] = React.useState<string | null>(null);
  const [message, setMessage] = React.useState("");
  const session = React.useRef<PythonSession | null>(null);
  const editors = React.useRef(new Map<string, HTMLTextAreaElement>());

  React.useEffect(() => () => session.current?.stop(), []);

  const change = (id: string, values: Partial<Cell>) =>
    setCells((all) => all.map((cell) => (cell.id === id ? { ...cell, ...values } : cell)));

  /** Python, started if it isn't running; null if it can't start. */
  const python = async () => {
    if (!session.current) {
      setStatus("starting");
      setMessage("");
      // What was recorded, or ran in a Python that is gone, isn't in this one.
      setCells((all) => all.map((cell) => ({ ...cell, count: null, outputs: [] })));
      session.current = new PythonSession(manifest!);
    }
    const current = session.current;
    try {
      await current.ready();
      return current;
    } catch (error) {
      if (session.current === current) {
        session.current = null;
        setStatus("failed");
        setMessage(`Python did not start: ${(error as Error).message}`);
      }
      return null;
    }
  };

  const run = async (some: Cell[]) => {
    const current = await python();
    if (!current) return;
    try {
      for (const { id, source } of some) {
        if (source.trim() === "") continue;
        setStatus("running");
        setRunning(id);
        const { count, outputs } = await current.run(source);
        change(id, { count, outputs });
        if (outputs.some((output) => output.output_type === "error")) break;
      }
      setStatus("ready");
    } catch {
      // Python was stopped, which sets the status itself.
    } finally {
      if (session.current === current) setRunning(null);
    }
  };

  const restart = () => {
    session.current?.stop();
    session.current = null;
    setStatus("off");
    setRunning(null);
    setMessage("Python has stopped, and its variables are gone.");
  };

  const add = () => setCells((all) => [...all, { id: crypto.randomUUID(), kind: "code", source: "", count: null, outputs: [] }]);

  const addFile = async (file: File) => {
    const current = await python();
    if (!current) return;
    await current.addFile(file);
    setStatus("ready");
    setMessage(`Added. Load it with sparq.Graph.load(${JSON.stringify(file.name)})`);
  };

  const download = () => {
    const url = URL.createObjectURL(new Blob([writeNotebook(cells)], { type: "application/x-ipynb+json" }));
    Object.assign(document.createElement("a"), { href: url, download: "sparq.ipynb" }).click();
    URL.revokeObjectURL(url);
  };

  const onKeyDown = (event: React.KeyboardEvent, cell: Cell) => {
    if (event.key !== "Enter" || !(event.shiftKey || event.ctrlKey || event.metaKey)) return;
    event.preventDefault();
    if (busy || !manifest) return;
    void run([cell]);
    if (event.shiftKey) {
      const next = cells.slice(cells.indexOf(cell) + 1).find(({ kind }) => kind === "code");
      if (next) editors.current.get(next.id)?.focus();
    }
  };

  const busy = status === "starting" || status === "running";
  const code = cells.filter(({ kind }) => kind === "code");
  const says = {
    off: manifest
      ? `The outputs are recorded. Running a cell loads Python into this page, about ${manifest.megabytes} MB. Your data stays here.`
      : "The outputs are recorded. This copy of the website was built without Python, so the cells don't run.",
    starting: "Python is starting…",
    running: "Running…",
    ready: "Python is ready.",
    failed: "",
  }[status];

  return (
    <section aria-label="Notebook" className="space-y-4 rounded-[var(--radius-lg)] border bg-card p-4" data-python={status}>
      <div className="flex flex-wrap items-center gap-2">
        <Button size="sm" onClick={() => run(code)} disabled={busy || !manifest}>
          {busy ? <Loader2 className="animate-spin" aria-hidden /> : <Play aria-hidden />}
          Run all
        </Button>
        <Button size="sm" variant="outline" onClick={restart} disabled={status === "off" || status === "failed"}>
          <RotateCcw aria-hidden />
          {busy ? "Stop" : "Restart"}
        </Button>
        <Button size="sm" variant="outline" asChild={!busy && !!manifest} disabled={busy || !manifest}>
          <label className="cursor-pointer has-focus-visible:ring-3 has-focus-visible:ring-ring/50">
            <FileUp aria-hidden />
            Add a file
            <input
              type="file"
              className="sr-only"
              disabled={busy || !manifest}
              onChange={({ target }) => {
                if (target.files?.[0]) void addFile(target.files[0]);
                target.value = "";
              }}
            />
          </label>
        </Button>
        <Button size="sm" variant="outline" onClick={download}>
          <Download aria-hidden />
          Download notebook
        </Button>
        <p role="status" className="basis-full text-xs text-muted-foreground">
          {message || says}
        </p>
      </div>

      {cells.map((cell) =>
        cell.kind === "markdown" ? (
          <Markdown key={cell.id} source={cell.source} />
        ) : (
          <div key={cell.id} data-cell={cell.id} className="space-y-1">
            <div className="flex items-start gap-2">
              <Button
                size="icon"
                variant="ghost"
                aria-label={`Run cell ${code.indexOf(cell) + 1}`}
                onClick={() => run([cell])}
                disabled={busy || !manifest}
                className="size-7"
              >
                {running === cell.id ? <Loader2 className="animate-spin" aria-hidden /> : <Play aria-hidden />}
              </Button>
              <textarea
                ref={(editor) => {
                  if (editor) editors.current.set(cell.id, editor);
                  else editors.current.delete(cell.id);
                }}
                aria-label={`Code of cell ${code.indexOf(cell) + 1}`}
                value={cell.source}
                rows={Math.max(1, cell.source.split("\n").length)}
                wrap="off"
                spellCheck={false}
                autoCapitalize="off"
                autoComplete="off"
                onChange={({ target }) => change(cell.id, { source: target.value })}
                onKeyDown={(event) => onKeyDown(event, cell)}
                className="min-w-0 flex-1 resize-none overflow-x-auto rounded-md border bg-muted/40 px-3 py-2 font-mono text-[12.5px] leading-relaxed outline-none focus-visible:ring-2 focus-visible:ring-ring/50"
              />
            </div>
            <div className="ml-9 min-w-0 space-y-1">
              {cell.outputs.map((output, i) => (
                <OutputView key={i} output={output} label={`Output of cell ${code.indexOf(cell) + 1}`} />
              ))}
            </div>
          </div>
        ),
      )}

      <div className="flex flex-wrap items-center gap-3">
        <Button size="sm" variant="ghost" onClick={add}>
          <Plus aria-hidden />
          Add a cell
        </Button>
        <p className="text-xs text-muted-foreground">Shift+Enter runs a cell and goes to the next one.</p>
      </div>
    </section>
  );
}
