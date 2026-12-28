"use client";

// (#2700) Form pieces of the query builder: text fields that check before they commit, the typed
// value field, and the picker for classes and predicates that occur in the store.

import * as React from "react";
import { Check } from "lucide-react";
import type { SparqlBinding } from "@sparq/client";

import { cn } from "@/lib/utils";
import { expandPrefixedName } from "@/lib/browse-query";
import type { BuilderModel, FilterValue, LiteralValue } from "@/lib/builder-model";
import { groupChoices } from "@/lib/builder-model";
import type { Suggestion } from "@/lib/builder-schema";
import { isQueryIri, XSD } from "@/lib/builder-sparql";
import { captionIris, type Scope } from "@/lib/explore-query";
import { useStoreTask, type StoreReader, type TaskState } from "@/lib/store-reader";

export const FIELD =
  "h-7 min-w-0 rounded-md border bg-background px-1.5 text-xs text-foreground outline-none focus-visible:ring-2 focus-visible:ring-ring aria-invalid:border-destructive";

/**
 * Props for a button that may switch itself off, for example Undo at the first change. A button
 * that becomes `disabled` drops the keyboard focus; this one keeps it and does nothing.
 */
export function offWhen(off: boolean, onClick: () => void) {
  return { "aria-disabled": off, onClick: off ? undefined : onClick, className: off ? "cursor-default opacity-40" : undefined };
}

/** Where the pickers read from. `reader` is null while there is nothing to read. */
export interface PickerSource {
  reader: StoreReader | null;
  scope: Scope;
  active: boolean;
}

/** The rows of a read-only query over the store, re-read when the query or the store changes. */
export function useRows(source: PickerSource, query: string | null): TaskState<SparqlBinding[]> {
  const { reader } = source;
  const task = React.useMemo(
    () => (reader && query !== null ? (signal: AbortSignal) => reader.select(query, signal) : null),
    [reader, query],
  );
  return useStoreTask(task, source.active);
}

/** What a field made of the typed text: the value now in the model, or why it is not. */
export type Commit = { value: string } | { problem: string };

/**
 * A text field that keeps what was typed while the model keeps the last valid value. A change
 * of the value from elsewhere (undo, the query text) replaces the typed text.
 */
export function CheckedField({
  label,
  value,
  commit,
  className,
  hideLabel = false,
  ...input
}: {
  label: string;
  value: string;
  commit: (text: string) => Commit;
  hideLabel?: boolean;
} & Omit<React.ComponentProps<"input">, "value" | "onChange">) {
  const [typed, setTyped] = React.useState<{ text: string; value: string; problem: string | null }>({
    text: value,
    value,
    problem: null,
  });
  const problemId = React.useId();
  if (typed.value !== value) setTyped({ text: value, value, problem: null });
  return (
    <label className={cn("flex min-w-0 flex-col gap-0.5 text-[11px] text-muted-foreground", className)}>
      <span className={hideLabel ? "sr-only" : undefined}>{label}</span>
      <input
        spellCheck={false}
        autoCapitalize="off"
        autoComplete="off"
        {...input}
        className={FIELD}
        value={typed.text}
        aria-invalid={typed.problem !== null}
        aria-describedby={typed.problem === null ? undefined : problemId}
        onChange={(e) => {
          const text = e.currentTarget.value;
          const result = commit(text);
          setTyped(
            "problem" in result
              ? { text, value, problem: result.problem }
              : { text, value: result.value, problem: null },
          );
        }}
      />
      {typed.problem === null ? null : (
        <span id={problemId} role="alert" className="text-destructive">
          {typed.problem}
        </span>
      )}
    </label>
  );
}

/** Typed or pasted text as an IRI: `<…>` and well-known prefixed names are accepted. */
export function iriFromText(text: string): string {
  const trimmed = text.trim().replace(/^<(.*)>$/, "$1");
  return expandPrefixedName(trimmed) ?? trimmed;
}

/** An IRI field. An unfinished IRI is committed as it is: the query reports it as left out. */
export function IriField({
  commit,
  ...props
}: Omit<React.ComponentProps<typeof CheckedField>, "commit"> & { commit: (iri: string) => void }) {
  return (
    <CheckedField
      placeholder="https://… or ex:name"
      {...props}
      commit={(text) => {
        const iri = iriFromText(text);
        commit(iri);
        return { value: iri };
      }}
    />
  );
}

const VALUE_KINDS = [
  { id: "text", label: "Text" },
  { id: "language", label: "Text in a language" },
  { id: "integer", label: "Whole number" },
  { id: "decimal", label: "Decimal" },
  { id: "double", label: "Floating point" },
  { id: "date", label: "Date" },
  { id: "dateTime", label: "Date and time" },
  { id: "boolean", label: "True or false" },
  { id: "iri", label: "IRI" },
  { id: "other", label: "Other datatype" },
] as const;
type ValueKind = (typeof VALUE_KINDS)[number]["id"];

function valueKind(value: FilterValue): ValueKind {
  if (value.kind === "iri") return "iri";
  if (value.language !== undefined) return "language";
  if (value.datatype === undefined || value.datatype === `${XSD}string`) return "text";
  const known = VALUE_KINDS.find((k) => value.datatype === XSD + k.id);
  return known?.id ?? "other";
}

function changeKind(value: FilterValue, kind: ValueKind): FilterValue {
  const text = value.kind === "iri" ? value.iri : value.value;
  switch (kind) {
    case "iri":
      return { kind: "iri", iri: isQueryIri(text) ? text : "" };
    case "text":
      return { kind: "literal", value: text };
    case "language":
      return { kind: "literal", value: text, language: "en" };
    case "boolean":
      return { kind: "literal", value: "true", datatype: `${XSD}boolean` };
    case "other":
      return { kind: "literal", value: text, datatype: "" };
    default:
      return { kind: "literal", value: text, datatype: XSD + kind };
  }
}

const EXAMPLE: Partial<Record<ValueKind, string>> = {
  integer: "18",
  decimal: "1.5",
  double: "1.5e3",
  date: "2024-05-31",
  dateTime: "2024-05-31T12:00:00Z",
};

/** An IRI or literal with its type. */
export function ValueField({
  label,
  value,
  onChange,
}: {
  label: string;
  value: FilterValue;
  onChange: (value: FilterValue) => void;
}) {
  const kind = valueKind(value);
  const literal = (change: Partial<LiteralValue>) => {
    if (value.kind === "literal") onChange({ ...value, ...change });
  };
  const setText = (text: string) => {
    literal({ value: text });
    return { value: text };
  };
  return (
    <div className="flex flex-wrap items-start gap-1.5">
      <label className="flex flex-col gap-0.5 text-[11px] text-muted-foreground">
        Type
        <select
          className={FIELD}
          value={kind}
          onChange={(e) => onChange(changeKind(value, e.currentTarget.value as ValueKind))}
          data-value-type
        >
          {VALUE_KINDS.map((k) => (
            <option key={k.id} value={k.id}>
              {k.label}
            </option>
          ))}
        </select>
      </label>
      {value.kind === "iri" ? (
        <IriField label={label} value={value.iri} commit={(iri) => onChange({ kind: "iri", iri })} className="flex-1" data-value />
      ) : kind === "boolean" ? (
        <label className="flex flex-1 flex-col gap-0.5 text-[11px] text-muted-foreground">
          {label}
          <select className={FIELD} value={value.value} onChange={(e) => literal({ value: e.currentTarget.value })} data-value>
            {[...new Set(["true", "false", value.value])].map((v) => (
              <option key={v}>{v}</option>
            ))}
          </select>
        </label>
      ) : (
        <CheckedField label={label} value={value.value} commit={setText} placeholder={EXAMPLE[kind]} className="flex-1" data-value />
      )}
      {kind === "language" && value.kind === "literal" ? (
        <CheckedField
          label="Language"
          value={value.language ?? ""}
          commit={(text) => {
            literal({ language: text.trim() });
            return { value: text.trim() };
          }}
          className="w-16"
          data-value-language
        />
      ) : null}
      {kind === "other" && value.kind === "literal" ? (
        <IriField
          label="Datatype"
          value={value.datatype ?? ""}
          commit={(iri) => literal({ datatype: iri })}
          className="basis-full"
          data-value-datatype
        />
      ) : null}
    </div>
  );
}

/** Which part of the query an item is in. Not shown while there is only the required one. */
export function PartSelect({
  model,
  value,
  onChange,
}: {
  model: BuilderModel;
  value: string;
  onChange: (group: string) => void;
}) {
  if (model.groups.length === 0) return null;
  return (
    <label className="flex items-center gap-1.5 text-[11px] text-muted-foreground">
      Part
      <select className={FIELD} value={value} onChange={(e) => onChange(e.currentTarget.value)} data-part>
        {groupChoices(model).map((g) => (
          <option key={g.id} value={g.id}>
            {g.label}
          </option>
        ))}
      </select>
    </label>
  );
}

/** A list of IRIs from the store to choose from, with a filter that also takes any other IRI. */
export function IriPicker({
  label,
  context,
  suggestions,
  state,
  truncated,
  note,
  chosen,
  onPick,
  autoFocus,
  ...rest
}: {
  label: string;
  /** Where the counts come from, in words. */
  context: string;
  suggestions: readonly Suggestion[];
  state: Pick<TaskState<unknown>, "pending" | "error">;
  truncated: boolean;
  /** Anything else to know about the list. */
  note?: string;
  chosen?: string | null;
  onPick: (iri: string) => void;
  /** For a picker the user has just asked for. */
  autoFocus?: boolean;
} & Pick<React.ComponentProps<"div">, "className">) {
  const [filter, setFilter] = React.useState("");
  const caption = React.useMemo(() => captionIris(suggestions.map((s) => s.iri)), [suggestions]);
  const wanted = filter.trim().toLowerCase();
  const shown =
    wanted === ""
      ? suggestions
      : suggestions.filter((s) =>
          [caption(s.iri), s.iri, s.shape ?? ""].some((text) => text.toLowerCase().includes(wanted)),
        );
  const typed = iriFromText(filter);
  const other = isQueryIri(typed) && !suggestions.some((s) => s.iri === typed) ? typed : null;
  const pick = (iri: string) => {
    setFilter("");
    onPick(iri);
  };
  return (
    <div {...rest} role="group" aria-label={label} data-picker={label}>
      <input
        type="search"
        autoFocus={autoFocus}
        className={cn(FIELD, "w-full")}
        aria-label={`${label}: filter the list or enter an IRI`}
        placeholder="Filter, or enter an IRI"
        value={filter}
        onChange={(e) => setFilter(e.currentTarget.value)}
        onKeyDown={(e) => {
          if (e.key !== "Enter") return;
          e.preventDefault();
          const first = shown.at(0)?.iri ?? other;
          if (wanted !== "" && first !== null) pick(first);
        }}
      />
      <p className="px-0.5 pt-0.5 text-[10px] text-muted-foreground" data-picker-context>
        {state.pending ? "Counting…" : `Counted ${context}`}
      </p>
      {state.error === null ? null : (
        <p role="alert" className="font-mono text-[11px] text-destructive">
          {state.error}
        </p>
      )}
      <ul className={cn("max-h-40 overflow-y-auto", state.pending && "opacity-50")} aria-busy={state.pending}>
        {shown.map((s) => (
          <li key={s.iri}>
            <button
              type="button"
              className="flex w-full items-center gap-1.5 rounded px-1.5 py-0.5 text-left text-xs hover:bg-accent/40 focus-visible:outline-2 focus-visible:outline-ring"
              aria-pressed={chosen === undefined ? undefined : chosen === s.iri}
              title={s.iri}
              onClick={() => pick(s.iri)}
              data-pick={s.iri}
            >
              {chosen === s.iri ? <Check className="size-3 shrink-0 text-primary" aria-hidden /> : null}
              <span className="min-w-0 truncate">{caption(s.iri)}</span>
              {s.shape === undefined ? null : (
                <span className="shrink-0 truncate rounded bg-primary/10 px-1 text-[10px] text-primary" title="Declared by a SHACL shape">
                  shape{s.shape === "" ? "" : `: ${s.shape}`}
                </span>
              )}
              <span className="ml-auto shrink-0 pl-1 tabular-nums text-muted-foreground" data-pick-count>
                {s.count === null ? "?" : s.count.toLocaleString()}
              </span>
            </button>
          </li>
        ))}
        {other === null ? null : (
          <li>
            <button
              type="button"
              className="w-full truncate rounded px-1.5 py-0.5 text-left text-xs hover:bg-accent/40 focus-visible:outline-2 focus-visible:outline-ring"
              onClick={() => pick(other)}
              data-pick-other
            >
              Use &lt;{other}&gt;
            </button>
          </li>
        )}
      </ul>
      {shown.length === 0 && other === null && !state.pending && state.error === null ? (
        <p className="px-1.5 text-xs text-muted-foreground">{suggestions.length === 0 ? "None in the store" : "No match"}</p>
      ) : null}
      {note === undefined ? null : <p className="px-1.5 text-[10px] text-muted-foreground">{note}</p>}
      {truncated ? (
        <p className="px-1.5 text-[10px] text-muted-foreground">Only the {suggestions.length.toLocaleString()} most frequent are listed.</p>
      ) : null}
    </div>
  );
}
