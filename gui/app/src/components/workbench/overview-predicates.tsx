"use client";

// (#2703) What each predicate connects: the declared rdfs:domain / rdfs:range next to the classes
// and datatypes actually seen at each end, so a schema and its data can be compared.

import * as React from "react";
import { ArrowRight, Compass } from "lucide-react";

import {
  CountBar,
  CutNotice,
  IriText,
  staleProps,
  TaskError,
  type Explorer,
} from "@/components/workbench/explore-ui";
import { useWorkbench } from "@/components/workbench/workbench-context";
import { Button } from "@/components/ui/button";
import { bounded, captionIris, countOf, iriOf, type Bounded } from "@/lib/explore-query";
import { countedIris, type CountedIri } from "@/lib/overview-model";
import {
  declaredQuery,
  endTotalsQuery,
  observedClassesQuery,
  observedDatatypesQuery,
  predicateCountsQuery,
} from "@/lib/overview-query";
import { useStoreTask } from "@/lib/store-reader";
import { cn } from "@/lib/utils";

const PREDICATE_LIMIT = 100;
const END_LIMIT = 12;
const DECLARED_LIMIT = 50;

export function PredicatesView({ explorer }: { explorer: Explorer }) {
  const { reader, scope, active } = explorer;
  const [selected, setSelected] = React.useState<string | null>(null);
  const task = React.useMemo(() => {
    if (!reader) return null;
    return async (signal: AbortSignal) =>
      bounded(
        countedIris(await reader.select(predicateCountsQuery(scope, PREDICATE_LIMIT + 1), signal), "p"),
        PREDICATE_LIMIT,
      );
  }, [reader, scope]);
  const { data, pending, error } = useStoreTask(task, active);
  const caption = React.useMemo(() => captionIris(data?.rows.map((p) => p.iri) ?? []), [data]);

  if (error !== null) return <TaskError message={error} />;
  if (!data) return <p className="p-4 text-sm text-muted-foreground">Counting predicates…</p>;
  const shown = data.rows.find((p) => p.iri === selected) ?? data.rows[0];
  return (
    <div className="flex h-full min-h-0">
      <div className="w-80 shrink-0 overflow-y-auto border-r p-2">
        <h3 className="px-1 pb-1 text-[11px] text-muted-foreground">Predicates by number of statements</h3>
        <ul {...staleProps(pending)} data-predicate-list>
          {data.rows.map(({ iri, count }) => (
            <li key={iri}>
              <button
                type="button"
                className={cn(
                  "block w-full rounded px-1.5 py-1 text-left text-xs hover:bg-accent/40 focus-visible:ring-2 focus-visible:ring-ring",
                  iri === shown?.iri && "bg-primary/10 font-medium",
                )}
                aria-pressed={iri === shown?.iri}
                onClick={() => setSelected(iri)}
                data-predicate={iri}
              >
                <span className="flex gap-2">
                  <IriText iri={iri} caption={caption(iri)} className="flex-1" />
                  <span className="tabular">{count.toLocaleString()}</span>
                </span>
                <CountBar count={count} max={data.rows[0].count} />
              </button>
            </li>
          ))}
        </ul>
        {data.truncated ? (
          <p className="p-1.5 text-[11px] text-muted-foreground" data-predicates-truncated>
            The {PREDICATE_LIMIT} most used predicates.
          </p>
        ) : null}
      </div>
      <div className="min-w-0 flex-1 overflow-auto p-3">
        {shown ? <PredicateDetail key={shown.iri} iri={shown.iri} explorer={explorer} /> : null}
      </div>
    </div>
  );
}

function PredicateDetail({ iri, explorer }: { iri: string; explorer: Explorer }) {
  const workbench = useWorkbench();
  const { reader, scope, active } = explorer;
  const task = React.useMemo(() => {
    if (!reader) return null;
    return async (signal: AbortSignal) => {
      const [totals] = await reader.select(endTotalsQuery(scope, iri), signal);
      const declared = bounded(
        await reader.select(declaredQuery(scope, iri, DECLARED_LIMIT + 1), signal),
        DECLARED_LIMIT,
      );
      const end = async (query: string) =>
        bounded(countedIris(await reader.select(query, signal), "c"), END_LIMIT);
      const declaredAs = (kind: string) =>
        declared.rows.flatMap((row) => {
          const c = iriOf(row, "c");
          return c !== null && row["kind"]?.value === kind ? [c] : [];
        });
      return {
        subjects: countOf(totals, "subjects"),
        objects: countOf(totals, "objects"),
        domain: declaredAs("domain"),
        range: declaredAs("range"),
        declaredTruncated: declared.truncated,
        subjectClasses: await end(observedClassesQuery(scope, iri, "subject", END_LIMIT + 1)),
        objectClasses: await end(observedClassesQuery(scope, iri, "object", END_LIMIT + 1)),
        datatypes: await end(observedDatatypesQuery(scope, iri, END_LIMIT + 1)),
      };
    };
  }, [reader, scope, iri]);
  const { data, pending, error } = useStoreTask(task, active);
  const caption = React.useMemo(
    () =>
      captionIris(
        data
          ? [
              ...data.domain,
              ...data.range,
              ...[data.subjectClasses, data.objectClasses, data.datatypes].flatMap((e) =>
                e.rows.map((r) => r.iri),
              ),
            ]
          : [],
      ),
    [data],
  );

  return (
    <section aria-label={`Predicate ${iri}`} className="space-y-3 text-xs" data-predicate-detail={iri}>
      <div className="flex items-start gap-2">
        <h3 className="min-w-0 flex-1 break-all font-mono text-xs">{iri}</h3>
        <Button
          size="sm"
          variant="outline"
          onClick={() =>
            workbench?.openWith({ tool: "browse", scope, filters: [{ kind: "predicate", iri }] })
          }
          data-open-browse
        >
          <Compass aria-hidden /> Browse resources
        </Button>
      </div>
      <TaskError message={error} />
      {data ? (
        <div {...staleProps(pending)}>
          {data.declaredTruncated ? (
            <CutNotice data-declared-truncated>
              Only the first {DECLARED_LIMIT} declared domains and ranges are shown.
            </CutNotice>
          ) : null}
          <div className="grid items-start gap-3 lg:grid-cols-[1fr_auto_1fr]">
            <EndPanel title="Subjects" total={data.subjects} declaredName="rdfs:domain" declared={data.domain} caption={caption}>
              <EndList title="Classes seen" end={data.subjectClasses} caption={caption} empty="No subject has a class." />
            </EndPanel>
            <ArrowRight className="mt-6 hidden size-4 text-muted-foreground lg:block" aria-hidden />
            <EndPanel title="Values" total={data.objects} declaredName="rdfs:range" declared={data.range} caption={caption}>
              <EndList title="Classes seen" end={data.objectClasses} caption={caption} empty="No value has a class." />
              <EndList title="Datatypes seen" end={data.datatypes} caption={caption} empty="No literal values." />
            </EndPanel>
          </div>
        </div>
      ) : null}
    </section>
  );
}

function EndPanel({
  title,
  total,
  declaredName,
  declared,
  caption,
  children,
}: {
  title: string;
  total: number;
  declaredName: string;
  declared: readonly string[];
  caption: (iri: string) => string;
  children: React.ReactNode;
}) {
  return (
    <section className="min-w-0 space-y-3 rounded-md border bg-card p-3" aria-label={title} data-predicate-end={title}>
      <h4 className="flex justify-between text-xs font-medium">
        {title}
        <span className="tabular font-normal text-muted-foreground">{total.toLocaleString()} distinct</span>
      </h4>
      <p className="break-all">
        <span className="text-muted-foreground">Declared {declaredName}: </span>
        {declared.length === 0 ? "none" : declared.map(caption).join(", ")}
      </p>
      {children}
    </section>
  );
}

function EndList({
  title,
  end,
  caption,
  empty,
}: {
  title: string;
  end: Bounded<CountedIri>;
  caption: (iri: string) => string;
  empty: string;
}) {
  return (
    <div>
      <h5 className="text-[11px] text-muted-foreground">
        {title}
        {end.truncated ? ` (top ${END_LIMIT})` : ""}
      </h5>
      {end.rows.length === 0 ? (
        <p>{empty}</p>
      ) : (
        <ul>
          {end.rows.map(({ iri, count }) => (
            <li key={iri} className="py-1">
              <span className="flex gap-2">
                <IriText iri={iri} caption={caption(iri)} className="flex-1" />
                <span className="tabular">{count.toLocaleString()}</span>
              </span>
              <CountBar count={count} max={end.rows[0].count} />
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}
