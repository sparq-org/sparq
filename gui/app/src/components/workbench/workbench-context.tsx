"use client";

// [OPUS-4.8] sq-ixc3.10 — a thin context exposing the shell's tab actions to the tools, so a tool
// panel's Cmd-K commands (e.g. the Query tool's "Run query") can FOCUS their own tab when invoked
// from anywhere in the workbench. The shell (workbench.tsx) owns the tab state; this just hands the
// `openTool` capability down without prop-drilling through ToolPanel.

import * as React from "react";

import type { BrowseFilter } from "@/lib/browse-query";
import type { Scope } from "@/lib/explore-query";

/** Something one tool hands to another as it opens it, by receiving tool id. */
export type ToolHandoff =
  /** Put the query in the editor. It is not run. */
  | { tool: "query"; query: string }
  /** Show the graph a CONSTRUCT query builds, cut (and said to be) after `limit` statements. */
  | { tool: "graph-view"; query: string; limit: number }
  /** Derive the form for this IRI. */
  | { tool: "forms"; iri: string }
  /** Show these resources, or one of them. */
  | { tool: "browse"; scope: Scope; filters: BrowseFilter[]; entity?: string };

/** A handoff as its receiver sees it. `seq` tells a repeat of the same request apart. */
export type ReceivedHandoff<T extends ToolHandoff["tool"] = ToolHandoff["tool"]> = Extract<
  ToolHandoff,
  { tool: T }
> & { seq: number; at: number };

export interface WorkbenchActions {
  /** Open a tool as a tab (or focus it if already open). */
  openTool: (toolId: string) => void;
  /** Open a tool and hand it something to work on. */
  openWith: (handoff: ToolHandoff) => void;
  /** Ask before closing this tab. The tool calls close only on confirmation. */
  beforeClose: (toolId: string, ask: (close: () => void) => void) => () => void;
  /** The latest handoff per tool; dropped when that tool's tab closes. */
  handoffs: Readonly<Partial<Record<ToolHandoff["tool"], ReceivedHandoff>>>;
}

export const PanelVisible = React.createContext(true);

const WorkbenchContext = React.createContext<WorkbenchActions | null>(null);

export function WorkbenchProvider({
  actions,
  children,
}: {
  actions: WorkbenchActions;
  children: React.ReactNode;
}) {
  return <WorkbenchContext.Provider value={actions}>{children}</WorkbenchContext.Provider>;
}

/** The shell tab actions. Returns null when used outside a provider (e.g. an isolated test). */
export function useWorkbench(): WorkbenchActions | null {
  return React.useContext(WorkbenchContext);
}

/** The latest thing handed to `tool`, or null. Apply it once per `seq`. */
export function useHandoff<T extends ToolHandoff["tool"]>(tool: T): ReceivedHandoff<T> | null {
  return (useWorkbench()?.handoffs[tool] as ReceivedHandoff<T> | undefined) ?? null;
}
