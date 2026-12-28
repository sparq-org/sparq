"use client";

// The form for one graph lens: a name and its queries, each in the workbench's SPARQL editor.
// Saving checks the lens rules (lib/graph-lens.ts) and then lets the engine parse each query, so
// a lens that is saved can at least start.

import * as React from "react";
import { Loader2 } from "lucide-react";

import { Button } from "@/components/ui/button";
import { WorkbenchSparqlEditor } from "@/components/workbench/sparql-editor";
import { useEngine } from "@/lib/engine-context";
import { queryUsesService } from "@/lib/federation";
import {
  cleanLensName,
  LENS_SLOTS,
  lensProblems,
  lensQueryText,
  lensUsesService,
  MAX_LENS_NAME_CHARS,
  SAMPLE_TERM,
  type LensQueries,
  type LensSlot,
} from "@/lib/graph-lens";

export const SERVICE_NOTE =
  "This lens uses SERVICE. It runs only in the desktop app, and sends requests only to endpoints on this workspace's federation allowlist.";

export function GraphLensEditor({
  title,
  name: initialName,
  queries: initialQueries,
  onSave,
  onCancel,
}: {
  title: string;
  name: string;
  queries: LensQueries;
  onSave: (name: string, queries: LensQueries) => void;
  onCancel: () => void;
}) {
  const { run, status } = useEngine();
  const [name, setName] = React.useState(initialName);
  const [queries, setQueries] = React.useState(initialQueries);
  const [problems, setProblems] = React.useState<Partial<Record<LensSlot, string>>>({});
  const [checking, setChecking] = React.useState(false);
  const formRef = React.useRef<HTMLFormElement>(null);
  const nameId = React.useId();

  const save = async () => {
    const found = lensProblems(queries);
    setChecking(true);
    for (const { slot, binds } of LENS_SLOTS) {
      // Planning a query parses it without running it. The in-tab engine cannot plan SERVICE.
      if (found[slot] || queries[slot].trim() === "" || queryUsesService(queries[slot])) continue;
      const { outcome } = await run(queries[slot], { mode: "explain" });
      if (outcome.kind === "error") {
        // As written first, so that the position in the message is one the person can find.
        found[slot] = outcome.message;
        continue;
      }
      if (binds === null) continue;
      const bound = await run(lensQueryText(queries, slot, [SAMPLE_TERM]), { mode: "explain" });
      if (bound.outcome.kind === "error") {
        found[slot] = `The query cannot run with ?${binds} set: ${bound.outcome.message}`;
      }
    }
    // Cancelled while the engine was still checking.
    if (!formRef.current) return;
    setChecking(false);
    setProblems(found);
    const first = LENS_SLOTS.find(({ slot }) => found[slot]);
    if (!first) onSave(cleanLensName(name), queries);
    else formRef.current?.querySelector<HTMLElement>(`#lens-query-${first.slot}`)?.focus();
  };

  return (
    <form
      ref={formRef}
      className="flex min-h-0 flex-1 flex-col"
      aria-label={title}
      data-lens-editor
      onSubmit={(e) => {
        e.preventDefault();
        if (!checking && status.kind === "ready") void save();
      }}
    >
      <div className="min-h-0 flex-1 space-y-4 overflow-auto p-3">
        <h2 className="text-sm font-medium">{title}</h2>
        <div className="space-y-1">
          <label htmlFor={nameId} className="text-xs font-medium">
            Name
          </label>
          <input
            id={nameId}
            // The button that opened this form is gone.
            autoFocus
            value={name}
            maxLength={MAX_LENS_NAME_CHARS}
            onChange={(e) => setName(e.target.value)}
            className="block h-8 w-full max-w-md rounded-md border bg-background px-2 text-sm"
          />
        </div>
        {lensUsesService(queries) && (
          <p className="text-xs text-muted-foreground" data-lens-service-note>
            {SERVICE_NOTE}
          </p>
        )}
        <p className="max-w-prose text-xs text-muted-foreground" data-lens-binding-note>
          The app sets ?node and ?edge at the start of the query&apos;s own WHERE group. A group
          inside it, such as a UNION part or a subquery, is worked out first and then matched with
          that value. So use the variable in a triple pattern there, and not only in a FILTER or
          BIND, and let a subquery return it.
        </p>
        {LENS_SLOTS.map(({ slot, title: slotTitle, help, required }) => {
          const problem = problems[slot];
          return (
            <div key={slot} className="space-y-1">
              <label htmlFor={`lens-query-${slot}`} className="text-xs font-medium">
                {slotTitle}
                {!required && <span className="font-normal text-muted-foreground"> (optional)</span>}
              </label>
              <p className="text-xs text-muted-foreground">{help}</p>
              <div className="flex h-40 flex-col rounded-md border">
                <WorkbenchSparqlEditor
                  id={`lens-query-${slot}`}
                  value={queries[slot]}
                  onChange={(query) => setQueries((q) => ({ ...q, [slot]: query }))}
                  ariaLabel={`${slotTitle} query. ${help}`}
                  tabIndents={false}
                />
              </div>
              {problem && (
                <p
                  role="alert"
                  className="whitespace-pre-wrap break-words text-xs text-destructive"
                  data-lens-problem={slot}
                >
                  {problem}
                </p>
              )}
            </div>
          );
        })}
      </div>
      <div className="flex gap-2 border-t bg-card px-3 py-2">
        <Button type="submit" size="sm" aria-disabled={checking || status.kind !== "ready"}
          className="aria-disabled:cursor-default aria-disabled:opacity-50">
          {checking && <Loader2 className="size-3.5 animate-spin motion-reduce:animate-none" />}
          Save lens
        </Button>
        <Button type="button" size="sm" variant="outline" onClick={onCancel}>
          Cancel
        </Button>
      </div>
    </form>
  );
}
