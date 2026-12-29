"use client";

// (#2703) The Overview tool: what a dataset holds, before anyone writes a query. Three views over
// the live store, each a few bounded aggregate SELECTs run when it is first shown and again only
// when the store changes. Read-only.

import * as React from "react";
import { Shapes } from "lucide-react";

import { ExploreHeader, TaskError, useExploreNotice, useExplorer } from "@/components/workbench/explore-ui";
import {
  CLASS_LIMIT,
  ClassHierarchyView,
  SUBCLASS_LIMIT,
  type ClassOverview,
} from "@/components/workbench/overview-hierarchy";
import { ClassLinksView } from "@/components/workbench/overview-links";
import { PredicatesView } from "@/components/workbench/overview-predicates";
import { bounded, countOf, iriOf } from "@/lib/explore-query";
import { buildClassTree, countedIris } from "@/lib/overview-model";
import { classCountsQuery, classTotalsQuery, subclassQuery } from "@/lib/overview-query";
import { useStoreTask } from "@/lib/store-reader";
import { cn } from "@/lib/utils";

const VIEWS = [
  { id: "classes", label: "Class hierarchy" },
  { id: "links", label: "Class links" },
  { id: "predicates", label: "Predicates" },
] as const;

type ViewId = (typeof VIEWS)[number]["id"];

export function OverviewTool() {
  const explorer = useExplorer();
  const { panelRef, reader, scope, active } = explorer;
  const [view, setView] = React.useState<ViewId>("classes");
  // An opened view stays mounted, so coming back to it does not count everything again.
  const [opened, setOpened] = React.useState<readonly ViewId[]>(["classes"]);
  const openView = (id: ViewId) => {
    setView(id);
    setOpened((prev) => (prev.includes(id) ? prev : [...prev, id]));
  };

  const task = React.useMemo(() => {
    if (!reader) return null;
    return async (signal: AbortSignal): Promise<ClassOverview> => {
      const counts = bounded(
        countedIris(await reader.select(classCountsQuery(scope, CLASS_LIMIT + 1), signal), "c"),
        CLASS_LIMIT,
      );
      const [totals] = await reader.select(classTotalsQuery(scope), signal);
      const links = bounded(
        await reader.select(subclassQuery(scope, SUBCLASS_LIMIT + 1), signal),
        SUBCLASS_LIMIT,
      );
      return {
        tree: buildClassTree(
          counts.rows,
          links.rows.flatMap((row) => {
            const sub = iriOf(row, "sub");
            const sup = iriOf(row, "super");
            return sub !== null && sup !== null ? [{ sub, super: sup }] : [];
          }),
          counts.truncated,
        ),
        classes: countOf(totals, "classes"),
        resources: countOf(totals, "resources"),
        classesTruncated: counts.truncated,
        linksTruncated: links.truncated,
      };
    };
  }, [reader, scope]);
  const { data, pending, error } = useStoreTask(task, active);
  const isEmpty = data !== null && !pending && data.tree.length === 0;
  // Untyped data still has predicates, so only the class views are replaced by the notice.
  const notice = useExploreNotice(explorer, isEmpty && view !== "predicates");

  return (
    <div ref={panelRef} className="flex h-full flex-col" data-tool-panel="overview">
      <ExploreHeader
        icon={<Shapes className="size-3.5 text-muted-foreground" aria-hidden />}
        title="Dataset overview"
        explorer={explorer}
        busy={active && pending}
      />
      <div className="flex shrink-0 flex-wrap items-center gap-1 border-b bg-card px-3 py-1">
        {VIEWS.map(({ id, label }) => (
          <button
            key={id}
            type="button"
            aria-pressed={view === id}
            onClick={() => openView(id)}
            className={cn(
              "rounded px-2 py-0.5 text-xs focus-visible:ring-2 focus-visible:ring-ring",
              view === id ? "bg-primary/10 font-medium text-primary" : "text-muted-foreground hover:bg-accent/40",
            )}
            data-overview-view={id}
          >
            {label}
          </button>
        ))}
        {data ? (
          <p className="ml-auto text-[11px] text-muted-foreground" role="status" data-overview-summary>
            {data.resources.toLocaleString()} typed {data.resources === 1 ? "resource" : "resources"} in{" "}
            {data.classes.toLocaleString()} {data.classes === 1 ? "class" : "classes"}
            {data.classesTruncated ? `, largest ${CLASS_LIMIT} shown` : ""}
            {data.linksTruncated ? `, first ${SUBCLASS_LIMIT.toLocaleString()} subclass links used` : ""}
          </p>
        ) : null}
      </div>
      <div className="min-h-0 flex-1 overflow-hidden">
        {notice ??
          VIEWS.filter(({ id }) => opened.includes(id)).map(({ id }) => {
            const shown = { ...explorer, active: active && view === id };
            return (
              <div key={id} hidden={view !== id} className="h-full">
                {id === "links" ? <ClassLinksView explorer={shown} /> : null}
                {id === "predicates" ? <PredicatesView explorer={shown} /> : null}
                {id === "classes" ? (
                  data ? (
                    <ClassHierarchyView overview={data} pending={pending} explorer={shown} />
                  ) : error === null ? (
                    <p className="p-4 text-sm text-muted-foreground">Counting classes…</p>
                  ) : (
                    <TaskError message={error} />
                  )
                ) : null}
              </div>
            );
          })}
      </div>
    </div>
  );
}
