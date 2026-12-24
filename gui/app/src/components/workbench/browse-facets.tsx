"use client";

// (#2701) The facet column: classes, predicates and one predicate's values, each with the exact
// number of current results that carry it. Choosing one narrows the results; choosing it again
// removes it.

import * as React from "react";
import { Check, ListFilter } from "lucide-react";
import type { SparqlTerm } from "@sparq/client";

import { termText } from "@/components/workbench/browse-terms";
import { staleProps, TaskError } from "@/components/workbench/explore-ui";
import { Button } from "@/components/ui/button";
import {
  blankValueCountQuery,
  classFacetQuery,
  hasFilter,
  predicateFacetQuery,
  valueFacetQuery,
  type BrowseFilter,
  type Selection,
} from "@/lib/browse-query";
import { bounded, captionIris, constantToken, countOf } from "@/lib/explore-query";
import { countedIris } from "@/lib/overview-model";
import { useStoreTask, type StoreReader } from "@/lib/store-reader";
import { cn } from "@/lib/utils";

/** A settled selection and the store it was made for. */
export interface ReadSelection extends Selection {
  reader: StoreReader;
}

const FACET_ROWS = 12;
const FACET_STEP = 50;

interface FacetRow {
  key: string;
  text: string;
  title: string;
  count: number;
  /** Null when the value cannot be written in a query, so it can be read but not chosen. */
  filter: BrowseFilter | null;
}

export function BrowseFacets({
  selection,
  pending,
  active,
  filters,
  onToggle,
}: {
  selection: ReadSelection | null;
  pending: boolean;
  active: boolean;
  filters: readonly BrowseFilter[];
  onToggle: (filter: BrowseFilter) => void;
}) {
  const [valuesOf, setValuesOf] = React.useState<string | null>(null);
  const shared = { selection, pending, active, filters, onToggle };
  return (
    <div className="w-64 shrink-0 space-y-3 overflow-y-auto border-r p-2 text-xs" data-browse-facets>
      <IriFacet {...shared} kind="class" title="Classes" query={classFacetQuery} variable="c" />
      <IriFacet
        {...shared}
        kind="predicate"
        title="Predicates"
        query={predicateFacetQuery}
        variable="p"
        valuesOf={valuesOf}
        onShowValues={(iri) => setValuesOf((current) => (current === iri ? null : iri))}
        renderValues={(iri) => <ValueFacet {...shared} key={iri} predicate={iri} />}
      />
    </div>
  );
}

interface FacetProps {
  selection: ReadSelection | null;
  pending: boolean;
  active: boolean;
  filters: readonly BrowseFilter[];
  onToggle: (filter: BrowseFilter) => void;
}

function IriFacet({
  selection,
  pending,
  active,
  filters,
  onToggle,
  kind,
  title,
  query,
  variable,
  valuesOf,
  onShowValues,
  renderValues,
}: FacetProps & {
  kind: "class" | "predicate";
  title: string;
  query: (selection: Selection, limit: number) => string;
  variable: string;
  valuesOf?: string | null;
  onShowValues?: (iri: string) => void;
  renderValues?: (iri: string) => React.ReactNode;
}) {
  const [limit, setLimit] = React.useState(FACET_ROWS);
  const task = React.useMemo(() => {
    if (!selection) return null;
    return async (signal: AbortSignal) =>
      bounded(
        countedIris(await selection.reader.select(query(selection, limit + 1), signal), variable),
        limit,
      );
  }, [selection, query, variable, limit]);
  const facet = useStoreTask(task, active);
  const caption = React.useMemo(() => captionIris(facet.data?.rows.map((r) => r.iri) ?? []), [facet.data]);
  const rows = facet.data?.rows ?? [];

  return (
    <section aria-label={title} data-facet={kind}>
      <h3 className="px-1.5 pb-1 text-[11px] text-muted-foreground">{title}</h3>
      <TaskError message={facet.error} />
      {facet.data && rows.length === 0 ? <p className="px-1.5 text-muted-foreground">None</p> : null}
      <ul {...staleProps(pending || facet.pending)}>
        {rows.map(({ iri, count }) => {
          const row = { key: iri, text: caption(iri), title: iri, count, filter: { kind, iri } };
          const open = valuesOf === iri;
          return (
            <li key={iri}>
              <span className="flex items-center">
                <FacetButton row={row} filters={filters} onToggle={onToggle} />
                {onShowValues ? (
                  <button
                    type="button"
                    className={cn(
                      "rounded p-1 text-muted-foreground hover:bg-accent/40 focus-visible:ring-2 focus-visible:ring-ring",
                      open && "bg-primary/10 text-primary",
                    )}
                    aria-expanded={open}
                    aria-label={`Values of ${caption(iri)}`}
                    title={`Filter by a value of ${iri}`}
                    onClick={() => onShowValues(iri)}
                    data-show-values={iri}
                  >
                    <ListFilter className="size-3.5" aria-hidden />
                  </button>
                ) : null}
              </span>
              {open ? renderValues?.(iri) : null}
            </li>
          );
        })}
      </ul>
      {facet.data?.truncated ? <MoreButton onClick={() => setLimit((n) => n + FACET_STEP)} what={title} /> : null}
    </section>
  );
}

function ValueFacet({
  selection,
  pending,
  active,
  filters,
  onToggle,
  predicate,
}: FacetProps & { predicate: string }) {
  const [limit, setLimit] = React.useState(FACET_ROWS);
  const task = React.useMemo(() => {
    if (!selection) return null;
    return async (signal: AbortSignal) => {
      const { reader } = selection;
      const rows = await reader.select(valueFacetQuery(selection, predicate, limit + 1), signal);
      const [blank] = await reader.select(blankValueCountQuery(selection, predicate), signal);
      return {
        values: bounded(
          rows.flatMap((row) => (row["v"] ? [{ value: row["v"], count: countOf(row) }] : [])),
          limit,
        ),
        blank: countOf(blank),
      };
    };
  }, [selection, predicate, limit]);
  const { data, pending: loading, error } = useStoreTask(task, active);
  const rows = React.useMemo<FacetRow[]>(() => {
    if (!data) return [];
    const caption = captionIris(
      data.values.rows.flatMap(({ value }) => (value.type === "uri" ? [value.value] : [])),
    );
    const row = ({ value, count }: { value: SparqlTerm; count: number }): FacetRow => {
      const text = value.type === "uri" ? caption(value.value) : termText(value);
      const token = constantToken(value);
      return {
        key: token ?? JSON.stringify(value),
        text,
        title: value.type === "uri" ? value.value : text,
        count,
        filter: token === null ? null : { kind: "value", predicate, value },
      };
    };
    const named = data.values.rows.map(row);
    return data.blank === 0
      ? named
      : [
          ...named,
          {
            key: "blank",
            text: "any blank node",
            title: "Blank nodes have no name, so they are counted together",
            count: data.blank,
            filter: { kind: "blank-value", predicate },
          },
        ];
  }, [data, predicate]);

  return (
    <div className="mb-1 ml-2 border-l pl-1" data-facet="value" data-facet-predicate={predicate}>
      <TaskError message={error} />
      {!data && error === null ? <p className="px-1.5 text-muted-foreground">Counting…</p> : null}
      {data && rows.length === 0 ? <p className="px-1.5 text-muted-foreground">None</p> : null}
      <ul {...staleProps(pending || loading)}>
        {rows.map((row) => (
          <li key={row.key} className="flex">
            <FacetButton row={row} filters={filters} onToggle={onToggle} />
          </li>
        ))}
      </ul>
      {data?.values.truncated ? <MoreButton onClick={() => setLimit((n) => n + FACET_STEP)} what="values" /> : null}
    </div>
  );
}

function FacetButton({
  row: { text, title, count, filter },
  filters,
  onToggle,
}: {
  row: FacetRow;
  filters: readonly BrowseFilter[];
  onToggle: (filter: BrowseFilter) => void;
}) {
  const chosen = filter !== null && hasFilter(filters, filter);
  return (
    <button
      type="button"
      disabled={filter === null}
      aria-pressed={chosen}
      title={title}
      onClick={() => filter && onToggle(filter)}
      className={cn(
        "flex min-w-0 flex-1 items-center gap-1.5 rounded px-1.5 py-0.5 text-left hover:bg-accent/40 focus-visible:ring-2 focus-visible:ring-ring disabled:hover:bg-transparent",
        chosen && "bg-primary/10 font-medium",
      )}
      data-facet-value={title}
    >
      <span className="size-3 shrink-0">{chosen ? <Check className="size-3" aria-hidden /> : null}</span>
      <span className="min-w-0 flex-1 truncate">{text}</span>
      <span className="tabular text-muted-foreground" data-facet-count>
        {count.toLocaleString()}
      </span>
      <span className="sr-only">{count === 1 ? "resource" : "resources"}</span>
    </button>
  );
}

function MoreButton({ onClick, what }: { onClick: () => void; what: string }) {
  return (
    <Button size="sm" variant="ghost" className="mt-1 h-6" onClick={onClick}>
      Show more <span className="sr-only">{what}</span>
    </Button>
  );
}
