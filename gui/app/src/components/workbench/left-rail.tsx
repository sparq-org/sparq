"use client";

// [OPUS-4.8] sq-ixc3.9 — the LEFT RAIL (w-56, denser than the site's w-64;
// research/gui-design.md §A.2):
//   (1) workspace switcher — ●saved/○unsaved (the persistent-workspace model is sq-atb0; this
//       foundation shows the default workspace; the picker is a later-phase stub);
//   (2) datasets tree of the LIVE store — default + named graphs with per-graph counts, plus the
//       Imports subgroup (each WorkspaceSourceMeta with its format + recorded bytes, RE-FETCH
//       on a URL source, and RE-READ on a file the browser can read again) and the "+ Import" entry point onto the Import drawer (sq-ixc3.13);
//   (3) TOOLS list — each a VERB opened as a tab with an honesty-tier dot (NOT a page).

import * as React from "react";
import {
  ChevronRight,
  Plus,
  Database,
  FolderTree,
  FileUp,
  Link2,
  Loader2,
  RefreshCw,
  Unlink,
} from "lucide-react";
import type { WorkspaceSourceMeta } from "@sparq/client";

import { cn, formatBytes } from "@/lib/utils";
import { useEngine } from "@/lib/engine-context";
import { useWorkspace } from "@/lib/workspace-context";
import { importUrlDocument } from "@/lib/import-url";
import { useImportDrawer } from "@/components/workbench/import-drawer";
import { ExportDataMenu } from "@/components/workbench/store-export";
import { TIER_META, type ToolDef } from "@/data/tools";
import { resolveTool } from "@/components/workbench/tool-panel";
// [SONNET-4.6] sq-lmlch — the real workspace switcher UI (replaces the dead stub).
import { WorkspaceSwitcher } from "@/components/workbench/workspace-switcher";

interface LeftRailProps {
  tools: ToolDef[];
  activeId: string;
  onOpenTool: (toolId: string) => void;
}

function shortenGraph(iri: string | null): string {
  if (iri === null) return "default graph";
  // Show the last path/fragment segment for readability; full IRI on hover.
  const m = iri.match(/[#/]([^#/]+)\/?$/);
  return m ? m[1] : iri;
}

function DatasetsTree() {
  const { graphs, status, trackIngest, snapshotStore, refreshDiskUsage } = useEngine();
  // [OPUS-4.8] sq-ixc3.13 — the live Imports subgroup (WorkspaceSourceMeta) + the working
  // "+ Import" entry point that opens the Import drawer.
  const { workspace, sources, importRdf, importQuads, recordImport, rereadFile, forgetFile } =
    useWorkspace();
  const { setOpen } = useImportDrawer();

  // The row whose action is running (one at a time), and what the last action came to.
  const [busyRow, setBusyRow] = React.useState<string | null>(null);
  const acting = React.useRef(false);
  const [outcome, setOutcome] = React.useState<RowOutcome | null>(null);

  /** Run one source's action. Its outcome stays on its row until the next action. */
  const act = React.useCallback(
    async (source: WorkspaceSourceMeta, failure: string, work: () => Promise<string | null>) => {
      if (acting.current) return;
      acting.current = true;
      const key = rowKey(source);
      setBusyRow(key);
      setOutcome(null);
      try {
        const message = await work();
        if (message) setOutcome({ key, ok: true, message });
      } catch (err) {
        const reason = err instanceof Error ? err.message : String(err);
        setOutcome({ key, ok: false, message: `${failure}: ${reason}` });
      } finally {
        acting.current = false;
        setBusyRow(null);
      }
    },
    [],
  );

  /**
   * [OPUS-5] sq-ixc3.13 — pull a recorded `url` source again, through the SAME ingest path the
   * Import drawer's URL tab uses (fetch + decompress + format auto-detect + named-graph-preserving
   * load), then re-record it and re-snapshot the workspace.
   *
   * Mode is `add`, deliberately: `replace` would wipe every OTHER source out of the store. Because
   * the store is a set of quads, re-fetching unchanged data is a no-op and new/changed triples
   * merge in — but triples DELETED at the source are NOT removed. That is stated in the tooltip
   * rather than papered over.
   *
   * Documents of a pod are graphs of their own, so those are replaced.
   */
  const onRefetch = (source: WorkspaceSourceMeta, url: string) =>
    act(source, "Re-fetch failed", async () => {
      if (source.pod) {
        const { importFromPod } = await import("@/lib/solid/import");
        const host = { trackIngest, importQuads, workspaceId: workspace?.id ?? null };
        const { message } = await importFromPod([url], host);
        refreshDiskUsage();
        return message;
      }
      const outcome = await importUrlDocument(
        url,
        { mode: "add", preserveGraphs: true },
        { importRdf, trackIngest },
      );
      await recordImport(outcome.source, snapshotStore());
      refreshDiskUsage();
      return null;
    });

  const onReread = (source: WorkspaceSourceMeta) =>
    act(source, "Nothing was changed", async () => {
      const { added, removed } = await rereadFile(source);
      return added + removed === 0
        ? "Read again: no changes."
        : `Read again: ${added.toLocaleString()} added, ${removed.toLocaleString()} removed.`;
    });

  const heading = React.useRef<HTMLHeadingElement>(null);
  const onForget = (source: WorkspaceSourceMeta) =>
    act(source, "Could not forget the file", async () => {
      heading.current?.focus(); // the button goes with the access
      await forgetFile(source);
      return null;
    });

  return (
    <div className="px-1 pb-2">
      {status.kind !== "ready" ? (
        <p className="px-2 py-1 text-xs text-muted-foreground">
          {status.kind === "error" ? "engine error" : "loading store…"}
        </p>
      ) : graphs.length === 0 ? (
        <p className="px-2 py-1 text-xs text-muted-foreground">empty store</p>
      ) : (
        <ul className="space-y-0.5">
          {graphs.map((g) => (
            <li
              key={g.graph ?? "__default__"}
              className="flex items-center gap-1.5 rounded px-2 py-1 text-xs hover:bg-sidebar-accent/40"
              title={g.graph ?? "the default graph"}
            >
              <Database className="size-3 shrink-0 text-muted-foreground" />
              <span className="min-w-0 flex-1 truncate">{shortenGraph(g.graph)}</span>
              <span className="tabular text-[11px] text-muted-foreground">
                {g.count.toLocaleString()}
              </span>
            </li>
          ))}
        </ul>
      )}

      {/* [OPUS-4.8] sq-ixc3.13 — the Imports subgroup: the active workspace's WorkspaceSourceMeta
          list (local files + re-fetchable URL sources), most recent first.
          [OPUS-5] sq-ixc3.13 — each row now carries the recorded byte size, and a URL source
          carries the RE-FETCH action the design record (§A.2) specifies. */}
      {sources.length > 0 && (
        <div className="mt-2">
          <h3
            ref={heading}
            tabIndex={-1}
            className="px-2 py-0.5 text-[10px] font-semibold uppercase tracking-wider text-muted-foreground"
          >
            Imports
          </h3>
          <ul className="space-y-0.5">
            {[...sources]
              .sort((a, b) => b.importedAt - a.importedAt)
              .map((s) => (
                <SourceRow
                  key={rowKey(s)}
                  source={s}
                  busy={busyRow === rowKey(s)}
                  disabled={busyRow !== null}
                  outcome={outcome?.key === rowKey(s) ? outcome : null}
                  onRefetch={onRefetch}
                  onReread={onReread}
                  onForget={onForget}
                />
              ))}
          </ul>
        </div>
      )}

      {/* [OPUS-4.8] sq-ixc3.13 — the working "+ Import" entry point (opens the Import drawer). */}
      {/* [OPUS-4.8] sq-vw3ax (#820 redesign) — a dashed teal "drop zone" affordance for import. */}
      <button
        onClick={() => setOpen(true)}
        className="mt-2 flex w-full items-center gap-1.5 rounded-md border border-dashed border-teal-line px-2 py-1.5 text-xs text-muted-foreground hover:bg-teal-faint hover:text-foreground"
        title="Import RDF from a disk file (compressed / HDT), a URL, or pasted text"
        data-import-trigger="rail"
      >
        <Plus className="size-3" /> Import data…
      </button>

      {/* [OPUS-4.8] sq-xvj9 — the sibling EXPORT entry point: serialise the whole live store to a
          pretty Turtle / TriG / JSON-LD document and download it (disabled while the store is
          cold/empty). */}
      <ExportDataMenu />
    </div>
  );
}

/** Identifies a row across an action on it, which updates the source's `importedAt`. */
function rowKey(source: WorkspaceSourceMeta): string {
  return source.fileId ?? source.url ?? `${source.label}-${source.importedAt}`;
}

/** The outcome of the last action on a row. */
interface RowOutcome {
  key: string;
  ok: boolean;
  message: string;
}

/** What the rail can truthfully say about getting a source's current contents. */
function sourceTitle(source: WorkspaceSourceMeta): string {
  if (source.pod) return `${source.url} — re-fetch replaces the graphs of its documents`;
  if (source.kind === "url" && source.url !== undefined) {
    return `${source.url} · ${source.format} — re-fetch merges the current document into the store (deletions at the source are not removed)`;
  }
  if (source.fileId) {
    return (
      `${source.label} · ${source.format} — opens from the workspace snapshot. Reading it again ` +
      "replaces the triples that only this file supplied; triples that another import supplied too stay"
    );
  }
  return `${source.label} · ${source.format} (re-hydrated from the workspace snapshot — this file cannot be re-read without picking it again)`;
}

/**
 * [OPUS-5] sq-ixc3.13 — one row of the Imports subgroup: the source label, its parsed format +
 * recorded byte size, and what can be done to refresh it: RE-FETCH for a `url` source, RE-READ for
 * a file the browser gave a lasting handle to. Any other local file re-hydrates from the workspace
 * snapshot only, and the row says so.
 */
function SourceRow({
  source,
  busy,
  disabled,
  outcome,
  onRefetch,
  onReread,
  onForget,
}: {
  source: WorkspaceSourceMeta;
  /** This row's own action is in flight. */
  busy: boolean;
  /** Some row's action is in flight — every button is inert while one runs. */
  disabled: boolean;
  outcome: RowOutcome | null;
  onRefetch: (source: WorkspaceSourceMeta, url: string) => void;
  onReread: (source: WorkspaceSourceMeta) => void;
  onForget: (source: WorkspaceSourceMeta) => void;
}) {
  const url = source.kind === "url" ? source.url : undefined;
  const refreshIcon = busy ? (
    <Loader2 className="size-3 animate-spin" />
  ) : (
    <RefreshCw className="size-3" />
  );
  // `aria-disabled`, since `disabled` would take the keyboard focus from the button just pressed.
  const button = "shrink-0 text-muted-foreground hover:text-foreground aria-disabled:opacity-40";
  return (
    <li
      data-import-source={url ?? source.label}
      className="rounded px-2 py-1 text-xs hover:bg-sidebar-accent/40"
    >
      <div className="flex items-center gap-1.5">
        {source.kind === "url" ? (
          <Link2 className="size-3 shrink-0 text-muted-foreground" />
        ) : (
          <FileUp className="size-3 shrink-0 text-muted-foreground" />
        )}
        <span className="min-w-0 flex-1 truncate" title={sourceTitle(source)}>
          {source.label}
        </span>
        {url !== undefined && (
          <button
            data-refetch-source={url}
            onClick={() => onRefetch(source, url)}
            aria-disabled={disabled}
            aria-label={`Re-fetch ${source.label}`}
            className={button}
          >
            {refreshIcon}
          </button>
        )}
        {source.fileId && (
          <>
            <button
              onClick={() => onReread(source)}
              aria-disabled={disabled}
              aria-label={`Re-read ${source.label} from disk`}
              title="Re-read from disk"
              className={button}
            >
              {refreshIcon}
            </button>
            <button
              onClick={() => onForget(source)}
              aria-disabled={disabled}
              aria-label={`Forget the file ${source.label}`}
              title="Give up access to this file (the imported data stays)"
              className={button}
            >
              <Unlink className="size-3" />
            </button>
          </>
        )}
      </div>
      <div className="pl-[18px] text-[10px] text-muted-foreground">
        <span className="uppercase">{source.format}</span>
        {source.bytes !== undefined && <> · {formatBytes(source.bytes)}</>}
      </div>
      {outcome && (
        <p
          role="status"
          data-source-outcome={outcome.ok ? "ok" : "error"}
          className={cn(
            "pl-[18px] text-[10px]",
            outcome.ok ? "text-muted-foreground" : "text-destructive",
          )}
        >
          {outcome.message}
        </p>
      )}
    </li>
  );
}

function Section({
  label,
  icon,
  children,
}: {
  label: string;
  icon?: React.ReactNode;
  children: React.ReactNode;
}) {
  return (
    <section className="py-1">
      <h2 className="flex items-center gap-1.5 px-3 py-1 text-[10px] font-semibold uppercase tracking-wider text-muted-foreground">
        {icon}
        {label}
      </h2>
      {children}
    </section>
  );
}

export function LeftRail({ tools, activeId, onOpenTool }: LeftRailProps) {
  // [SONNET-4.6] sq-1odi9 — rail honesty regrouping: split working tools from coming-soon stubs.
  const [comingSoonOpen, setComingSoonOpen] = React.useState(false);

  // Grouping is DATA-DRIVEN off resolveTool(id).group so panel-file overrides (sq-lxomy /
  // sq-9nwab / sq-kwb74 / sq-iemfq) auto-move tools when they flip their panel override.
  const workingTools = tools.filter((t) => (resolveTool(t.id) ?? t).group === "working");
  const comingSoonTools = tools.filter((t) => (resolveTool(t.id) ?? t).group === "coming-soon");

  function renderToolButton(tool: ToolDef, toolGroup: "working" | "coming-soon") {
    const Icon = tool.icon;
    const resolved = resolveTool(tool.id) ?? tool;
    const tier = TIER_META[resolved.tier];
    const isActive = tool.id === activeId;
    return (
      <li key={tool.id}>
        {/* [OPUS-4.8] sq-ixc3.11 — `data-tool` is a stable e2e/test hook for selecting a
            tool in the rail (the tauri-driver smoke clicks data-tool="shacl"). */}
        <button
          data-tool={tool.id}
          data-tool-group={toolGroup}
          onClick={() => onOpenTool(tool.id)}
          className={cn(
            "group flex w-full items-center gap-2 rounded px-2 py-1.5 text-left text-xs hover:bg-sidebar-accent/50",
            // [OPUS-4.8] sq-vw3ax (#820 redesign) — the active tool gets the accent-lit
            // teal spine (a glowing left bar), not just a tint, so the brand leads.
            isActive && "sq-active-spine font-medium",
          )}
          title={`${resolved.blurb} — ${tier.label}`}
        >
          <Icon
            className={cn(
              "size-3.5 shrink-0",
              isActive ? "text-primary" : "text-muted-foreground",
            )}
          />
          <span className="min-w-0 flex-1 truncate">{tool.label}</span>
          <span
            className={cn("size-2 shrink-0 rounded-full", tier.dot)}
            aria-hidden
          />
        </button>
      </li>
    );
  }

  return (
    <nav className="flex w-56 shrink-0 flex-col overflow-y-auto border-r bg-sidebar text-sidebar-foreground">
      {/* (1) Workspace switcher — [SONNET-4.6] sq-lmlch: replaced stub with real switcher. */}
      <div className="border-b px-2 py-2">
        <WorkspaceSwitcher />
      </div>

      {/* (2) Datasets tree of the LIVE store. */}
      <Section label="Datasets" icon={<FolderTree className="size-3" />}>
        <DatasetsTree />
      </Section>

      {/* (3) TOOLS — each a VERB opened as a tab with its honesty-tier dot.
          [SONNET-4.6] sq-1odi9 — split into working (visible) + coming-soon (collapsed subgroup). */}
      <Section label="Tools">
        <ul className="px-1 pb-1">
          {workingTools.map((tool) => renderToolButton(tool, "working"))}
        </ul>

        {/* Coming soon subgroup — collapsed by default; expand to see honest stubs. */}
        <div className="px-1 pb-2">
          <button
            data-rail-section="coming-soon-toggle"
            aria-expanded={comingSoonOpen}
            onClick={() => setComingSoonOpen((o) => !o)}
            className="flex w-full items-center gap-1 px-2 py-1 text-[10px] font-semibold uppercase tracking-wider text-muted-foreground hover:text-foreground"
          >
            <ChevronRight
              className={cn("size-3 shrink-0 transition-transform", comingSoonOpen && "rotate-90")}
            />
            <span>Coming soon</span>
            <span className="ml-1 tabular-nums">({comingSoonTools.length})</span>
          </button>
          {comingSoonOpen && (
            <ul className="mt-0.5">
              {comingSoonTools.map((tool) => renderToolButton(tool, "coming-soon"))}
            </ul>
          )}
        </div>
      </Section>
    </nav>
  );
}
