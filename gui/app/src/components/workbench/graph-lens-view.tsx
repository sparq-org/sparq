"use client";

// The Lens side of the Graph view tool: start from a lens's first query, open and close nodes,
// and read details beside the drawing. What a lens may contain is decided in lib/graph-lens.ts,
// the picture in lib/graph-lens-state.ts; this file runs the queries and drops late answers.

import * as React from "react";
import {
  Copy,
  Download,
  Loader2,
  Pencil,
  Play,
  Plus,
  Square,
  Trash2,
  Upload,
} from "lucide-react";
import { formatTerm, type RdfTerm, type SparqlTerm } from "@sparq/client";

import { Button } from "@/components/ui/button";
import { RunLocationBadge } from "@/components/workbench/federation-control";
import {
  EdgeLegend,
  GraphCanvas,
  GraphLinkList,
  MarkGlyph,
  type CanvasEdge,
  type CanvasNode,
} from "@/components/workbench/graph-canvas";
import { GraphLensEditor, SERVICE_NOTE } from "@/components/workbench/graph-lens-editor";
import type { InferredAffordance } from "@/components/workbench/graph-view";
import { downloadText } from "@/lib/download";
import { useEngine, type QueryOutcome } from "@/lib/engine-context";
import {
  DEFAULT_LENS,
  DEFAULT_LENS_NOTE,
  exportLens,
  importLens,
  LENS_SLOTS,
  lensFileName,
  lensQueryText,
  lensUsesService,
  MAX_LENS_FILE_CHARS,
  newLensId,
  parseStoredLenses,
  termRefusal,
  uniqueLensName,
  type GraphLens,
  type LensQueries,
  type LensSlot,
} from "@/lib/graph-lens";
import {
  collapseNode,
  describeOpening,
  expandNode,
  isDrawn,
  isExpanded,
  openGraph,
  readAnswer,
  unreadTriples,
  type LensGraph,
} from "@/lib/graph-lens-state";
import {
  maxRank,
  mergeStyles,
  OTHER_MARK,
  rankRadius,
  rankWidth,
  styledLabel,
  typeLegend,
  typeMarks,
  type StyleMap,
} from "@/lib/graph-lens-style";
import { keyOfRdfTerm } from "@/lib/inferred-facts";
import { literalNote } from "@/components/workbench/browse-terms";
import { abbreviateIri } from "@/lib/iri-label";
import { useWorkspace } from "@/lib/workspace-context";

interface OpenLens {
  /** Different for every start. */
  run: number;
  lens: GraphLens;
  /** Which data the graph was read from. */
  data: string;
  graph: LensGraph;
}

interface Selection {
  key: string;
  term: RdfTerm;
  /** The side panel's answer; null while it loads or when there is none. */
  details: QueryOutcome | null;
}

type Editing = { id: string | null; title: string; name: string; queries: LensQueries };

/** Looks for a button that is `aria-disabled` so that it can keep the focus. */
const INACTIVE = "aria-disabled:cursor-default aria-disabled:opacity-50";

const EMPTY_STYLES: StyleMap = new Map();
const START = "start";

function plural(n: number, one: string): string {
  return `${n.toLocaleString("en")} ${one}${n === 1 ? "" : "s"}`;
}

/** Rows read from a SELECT query of a lens. The side panel is a list to read, so it has fewer. */
const MAX_STYLE_ROWS = 2_000;
const MAX_PANEL_ROWS = 200;

const MAX_CELL_CHARS = 500;

function clip(text: string): string {
  return text.length > MAX_CELL_CHARS ? `${text.slice(0, MAX_CELL_CHARS)}…` : text;
}

function cellText(t: SparqlTerm | undefined): string {
  if (!t) return "";
  return clip(
    t.type === "uri" ? abbreviateIri(t.value) : t.type === "literal" ? t.value : formatTerm(t),
  );
}

/** A value of the side panel. The language can be all that sets two rows apart. */
function CellValue({ term }: { term: SparqlTerm | undefined }) {
  const text = cellText(term);
  if (term?.type !== "literal") return text;
  return (
    <>
      {text || <span className="text-muted-foreground">(empty text)</span>}
      {term["xml:lang"] ? (
        <span className="ml-1.5 text-[10px] text-muted-foreground">{literalNote(term)}</span>
      ) : null}
    </>
  );
}

/** What went wrong with an answer, or null when it has the wanted kind. */
function answerProblem(outcome: QueryOutcome, wanted: "graph" | "select"): string | null {
  if (outcome.kind === wanted) return null;
  if (outcome.kind === "error") return outcome.message;
  if (outcome.kind === "cancelled") return `Stopped. ${outcome.note ?? ""}`.trim();
  return "The query returned another kind of result.";
}

export function GraphLensView({ inferred }: { inferred: InferredAffordance | null }) {
  const { run, status, dataKey: data } = useEngine();
  const { graphLenses, setGraphLenses } = useWorkspace();
  const stored = React.useMemo(() => parseStoredLenses(graphLenses), [graphLenses]);
  const lenses = [DEFAULT_LENS, ...stored.lenses];
  const [lensId, setLensId] = React.useState(DEFAULT_LENS.id);
  const lens = lenses.find((l) => l.id === lensId) ?? DEFAULT_LENS;
  const builtIn = lens.id === DEFAULT_LENS.id;

  const [editing, setEditing] = React.useState<Editing | null>(null);
  const [confirmDelete, setConfirmDelete] = React.useState(false);
  const [open, setOpen] = React.useState<OpenLens | null>(null);
  const [selection, setSelection] = React.useState<Selection | null>(null);
  const [nodeStyles, setNodeStyles] = React.useState(EMPTY_STYLES);
  const [edgeStyles, setEdgeStyles] = React.useState(EMPTY_STYLES);
  const [busy, setBusy] = React.useState<ReadonlySet<string>>(new Set());
  const [problem, setProblem] = React.useState<string | null>(null);
  const [news, setNews] = React.useState<string | null>(null);
  const fileRef = React.useRef<HTMLInputElement>(null);

  // Some buttons go away when they are pressed. The keyboard focus then goes to what is left,
  // and not back to the top of the page.
  const selectRef = React.useRef<HTMLSelectElement>(null);
  const deleteRef = React.useRef<HTMLButtonElement>(null);
  const focusNext = React.useRef<typeof selectRef | typeof deleteRef | null>(null);
  React.useLayoutEffect(() => {
    const target = focusNext.current?.current;
    if (!target) return;
    target.focus();
    focusNext.current = null;
  });

  // The graph as the async code sees it: an answer applies to what is open when it arrives.
  const openRef = React.useRef<OpenLens | null>(null);
  const show = (next: OpenLens | null) => {
    openRef.current = next;
    setOpen(next);
  };
  const stale = open !== null && open.data !== data;

  // Every query runs as a named task. A new task of the same name, a new graph, Stop, or
  // leaving the tool aborts it, and an aborted task's answer is never applied.
  const tasks = React.useRef(new Map<string, AbortController>());
  const taskCount = React.useRef(0);
  const cancel = React.useCallback((name?: string) => {
    for (const [key, controller] of [...tasks.current]) {
      if (name !== undefined && key !== name) continue;
      controller.abort();
      tasks.current.delete(key);
    }
    setBusy(new Set(tasks.current.keys()));
  }, []);
  // Changed data ends every task as well: its answer would mix two states of the data.
  const dataRef = React.useRef(data);
  React.useLayoutEffect(() => {
    if (dataRef.current === data) return;
    dataRef.current = data;
    if (tasks.current.has(START)) setNews("Stopped, because the data changed. Press Start again.");
    cancel();
  }, [data, cancel]);
  React.useEffect(() => {
    const running = tasks.current;
    return () => running.forEach((controller) => controller.abort());
  }, []);

  /** Run one query of the lens. Resolves to null when its answer is no longer wanted. */
  const ask = async (
    task: string,
    from: GraphLens,
    slot: LensSlot,
    terms: readonly RdfTerm[] = [],
  ): Promise<QueryOutcome | null> => {
    cancel(task);
    if (task !== START && openRef.current?.data !== dataRef.current) return null;
    const controller = new AbortController();
    tasks.current.set(task, controller);
    setBusy(new Set(tasks.current.keys()));
    let outcome: QueryOutcome;
    try {
      const query = lensQueryText(from, slot, terms);
      const rowCap = slot === "panel" ? MAX_PANEL_ROWS : MAX_STYLE_ROWS;
      const result = await run(query, { signal: controller.signal, rowCap });
      outcome = result.outcome;
    } catch (err) {
      outcome = { kind: "error", message: err instanceof Error ? err.message : String(err) };
    }
    if (controller.signal.aborted) return null;
    tasks.current.delete(task);
    setBusy(new Set(tasks.current.keys()));
    return outcome;
  };

  const styled = React.useRef(new Set<string>());
  /** Ask for the looks of whatever is new on screen, in one query per kind. */
  const style = async (from: GraphLens, graph: LensGraph) => {
    const wanted = (terms: readonly RdfTerm[], kind: "node" | "edge") =>
      terms.filter((t) => {
        const id = `${kind} ${keyOfRdfTerm(t)}`;
        if (t.kind !== "iri" || termRefusal(t) !== null || styled.current.has(id)) return false;
        styled.current.add(id);
        return true;
      });
    const requests = [
      { slot: "nodes", kind: "node", terms: graph.model.nodes.map((n) => n.term), set: setNodeStyles },
      { slot: "edges", kind: "edge", terms: graph.model.edges.map((e) => e.p), set: setEdgeStyles },
    ] as const;
    for (const { slot, kind, terms, set } of requests) {
      if (from[slot].trim() === "") continue;
      const fresh = wanted(terms, kind);
      if (fresh.length === 0) continue;
      taskCount.current += 1;
      const outcome = await ask(`style ${taskCount.current}`, from, slot, fresh);
      if (!outcome) {
        // Stopped: ask again when something is next opened.
        for (const t of fresh) styled.current.delete(`${kind} ${keyOfRdfTerm(t)}`);
        return;
      }
      const title = LENS_SLOTS.find((s) => s.slot === slot)?.title;
      if (outcome.kind === "select") {
        set((styles) => mergeStyles(styles, outcome.results.results?.bindings ?? [], kind));
        if (outcome.truncated) {
          setProblem(
            `${title}: only the first ${plural(MAX_STYLE_ROWS, "row")} of ${outcome.totalRows.toLocaleString("en")} were used, so some looks are missing.`,
          );
        }
      } else {
        setProblem(`${title}: ${answerProblem(outcome, "select")}`);
      }
    }
  };

  const clear = () => {
    cancel();
    show(null);
    setSelection(null);
    setNodeStyles(EMPTY_STYLES);
    setEdgeStyles(EMPTY_STYLES);
    styled.current.clear();
    setProblem(null);
    setNews(null);
  };

  const start = async () => {
    clear();
    const outcome = await ask(START, lens, "start");
    if (!outcome) return;
    if (outcome.kind !== "graph") {
      setProblem(answerProblem(outcome, "graph"));
      return;
    }
    const graph = openGraph(readAnswer(outcome.ntriples));
    taskCount.current += 1;
    show({ run: taskCount.current, lens, data, graph });
    setNews(
      graph.model.nodes.length === 0
        ? "The start query returned nothing to draw."
        : `Showing ${plural(graph.model.nodes.length, "node")} and ${plural(graph.model.edges.length, "link")}.` +
            (lens.start === DEFAULT_LENS.start ? ` ${DEFAULT_LENS_NOTE}` : ""),
    );
    await style(lens, graph);
  };

  const expand = async (key: string, term: RdfTerm) => {
    const from = openRef.current;
    if (!from || stale || termRefusal(term) !== null) return;
    const outcome = await ask(`node ${key}`, from.lens, "expand", [term]);
    const now = openRef.current;
    if (!outcome || !now) return;
    const label = styledLabel(term, nodeStyles);
    if (outcome.kind !== "graph") {
      setProblem(`Could not open ${label}: ${answerProblem(outcome, "graph")}`);
      return;
    }
    const graph = expandNode(now.graph, key, readAnswer(outcome.ntriples));
    show({ ...now, graph });
    setNews(describeOpening(label, now.graph, graph));
    await style(now.lens, graph);
  };

  const select = async (key: string, term: RdfTerm) => {
    setSelection({ key, term, details: null });
    const from = openRef.current;
    if (!from || stale || from.lens.panel.trim() === "" || termRefusal(term) !== null) {
      cancel("panel");
      return;
    }
    const details = await ask("panel", from.lens, "panel", [term]);
    if (details) setSelection((s) => (s?.key === key ? { ...s, details } : s));
  };

  const collapse = (key: string, term: RdfTerm) => {
    const now = openRef.current;
    if (!now) return;
    if (tasks.current.has(`node ${key}`)) {
      cancel(`node ${key}`);
      return;
    }
    const graph = collapseNode(now.graph, key);
    show({ ...now, graph });
    // A closed node takes the open nodes behind it along, and with them their late answers.
    for (const task of [...tasks.current.keys()]) {
      if (task.startsWith("node ") && !isDrawn(graph, task.slice(5))) cancel(task);
    }
    setNews(`Closed ${styledLabel(term, nodeStyles)}.`);
    if (selection && !isDrawn(graph, selection.key)) void select(key, term);
  };

  const toggle = (key: string, term: RdfTerm) => {
    if (busy.has(`node ${key}`) || (open && isExpanded(open.graph, key))) collapse(key, term);
    else void expand(key, term);
  };

  /** The first activation selects and opens a node; doing it again closes it. */
  const activate = (key: string) => {
    const node = open?.graph.model.nodes.find((n) => n.key === key);
    if (!open || !node) return;
    setProblem(null);
    if (selection?.key === key) {
      toggle(key, node.term);
      return;
    }
    void select(key, node.term);
    if (!isExpanded(open.graph, key) && !busy.has(`node ${key}`)) void expand(key, node.term);
  };

  // --- the lens list -------------------------------------------------------

  const store = (next: readonly GraphLens[]) =>
    setGraphLenses([...next, ...stored.unreadable.map((u) => u.raw)]);

  const choose = (id: string) => {
    clear();
    setConfirmDelete(false);
    setLensId(id);
  };

  const add = (name: string, queries: LensQueries) => {
    const id = newLensId(graphLenses);
    const taken = lenses.map((l) => l.name);
    void store([...stored.lenses, { ...queries, id, name: uniqueLensName(name, taken) }]);
    choose(id);
    return id;
  };

  const closeEditor = () => {
    setEditing(null);
    focusNext.current = selectRef;
  };

  const save = (name: string, queries: LensQueries) => {
    if (!editing) return;
    if (editing.id === null) add(name, queries);
    else {
      const { id } = editing;
      const taken = lenses.filter((l) => l.id !== id).map((l) => l.name);
      const saved = { ...queries, id, name: uniqueLensName(name, taken) };
      void store(stored.lenses.map((l) => (l.id === id ? saved : l)));
      choose(id);
    }
    closeEditor();
  };

  const readFile = async (file: File) => {
    if (file.size > 4 * MAX_LENS_FILE_CHARS) {
      setProblem("Not imported: the file is too large.");
      return;
    }
    const result = importLens(await file.text());
    if (!result.ok) {
      setProblem(`Not imported. ${result.problem}`);
      return;
    }
    add(result.name, result.queries);
    setNews(
      `Imported ${result.name}. Its queries have not run yet: read them with Edit, or press Start.` +
        (lensUsesService(result.queries) ? ` ${SERVICE_NOTE}` : ""),
    );
  };

  // --- what is drawn -------------------------------------------------------

  const marks = React.useMemo(() => typeMarks(nodeStyles), [nodeStyles]);
  const nodeMax = React.useMemo(() => maxRank(nodeStyles), [nodeStyles]);
  const edgeMax = React.useMemo(() => maxRank(edgeStyles), [edgeStyles]);

  const nodes = React.useMemo<CanvasNode[]>(() => {
    if (!open) return [];
    return open.graph.model.nodes.map((node) => {
      const info = nodeStyles.get(node.key);
      const label = styledLabel(node.term, nodeStyles);
      const openable = termRefusal(node.term) === null;
      return {
        node,
        label,
        mark: (info?.type && marks.get(info.type.key)) || OTHER_MARK,
        radius: rankRadius(info?.rank, nodeMax),
        description: [
          label,
          info?.type && `type ${info.type.label}`,
          info?.rank !== undefined && `rank ${info.rank.toLocaleString("en")}`,
          node.term.nt !== label && clip(node.term.nt),
          !openable && "cannot be opened",
        ]
          .filter(Boolean)
          .join(", "),
        state: !openable
          ? undefined
          : busy.has(`node ${node.key}`)
            ? "loading"
            : isExpanded(open.graph, node.key)
              ? "open"
              : "closed",
        selected: selection?.key === node.key,
      };
    });
  }, [open, nodeStyles, marks, nodeMax, busy, selection?.key]);

  const edges = React.useMemo<CanvasEdge[]>(
    () =>
      (open?.graph.model.edges ?? []).map((edge) => ({
        edge,
        label: styledLabel(edge.p, edgeStyles),
        width: rankWidth(edgeStyles.get(keyOfRdfTerm(edge.p))?.rank, edgeMax),
        onExplain:
          edge.asserted && inferred?.keys.has(edge.key)
            ? () => inferred.onExplain({ s: edge.s.nt, p: edge.p.nt, o: edge.o.nt })
            : undefined,
      })),
    [open, edgeStyles, edgeMax, inferred],
  );

  if (editing) {
    return (
      <GraphLensEditor
        title={editing.title}
        name={editing.name}
        queries={editing.queries}
        onSave={save}
        onCancel={closeEditor}
      />
    );
  }

  const model = open?.graph.model;
  const unread = open ? unreadTriples(open.graph) : 0;
  const ready = status.kind === "ready";
  const selected = nodes.find((n) => n.node.key === selection?.key);
  const refusal = selection && termRefusal(selection.term);

  return (
    <div className="flex min-h-0 flex-1 flex-col" data-lens-view>
      <div className="flex flex-wrap items-center gap-1.5 border-b bg-card px-3 py-1.5">
        <label className="flex items-center gap-1.5 text-xs text-muted-foreground">
          Lens
          <select
            ref={selectRef}
            value={lens.id}
            onChange={(e) => choose(e.target.value)}
            className="h-7 max-w-64 rounded-md border bg-background px-2 text-xs text-foreground"
            data-lens-select
          >
            {lenses.map((l) => (
              <option key={l.id} value={l.id}>
                {l.name}
              </option>
            ))}
          </select>
        </label>
        <Button
          size="sm"
          variant="outline"
          onClick={() =>
            setEditing({
              id: null,
              title: "New lens",
              name: "",
              queries: { start: "", expand: "", nodes: "", edges: "", panel: "" },
            })
          }
        >
          <Plus className="size-3.5" /> New
        </Button>
        <Button
          size="sm"
          variant="outline"
          onClick={() => {
            add(`${lens.name} copy`, lens);
            setNews("Duplicated. The copy is selected.");
          }}
        >
          <Copy className="size-3.5" /> Duplicate
        </Button>
        <Button
          size="sm"
          variant="outline"
          disabled={builtIn}
          title={builtIn ? "The built-in lens cannot be changed. Duplicate it first." : undefined}
          onClick={() =>
            setEditing({ id: lens.id, title: "Edit lens", name: lens.name, queries: lens })
          }
        >
          <Pencil className="size-3.5" /> Edit
        </Button>
        {confirmDelete ? (
          <span className="flex items-center gap-1 text-xs">
            Delete this lens?
            <Button
              size="sm"
              variant="destructive"
              autoFocus
              onClick={() => {
                void store(stored.lenses.filter((l) => l.id !== lens.id));
                choose(DEFAULT_LENS.id);
                focusNext.current = selectRef;
              }}
            >
              Yes, delete
            </Button>
            <Button
              size="sm"
              variant="outline"
              onClick={() => {
                setConfirmDelete(false);
                focusNext.current = deleteRef;
              }}
            >
              Keep
            </Button>
          </span>
        ) : (
          <Button
            ref={deleteRef}
            size="sm"
            variant="outline"
            disabled={builtIn}
            title={builtIn ? "The built-in lens cannot be deleted." : undefined}
            onClick={() => setConfirmDelete(true)}
          >
            <Trash2 className="size-3.5" /> Delete
          </Button>
        )}
        <Button size="sm" variant="outline" onClick={() => fileRef.current?.click()}>
          <Upload className="size-3.5" /> Import
        </Button>
        <input
          ref={fileRef}
          type="file"
          accept=".json,application/json"
          className="hidden"
          aria-label="Import a lens file"
          data-lens-file
          onChange={(e) => {
            const file = e.target.files?.[0];
            e.target.value = "";
            if (file) void readFile(file);
          }}
        />
        <Button
          size="sm"
          variant="outline"
          onClick={() => downloadText(lensFileName(lens.name), exportLens(lens), "application/json")}
        >
          <Download className="size-3.5" /> Export
        </Button>
        <RunLocationBadge query={LENS_SLOTS.map(({ slot }) => lens[slot]).join("\n")} />
        <div className="ml-auto flex gap-1.5">
          <Button size="sm" onClick={() => void start()} disabled={!ready} data-lens-start>
            {busy.has(START) ? (
              <Loader2 className="size-3.5 animate-spin motion-reduce:animate-none" />
            ) : (
              <Play className="size-3.5" />
            )}
            {open ? "Start again" : "Start"}
          </Button>
          <Button
            size="sm"
            variant="destructive"
            // Not `disabled`: the pressed button would drop the keyboard focus.
            aria-disabled={busy.size === 0}
            className={INACTIVE}
            onClick={() => {
              if (busy.size === 0) return;
              cancel();
              setNews("Stopped.");
            }}
          >
            <Square className="size-3.5" /> Stop
          </Button>
        </div>
      </div>

      {stored.unreadable.length > 0 && (
        <div
          className="flex items-center gap-2 border-b bg-warning/10 px-3 py-1 text-xs"
          data-lens-unreadable
        >
          <p>
            {stored.unreadable.length === 1
              ? "One saved lens of this workspace cannot be used, and is left as it is. "
              : `${stored.unreadable.length} saved lenses of this workspace cannot be used, and are left as they are. The first: `}
            {stored.unreadable[0].problem}
          </p>
          <Button
            size="sm"
            variant="outline"
            className="ml-auto h-6"
            onClick={() => {
              void setGraphLenses(stored.lenses);
              focusNext.current = selectRef;
            }}
          >
            Remove
          </Button>
        </div>
      )}
      {stale && (
        <p className="border-b bg-warning/10 px-3 py-1 text-xs" data-lens-stale>
          The data has changed since this graph was drawn. Press Start again to go on.
        </p>
      )}
      {problem && (
        <p
          role="alert"
          className="max-h-24 overflow-auto whitespace-pre-wrap break-words border-b px-3 py-1 text-xs text-destructive"
          data-lens-error
        >
          {problem}
        </p>
      )}
      {model && (model.hiddenNodes > 0 || model.hiddenEdges > 0 || unread > 0) && (
        <p className="border-b bg-warning/10 px-3 py-1 text-xs" data-lens-truncated>
          Truncated: this is only part of the result.{" "}
          {(model.hiddenNodes > 0 || model.hiddenEdges > 0) &&
            `${plural(model.hiddenNodes, "node")} and ${plural(model.hiddenEdges, "link")} are not drawn. `}
          {unread > 0 && `${plural(unread, "triple")} of the answers were not read. `}
          Close a node, or add a LIMIT to the lens.
        </p>
      )}

      <div className="flex min-h-0 flex-1">
        {open && nodes.length > 0 ? (
          <GraphCanvas
            // A new graph is a new drawing: scroll position and focus start over.
            key={open.run}
            nodes={nodes}
            edges={edges}
            positions={open.graph.positions}
            partial={unread > 0}
            onNodeActivate={activate}
          >
            <ul className="flex flex-wrap items-center gap-x-3" aria-label="Node types" data-lens-legend>
              {typeLegend(open.graph.model.nodes.map((n) => n.term), nodeStyles).map((entry, i) => (
                <li key={i} className="flex items-center gap-1">
                  <svg viewBox="-10 -10 20 20" className="size-3.5" aria-hidden="true">
                    <MarkGlyph {...entry.mark} r={7} />
                  </svg>
                  {entry.label} ({entry.count})
                </li>
              ))}
            </ul>
            {nodeMax > 0 && <span>A larger mark means a higher rank.</span>}
            {edgeMax > 0 && <span>A wider line means a higher rank.</span>}
            {edges.some((e) => e.onExplain) && (
              <span className="text-primary">Dashed links are inferred.</span>
            )}
            <EdgeLegend edges={edges} partial={unread > 0} />
          </GraphCanvas>
        ) : (
          <p className="flex-1 p-4 text-sm text-muted-foreground">
            {busy.has(START)
              ? "Running the start query…"
              : open
                ? "The start query returned nothing to draw."
                : ready
                  ? "A lens is a set of queries that draws a graph you can open node by node. Press Start."
                  : "Waiting for the engine to warm…"}
          </p>
        )}

        {selection && (
          <aside
            className="w-72 shrink-0 space-y-2 overflow-auto border-l p-3 text-xs"
            aria-label="Selected node"
            data-lens-panel
          >
            <h2 className="break-words text-sm font-medium">
              {styledLabel(selection.term, nodeStyles)}
            </h2>
            <p className="break-all font-mono text-muted-foreground">{selection.term.nt}</p>
            {refusal && <p>{refusal}</p>}
            {selected?.state && (
              <Button
                size="sm"
                variant="outline"
                aria-disabled={stale && selected.state === "closed"}
                className={INACTIVE}
                onClick={() => toggle(selection.key, selection.term)}
              >
                {{ open: "Close node", closed: "Open node", loading: "Stop opening" }[
                  selected.state
                ]}
              </Button>
            )}
            {busy.has("panel") && <p className="text-muted-foreground">Loading details…</p>}
            {selection.details && <Details outcome={selection.details} />}
          </aside>
        )}
      </div>

      {open && nodes.length > 0 && (
        <details className="max-h-52 shrink-0 overflow-auto border-t px-3 py-1 text-xs" data-lens-list>
          <summary className="cursor-pointer text-muted-foreground">
            List of {plural(nodes.length, "node")} and {plural(edges.length, "link")}
          </summary>
          <ul className="my-2 flex flex-wrap gap-1">
            {nodes.map((n) => (
              <li key={n.node.key}>
                <Button
                  size="sm"
                  variant="outline"
                  className="h-6 px-2 text-[11px]"
                  aria-label={n.description}
                  aria-expanded={n.state && n.state === "open"}
                  aria-current={n.selected || undefined}
                  onClick={() => activate(n.node.key)}
                >
                  {n.label}
                </Button>
              </li>
            ))}
          </ul>
          <GraphLinkList edges={edges} partial={unread > 0} />
        </details>
      )}
      <p
        role="status"
        className="min-h-6 border-t px-3 py-1 text-xs text-muted-foreground"
        data-lens-news
      >
        {news}
      </p>
    </div>
  );
}

/** The side panel's answer as a small table. */
function Details({ outcome }: { outcome: QueryOutcome }) {
  const problem = answerProblem(outcome, "select");
  if (outcome.kind !== "select") return <p className="break-words text-destructive">{problem}</p>;
  const vars = outcome.results.head?.vars ?? [];
  const rows = outcome.results.results?.bindings ?? [];
  if (rows.length === 0) return <p className="text-muted-foreground">No details found.</p>;
  return (
    <>
      <table className="w-full table-fixed text-left" data-lens-details>
        <thead>
          <tr>
            {vars.map((v) => (
              <th key={v} className="border-b py-1 pr-2 font-medium">
                {v}
              </th>
            ))}
          </tr>
        </thead>
        <tbody>
          {rows.map((row, i) => (
            <tr key={i} className="align-top">
              {vars.map((v) => (
                <td key={v} className="break-words border-b py-1 pr-2" title={clip(formatTerm(row[v]))}>
                  <CellValue term={row[v]} />
                </td>
              ))}
            </tr>
          ))}
        </tbody>
      </table>
      {outcome.truncated && (
        <p className="text-muted-foreground">
          Truncated: the first {rows.length.toLocaleString("en")} of{" "}
          {outcome.totalRows.toLocaleString("en")} rows.
        </p>
      )}
    </>
  );
}
