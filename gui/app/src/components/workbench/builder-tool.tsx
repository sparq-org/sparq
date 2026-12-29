"use client";

// (#2700) The query builder: a pattern drawn on a canvas or edited as lists and forms, beside the
// SPARQL it stands for. The text is always shown and is what runs. It can be edited too: the
// canvas follows it when it is a query the canvas can show, and says why when it is not.

import * as React from "react";
import {
  ArrowRight,
  Download,
  Loader2,
  Play,
  Plus,
  Redo2,
  Trash2,
  TriangleAlert,
  Undo2,
  Workflow,
} from "lucide-react";

import { Button } from "@/components/ui/button";
import { BuilderCanvas, type Selection } from "@/components/workbench/builder-canvas";
import { FIELD, offWhen, QueryPrefixes } from "@/components/workbench/builder-fields";
import { BuilderInspector, type Edit } from "@/components/workbench/builder-inspector";
import { BuilderList } from "@/components/workbench/builder-list";
import { BuilderOptions } from "@/components/workbench/builder-options";
import { RunLocationBadge } from "@/components/workbench/federation-control";
import { SelectTable } from "@/components/workbench/query-workbench";
import { WorkbenchSparqlEditor } from "@/components/workbench/sparql-editor";
import { useWorkbench } from "@/components/workbench/workbench-context";
import { serializeDraft } from "@/lib/builder-draft";
import {
  addLink,
  addNode,
  freeName,
  moveNode,
  removeNode,
  removeStatement,
  setOptions,
  type BuilderModel,
} from "@/lib/builder-model";
import { generateQuery, type BuilderNote } from "@/lib/builder-sparql";
import { initialState, reduceBuilder } from "@/lib/builder-state";
import { useEngine, type SelectOutcome } from "@/lib/engine-context";
import { DEFAULT_SCOPE, type Scope } from "@/lib/explore-query";
import { classifyQuery } from "@/lib/query-form";
import { useOnScreen, useStoreReader, useStoreTask } from "@/lib/store-reader";
import type { StoreTask } from "@/lib/store-task";
import { cn } from "@/lib/utils";
import { useWorkspace } from "@/lib/workspace-context";

/** Rows the preview keeps. The query's own LIMIT still decides what the query returns. */
const PREVIEW_ROWS = 200;
const SAVE_DELAY_MS = 400;

export function BuilderTool() {
  const { workspace } = useWorkspace();
  if (!workspace) return <p className="p-4 text-sm text-muted-foreground">Opening the workspace…</p>;
  // Each workspace has its own draft, history and preview.
  return <Builder key={workspace.id} workspaceId={workspace.id} draft={workspace.builderDraft} savedQuery={workspace.editor.query} />;
}

function Builder({ workspaceId, draft, savedQuery }: { workspaceId: string; draft: string | undefined; savedQuery: string }) {
  const engine = useEngine();
  const workbench = useWorkbench();
  const { setBuilderDraft } = useWorkspace();
  const panel = React.useRef<HTMLDivElement>(null);
  const form = React.useRef<HTMLElement>(null);
  const active = useOnScreen(panel);
  useKeepFocus(panel);

  const [state, dispatch] = React.useReducer(reduceBuilder, draft, initialState);
  const [selection, select] = React.useState<Selection>(null);
  const [view, setView] = React.useState<"canvas" | "list">("canvas");
  const { model, unshown } = state;
  const generated = React.useMemo(() => generateQuery(model), [model]);
  const text = state.text ?? generated.text;

  useSavedDraft(state.changed, state, (value) => void setBuilderDraft(workspaceId, value));

  const { reader, largeStore } = useStoreReader();
  const scope = React.useMemo<Scope>(
    () => (model.graph === null ? DEFAULT_SCOPE : { kind: "named", graph: model.graph }),
    [model.graph],
  );
  const source = React.useMemo(() => ({ reader, scope, active }), [reader, scope, active]);

  const edit = React.useCallback<Edit>((change, tag) => dispatch({ type: "edit", change, tag }), []);
  const setText = (next: string, tag?: string) => {
    select(null);
    dispatch({ type: "text", text: next, tag });
  };
  const addTerm = (term: Parameters<typeof addNode>[1]) => {
    const added = addNode(model, term);
    edit(() => added.model);
    select({ kind: "node", id: added.id });
  };
  const remove = ({ kind, id }: NonNullable<Selection>) => {
    edit((m) => (kind === "node" ? removeNode(m, id) : removeStatement(m, id)));
    select(null);
  };
  /** `open`: chosen with the keyboard, so go on to the form. */
  const choose = (next: Selection, open = false) => {
    select(next);
    if (open) form.current?.focus();
  };

  const preview = usePreview(text, active);
  const runnable = engine.status.kind === "ready" && (state.text !== null || generated.hasPattern);
  const unused = React.useMemo(
    () => new Set(generated.omitted.flatMap((o) => o.items ?? [])),
    [generated],
  );
  const viewProps = { model, selection, unused, onSelect: choose, onRemove: remove };

  return (
    <div ref={panel} tabIndex={-1} className="flex h-full flex-col outline-none" data-tool-panel="builder" data-focus-home>
      <div className="flex shrink-0 flex-wrap items-center gap-1.5 border-b bg-card px-3 py-1.5">
        <Workflow className="size-3.5 text-muted-foreground" aria-hidden />
        <h2 className="text-xs font-medium">Query builder</h2>
        <div className="ml-2 flex items-center gap-1" inert={unshown !== null}>
          <Button size="sm" variant="outline" onClick={() => addTerm({ kind: "variable", name: freeName(model, "x") })}>
            <Plus className="size-3.5" /> Variable
          </Button>
          <Button size="sm" variant="outline" onClick={() => addTerm({ kind: "iri", iri: "" })}>
            <Plus className="size-3.5" /> Value
          </Button>
          <Button size="sm" variant="ghost" {...offWhen(model.nodes.length === 0, () => edit(clearPattern))}>
            <Trash2 className="size-3.5" /> Clear
          </Button>
        </div>
        <Button size="sm" variant="ghost" {...offWhen(state.past.length === 0, () => dispatch({ type: "undo" }))}>
          <Undo2 className="size-3.5" /> Undo
        </Button>
        <Button size="sm" variant="ghost" {...offWhen(state.future.length === 0, () => dispatch({ type: "redo" }))}>
          <Redo2 className="size-3.5" /> Redo
        </Button>
        <div className="ml-auto flex items-center gap-2">
          <GraphSelect model={model} edit={edit} disabled={unshown !== null} />
          <div role="group" aria-label="Show the pattern as" className="flex rounded-md border">
            {(["canvas", "list"] as const).map((id) => (
              <button
                key={id}
                type="button"
                aria-pressed={view === id}
                onClick={() => setView(id)}
                className={cn(
                  "h-7 px-2 text-xs focus-visible:ring-2 focus-visible:ring-ring",
                  view === id ? "bg-primary/10 font-medium text-primary" : "text-muted-foreground hover:bg-accent/40",
                )}
                data-builder-view={id}
              >
                {id === "canvas" ? "Canvas" : "List"}
              </button>
            ))}
          </div>
        </div>
      </div>

      {state.unreadable ? (
        <Warning>
          This workspace has a saved builder draft that this version cannot read. It is kept until you
          change something here.
        </Warning>
      ) : null}
      {model.graph !== null && engine.inferenceMode !== "off" ? (
        <Warning>
          Inference is on, which merges all graphs into the default graph. A pattern inside a named graph
          finds nothing.
        </Warning>
      ) : null}
      {largeStore ? (
        <Warning>
          The store holds {largeStore.size.toLocaleString()} quads. Counting classes and predicates can
          pause the interface.{" "}
          <button type="button" className="underline" onClick={largeStore.approve}>
            Count anyway
          </button>
        </Warning>
      ) : null}

      <div className="flex min-h-0 flex-[3] border-b">
        <section
          aria-label="Pattern"
          tabIndex={-1}
          inert={unshown !== null}
          className={cn("min-w-0 flex-1 outline-none", unshown !== null && "opacity-40")}
          data-focus-home
        >
          {model.nodes.length === 0 ? (
            <p className="p-4 text-sm text-muted-foreground" data-builder-empty>
              Nothing here yet. Choose a class on the right to start from, or add a variable or a value.
            </p>
          ) : view === "canvas" ? (
            <BuilderCanvas
              {...viewProps}
              onMove={(id, to, key) =>
                dispatch({ type: "arrange", change: (m) => moveNode(m, id, to), tag: key ? `move ${id}` : undefined })
              }
              onLink={(from, to, at) => {
                const added = addLink(model, from, to, null, undefined, at);
                edit(() => added.model);
                select({ kind: "link", id: added.id });
              }}
            />
          ) : (
            <BuilderList {...viewProps} />
          )}
        </section>
        <aside
          ref={form}
          aria-label="Details"
          tabIndex={-1}
          inert={unshown !== null}
          className={cn("w-80 shrink-0 divide-y overflow-y-auto border-l bg-card outline-none", unshown !== null && "opacity-40")}
          data-focus-home
        >
          <div className="p-3">
            <QueryPrefixes value={model.prefixes}>
              <BuilderInspector selection={selection} model={model} source={source} edit={edit} select={select} />
            </QueryPrefixes>
          </div>
          <div className="p-3">
            <h3 className="pb-2 text-xs font-medium">Results</h3>
            <BuilderOptions model={model} edit={edit} />
          </div>
        </aside>
      </div>

      <div className="flex min-h-0 flex-[2]">
        <section aria-label="SPARQL" tabIndex={-1} className="flex min-w-0 flex-1 flex-col border-r outline-none" data-focus-home>
          <div className="flex shrink-0 flex-wrap items-center gap-1.5 border-b bg-card px-3 py-1">
            <h3 className="text-xs font-medium">SPARQL</h3>
            <RunLocationBadge query={text} />
            <div className="ml-auto flex items-center gap-1">
              <Button
                size="sm"
                variant="ghost"
                onClick={() => setText(savedQuery)}
                title="Read the query in the Query tool into the builder"
              >
                <Download className="size-3.5" /> From Query
              </Button>
              <Button
                size="sm"
                variant="outline"
                onClick={() => workbench?.openWith({ tool: "query", query: text })}
                title="Put this query in the Query tool"
              >
                Open in Query <ArrowRight className="size-3.5" />
              </Button>
              <Button size="sm" onClick={preview.run} disabled={!runnable} title="Run this query over the live store (⌘↵)">
                <Play className="size-3.5" /> Preview
              </Button>
            </div>
          </div>
          <TextStatus
            unshown={unshown}
            comments={state.comments}
            onUseCanvas={() => dispatch({ type: "use-canvas" })}
          />
          <WorkbenchSparqlEditor
            id="builder-query"
            ariaLabel="The builder's SPARQL query"
            value={text}
            onChange={(next) => setText(next, "typing")}
            onKeyDown={(e) => {
              if (!(e.metaKey || e.ctrlKey) || e.key !== "Enter") return;
              e.preventDefault();
              if (runnable) preview.run();
            }}
          />
          {unshown === null ? <Notes omitted={generated.omitted} notes={generated.notes} /> : null}
        </section>
        <section aria-label="Preview" className="flex min-w-0 flex-1 flex-col">
          <PreviewResult preview={preview} />
        </section>
      </div>
    </div>
  );
}

const clearPattern = (model: BuilderModel): BuilderModel =>
  model.nodes.reduce((m, n) => removeNode(m, n.id), model);

function Warning({ children }: { children: React.ReactNode }) {
  return (
    <p role="status" className="flex shrink-0 items-start gap-1.5 border-b bg-muted/50 px-3 py-1.5 text-xs" data-builder-warning>
      <TriangleAlert className="mt-0.5 size-3.5 shrink-0 text-muted-foreground" aria-hidden />
      <span>{children}</span>
    </p>
  );
}

const DEFAULT_GRAPH = "";
const MAX_GRAPH_OPTIONS = 500;

function GraphSelect({ model, edit, disabled }: { model: BuilderModel; edit: Edit; disabled: boolean }) {
  const { graphs } = useEngine();
  // A graph named by a blank node has no IRI to query by (its label holds no colon).
  const all = graphs.flatMap((g) => (g.graph?.includes(":") ? [g.graph] : []));
  const named = all.slice(0, MAX_GRAPH_OPTIONS);
  if (model.graph !== null && !named.includes(model.graph)) named.unshift(model.graph);
  if (named.length === 0) return null;
  return (
    <label className="flex items-center gap-1.5 text-[11px] text-muted-foreground">
      Graph
      <select
        className={cn(FIELD, "max-w-48")}
        disabled={disabled}
        value={model.graph ?? DEFAULT_GRAPH}
        onChange={(e) => {
          const value = e.currentTarget.value;
          edit((m) => setOptions(m, { graph: value === DEFAULT_GRAPH ? null : value }));
        }}
        data-builder-graph
      >
        <option value={DEFAULT_GRAPH}>Default graph</option>
        {named.map((g) => (
          <option key={g}>{g}</option>
        ))}
      </select>
      {all.length > MAX_GRAPH_OPTIONS ? <span>first {MAX_GRAPH_OPTIONS} graphs listed</span> : null}
    </label>
  );
}

/** How the text and the canvas stand to each other, when that is not obvious. */
function TextStatus({
  unshown,
  comments,
  onUseCanvas,
}: {
  unshown: string | null;
  comments: boolean;
  onUseCanvas: () => void;
}) {
  return (
    <div role="status" className="shrink-0 text-xs">
      {unshown !== null ? (
        <div className="flex flex-wrap items-center gap-2 border-b bg-muted/50 px-3 py-1.5" data-builder-unshown>
          <span className="min-w-0 flex-1">
            The canvas cannot show this query: {unshown} You can still run it or open it in Query.
          </span>
          <Button size="sm" variant="outline" onClick={onUseCanvas} title="Undo brings your text back">
            Go back to the canvas query
          </Button>
        </div>
      ) : comments ? (
        <p className="border-b bg-muted/50 px-3 py-1.5" data-builder-comments>
          An edit on the canvas writes the text again without your comments. Undo brings them back.
        </p>
      ) : null}
    </div>
  );
}

function Notes({ omitted, notes }: { omitted: readonly BuilderNote[]; notes: readonly BuilderNote[] }) {
  if (omitted.length === 0 && notes.length === 0) return null;
  const list = (title: string, items: readonly BuilderNote[], hook: object) =>
    items.length === 0 ? null : (
      <div {...hook}>
        <h4 className="font-medium">{title}</h4>
        <ul className="list-disc pl-4 text-muted-foreground">
          {items.map((note, i) => (
            <li key={i}>{note.message}</li>
          ))}
        </ul>
      </div>
    );
  return (
    <div role="status" className="max-h-24 shrink-0 space-y-1 overflow-y-auto border-t bg-card px-3 py-1.5 text-[11px]">
      {list("Not in the query yet", omitted, { "data-builder-omitted": true })}
      {list("Good to know", notes, { "data-builder-notes": true })}
    </div>
  );
}

// ── Preview ─────────────────────────────────────────────────────────────────────────────────

interface Preview {
  run: () => void;
  /** Null until the first run. */
  asked: { text: string } | null;
  result: { rows: SelectOutcome; latencyMs: number } | null;
  pending: boolean;
  error: string | null;
  /** The query or the store has changed since. */
  stale: boolean;
}

/** Runs the shown query on request. A newer run stops the older one and its rows are dropped. */
function usePreview(text: string, active: boolean): Preview {
  const { run, storeEpoch, inferenceStatus } = useEngine();
  const [request, setRequest] = React.useState<{
    task: StoreTask<Preview["result"]>;
    text: string;
    storeEpoch: number;
    inferenceStatus: unknown;
  } | null>(null);
  const { data, pending, error } = useStoreTask(request?.task ?? null, active);
  return {
    run: () => {
      const task = async (signal: AbortSignal) => {
        const form = classifyQuery(text);
        if (form !== "select") {
          throw new Error(`Not run: the preview shows SELECT results and this is ${form.toUpperCase()}. Open it in Query to run it.`);
        }
        // The engine holds the tab while it runs, so let "Running…" show first.
        await new Promise((resolve) => setTimeout(resolve, 0));
        signal.throwIfAborted();
        const { outcome, latencyMs } = await run(text, { rowCap: PREVIEW_ROWS, signal });
        if (outcome.kind === "select") return { rows: outcome, latencyMs };
        throw new Error(outcome.kind === "error" ? outcome.message : "The query was stopped.");
      };
      setRequest({ task, text, storeEpoch, inferenceStatus });
    },
    asked: request,
    result: data,
    pending: request !== null && pending,
    error,
    stale:
      request !== null &&
      (request.text !== text || request.storeEpoch !== storeEpoch || request.inferenceStatus !== inferenceStatus),
  };
}

function PreviewResult({ preview: { asked, result, pending, error, stale } }: { preview: Preview }) {
  const rows = result?.rows;
  return (
    <>
      <div className="flex min-h-9 shrink-0 items-center gap-2 border-b bg-card px-3 py-1 text-xs">
        <h3 className="font-medium">Preview</h3>
        {pending ? <Loader2 className="size-3.5 animate-spin motion-reduce:animate-none" aria-hidden /> : null}
        <p role="status" className="min-w-0 text-[11px] text-muted-foreground" data-preview-status>
          {asked === null
            ? ""
            : pending
              ? "Running…"
              : rows && error === null
                ? `${rows.truncated ? `First ${rows.rowCount.toLocaleString()} of ${rows.totalRows.toLocaleString()} rows` : `${rows.totalRows.toLocaleString()} ${rows.totalRows === 1 ? "row" : "rows"}`} in ${result.latencyMs.toFixed(1)} ms${stale ? ". The query or the data has changed since." : ""}`
                : ""}
        </p>
      </div>
      <div className={cn("min-h-0 flex-1 overflow-auto", (pending || stale) && "opacity-50")} aria-busy={pending} data-builder-preview>
        {error !== null ? (
          <p role="alert" className="whitespace-pre-wrap p-3 font-mono text-xs text-destructive">
            {error}
          </p>
        ) : rows ? (
          <SelectTable results={rows.results} />
        ) : asked === null ? (
          <p className="p-3 text-xs text-muted-foreground">Preview shows up to {PREVIEW_ROWS} rows of the query.</p>
        ) : null}
      </div>
    </>
  );
}

// ── Effects ─────────────────────────────────────────────────────────────────────────────────

/** Saves the draft shortly after each change, and at once when the tool or the page closes. */
function useSavedDraft(
  changed: boolean,
  content: Parameters<typeof serializeDraft>[0],
  save: (draft: string | undefined) => void,
) {
  const { model, text } = content;
  const pending = React.useRef<(() => void) | null>(null);
  const saveRef = React.useRef(save);
  React.useEffect(() => {
    saveRef.current = save;
  });
  React.useEffect(() => {
    if (!changed) return;
    const flush = () => {
      pending.current = null;
      saveRef.current(serializeDraft({ model, text }));
    };
    pending.current = flush;
    const timer = setTimeout(flush, SAVE_DELAY_MS);
    return () => clearTimeout(timer);
  }, [changed, model, text]);
  React.useEffect(() => {
    const flush = () => pending.current?.();
    // Capture: before the workspace's own last save, which then holds this draft.
    window.addEventListener("beforeunload", flush, { capture: true });
    return () => {
      window.removeEventListener("beforeunload", flush, { capture: true });
      flush();
    };
  }, []);
}

/**
 * When an edit removes the control that had the focus, moves it to the area the control was in
 * (`data-focus-home`) instead of losing it to the top of the page.
 */
function useKeepFocus(root: React.RefObject<HTMLElement | null>) {
  const last = React.useRef<{ control: Element; home: HTMLElement } | null>(null);
  React.useEffect(() => {
    const element = root.current;
    const remember = (event: FocusEvent) => {
      const control = event.target as Element;
      const home = control.closest<HTMLElement>("[data-focus-home]");
      last.current = home ? { control, home } : null;
    };
    element?.addEventListener("focusin", remember);
    return () => element?.removeEventListener("focusin", remember);
  }, [root]);
  React.useEffect(() => {
    if (last.current && !last.current.control.isConnected && document.activeElement === document.body) {
      last.current.home.focus();
    }
  });
}
