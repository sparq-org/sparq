"use client";

// (#2703) How the largest classes link to each other, as a matrix. A chord diagram becomes a
// tangle past a handful of classes and hides direction and self-links; the matrix keeps both,
// prints every number, and, being a real table, is its own accessible form. The tint only helps
// the eye find the big cells.

import * as React from "react";
import { Compass, DatabaseZap } from "lucide-react";

import {
  CountBar,
  IriText,
  staleProps,
  TaskError,
  useMarks,
  type Explorer,
} from "@/components/workbench/explore-ui";
import { useWorkbench } from "@/components/workbench/workbench-context";
import { Button } from "@/components/ui/button";
import { bounded, captionIris } from "@/lib/explore-query";
import {
  buildLinkMatrix,
  countedIris,
  tintStep,
  TINT_STEPS,
  type LinkMatrix,
} from "@/lib/overview-model";
import {
  classCountsQuery,
  classLinksQuery,
  pairPredicatesQuery,
  pairRowsQuery,
} from "@/lib/overview-query";
import { useStoreTask } from "@/lib/store-reader";
import { cn } from "@/lib/utils";

const MATRIX_CLASSES = 12;
const PAIR_PREDICATES = 10;

const links = (n: number) => `${n.toLocaleString()} ${n === 1 ? "link" : "links"}`;

/** One hue, more is stronger. Text stays in the text colour, which holds AA on every step. */
const tint = (step: number) =>
  step === 0 ? undefined : `color-mix(in oklab, var(--primary) ${step * 10}%, var(--card))`;

interface Pair {
  from: string;
  to: string;
}

export function ClassLinksView({ explorer }: { explorer: Explorer }) {
  const { reader, scope, active } = explorer;
  const [pair, setPair] = React.useState<Pair | null>(null);
  const task = React.useMemo(() => {
    if (!reader) return null;
    return async (signal: AbortSignal) => {
      const counted = await reader.select(classCountsQuery(scope, MATRIX_CLASSES + 1), signal);
      const classes = bounded(countedIris(counted, "c").map((c) => c.iri), MATRIX_CLASSES);
      const rows =
        classes.rows.length > 0 ? await reader.select(classLinksQuery(scope, classes.rows), signal) : [];
      return { matrix: buildLinkMatrix(classes.rows, rows), truncated: classes.truncated };
    };
  }, [reader, scope]);
  const { data, pending, error } = useStoreTask(task, active);
  const caption = React.useMemo(() => captionIris(data?.matrix.classes ?? []), [data]);

  if (error !== null) return <TaskError message={error} />;
  if (!data) return <p className="p-4 text-sm text-muted-foreground">Counting links…</p>;
  return (
    <div className="flex h-full min-h-0">
      <div className="min-w-0 flex-1 overflow-auto p-3">
        <div {...staleProps(pending)}>
          <Matrix matrix={data.matrix} caption={caption} pair={pair} onSelect={setPair} />
          {data.truncated ? (
            <p className="mt-2 text-[11px] text-muted-foreground" data-links-truncated>
              Only the {MATRIX_CLASSES} classes with the most instances are shown.
            </p>
          ) : null}
        </div>
      </div>
      <div className="w-80 shrink-0 overflow-y-auto border-l">
        {pair ? (
          <PairDetail
            key={`${pair.from} ${pair.to}`}
            pair={pair}
            caption={caption}
            explorer={explorer}
          />
        ) : (
          <p className="p-3 text-xs text-muted-foreground">
            Select a cell to see which predicates make the links.
          </p>
        )}
      </div>
    </div>
  );
}

function Matrix({
  matrix,
  caption,
  pair,
  onSelect,
}: {
  matrix: LinkMatrix;
  caption: (iri: string) => string;
  pair: Pair | null;
  onSelect: (pair: Pair) => void;
}) {
  const n = matrix.classes.length;
  const mark = useMarks(n * n, n);
  return (
    <>
      <table className="border-separate border-spacing-0.5 text-xs" data-link-matrix>
        <caption className="pb-2 text-left text-xs text-muted-foreground">
          Statements from an instance of the row class to an instance of the column class.
          rdf:type itself is not counted. A resource with several classes counts in each.
        </caption>
        <thead>
          <tr>
            <th scope="col" className="align-bottom text-[11px] font-normal text-muted-foreground">
              from ↓ / to →
            </th>
            {matrix.classes.map((iri) => (
              <th key={iri} scope="col" className="h-28 align-bottom font-normal" title={iri}>
                <span className="mx-auto block max-h-28 truncate [writing-mode:vertical-rl] rotate-180">
                  {caption(iri)}
                </span>
              </th>
            ))}
          </tr>
        </thead>
        <tbody>
          {matrix.classes.map((from, row) => (
            <tr key={from}>
              <th scope="row" className="max-w-40 truncate pr-2 text-right font-normal" title={from}>
                {caption(from)}
              </th>
              {matrix.classes.map((to, column) => {
                const count = matrix.cells[row][column];
                const isSelected = pair?.from === from && pair.to === to;
                return (
                  <td key={to} className="p-0">
                    <button
                      type="button"
                      {...mark(row * n + column)}
                      className={cn(
                        "tabular block h-8 min-w-10 rounded-sm px-1 text-center outline-none hover:ring-1 hover:ring-foreground focus-visible:ring-2 focus-visible:ring-foreground",
                        isSelected && "font-semibold ring-2 ring-foreground",
                        count === 0 && "text-muted-foreground",
                      )}
                      style={{ background: tint(tintStep(count, matrix.max)) }}
                      aria-label={`${caption(from)} to ${caption(to)}: ${links(count)}`}
                      aria-pressed={isSelected}
                      onClick={() => onSelect({ from, to })}
                      data-link-from={from}
                      data-link-to={to}
                    >
                      {count === 0 ? "·" : count.toLocaleString()}
                    </button>
                  </td>
                );
              })}
            </tr>
          ))}
        </tbody>
      </table>
      {matrix.max > 0 ? (
        <p className="mt-2 flex items-center gap-1 text-[11px] text-muted-foreground" aria-hidden>
          Fewer
          {Array.from({ length: TINT_STEPS }, (_, i) => (
            <span key={i} className="h-3 w-5 rounded-sm" style={{ background: tint(i + 1) }} />
          ))}
          More (logarithmic)
        </p>
      ) : (
        <p className="mt-2 text-xs text-muted-foreground">No links between instances of these classes.</p>
      )}
    </>
  );
}

function PairDetail({
  pair,
  caption,
  explorer,
}: {
  pair: Pair;
  caption: (iri: string) => string;
  explorer: Explorer;
}) {
  const workbench = useWorkbench();
  const { reader, scope, active } = explorer;
  const { from, to } = pair;
  const task = React.useMemo(() => {
    if (!reader) return null;
    return async (signal: AbortSignal) =>
      bounded(
        countedIris(
          await reader.select(pairPredicatesQuery(scope, from, to, PAIR_PREDICATES + 1), signal),
          "p",
        ),
        PAIR_PREDICATES,
      );
  }, [reader, scope, from, to]);
  const { data, pending, error } = useStoreTask(task, active);
  const predicateCaption = React.useMemo(() => captionIris(data?.rows.map((p) => p.iri) ?? []), [data]);
  const browse = (predicate?: string) =>
    workbench?.openWith({
      tool: "browse",
      scope,
      filters: [
        { kind: "class", iri: from },
        { kind: "links-to", iri: to, predicate },
      ],
    });

  return (
    <section
      className="space-y-2 p-3 text-xs"
      aria-label={`Links from ${caption(from)} to ${caption(to)}`}
      data-pair-detail
    >
      <h3 className="break-all text-sm font-medium">
        {caption(from)} → {caption(to)}
      </h3>
      <TaskError message={error} />
      {data?.rows.length === 0 ? <p className="text-muted-foreground">No links.</p> : null}
      {data && data.rows.length > 0 ? (
        <div {...staleProps(pending)}>
          <div className="flex gap-1.5">
            <Button size="sm" onClick={() => browse()} data-open-browse>
              <Compass aria-hidden /> Browse sources
            </Button>
            <Button
              size="sm"
              variant="outline"
              onClick={() =>
                workbench?.openWith({ tool: "query", query: pairRowsQuery(scope, from, to, 100) })
              }
              data-open-query
            >
              <DatabaseZap aria-hidden /> Open as query
            </Button>
          </div>
          <h4 className="mt-3 text-[11px] text-muted-foreground">
            Predicates{data.truncated ? ` (top ${PAIR_PREDICATES})` : ""}
          </h4>
          <ul data-pair-predicates>
            {data.rows.map(({ iri, count }) => (
              <li key={iri}>
                <button
                  type="button"
                  className="block w-full rounded px-1 py-1 text-left hover:bg-accent/40 focus-visible:ring-2 focus-visible:ring-ring"
                  onClick={() => browse(iri)}
                  title={`Browse the ${caption(from)} resources linked by ${iri}`}
                  data-pair-predicate={iri}
                >
                  <span className="flex gap-2">
                    <IriText iri={iri} caption={predicateCaption(iri)} className="flex-1" />
                    <span className="tabular">{count.toLocaleString()}</span>
                  </span>
                  <CountBar count={count} max={data.rows[0].count} />
                </button>
              </li>
            ))}
          </ul>
        </div>
      ) : null}
    </section>
  );
}
