"use client";

// (#2701) The Browse tool: search, narrow by facets, open a resource, follow its links, and hand
// what was found to the Graph view, the Query tool or Forms. Read-only: every query it makes is a
// bounded SELECT from lib/browse-query.ts.

import * as React from "react";
import { ChevronLeft, ChevronRight, Compass, DatabaseZap, Network, Search, X } from "lucide-react";

import { EntityPage } from "@/components/workbench/browse-entity";
import { BrowseFacets, type ReadSelection } from "@/components/workbench/browse-facets";
import { BrowseMap } from "@/components/workbench/browse-map";
import {
  termText,
  TermView,
  type OpenEntity,
} from "@/components/workbench/browse-terms";
import {
  CutNotice,
  ExploreHeader,
  staleProps,
  TaskError,
  useExploreNotice,
  useExplorer,
} from "@/components/workbench/explore-ui";
import { useHandoff, useWorkbench } from "@/components/workbench/workbench-context";
import { Button } from "@/components/ui/button";
import {
  filterKey,
  neighbourhoodQuery,
  pageBlankNodesQuery,
  resourceCountQuery,
  resourcePageQuery,
  toggleFilter,
  typesQuery,
  withText,
  type BrowseFilter,
  type TextMatches,
} from "@/lib/browse-query";
import { groupBlankStatements, unfoldTerms } from "@/lib/blank-nodes";
import { useEngine } from "@/lib/engine-context";
import { bounded, chooseLabels, countOf, iriOf, labelsQuery } from "@/lib/explore-query";
import { buildMatchingValuesQuery } from "@/lib/full-text-query";
import { collectPlaces, positionsQuery } from "@/lib/geo-points";
import { abbreviateIri } from "@/lib/iri-label";
import { useStoreTask } from "@/lib/store-reader";
import { AUTO_READ_MAX_QUADS } from "@/lib/store-task";
import { loadedTextSearch } from "@/lib/text-wasm";
import { termValue, type SparqlResults, type SparqlTerm } from "@sparq/client";

const PAGE_SIZE = 25;
const ROW_DETAILS = 2_000;
const MAP_POSITIONS = 500;
const TEXT_VALUES = 500;
const GRAPH_TRIPLES = 200;
/** Classes named on one result row. */
const ROW_TYPES = 4;

function filterText(filter: BrowseFilter, name: (iri: string) => string = abbreviateIri): string {
  switch (filter.kind) {
    case "text":
      return filter.useIndex ? `words: ${filter.text}` : `contains: ${filter.text}`;
    case "class":
      return `class ${name(filter.iri)}`;
    case "predicate":
      return `has ${name(filter.iri)}`;
    case "value": {
      const { value } = filter;
      return `${name(filter.predicate)} = ${value.type === "uri" ? name(value.value) : termText(value)}`;
    }
    case "blank-value":
      return `${name(filter.predicate)} = any blank node`;
    case "links-to":
      return `${filter.predicate ? name(filter.predicate) : "links to"} → ${name(filter.iri)}`;
  }
}

export function BrowseTool() {
  const { serializeStore, storeSize } = useEngine();
  const workbench = useWorkbench();
  const explorer = useExplorer();
  const { panelRef, reader, scope, setScope, active } = explorer;

  const [filters, setFilterList] = React.useState<readonly BrowseFilter[]>([]);
  const [page, setPage] = React.useState(0);
  /** The open entity, last; the ones before it are what Back returns to. */
  const [trail, setTrail] = React.useState<readonly string[]>([]);
  const [text, setText] = React.useState("");
  const [preferIndex, setPreferIndex] = React.useState(true);

  const setFilters = (next: readonly BrowseFilter[]) => {
    setFilterList(next);
    setPage(0);
    setTrail([]);
  };
  const open = React.useCallback<OpenEntity>((iri) => setTrail((prev) => [...prev, iri]), []);

  const handoff = useHandoff("browse");
  const [appliedHandoff, setAppliedHandoff] = React.useState(0);
  if (handoff && handoff.seq !== appliedHandoff) {
    setAppliedHandoff(handoff.seq);
    setScope(handoff.scope);
    setFilterList(handoff.filters);
    setPage(0);
    setTrail(handoff.entity === undefined ? [] : [handoff.entity]);
    setText("");
  }

  // The index is built from the whole store for each search, so a very large store uses the
  // plain filter. It is offered only when the Full-text tool has already loaded it.
  const indexAvailable = loadedTextSearch() !== null && storeSize <= AUTO_READ_MAX_QUADS;

  const selectionTask = React.useMemo(() => {
    if (!reader) return null;
    return async (): Promise<ReadSelection & { matchesTruncated: boolean }> => {
      let matches: TextMatches | null = null;
      let matchesTruncated = false;
      const search = filters.find((f) => f.kind === "text");
      const index = search?.useIndex ? loadedTextSearch() : null;
      if (search && index) {
        const data = serializeStore();
        if (data === null) throw new Error("This build cannot serialise the store for text search.");
        const json = index.query(data, "trig", buildMatchingValuesQuery(search.text, TEXT_VALUES + 1));
        const hits = bounded(
          (JSON.parse(json) as SparqlResults).results.bindings.flatMap((row) => row["lit"] ?? []),
          TEXT_VALUES,
        );
        matches = hits.rows;
        matchesTruncated = hits.truncated;
      }
      return { reader, scope, filters, matches, matchesTruncated };
    };
  }, [reader, scope, filters, serializeStore]);
  const resolved = useStoreTask(selectionTask, active);
  const selection = resolved.data;

  const countTask = React.useMemo(() => {
    if (!selection) return null;
    return async (signal: AbortSignal) =>
      countOf((await selection.reader.select(resourceCountQuery(selection), signal))[0]);
  }, [selection]);
  const total = useStoreTask(countTask, active);
  const lastPage = total.data === null ? 0 : Math.max(0, Math.ceil(total.data / PAGE_SIZE) - 1);
  // An update can shrink the results under an open later page.
  const shownPage = total.data === null || total.pending ? page : Math.min(page, lastPage);

  const pageTask = React.useMemo(() => {
    if (!selection) return null;
    return async (signal: AbortSignal) => {
      const select = (query: string) => selection.reader.select(query, signal);
      const offset = shownPage * PAGE_SIZE;
      const rows = (await select(resourcePageQuery(selection, PAGE_SIZE, offset))).flatMap(
        (row) => row["s"] ?? [],
      );
      const iris = rows.flatMap((term) => (term.type === "uri" ? [term.value] : []));
      const labels = iris.length > 0 ? await select(labelsQuery(selection.scope, iris, ROW_DETAILS)) : [];
      const types = new Map<string, string[]>();
      let truncated = false;
      if (iris.length > 0) {
        const typeRows = bounded(
          await select(typesQuery(selection.scope, iris, ROW_DETAILS + 1)),
          ROW_DETAILS,
        );
        truncated = typeRows.truncated;
        for (const row of typeRows.rows) {
          const s = iriOf(row, "s");
          const c = iriOf(row, "c");
          if (s !== null && c !== null) types.set(s, [...(types.get(s) ?? []), c]);
        }
      }
      const blanks =
        iris.length < rows.length
          ? await select(pageBlankNodesQuery(selection, PAGE_SIZE, offset, ROW_DETAILS + 1))
          : [];
      const statements = bounded(blanks, ROW_DETAILS);
      const byNode = groupBlankStatements(statements.rows);
      // Only the page's own blank nodes were looked up, and past a cut not even all of those.
      const read = new Set(
        statements.truncated ? byNode.keys() : rows.flatMap((t) => (t.type === "bnode" ? [t.value] : [])),
      );
      const unfolded = unfoldTerms(rows, byNode, read);
      truncated ||= statements.truncated || unfolded.truncated;
      return { values: unfolded.values, labels: chooseLabels(labels), types, truncated };
    };
  }, [selection, shownPage]);
  const results = useStoreTask(pageTask, active);

  const mapTask = React.useMemo(() => {
    if (!selection) return null;
    return async (signal: AbortSignal) => {
      const rows = bounded(
        await selection.reader.select(positionsQuery(selection, MAP_POSITIONS + 1), signal),
        MAP_POSITIONS,
      );
      const placeSet = collectPlaces(rows.rows);
      const iris = new Set(rows.rows.flatMap((row) => iriOf(row, "s") ?? []));
      const labels =
        iris.size > 0
          ? await selection.reader.select(labelsQuery(selection.scope, [...iris], ROW_DETAILS), signal)
          : [];
      return { placeSet, truncated: rows.truncated, labels: chooseLabels(labels) };
    };
  }, [selection]);
  const map = useStoreTask(mapTask, active);

  // Leaving an entity page or removing a filter takes the focused button away, so focus goes to
  // the results.
  const resultsRef = React.useRef<HTMLDivElement>(null);
  const focusResults = () => requestAnimationFrame(() => resultsRef.current?.focus());
  const backToResults = () => {
    setTrail([]);
    focusResults();
  };

  const pending = resolved.pending || total.pending || results.pending;
  const notice = useExploreNotice(explorer, filters.length === 0 && !pending && total.data === 0);
  const entity = trail[trail.length - 1];
  const hasPlaces =
    map.data !== null &&
    (map.data.placeSet.places.length > 0 ||
      Object.values(map.data.placeSet.skipped).some((n) => n > 0));

  return (
    <div ref={panelRef} className="flex h-full flex-col" data-tool-panel="browse">
      <ExploreHeader
        icon={<Compass className="size-3.5 text-muted-foreground" aria-hidden />}
        title="Browse"
        explorer={explorer}
        busy={active && (pending || map.pending)}
      >
        <form
          role="search"
          className="flex min-w-64 flex-1 items-center gap-1.5"
          onSubmit={(e) => {
            e.preventDefault();
            setFilters(withText(filters, text, indexAvailable && preferIndex));
          }}
        >
          <input
            type="search"
            value={text}
            onChange={(e) => setText(e.currentTarget.value)}
            placeholder="IRI or label text…"
            aria-label="Search resources by IRI or label text"
            className="h-7 min-w-0 flex-1 rounded-md border bg-background px-2 text-xs outline-none focus-visible:ring-2 focus-visible:ring-ring"
            data-browse-search
          />
          {indexAvailable ? (
            <select
              value={preferIndex ? "index" : "contains"}
              onChange={(e) => setPreferIndex(e.currentTarget.value === "index")}
              aria-label="How to match text"
              title="Words: the text index over every text value, plus IRIs containing the text. Contains: part of a label or IRI."
              className="h-7 rounded-md border bg-background px-1 text-xs outline-none focus-visible:ring-2 focus-visible:ring-ring"
              data-browse-match
            >
              <option value="index">Words (text index)</option>
              <option value="contains">Contains</option>
            </select>
          ) : null}
          <Button size="sm" type="submit" disabled={reader === null}>
            <Search aria-hidden /> Search
          </Button>
        </form>
      </ExploreHeader>

      {notice ?? (
        <div className="flex min-h-0 flex-1">
          <BrowseFacets
            selection={selection}
            pending={resolved.pending}
            active={active}
            filters={filters}
            onToggle={(filter) => setFilters(toggleFilter(filters, filter))}
          />
          <div className="flex min-w-0 flex-1 flex-col">
            <div className="flex shrink-0 flex-wrap items-center gap-1.5 border-b px-3 py-1.5 text-xs">
              <p role="status" className="font-medium" data-browse-total>
                {(total.error ?? resolved.error) !== null
                  ? "Not counted"
                  : total.data === null || total.pending || resolved.pending
                    ? "Counting…"
                    : `${total.data.toLocaleString()} ${total.data === 1 ? "resource" : "resources"}`}
              </p>
              <ul className="flex flex-wrap gap-1" aria-label="Active filters" data-browse-filters>
                {filters.map((filter) => (
                  <li key={filterKey(filter)}>
                    <button
                      type="button"
                      className="flex max-w-72 items-center gap-1 rounded-full bg-primary/10 px-2 py-0.5 text-[11px] hover:bg-primary/20 focus-visible:ring-2 focus-visible:ring-ring"
                      aria-label={`Remove filter: ${filterText(filter)}`}
                      title={filterText(filter, (iri) => iri)}
                      onClick={() => {
                        if (filter.kind === "text") setText("");
                        setFilters(toggleFilter(filters, filter));
                        focusResults();
                      }}
                      data-browse-filter
                    >
                      <span className="truncate">{filterText(filter)}</span>
                      <X className="size-3 shrink-0" aria-hidden />
                    </button>
                  </li>
                ))}
              </ul>
              {selection ? (
                <span className="ml-auto flex gap-1.5">
                  <Button
                    size="sm"
                    variant="outline"
                    onClick={() =>
                      workbench?.openWith({
                        tool: "graph-view",
                        query: neighbourhoodQuery(selection, PAGE_SIZE, shownPage * PAGE_SIZE, GRAPH_TRIPLES + 1),
                        limit: GRAPH_TRIPLES,
                      })
                    }
                    title="Show this page of results as a graph"
                    data-results-graph
                  >
                    <Network aria-hidden /> Graph view
                  </Button>
                  <Button
                    size="sm"
                    variant="outline"
                    onClick={() =>
                      workbench?.openWith({ tool: "query", query: resourcePageQuery(selection, 100) })
                    }
                    data-results-query
                  >
                    <DatabaseZap aria-hidden /> Open as query
                  </Button>
                </span>
              ) : null}
            </div>
            {selection?.matchesTruncated ? (
              <CutNotice data-text-truncated>
                The text index matched more than {TEXT_VALUES} values; results cover the first{" "}
                {TEXT_VALUES}. Search for something more specific to see them all.
              </CutNotice>
            ) : null}
            <TaskError message={resolved.error ?? total.error ?? results.error ?? map.error} />

            {entity !== undefined ? (
              <EntityPage
                key={`${trail.length} ${entity}`}
                iri={entity}
                explorer={explorer}
                onOpen={open}
                onBack={trail.length > 1 ? () => setTrail(trail.slice(0, -1)) : backToResults}
                backLabel={trail.length > 1 ? "Back" : "Back to results"}
              />
            ) : (
              <div
                ref={resultsRef}
                tabIndex={-1}
                aria-label="Results"
                role="region"
                className="min-h-0 flex-1 overflow-y-auto outline-none"
              >
                {hasPlaces && map.data ? (
                  <div {...staleProps(resolved.pending || map.pending)}>
                    <BrowseMap
                      placeSet={map.data.placeSet}
                      truncated={map.data.truncated}
                      limit={MAP_POSITIONS}
                      labels={map.data.labels}
                      onOpen={open}
                    />
                  </div>
                ) : null}
                {results.data ? (
                  <div {...staleProps(resolved.pending || results.pending)}>
                    {results.data.truncated ? (
                      <CutNotice data-results-truncated>
                        Some statements or classes of these results are left out. The Query tool can
                        show them all.
                      </CutNotice>
                    ) : null}
                    <ul data-browse-results>
                      {results.data.values.map((value) => {
                        const { term } = value;
                        const types = term.type === "uri" ? (results.data!.types.get(term.value) ?? []) : [];
                        return (
                          <li key={termKey(term)} className="border-b px-3 py-1.5 text-xs" data-browse-result>
                            <TermView value={value} labels={results.data!.labels} onOpen={open} />
                            {term.type === "uri" ? (
                              <p className="flex gap-3 text-[11px] text-muted-foreground">
                                <span className="truncate">{term.value}</span>
                                <span className="ml-auto shrink-0">
                                  {types.slice(0, ROW_TYPES).map(abbreviateIri).join(", ")}
                                  {types.length > ROW_TYPES ? ` and ${types.length - ROW_TYPES} more` : ""}
                                </span>
                              </p>
                            ) : null}
                          </li>
                        );
                      })}
                    </ul>
                    {results.data.values.length === 0 ? (
                      <p className="p-4 text-sm text-muted-foreground" data-browse-none>
                        No resource matches every filter.
                      </p>
                    ) : null}
                  </div>
                ) : null}
                {total.data !== null && total.data > PAGE_SIZE ? (
                  <nav
                    aria-label="Result pages"
                    className="flex items-center gap-2 px-3 py-1.5 text-[11px] text-muted-foreground"
                  >
                    {/* aria-disabled, not disabled: focus stays on the button at either end. */}
                    <Button
                      size="icon-sm"
                      variant="ghost"
                      aria-label="Previous page"
                      className="aria-disabled:opacity-50"
                      aria-disabled={shownPage === 0}
                      onClick={() => setPage(Math.max(0, shownPage - 1))}
                    >
                      <ChevronLeft aria-hidden />
                    </Button>
                    <span className="tabular" data-browse-page>
                      Page {(shownPage + 1).toLocaleString()} of {(lastPage + 1).toLocaleString()}
                    </span>
                    <Button
                      size="icon-sm"
                      variant="ghost"
                      aria-label="Next page"
                      className="aria-disabled:opacity-50"
                      aria-disabled={shownPage >= lastPage}
                      onClick={() => setPage(Math.min(lastPage, shownPage + 1))}
                    >
                      <ChevronRight aria-hidden />
                    </Button>
                  </nav>
                ) : null}
              </div>
            )}
          </div>
        </div>
      )}
    </div>
  );
}

const termKey = (term: SparqlTerm) => `${term.type} ${termValue(term)}`;
