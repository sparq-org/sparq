"use client";

// The input of a form field that links to another resource. It takes any IRI. While a name or an
// IRI is typed, it offers matching resources from the workspace that the field accepts.
//
// Focus stays in the input, which points at the chosen option with `aria-activedescendant`.
// A list that opened by itself has no active option, so Enter does nothing until an arrow key
// has picked one. Arrow down opens the list without typing.

import * as React from "react";

import { useEngine } from "@/lib/engine-context";
import { findDatasetTerms } from "@/lib/dataset-terms";
import type { Constraints } from "@/lib/form-description";
import { abbreviateIri } from "@/lib/iri-label";
import type { DatasetTerm } from "@/lib/sparql-completion";
import { acceptedTerms } from "@/lib/term-choices";
import { loadTermCompletion } from "@/lib/text-wasm";
import { cn } from "@/lib/utils";

const MAX_CHOICES = 20;
/** The index takes a 32-bit number. */
const NO_LIMIT = 0xffff_ffff;

interface Choices {
  /** The input's text they were looked up for. They are stale once it differs. */
  text: string;
  terms: DatasetTerm[];
  /** There are more than `terms` shows. */
  cut: boolean;
  /** Index into `terms`, or -1. */
  active: number;
  /** Shown when there are no terms (yet). */
  note?: string;
}

export function IriInput({ value, constraints, label, className, accessible, onChange }: {
  value: string;
  constraints: Constraints;
  label: string;
  className?: string;
  accessible: React.AriaAttributes;
  onChange: (iri: string) => void;
}) {
  const { storeEpoch, storeSize, serializeStore, listAcceptedIris } = useEngine();
  const listId = React.useId();
  const lookup = React.useRef(0);
  const [choices, setChoices] = React.useState<Choices | null>(null);
  const open = choices?.text === value ? choices : null;
  const activeId = open?.terms[open.active] ? `${listId}-${open.active}` : undefined;

  const popup = React.useRef<HTMLDivElement>(null);
  const terms = open?.terms;
  React.useEffect(() => {
    // Below the last field of a form, the list would open out of sight.
    if (terms) popup.current?.scrollIntoView({ block: "nearest" });
  }, [terms]);
  React.useEffect(() => {
    if (activeId) document.getElementById(activeId)?.scrollIntoView({ block: "nearest" });
  }, [activeId]);

  const close = () => {
    lookup.current += 1;
    setChoices(null);
  };

  /** `asked`: by a key, so there is always an answer, and the first choice is active. */
  const look = async (text: string, asked: boolean) => {
    const id = ++lookup.current;
    const settle = (next: Pick<Choices, "terms" | "cut" | "note">) => {
      if (id !== lookup.current) return;
      setChoices(asked || next.terms.length > 0 ? { text, active: asked ? 0 : -1, ...next } : null);
    };
    if (asked) settle({ terms: [], cut: false, note: "Looking up resources…" });
    try {
      const accepted = listAcceptedIris(constraints);
      // From a finished value, offer the others too.
      const typed = asked && accepted?.has(text) ? "" : text;
      const terms = await findDatasetTerms(
        { storeEpoch, storeSize, serializeStore },
        typed,
        // The index doesn't know the classes, so ask for every match and drop what doesn't fit.
        accepted ? NO_LIMIT : MAX_CHOICES + 1,
        loadTermCompletion,
      );
      const found = acceptedTerms(terms, accepted, MAX_CHOICES);
      if (!asked && found.terms.length === 1 && found.terms[0].iri === text) settle({ terms: [], cut: false });
      else settle({ ...found, note: found.terms.length ? undefined : "No matching resource in this workspace." });
    } catch (error) {
      settle({ terms: [], cut: false, note: error instanceof Error ? error.message : String(error) });
    }
  };

  const choose = ({ iri }: DatasetTerm) => {
    close();
    onChange(iri);
  };

  const onKeyDown = (event: React.KeyboardEvent<HTMLInputElement>) => {
    if (event.nativeEvent.isComposing || event.ctrlKey || event.metaKey || event.shiftKey) return;
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      const count = open?.terms.length ?? 0;
      if (!open && event.key === "ArrowDown") void look(value, true);
      else if (open && count > 0) {
        const active = event.key === "ArrowDown"
          ? (open.active + 1) % count
          : (Math.max(open.active, 0) - 1 + count) % count;
        setChoices({ ...open, active });
      } else return;
      event.preventDefault();
    } else if (event.key === "Enter" && open?.terms[open.active]) {
      event.preventDefault();
      choose(open.terms[open.active]);
    } else if (event.key === "Escape" && open) {
      event.preventDefault();
      event.stopPropagation();
      close();
    }
  };

  const summary = open && (open.note
    ?? `${open.terms.length} ${open.terms.length === 1 ? "resource" : "resources"}${open.cut ? ", type more to see others" : ""}`);

  return <div className="relative">
    <input
      className={className}
      value={value}
      onChange={(event) => {
        const text = event.currentTarget.value;
        onChange(text);
        if (text.trim() === "") close();
        else void look(text, false);
      }}
      onKeyDown={onKeyDown}
      onBlur={close}
      role="combobox"
      aria-label={label}
      aria-autocomplete="list"
      aria-expanded={open !== null}
      aria-controls={open ? listId : undefined}
      aria-activedescendant={activeId}
      autoComplete="off"
      placeholder="Name or IRI"
      spellCheck={false}
      {...accessible}
    />
    <span role="status" className="sr-only">{summary}</span>
    {open ? <div
      ref={popup}
      // Keep the focus, and with it the list, in the input.
      onMouseDown={(event) => event.preventDefault()}
      className="absolute inset-x-0 top-full z-20 mt-1 overflow-hidden rounded-md border bg-popover text-xs text-popover-foreground shadow-md"
      data-iri-choices
    >
      <ul id={listId} role="listbox" aria-label={`Resources for ${label}`} className="max-h-56 overflow-auto p-1">
        {open.terms.map((term, index) => <li
          key={term.iri}
          id={`${listId}-${index}`}
          role="option"
          aria-selected={index === open.active}
          title={term.iri}
          onClick={() => choose(term)}
          className={cn(
            "flex cursor-default items-baseline gap-3 rounded px-2 py-1 hover:bg-accent/40",
            index === open.active && "bg-accent text-accent-foreground",
          )}
        >
          <span className="truncate">{term.label ?? abbreviateIri(term.iri)}</span>
          {term.label ? <span className="ml-auto max-w-64 truncate font-mono text-[10px] text-muted-foreground">{abbreviateIri(term.iri)}</span> : null}
        </li>)}
      </ul>
      {open.note || open.cut ? <p className="border-t px-3 py-1 text-[11px] text-muted-foreground">{open.note ?? "Type more to see others."}</p> : null}
    </div> : null}
  </div>;
}
