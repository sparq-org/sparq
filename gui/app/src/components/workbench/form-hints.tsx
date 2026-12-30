"use client";
// Validation results shown at the field they are about, with the repairs the host suggests.
// A repair is previewed as the exact triples it changes before it goes into the draft.
import * as React from "react";
import { Lightbulb } from "lucide-react";

import { Button } from "@/components/ui/button";
import { FormChanges } from "@/components/workbench/form-changes";
import { isViolation } from "@/lib/form-draft";
import type { Suggestion, ValidationHint } from "@/lib/form-description";
import { cn } from "@/lib/utils";

/** Applies a repair to the draft. Absent where a form is only displayed. */
export const ApplySuggestionContext =
  React.createContext<{ apply: (suggestion: Suggestion) => void; enabled: boolean } | null>(null);

export function FormHints({ id, hints }: { id?: string; hints: ValidationHint[] }) {
  if (hints.length === 0) return null;
  return (
    <ul id={id} className="space-y-1.5" data-form-hints>
      {hints.map((hint, index) => <Hint key={index} hint={hint} />)}
    </ul>
  );
}

function Hint({ hint }: { hint: ValidationHint }) {
  const repairs = React.useContext(ApplySuggestionContext);
  const [open, setOpen] = React.useState<Suggestion | null>(null);
  const suggestions = repairs ? hint.suggestions ?? [] : [];
  // A new review replaces the hints; a preview of the old one is about old values.
  const shown = open && suggestions.includes(open) ? open : null;
  const severity = isViolation(hint) ? "violation" : "advice";
  return (
    <li className="text-xs" data-form-hint={severity}>
      <p className={cn("break-words", severity === "violation" ? "text-destructive" : "text-foreground")}>
        {severity === "advice" ? <span className="font-medium">Advice: </span> : null}
        {hint.message}
      </p>
      {suggestions.length > 0 ? (
        <div className="mt-1 flex flex-wrap items-center gap-1" role="group" aria-label="Suggested repairs">
          <Lightbulb className="size-3 text-muted-foreground" aria-hidden />
          {suggestions.map((suggestion, index) => (
            <Button
              key={index}
              type="button"
              variant="outline"
              size="sm"
              className="h-auto min-h-6 whitespace-normal px-2 py-0.5 text-left text-[11px]"
              aria-expanded={shown === suggestion}
              aria-disabled={!repairs?.enabled}
              onClick={() => repairs?.enabled && setOpen(shown === suggestion ? null : suggestion)}
              data-form-suggestion={suggestion.kind}
            >
              {suggestion.message}
            </Button>
          ))}
        </div>
      ) : null}
      {shown ? (
        <div className="mt-1.5 space-y-2 rounded-md border bg-background p-2" data-form-suggestion-preview>
          <FormChanges changes={shown.changes} />
          <div className="flex gap-1.5">
            <Button type="button" size="sm" aria-disabled={!repairs?.enabled}
              onClick={() => repairs?.enabled && repairs.apply(shown)} data-form-suggestion-apply>
              Apply to draft
            </Button>
            <Button type="button" size="sm" variant="ghost" onClick={() => setOpen(null)}>
              Cancel
            </Button>
          </div>
        </div>
      ) : null}
    </li>
  );
}
