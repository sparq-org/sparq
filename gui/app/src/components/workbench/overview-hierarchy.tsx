"use client";

// (#2703) The class-hierarchy view: nested bubbles sized by instance count beside an indented
// tree table holding the same classes and numbers. The bubbles show proportion and grouping at a
// glance; the table is the exact, readable and screen-reader form, and each selects in the other.

import * as React from "react";
import { Compass, DatabaseZap } from "lucide-react";

import {
  activateOnKey,
  CountBar,
  IriText,
  staleProps,
  TaskError,
  useMarks,
  type Explorer,
} from "@/components/workbench/explore-ui";
import { useWorkbench } from "@/components/workbench/workbench-context";
import { Button } from "@/components/ui/button";
import { resourcePageQuery, type BrowseFilter } from "@/lib/browse-query";
import { packHierarchy, type PackedCircle, type PackInput } from "@/lib/circle-pack";
import {
  bounded,
  captionIris,
  chooseLabels,
  countOf,
  iriOf,
  labelsQuery,
  type Bounded,
} from "@/lib/explore-query";
import {
  findClass,
  flattenTree,
  subtreeIris,
  type ClassNode,
} from "@/lib/overview-model";
import { instanceSampleQuery, instanceTotalQuery } from "@/lib/overview-query";
import { useStoreTask } from "@/lib/store-reader";
import { cn } from "@/lib/utils";

/** What the hierarchy view draws, computed once per store and scope by the tool. */
export interface ClassOverview {
  tree: ClassNode[];
  classes: number;
  resources: number;
  classesTruncated: boolean;
  linksTruncated: boolean;
}

export const CLASS_LIMIT = 150;
export const SUBCLASS_LIMIT = 2_000;
const TREE_ROWS = 200;
const INSTANCE_SAMPLE = 10;

const instances = (n: number) => `${n.toLocaleString()} ${n === 1 ? "instance" : "instances"}`;

export function ClassHierarchyView({
  overview,
  pending,
  explorer,
}: {
  overview: ClassOverview;
  pending: boolean;
  explorer: Explorer;
}) {
  const [selectedIri, setSelected] = React.useState<string | null>(null);
  const [rowLimit, setRowLimit] = React.useState(TREE_ROWS);
  const { tree } = overview;
  const rows = React.useMemo(() => flattenTree(tree), [tree]);
  const caption = React.useMemo(() => captionIris(rows.map((r) => r.node.iri)), [rows]);
  const selected = selectedIri === null ? null : findClass(tree, selectedIri);
  const largest = Math.max(0, ...rows.map((r) => r.node.count ?? 0));

  return (
    <div className="flex h-full min-h-0">
      <div className="flex min-w-0 flex-1 flex-col overflow-auto p-3">
        <div {...staleProps(pending)}>
          <BubbleChart tree={tree} caption={caption} selected={selectedIri} onSelect={setSelected} />
        </div>
      </div>
      <div className="flex w-[26rem] shrink-0 flex-col overflow-y-auto border-l">
        {selected ? (
          <ClassDetail key={selected.iri} node={selected} caption={caption} explorer={explorer} />
        ) : (
          <p className="border-b p-3 text-xs text-muted-foreground">
            Select a class to see its instances.
          </p>
        )}
        <div {...staleProps(pending)}>
          <table className="w-full border-collapse text-xs" data-class-table>
            <caption className="px-3 py-1.5 text-left text-[11px] text-muted-foreground">
              Classes by number of direct instances
            </caption>
            <thead>
              <tr className="border-y text-left text-[11px] text-muted-foreground">
                <th scope="col" className="px-3 py-1 font-medium">Class</th>
                <th scope="col" className="w-28 px-3 py-1 text-right font-medium">Instances</th>
              </tr>
            </thead>
            <tbody>
              {rows.slice(0, rowLimit).map(({ node, depth }) => (
                <tr key={node.iri} className={cn("border-b", node.iri === selectedIri && "bg-primary/10")}>
                  <td className="px-3 py-1" style={{ paddingLeft: `${0.75 + depth}rem` }}>
                    <button
                      type="button"
                      className="flex max-w-64 rounded text-left hover:underline focus-visible:ring-2 focus-visible:ring-ring"
                      aria-pressed={node.iri === selectedIri}
                      onClick={() => setSelected(node.iri)}
                      data-class={node.iri}
                    >
                      <IriText iri={node.iri} caption={caption(node.iri)} />
                      {depth > 0 ? <span className="sr-only"> (level {depth + 1})</span> : null}
                    </button>
                  </td>
                  <td className="tabular px-3 py-1 text-right" data-class-count={node.iri}>
                    {node.count === null ? (
                      <span title={`Not among the ${CLASS_LIMIT} largest classes`}>not counted</span>
                    ) : (
                      node.count.toLocaleString()
                    )}
                    <CountBar count={node.count ?? 0} max={largest} />
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
          {rows.length > rowLimit ? (
            <Button size="sm" variant="ghost" className="m-2" onClick={() => setRowLimit((n) => n + TREE_ROWS)}>
              Show more ({(rows.length - rowLimit).toLocaleString()} left)
            </Button>
          ) : null}
        </div>
      </div>
    </div>
  );
}

const SIZE = 480;
/** Below this radius a bubble would vanish, so it is drawn at this size instead. */
const MIN_RADIUS = 2.5;
/** Smallest pointer target. */
const HIT_RADIUS = 10;
/** Average glyph width at the label size, in chart units; labels that do not fit are not drawn. */
const LABEL_SIZE = 10;
const GLYPH = LABEL_SIZE * 0.56;

function toPack(node: ClassNode): PackInput {
  return { id: node.iri, value: node.count ?? 0, children: node.children.map(toPack) };
}

function BubbleChart({
  tree,
  caption,
  selected,
  onSelect,
}: {
  tree: readonly ClassNode[];
  caption: (iri: string) => string;
  selected: string | null;
  onSelect: (iri: string) => void;
}) {
  const { rings, bubbles } = React.useMemo(() => {
    const circles = packHierarchy(tree.map(toPack), SIZE - 4);
    return {
      rings: circles.filter((c) => c.kind === "ring"),
      bubbles: circles.filter((c) => c.kind === "bubble"),
    };
  }, [tree]);
  const counts = React.useMemo(
    () => new Map(flattenTree(tree).map(({ node }) => [node.iri, node.count ?? 0])),
    [tree],
  );
  const mark = useMarks(bubbles.length);
  const [pointed, setPointed] = React.useState<string | null>(null);
  const readout = pointed ?? selected;

  if (bubbles.length === 0) {
    return <p className="p-3 text-sm text-muted-foreground">No class has a direct instance.</p>;
  }
  return (
    <figure className="mx-auto max-w-[620px]">
      <figcaption className="text-xs text-muted-foreground">
        Bubble area is the number of direct instances. An outline groups a class with its
        subclasses; its size has no meaning.
      </figcaption>
      {/* The pointed-at class in full, so small bubbles need no label. Marks carry the same text. */}
      <p className="mt-1 h-4 truncate text-xs" aria-hidden data-bubble-readout>
        {readout !== null && counts.has(readout) ? (
          <>
            <strong className="tabular font-semibold">{instances(counts.get(readout)!)}</strong>{" "}
            <span className="text-muted-foreground">{readout}</span>
          </>
        ) : null}
      </p>
      <svg
        viewBox={`-2 -2 ${SIZE} ${SIZE}`}
        className="mt-1 h-auto max-h-[calc(100vh-15rem)] w-full"
        role="group"
        aria-label="Classes as bubbles sized by instance count. Use the arrow keys to move between them."
        data-bubble-chart
      >
        {rings.map((ring) => (
          <circle
            key={ring.id}
            cx={ring.x}
            cy={ring.y}
            r={ring.r}
            fill="var(--foreground)"
            fillOpacity={0.03}
            stroke="var(--border)"
            aria-hidden
          />
        ))}
        {bubbles.map((bubble, i) => {
          const isSelected = bubble.id === selected;
          const { onKeyDown, ref, ...focus } = mark(i);
          return (
            <g
              key={bubble.id}
              ref={ref}
              {...focus}
              role="button"
              aria-pressed={isSelected}
              aria-label={`${caption(bubble.id)}, ${instances(counts.get(bubble.id) ?? 0)}`}
              className="group cursor-pointer outline-none"
              onClick={() => onSelect(bubble.id)}
              onKeyDown={(e) => {
                onKeyDown(e);
                activateOnKey(e, () => onSelect(bubble.id));
              }}
              onPointerEnter={() => setPointed(bubble.id)}
              onPointerLeave={() => setPointed(null)}
              onFocus={() => {
                focus.onFocus();
                setPointed(bubble.id);
              }}
              onBlur={() => setPointed(null)}
              data-bubble={bubble.id}
            >
              <circle cx={bubble.x} cy={bubble.y} r={Math.max(bubble.r, HIT_RADIUS)} fill="transparent" />
              <circle
                cx={bubble.x}
                cy={bubble.y}
                r={Math.max(bubble.r, MIN_RADIUS)}
                fill="color-mix(in oklch, var(--primary) 30%, var(--card))"
                stroke={isSelected ? "var(--foreground)" : "var(--primary)"}
                strokeWidth={isSelected ? 3 : 1}
                className="group-hover:stroke-[2.5] group-focus-visible:stroke-foreground group-focus-visible:stroke-[2.5] group-focus-visible:[stroke-dasharray:4_2]"
              />
              <BubbleLabel bubble={bubble} text={caption(bubble.id)} count={counts.get(bubble.id) ?? 0} />
            </g>
          );
        })}
      </svg>
    </figure>
  );
}

function BubbleLabel({ bubble, text, count }: { bubble: PackedCircle; text: string; count: number }) {
  const room = bubble.r * 2 - 8;
  if (bubble.r < LABEL_SIZE || text.length * GLYPH > room) return null;
  const number = count.toLocaleString();
  const showCount = bubble.r > LABEL_SIZE * 2;
  return (
    <text
      x={bubble.x}
      y={bubble.y}
      fontSize={LABEL_SIZE}
      textAnchor="middle"
      className="pointer-events-none fill-foreground"
      aria-hidden
    >
      <tspan x={bubble.x} dy={showCount ? "-0.1em" : "0.35em"}>
        {text}
      </tspan>
      {showCount ? (
        <tspan x={bubble.x} dy="1.2em" className="tabular">
          {number}
        </tspan>
      ) : null}
    </text>
  );
}

interface ClassDetailData {
  withSubclasses: number | null;
  sample: Bounded<string>;
  labels: ReadonlyMap<string, string>;
}

/** One class: totals, its place in the hierarchy, a sample of instances, and where to go next. */
function ClassDetail({
  node,
  caption,
  explorer,
}: {
  node: ClassNode;
  caption: (iri: string) => string;
  explorer: Explorer;
}) {
  const workbench = useWorkbench();
  const { reader, scope, active } = explorer;
  const filters = React.useMemo<BrowseFilter[]>(() => [{ kind: "class", iri: node.iri }], [node.iri]);

  const task = React.useMemo(() => {
    if (!reader) return null;
    return async (signal: AbortSignal): Promise<ClassDetailData> => {
      const below = subtreeIris(node);
      const total =
        below.length > 1 ? await reader.select(instanceTotalQuery(scope, below), signal) : null;
      const page = await reader.select(
        instanceSampleQuery(scope, node.iri, INSTANCE_SAMPLE + 1),
        signal,
      );
      const sample = bounded(page.flatMap((row) => iriOf(row, "s") ?? []), INSTANCE_SAMPLE);
      const labels =
        sample.rows.length > 0 ? await reader.select(labelsQuery(scope, sample.rows, 500), signal) : [];
      return {
        withSubclasses: total ? countOf(total[0]) : null,
        sample,
        labels: chooseLabels(labels),
      };
    };
  }, [reader, scope, node]);
  const { data, pending, error } = useStoreTask(task, active);

  return (
    <section className="space-y-2 border-b p-3 text-xs" aria-label={`Class ${caption(node.iri)}`} data-class-detail>
      <h3 className="break-all text-sm font-medium">{caption(node.iri)}</h3>
      <p className="break-all font-mono text-[11px] text-muted-foreground">{node.iri}</p>
      <p>
        {node.count === null ? "Direct instances not counted" : instances(node.count)}
        {data?.withSubclasses != null ? (
          <span data-class-with-subclasses>
            , {data.withSubclasses.toLocaleString()} with subclasses
          </span>
        ) : null}
      </p>
      {node.parents.length > 0 ? (
        <p className="break-all text-muted-foreground">
          Subclass of {node.parents.map(caption).join(", ")}
        </p>
      ) : null}
      <div className="flex gap-1.5">
        <Button
          size="sm"
          onClick={() => workbench?.openWith({ tool: "browse", scope, filters })}
          data-open-browse
        >
          <Compass aria-hidden /> Browse instances
        </Button>
        <Button
          size="sm"
          variant="outline"
          onClick={() =>
            workbench?.openWith({
              tool: "query",
              query: resourcePageQuery({ scope, filters, matches: null }, 100),
            })
          }
          data-open-query
        >
          <DatabaseZap aria-hidden /> Open as query
        </Button>
      </div>
      <TaskError message={error} />
      {data && data.sample.rows.length > 0 ? (
        <ul {...staleProps(pending)} data-class-instances>
          {data.sample.rows.map((iri) => (
            <li key={iri} className="flex">
              <button
                type="button"
                className="flex min-w-0 rounded py-0.5 text-left text-primary hover:underline focus-visible:ring-2 focus-visible:ring-ring"
                onClick={() => workbench?.openWith({ tool: "browse", scope, filters, entity: iri })}
              >
                <IriText iri={iri} caption={data.labels.get(iri) ?? iri} />
              </button>
            </li>
          ))}
          {data.sample.truncated ? (
            <li className="text-muted-foreground">First {INSTANCE_SAMPLE}. Browse to see them all.</li>
          ) : null}
        </ul>
      ) : null}
    </section>
  );
}
