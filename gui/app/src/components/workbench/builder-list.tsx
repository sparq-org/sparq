"use client";

// (#2700) The builder's pattern as lists: the same nodes and links as the canvas, in the order of
// the query, for reading and editing without a pointer or a drawing.

import * as React from "react";
import { X } from "lucide-react";

import {
  endCaption,
  modelCaptions,
  predicateCaption,
  termCaption,
  type Selection,
} from "@/components/workbench/builder-canvas";
import { classesOf, groupLabel, REQUIRED, type BuilderModel } from "@/lib/builder-model";
import { cn } from "@/lib/utils";

export function BuilderList({
  model,
  selection,
  unused,
  onSelect,
  onRemove,
}: {
  model: BuilderModel;
  selection: Selection;
  unused: ReadonlySet<string>;
  /** `open`: with the keyboard, to go on in the form. */
  onSelect: (selection: Selection, open?: boolean) => void;
  onRemove: (selection: NonNullable<Selection>) => void;
}) {
  const caption = React.useMemo(() => modelCaptions(model), [model]);
  const row = (kind: "node" | "link", id: string, name: string, detail: string) => {
    const selected = selection?.kind === kind && selection.id === id;
    return (
      <li key={id} className="flex items-center gap-1">
        <button
          type="button"
          className={cn(
            "flex min-w-0 flex-1 items-baseline gap-2 rounded px-2 py-1 text-left text-xs hover:bg-accent/40 focus-visible:outline-2 focus-visible:outline-ring",
            selected && "bg-primary/10",
          )}
          aria-pressed={selected}
          // A click without a press count comes from the keyboard or assistive technology.
          onClick={(e) => onSelect({ kind, id }, e.detail === 0)}
          data-list-item={kind}
        >
          <span className="min-w-0 truncate font-mono">{name}</span>
          <span className="shrink-0 text-[11px] text-muted-foreground">
            {[detail, unused.has(id) ? "not in the query" : ""].filter(Boolean).join(" · ")}
          </span>
        </button>
        <button
          type="button"
          className="rounded p-1 text-muted-foreground hover:bg-accent/40 focus-visible:outline-2 focus-visible:outline-ring"
          aria-label={`Remove ${name}`}
          onClick={() => onRemove({ kind, id })}
        >
          <X className="size-3" aria-hidden />
        </button>
      </li>
    );
  };
  const links = model.statements.filter((s) => s.kind === "link");
  return (
    <div className="grid h-full content-start gap-3 overflow-y-auto p-2 md:grid-cols-2" data-builder-list>
      <section aria-label="Nodes">
        <h3 className="px-2 pb-1 text-[11px] text-muted-foreground">Nodes</h3>
        <ul>
          {model.nodes.map((n) => {
            const classes = classesOf(model, n.id).map(caption).join(", ");
            const filters = model.filters.filter((f) => n.term.kind === "variable" && f.variable === n.term.name).length;
            const detail = [classes, filters > 0 ? `${filters} ${filters === 1 ? "filter" : "filters"}` : ""];
            return row("node", n.id, termCaption(n.term, caption), detail.filter(Boolean).join(" · "));
          })}
        </ul>
      </section>
      <section aria-label="Links">
        <h3 className="px-2 pb-1 text-[11px] text-muted-foreground">Links</h3>
        {links.length === 0 ? <p className="px-2 text-xs text-muted-foreground">None yet. Open a node to add one.</p> : null}
        <ul>
          {links.map((s) =>
            row(
              "link",
              s.id,
              `${endCaption(model, s.from, caption)} ${predicateCaption(s, caption)} ${endCaption(model, s.to, caption)}`,
              s.group === REQUIRED ? "" : groupLabel(model, s.group),
            ),
          )}
        </ul>
      </section>
    </div>
  );
}
