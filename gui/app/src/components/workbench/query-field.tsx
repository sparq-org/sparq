"use client";

import * as React from "react";

import { Button } from "@/components/ui/button";
import { WorkbenchSparqlEditor } from "@/components/workbench/sparql-editor";

/** A labelled SPARQL editor in a form. Ctrl+Enter or ⌘+Enter runs it. */
export function QueryField({ label, value, onChange, onRun }: {
  label: string; value: string; onChange: (text: string) => void; onRun: () => void;
}) {
  const id = React.useId();
  return (
    <div className="min-w-0 space-y-1">
      <label htmlFor={id} className="font-medium">{label}</label>
      <div className="flex h-40 min-h-28 resize-y flex-col overflow-hidden rounded-md border focus-within:ring-2 focus-within:ring-ring">
        <WorkbenchSparqlEditor
          id={id} value={value} ariaLabel={label} tabIndents={false} onChange={onChange}
          onKeyDown={(e) => {
            if ((e.ctrlKey || e.metaKey) && e.key === "Enter") { e.preventDefault(); onRun(); }
          }}
        />
      </div>
    </div>
  );
}

/** Buttons that fill a question in. */
export function ExampleQuestions({ examples, current, pick }: {
  examples: { label: string; sparql: string }[]; current: string; pick: (sparql: string) => void;
}) {
  return (
    <div className="flex flex-wrap items-center gap-1" role="group" aria-label="Example questions">
      {examples.map(({ label, sparql }) => (
        <Button key={label} size="sm" variant={sparql === current ? "secondary" : "outline"}
          aria-pressed={sparql === current} onClick={() => pick(sparql)}>{label}</Button>
      ))}
    </div>
  );
}
