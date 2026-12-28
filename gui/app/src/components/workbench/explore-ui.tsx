"use client";

// (#2701, #2703) Pieces the Overview and Browse tools share: the graph chooser, the notices shown
// instead of data, keyboard movement over chart marks, and the ranked count list.

import * as React from "react";
import { Loader2 } from "lucide-react";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { useEngine } from "@/lib/engine-context";
import { DEFAULT_SCOPE, describeScope, type Scope } from "@/lib/explore-query";
import { nextMark } from "@/lib/mark-keys";
import { useOnScreen, useStoreReader, type StoreReader, type StoreReaderState } from "@/lib/store-reader";
import { cn } from "@/lib/utils";

export interface Explorer {
  /** Attach to the panel root; background tabs do no work. */
  panelRef: React.RefObject<HTMLDivElement | null>;
  active: boolean;
  reader: StoreReader | null;
  largeStore: StoreReaderState["largeStore"];
  /** The graphs being counted (always the default graph while inference is on). */
  scope: Scope;
  setScope: (scope: Scope) => void;
}

export function useExplorer(): Explorer {
  const { inferenceMode } = useEngine();
  const panelRef = React.useRef<HTMLDivElement>(null);
  const active = useOnScreen(panelRef);
  const { reader, largeStore } = useStoreReader();
  const [chosen, setScope] = React.useState<Scope>(DEFAULT_SCOPE);
  // The closure folds every named graph into the default graph, so there is nothing to choose.
  const scope = inferenceMode === "off" ? chosen : DEFAULT_SCOPE;
  return { panelRef, active, reader, largeStore, scope, setScope };
}

const scopeValue = (scope: Scope) => (scope.kind === "named" ? `named:${scope.graph}` : scope.kind);

/** Offered graphs are capped so a store with many thousands of graphs still opens a usable list. */
const MAX_GRAPH_OPTIONS = 500;

export function ScopeSelect({ explorer }: { explorer: Explorer }) {
  const { graphs, inferenceMode } = useEngine();
  const { scope, setScope } = explorer;
  // A graph named by a blank node has no IRI to query by (its label holds no colon).
  const named = graphs.flatMap((g) => (g.graph?.includes(":") ? [g.graph] : []));
  const options = named.slice(0, MAX_GRAPH_OPTIONS);
  if (scope.kind === "named" && !options.includes(scope.graph)) options.unshift(scope.graph);
  const inferred = inferenceMode !== "off";
  return (
    <label className="flex min-w-0 items-center gap-1.5 text-[11px] text-muted-foreground">
      Graphs
      <select
        className="h-7 max-w-52 rounded-md border bg-background px-1.5 text-xs text-foreground outline-none focus-visible:ring-2 focus-visible:ring-ring disabled:opacity-60"
        value={scopeValue(scope)}
        onChange={(e) => {
          const value = e.currentTarget.value;
          setScope(
            value === "default" || value === "all"
              ? { kind: value }
              : { kind: "named", graph: value.slice("named:".length) },
          );
        }}
        disabled={inferred}
        title={
          inferred
            ? "Inference is on: queries read the closure, which merges every graph into the default graph."
            : describeScope(scope)
        }
        data-explore-scope
      >
        <option value="default">Default graph</option>
        <option value="all">All graphs merged</option>
        {options.map((graph) => (
          <option key={graph} value={`named:${graph}`}>
            {graph}
          </option>
        ))}
      </select>
      {named.length > MAX_GRAPH_OPTIONS ? (
        <span>first {MAX_GRAPH_OPTIONS.toLocaleString()} graphs listed</span>
      ) : null}
    </label>
  );
}

/** Tool title, where it runs, and which graphs it counts. */
export function ExploreHeader({
  icon,
  title,
  explorer,
  busy,
  children,
}: {
  icon: React.ReactNode;
  title: string;
  explorer: Explorer;
  busy: boolean;
  children?: React.ReactNode;
}) {
  return (
    <div className="flex shrink-0 flex-wrap items-center gap-2 border-b bg-card px-3 py-1.5">
      {icon}
      <h2 className="text-xs font-medium">{title}</h2>
      <Badge variant="outline" className="h-5 text-[10px]" title="Read-only queries over the live store">
        LOCAL · in-tab WASM
      </Badge>
      {children}
      <span className="ml-auto flex items-center gap-2">
        <span className="size-3.5" aria-hidden>
          {busy ? <Loader2 className="size-3.5 animate-spin text-muted-foreground motion-reduce:animate-none" /> : null}
        </span>
        <ScopeSelect explorer={explorer} />
      </span>
    </div>
  );
}

/** What to say when there is no data to show yet; null once the tool can show its views. */
export function useExploreNotice(
  explorer: Explorer,
  /** The chosen graphs hold nothing this tool can show. */
  isEmpty: boolean,
): React.ReactElement | null {
  const { status, storeSize, graphs } = useEngine();
  const { reader, largeStore, scope, setScope } = explorer;
  if (status.kind === "error") {
    return (
      <p role="alert" className="p-4 text-sm text-destructive">
        {status.message}
      </p>
    );
  }
  if (largeStore) {
    return (
      <div className="space-y-2 p-4 text-sm text-muted-foreground" data-explore-large>
        <p>
          This store holds {largeStore.size.toLocaleString()} quads. Reading it runs on this tab
          and can pause the interface for a while.
        </p>
        <Button size="sm" onClick={largeStore.approve}>
          Read the store anyway
        </Button>
      </div>
    );
  }
  if (reader === null) {
    return <p className="p-4 text-sm text-muted-foreground">Waiting for the store…</p>;
  }
  if (storeSize === 0) {
    return (
      <p className="p-4 text-sm text-muted-foreground" data-explore-empty>
        The store is empty. Import data to explore it.
      </p>
    );
  }
  if (!isEmpty) return null;
  const elsewhere = scope.kind === "default" && graphs.some((g) => g.graph !== null);
  return (
    <div className="space-y-2 p-4 text-sm text-muted-foreground" data-explore-empty>
      <p>
        Nothing to show here. Counted: {describeScope(scope)}
      </p>
      {elsewhere ? (
        <Button size="sm" variant="outline" onClick={() => setScope({ kind: "all" })}>
          Count all graphs instead
        </Button>
      ) : null}
    </div>
  );
}

export function TaskError({ message }: { message: string | null }) {
  if (message === null) return null;
  return (
    <p role="alert" className="whitespace-pre-wrap p-3 font-mono text-xs text-destructive" data-explore-error>
      {message}
    </p>
  );
}

/** Dims an answer that no longer matches the question, instead of removing it from under focus. */
export function staleProps(pending: boolean) {
  return { "aria-busy": pending, "data-pending": pending, className: pending ? "opacity-50" : undefined };
}

export interface MarkProps {
  ref: (element: HTMLElement | SVGElement | null) => void;
  tabIndex: 0 | -1;
  onFocus: () => void;
  onKeyDown: (event: React.KeyboardEvent) => void;
}

/** One tab stop for a set of marks, with arrow keys moving between them (see mark-keys.ts). */
export function useMarks(count: number, columns?: number): (index: number) => MarkProps {
  const elements = React.useRef(new Map<number, HTMLElement | SVGElement>());
  const [current, setCurrent] = React.useState(0);
  const stop = Math.min(current, Math.max(0, count - 1));
  return (index) => ({
    ref: (element) => {
      if (element) elements.current.set(index, element);
      else elements.current.delete(index);
    },
    tabIndex: index === stop ? 0 : -1,
    onFocus: () => setCurrent(index),
    onKeyDown: (event) => {
      const next = nextMark(event.key, index, count, columns);
      if (next === null) return;
      event.preventDefault();
      elements.current.get(next)?.focus();
    },
  });
}

/** Enter and Space for an SVG mark, which has no native button behaviour. */
export function activateOnKey(event: React.KeyboardEvent, activate: () => void) {
  if (event.key !== "Enter" && event.key !== " ") return;
  event.preventDefault();
  activate();
}

/** A caption whose full IRI is one hover (or one screen-reader stop) away. */
export function IriText({ iri, caption, className }: { iri: string; caption: string; className?: string }) {
  return (
    <span className={cn("min-w-0 truncate", className)} title={iri}>
      {caption}
    </span>
  );
}

/** Whether a list goes on: it can grow, it is whole, or neither can be said of it. */
export type ListEnd = "more" | "whole" | "stopped";

const END_TEXT: Record<ListEnd, string> = {
  more: "Show more",
  whole: "All shown:",
  stopped: "No more shown here:",
};

/** The end of a list read with {@link bounded}; without an answer nothing is known about it. */
export const endOf = (list: { truncated: boolean } | undefined): ListEnd =>
  list === undefined ? "stopped" : list.truncated ? "more" : "whole";

/**
 * "Show more" for a cut list. Once pressed it stays, saying how the list ended, so keyboard focus
 * is not lost with it.
 */
export function ShowMoreButton({
  end,
  onMore,
  className,
  children,
}: {
  end: ListEnd;
  onMore: () => void;
  className?: string;
  /** What there is more of. */
  children: React.ReactNode;
}) {
  const [pressed, setPressed] = React.useState(false);
  const hasMore = end === "more";
  if (!hasMore && !pressed) return null;
  return (
    <Button
      size="sm"
      variant="ghost"
      className={cn("aria-disabled:opacity-50", className)}
      aria-disabled={!hasMore}
      onClick={() => {
        if (!hasMore) return;
        setPressed(true);
        onMore();
      }}
      data-show-more
    >
      {END_TEXT[end]} {children}
    </Button>
  );
}

/** Says that a list is cut. */
export function CutNotice({ children, ...rest }: React.ComponentProps<"p">) {
  return (
    <p className="border-b bg-warning/10 px-3 py-1 text-[11px]" {...rest}>
      {children}
    </p>
  );
}

/** A thin bar for ranked counts. The number beside it carries the value. */
export function CountBar({ count, max }: { count: number; max: number }) {
  return (
    <span className="block h-1 w-full rounded-r-sm bg-muted" aria-hidden>
      <span
        className="block h-1 rounded-r-sm bg-primary"
        style={{ width: `${count > 0 ? Math.max(1, (count / max) * 100) : 0}%` }}
      />
    </span>
  );
}
