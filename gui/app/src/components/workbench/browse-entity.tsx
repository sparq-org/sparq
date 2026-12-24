"use client";

// (#2701) One resource: its classes, its statements grouped by predicate, what points at it, and
// where to take it next.

import * as React from "react";
import { ArrowLeft, DatabaseZap, FilePenLine, Network } from "lucide-react";

import {
  groupBlankStatements,
  TermView,
  type BlankStatements,
  type OpenEntity,
} from "@/components/workbench/browse-terms";
import { staleProps, TaskError, type Explorer } from "@/components/workbench/explore-ui";
import { useWorkbench } from "@/components/workbench/workbench-context";
import { Button } from "@/components/ui/button";
import {
  blankSourceParentsQuery,
  entityBlankNodesQuery,
  entityCountQuery,
  entityGraphQuery,
  entityStatementsQuery,
  entityTableQuery,
  typesQuery,
} from "@/lib/browse-query";
import { bounded, chooseLabels, countOf, iriOf, labelsQuery, type Bounded } from "@/lib/explore-query";
import { abbreviateIri } from "@/lib/iri-label";
import { useStoreTask } from "@/lib/store-reader";
import type { SparqlBinding, SparqlTerm } from "@sparq/client";

const TYPES = 30;
const STATEMENTS = 100;
const BLANK_DEPTH = 3;
const BLANK_STATEMENTS = 300;
const LABEL_ROWS = 2_000;
const GRAPH_TRIPLES = 200;

interface EntityData {
  types: Bounded<string>;
  out: SparqlBinding[];
  outTotal: number;
  incoming: SparqlBinding[];
  inTotal: number;
  blanks: BlankStatements;
  blanksTruncated: boolean;
  /** Named resources behind each blank node that points here. */
  parents: ReadonlyMap<string, string[]>;
  labels: ReadonlyMap<string, string>;
}

function groupByPredicate(rows: readonly SparqlBinding[], name: "o" | "s"): [string, SparqlTerm[]][] {
  const groups = new Map<string, SparqlTerm[]>();
  for (const row of rows) {
    const p = iriOf(row, "p");
    const term = row[name];
    if (p === null || !term) continue;
    const terms = groups.get(p);
    if (terms) terms.push(term);
    else groups.set(p, [term]);
  }
  return [...groups];
}

export function EntityPage({
  iri,
  explorer,
  onOpen,
  onBack,
  backLabel,
}: {
  iri: string;
  explorer: Explorer;
  onOpen: OpenEntity;
  onBack: () => void;
  backLabel: string;
}) {
  const workbench = useWorkbench();
  const { reader, scope, active } = explorer;
  const [outLimit, setOutLimit] = React.useState(STATEMENTS);
  const [inLimit, setInLimit] = React.useState(STATEMENTS);

  // Opening a page moves focus to it, so the keyboard and a screen reader follow.
  const heading = React.useRef<HTMLHeadingElement>(null);
  React.useEffect(() => heading.current?.focus(), []);

  const task = React.useMemo(() => {
    if (!reader) return null;
    return async (signal: AbortSignal): Promise<EntityData> => {
      const select = (query: string) => reader.select(query, signal);
      const types = bounded(
        (await select(typesQuery(scope, [iri], TYPES + 1))).flatMap((r) => iriOf(r, "c") ?? []),
        TYPES,
      );
      const out = await select(entityStatementsQuery(scope, iri, "out", outLimit));
      const [outCount] = await select(entityCountQuery(scope, iri, "out"));
      const incoming = await select(entityStatementsQuery(scope, iri, "in", inLimit));
      const [inCount] = await select(entityCountQuery(scope, iri, "in"));

      const blankRows: SparqlBinding[] = [];
      let level = out;
      let blanksTruncated = false;
      for (let depth = 1; depth <= BLANK_DEPTH && level.some((r) => r["o"]?.type === "bnode"); depth++) {
        level = await select(entityBlankNodesQuery(scope, iri, depth, BLANK_STATEMENTS + 1));
        blanksTruncated ||= level.length > BLANK_STATEMENTS;
        blankRows.push(...level.slice(0, BLANK_STATEMENTS));
      }

      const parents = new Map<string, string[]>();
      if (incoming.some((r) => r["s"]?.type === "bnode")) {
        for (const row of await select(blankSourceParentsQuery(scope, iri, inLimit))) {
          const label = row["s"]?.type === "bnode" ? row["s"].value : null;
          const parent = iriOf(row, "parent");
          if (label !== null && parent !== null) parents.set(label, [...(parents.get(label) ?? []), parent]);
        }
      }

      const shown = new Set([iri, ...types.rows]);
      for (const row of [...out, ...incoming, ...blankRows]) {
        for (const term of [row["s"], row["o"]]) if (term?.type === "uri") shown.add(term.value);
      }
      for (const list of parents.values()) list.forEach((p) => shown.add(p));
      const labels = chooseLabels(await select(labelsQuery(scope, [...shown], LABEL_ROWS)));
      return {
        types,
        out,
        outTotal: countOf(outCount),
        incoming,
        inTotal: countOf(inCount),
        blanks: groupBlankStatements(blankRows),
        blanksTruncated,
        parents,
        labels,
      };
    };
  }, [reader, scope, iri, outLimit, inLimit]);
  const { data, pending, error } = useStoreTask(task, active);

  return (
    <article className="space-y-3 overflow-y-auto p-3 text-xs" data-entity-page={iri}>
      <Button size="sm" variant="ghost" onClick={onBack} data-entity-back>
        <ArrowLeft aria-hidden /> {backLabel}
      </Button>
      <header className="space-y-1.5">
        <h3 ref={heading} tabIndex={-1} className="text-base font-medium break-words outline-none" data-entity-title>
          {data?.labels.get(iri) ?? abbreviateIri(iri)}
        </h3>
        <p className="font-mono text-[11px] break-all text-muted-foreground">{iri}</p>
        {data && data.types.rows.length > 0 ? (
          <p className="flex flex-wrap gap-x-3" data-entity-types>
            <span className="text-muted-foreground">Type</span>
            {data.types.rows.map((type) => (
              <TermView key={type} term={{ type: "uri", value: type }} labels={data.labels} onOpen={onOpen} />
            ))}
            {data.types.truncated ? <span className="text-muted-foreground">first {TYPES}</span> : null}
          </p>
        ) : null}
        <div className="flex flex-wrap gap-1.5">
          <Button
            size="sm"
            variant="outline"
            onClick={() =>
              workbench?.openWith({ tool: "graph-view", query: entityGraphQuery(scope, iri, GRAPH_TRIPLES) })
            }
            data-open-graph
          >
            <Network aria-hidden /> Graph view
          </Button>
          <Button
            size="sm"
            variant="outline"
            onClick={() => workbench?.openWith({ tool: "query", query: entityTableQuery(scope, iri) })}
            data-open-query
          >
            <DatabaseZap aria-hidden /> Open as query
          </Button>
          <Button
            size="sm"
            variant="outline"
            onClick={() => workbench?.openWith({ tool: "forms", iri })}
            data-open-forms
          >
            <FilePenLine aria-hidden /> Open in Forms
          </Button>
        </div>
      </header>
      <TaskError message={error} />
      {data ? (
        <div {...staleProps(pending)}>
          <h4 className="text-xs font-medium">
            Statements <span className="tabular text-muted-foreground" data-entity-out-total>{data.outTotal.toLocaleString()}</span>
          </h4>
          {data.outTotal === 0 ? (
            <p className="py-1 text-muted-foreground">No statements about this resource in the chosen graphs.</p>
          ) : null}
          <table className="w-full table-fixed border-collapse" data-entity-out>
            <tbody>
              {groupByPredicate(data.out, "o").map(([p, terms]) => (
                <tr key={p} className="border-b align-top">
                  <th scope="row" className="w-1/3 py-1 pr-3 text-left font-normal break-words text-muted-foreground" title={p}>
                    {abbreviateIri(p)}
                  </th>
                  <td className="py-1">
                    <ul className="space-y-0.5">
                      {terms.map((term, i) => (
                        <li key={i}>
                          <TermView term={term} labels={data.labels} onOpen={onOpen} blanks={data.blanks} />
                        </li>
                      ))}
                    </ul>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
          {data.blanksTruncated ? (
            <p className="py-1 text-muted-foreground">Some nested blank-node statements are left out.</p>
          ) : null}
          <ShowMore shown={data.out.length} total={data.outTotal} onMore={() => setOutLimit((n) => n + STATEMENTS * 5)} />

          <h4 className="mt-4 text-xs font-medium">
            Linked from <span className="tabular text-muted-foreground" data-entity-in-total>{data.inTotal.toLocaleString()}</span>
          </h4>
          <table className="w-full table-fixed border-collapse" data-entity-in>
            <tbody>
              {groupByPredicate(data.incoming, "s").map(([p, terms]) => (
                <tr key={p} className="border-b align-top">
                  <th scope="row" className="w-1/3 py-1 pr-3 text-left font-normal break-words text-muted-foreground" title={p}>
                    is {abbreviateIri(p)} of
                  </th>
                  <td className="py-1">
                    <ul className="space-y-0.5">
                      {terms.map((term, i) => (
                        <li key={i}>
                          <TermView term={term} labels={data.labels} onOpen={onOpen} />
                          {term.type === "bnode" && data.parents.has(term.value) ? (
                            <span className="inline-flex flex-wrap gap-x-2 pl-1">
                              of
                              {data.parents.get(term.value)!.map((parent) => (
                                <TermView
                                  key={parent}
                                  term={{ type: "uri", value: parent }}
                                  labels={data.labels}
                                  onOpen={onOpen}
                                />
                              ))}
                            </span>
                          ) : null}
                        </li>
                      ))}
                    </ul>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
          <ShowMore shown={data.incoming.length} total={data.inTotal} onMore={() => setInLimit((n) => n + STATEMENTS * 5)} />
        </div>
      ) : error === null ? (
        <p className="text-muted-foreground">Loading…</p>
      ) : null}
    </article>
  );
}

/** Rows are capped by the engine context at a few thousand; past that, the query is the tool. */
const MAX_SHOWN = 4_000;

function ShowMore({ shown, total, onMore }: { shown: number; total: number; onMore: () => void }) {
  if (shown >= total) return null;
  return (
    <p className="flex items-center gap-2 py-1.5 text-muted-foreground">
      First {shown.toLocaleString()} of {total.toLocaleString()}.
      {shown < MAX_SHOWN ? (
        <Button size="sm" variant="outline" onClick={onMore}>
          Show more
        </Button>
      ) : (
        <span>Use the Query tool to see the rest.</span>
      )}
    </p>
  );
}
