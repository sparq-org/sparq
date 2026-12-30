"use client";

// The shared node-link renderer: the CONSTRUCT / DESCRIBE result view (graph-view.tsx) and the
// graph lens (graph-lens-view.tsx) both draw with it. It gets nodes, edges and positions, and
// owns only what is about looking and moving around: keyboard movement, the annotation popover,
// scrolling and fitting. Every caption is a React text node, so markup in the data stays text.
//
// Nothing here animates, so there is nothing to turn off for reduced motion.

import * as React from "react";

import { Button } from "@/components/ui/button";
import {
  edgeBows,
  edgePath,
  layoutBounds,
  pointInDirection,
  type ArrowKey,
  type Bounds,
  type Outline,
  type Point,
} from "@/lib/graph-layout";
import {
  countAnnotationFacts,
  edgeCaption,
  graphTermLabel,
  type Annotation,
  type GraphEdge,
  type GraphNode,
} from "@/lib/graph-model";
import type { Mark, MarkShape } from "@/lib/graph-lens-style";
import { cn } from "@/lib/utils";

export interface CanvasNode {
  node: GraphNode;
  label: string;
  mark: Mark;
  radius: number;
  /** Everything known about the node in words: its accessible name and its hover title. */
  description: string;
  /** Whether the node's neighbours are shown. Absent when it cannot be opened. */
  state?: "open" | "closed" | "loading";
  selected?: boolean;
}

export interface CanvasEdge {
  edge: GraphEdge;
  label: string;
  width: number;
  /** Set for an edge the active inference regime added: opens its derivation. */
  onExplain?: () => void;
}

const LITERAL_PAD = 8;

function isBox(node: GraphNode): boolean {
  return node.term.kind === "literal" || node.term.kind === "triple";
}

function outlineOf(n: CanvasNode): Outline {
  if (!isBox(n.node)) return { halfWidth: n.radius + 3, halfHeight: n.radius + 3 };
  const width = Math.min(130, Array.from(n.label).length * 5.4 + 2 * LITERAL_PAD);
  return { halfWidth: width / 2 + 2, halfHeight: 12 };
}

/** A mark of about the same area for every shape. */
export function MarkGlyph({ shape, color, r }: Mark & { r: number }) {
  const polygon = (points: [number, number][]) => (
    <polygon points={points.map(([x, y]) => `${x * r},${y * r}`).join(" ")} fill={color} />
  );
  const shapes: Record<MarkShape, () => React.ReactElement> = {
    circle: () => <circle r={r} fill={color} />,
    ring: () => <circle r={r - 1} fill="var(--background)" stroke={color} strokeWidth={2} />,
    square: () => (
      <rect x={-0.89 * r} y={-0.89 * r} width={1.78 * r} height={1.78 * r} rx={1.5} fill={color} />
    ),
    triangle: () => polygon([[0, -1.3], [1.3, 0.95], [-1.3, 0.95]]),
    "triangle-down": () => polygon([[0, 1.3], [1.3, -0.95], [-1.3, -0.95]]),
    diamond: () => polygon([[0, -1.28], [1.28, 0], [0, 1.28], [-1.28, 0]]),
    cross: () =>
      polygon([
        [-0.42, -1.2], [0.42, -1.2], [0.42, -0.42], [1.2, -0.42], [1.2, 0.42], [0.42, 0.42],
        [0.42, 1.2], [-0.42, 1.2], [-0.42, 0.42], [-1.2, 0.42], [-1.2, -0.42], [-0.42, -0.42],
      ]),
  };
  return shapes[shape]();
}

/** The facts stated about a triple, with annotations on those facts nested below them. */
export function AnnotationFacts({ annotations }: { annotations: readonly Annotation[] }) {
  return (
    <ul className="space-y-1">
      {annotations.map(({ reifier, facts }) => (
        <li key={reifier.nt} data-annotation={reifier.nt}>
          {reifier.kind !== "bnode" && (
            <span className="text-muted-foreground" title={reifier.nt}>
              {graphTermLabel(reifier)}
            </span>
          )}
          {facts.length === 0 ? (
            <p className="text-muted-foreground">Described, with no further facts.</p>
          ) : (
            <ul>
              {facts.map((fact) => (
                <li key={`${fact.p.nt} ${fact.o.nt}`} data-annotation-fact>
                  <span className="text-muted-foreground">{graphTermLabel(fact.p)}</span>{" "}
                  <span className="break-words" title={fact.o.nt}>
                    {graphTermLabel(fact.o)}
                  </span>
                  {fact.annotations.length > 0 && (
                    <div className="ml-1 border-l pl-2">
                      <AnnotationFacts annotations={fact.annotations} />
                    </div>
                  )}
                </li>
              ))}
            </ul>
          )}
        </li>
      ))}
    </ul>
  );
}

function CutNote({ edge }: { edge: GraphEdge }) {
  if (!edge.annotationsCut) return null;
  return <p className="text-muted-foreground">Some annotations are not shown here.</p>;
}

/** Only what was read is known: in a result that was cut, the statement can be in the rest. */
function notStated(partial: boolean): string {
  return partial ? " (described, not stated in the part shown)" : " (described, not stated)";
}

interface EdgesProps {
  edges: readonly CanvasEdge[];
  /** The edges come from a part of the result. */
  partial?: boolean;
}

/** The same graph as text: every link with its annotations. The alternative to the picture. */
export function GraphLinkList({ edges, partial = false }: EdgesProps) {
  return (
    <ul className="space-y-1 text-xs" data-graph-links>
      {edges.map(({ edge, onExplain }) => (
        <li key={edge.key}>
          {edgeCaption(edge)}
          {!edge.asserted && <span className="text-muted-foreground">{notStated(partial)}</span>}
          {onExplain && <span className="text-muted-foreground"> (inferred)</span>}
          {edge.annotations.length > 0 && (
            <div className="ml-4 border-l pl-2">
              <AnnotationFacts annotations={edge.annotations} />
              <CutNote edge={edge} />
            </div>
          )}
        </li>
      ))}
    </ul>
  );
}

/** At least `size`, centred on the first node, so that small graphs do not shift as they grow. */
function roomyArea(bounds: Bounds, size: { width: number; height: number }): Bounds {
  const minX = Math.min(bounds.minX, -size.width / 2);
  const minY = Math.min(bounds.minY, -size.height / 2);
  return {
    minX,
    minY,
    width: Math.max(bounds.minX + bounds.width, size.width / 2) - minX,
    height: Math.max(bounds.minY + bounds.height, size.height / 2) - minY,
  };
}

const ARROW_KEYS = ["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown"];

export interface GraphCanvasProps {
  nodes: readonly CanvasNode[];
  edges: readonly CanvasEdge[];
  positions: ReadonlyMap<string, Point>;
  /** The graph is a part of the result. */
  partial?: boolean;
  /** Makes the nodes buttons. */
  onNodeActivate?: (key: string) => void;
  /** Start scaled down to the available width instead of at actual size. */
  initialFit?: boolean;
  /** The legend, shown below the drawing. */
  children?: React.ReactNode;
}

export function GraphCanvas({
  nodes,
  edges,
  positions,
  partial = false,
  onNodeActivate,
  initialFit = false,
  children,
}: GraphCanvasProps) {
  const uid = React.useId();
  const [fit, setFit] = React.useState(initialFit);
  const [viewSize, setViewSize] = React.useState({ width: 0, height: 0 });
  const scrollerRef = React.useRef<HTMLDivElement>(null);
  const contentRef = React.useRef<HTMLDivElement>(null);
  const [popover, setPopover] = React.useState<{ key: string; style: React.CSSProperties } | null>(
    null,
  );
  // One Tab stop for the whole drawing; arrow keys move inside it.
  const [activeId, setActiveId] = React.useState<string | null>(null);
  const itemRefs = React.useRef(new Map<string, SVGGElement>());

  const drawnEdges = React.useMemo(() => {
    const byKey = new Map(nodes.map((n) => [n.node.key, n]));
    const bows = edgeBows(edges.map((e) => e.edge));
    return edges.flatMap((e, i) => {
      const from = byKey.get(e.edge.from);
      const to = byKey.get(e.edge.to);
      const a = positions.get(e.edge.from);
      const b = positions.get(e.edge.to);
      if (!from || !to || !a || !b) return [];
      return [{ ...e, ...edgePath(a, b, bows[i], outlineOf(from), outlineOf(to)) }];
    });
  }, [nodes, edges, positions]);

  const tight = React.useMemo(() => layoutBounds(positions.values()), [positions]);
  const area = fit ? tight : roomyArea(tight, viewSize);

  // Measured once, when the drawing appears.
  const measure = React.useCallback((el: HTMLDivElement | null) => {
    scrollerRef.current = el;
    if (el) setViewSize({ width: el.clientWidth, height: el.clientHeight });
  }, []);

  // Keep the picture still when it grows to the left or upwards, and start at its first node.
  const areaRef = React.useRef<{ minX: number; minY: number } | null>(null);
  const { minX, minY } = area;
  React.useLayoutEffect(() => {
    const el = scrollerRef.current;
    if (!el || fit || viewSize.width === 0) {
      areaRef.current = null;
      return;
    }
    const before = areaRef.current;
    el.scrollLeft = before ? el.scrollLeft + before.minX - minX : -minX - viewSize.width / 2;
    el.scrollTop = before ? el.scrollTop + before.minY - minY : -minY - viewSize.height / 2;
    areaRef.current = { minX, minY };
  }, [fit, minX, minY, viewSize]);

  const items = React.useMemo(() => {
    const list: { id: string; at: Point }[] = [];
    if (onNodeActivate) {
      for (const { node } of nodes) {
        const at = positions.get(node.key);
        if (at) list.push({ id: `node ${node.key}`, at });
      }
    }
    for (const { edge, mid, onExplain } of drawnEdges) {
      if (onExplain) list.push({ id: `edge ${edge.key}`, at: mid });
      if (edge.annotations.length > 0) {
        list.push({ id: `badge ${edge.key}`, at: { x: mid.x, y: mid.y + 10 } });
      }
    }
    return list;
  }, [nodes, positions, drawnEdges, onNodeActivate]);
  const tabStop = items.some((it) => it.id === activeId) ? activeId : items[0]?.id;

  const itemProps = (id: string) => ({
    ref: (el: SVGGElement | null) => {
      if (el) itemRefs.current.set(id, el);
      else itemRefs.current.delete(id);
    },
    tabIndex: id === tabStop ? 0 : -1,
    onFocus: () => setActiveId(id),
  });

  const onKeyDown = (e: React.KeyboardEvent) => {
    if (e.key === "Escape" && popover) {
      e.preventDefault();
      setPopover(null);
      return;
    }
    // Alt+Left is the browser's Back: a modified key is not ours.
    if (e.altKey || e.ctrlKey || e.metaKey) return;
    const current = items.findIndex((it) => it.id === tabStop);
    let next = -1;
    if (ARROW_KEYS.includes(e.key)) {
      next = pointInDirection(items.map((it) => it.at), current, e.key as ArrowKey);
    } else if (e.key === "Home") next = 0;
    else if (e.key === "End") next = items.length - 1;
    if (next < 0) return;
    e.preventDefault();
    const el = itemRefs.current.get(items[next].id);
    el?.focus({ preventScroll: true });
    el?.scrollIntoView({ block: "nearest", inline: "nearest" });
  };

  const activateOnKey = (action: () => void) => (e: React.KeyboardEvent) => {
    if (e.key !== "Enter" && e.key !== " ") return;
    e.preventDefault();
    action();
  };

  const showPopover = (key: string, badge: Element) => {
    const content = contentRef.current;
    if (!content) return;
    const box = badge.getBoundingClientRect();
    const frame = content.getBoundingClientRect();
    // Keep it inside the part of the drawing that is scrolled into view.
    const view = content.parentElement?.getBoundingClientRect() ?? frame;
    const left = Math.max(
      Math.max(view.left, frame.left),
      Math.min(box.left, Math.min(view.right, frame.right) - 300),
    ) - frame.left;
    // Open towards the middle of the drawing, touching the badge so the pointer can reach it.
    const style =
      box.top - frame.top < frame.height / 2
        ? { left, top: box.bottom - frame.top }
        : { left, bottom: frame.bottom - box.top };
    setPopover({ key, style });
  };
  const popoverId = `${uid}-annotations`;
  const hidePopover = (e: React.PointerEvent) => {
    const to = e.relatedTarget;
    if (to instanceof Element && to.closest("[data-annotation-keep]")) return;
    setPopover(null);
  };
  const popoverEdge = popover && drawnEdges.find((e) => e.edge.key === popover.key)?.edge;

  const interactive = items.length > 0;
  const summary = `Node-link graph of ${nodes.length} nodes and ${edges.length} links.`;

  return (
    <div className="flex min-h-0 min-w-0 flex-1 flex-col">
      <div
        ref={measure}
        className="min-h-0 flex-1 overflow-auto"
        data-graph-scroller
        // A drawing without controls has nothing to focus, so the keyboard scrolls the box itself.
        {...(!interactive && { tabIndex: 0, role: "group", "aria-label": "Graph drawing" })}
      >
        <div ref={contentRef} className={cn("relative mx-auto min-h-full", !fit && "w-max")}>
          <svg
            viewBox={`${area.minX} ${area.minY} ${area.width} ${area.height}`}
            className="mx-auto block"
            style={
              fit
                ? { width: "100%", maxWidth: area.width, height: "auto" }
                : { width: area.width, height: area.height }
            }
            // An image has no parts to a screen reader, so a drawing with controls is a group.
            role={interactive ? "group" : "img"}
            aria-label={
              interactive ? `${summary} Use the arrow keys to move between its parts.` : summary
            }
            onKeyDown={onKeyDown}
          >
            <defs>
              {["muted-foreground", "primary"].map((color) => (
                <marker
                  key={color}
                  id={`${uid}-arrow-${color}`}
                  viewBox="0 0 10 10"
                  refX="9"
                  refY="5"
                  markerWidth="7"
                  markerHeight="7"
                  markerUnits="userSpaceOnUse"
                  orient="auto"
                >
                  <path d="M 0 0 L 10 5 L 0 10 z" fill={`var(--${color})`} />
                </marker>
              ))}
            </defs>

            {drawnEdges.map(({ edge, label, width, onExplain, d, mid }) => {
              const color = onExplain ? "primary" : "muted-foreground";
              return (
                <g
                  key={edge.key}
                  data-graph-edge={`${edge.s.nt} ${edge.p.nt} ${edge.o.nt}`}
                  data-asserted={edge.asserted}
                  {...(onExplain && {
                    ...itemProps(`edge ${edge.key}`),
                    role: "button",
                    className: "group/item cursor-pointer outline-none",
                    onClick: onExplain,
                    onKeyDown: activateOnKey(onExplain),
                    "data-entailed-edge": true,
                    "aria-label": `Inferred: ${edgeCaption(edge)}. Press Enter to see why.`,
                  })}
                >
                  <title>
                    {onExplain
                      ? "Inferred, not asserted. Click to see the derivation."
                      : `${edgeCaption(edge)}${edge.asserted ? "" : notStated(partial)}`}
                  </title>
                  {onExplain && (
                    <path
                      d={d}
                      fill="none"
                      stroke="var(--ring)"
                      strokeWidth={10}
                      className="opacity-0 group-focus-visible/item:opacity-40"
                    />
                  )}
                  <path
                    d={d}
                    fill="none"
                    stroke={`var(--${color})`}
                    strokeOpacity={onExplain ? 1 : 0.6}
                    strokeWidth={width}
                    strokeDasharray={edge.asserted ? (onExplain ? "4 3" : undefined) : "1.5 4"}
                    strokeLinecap={edge.asserted ? undefined : "round"}
                    markerEnd={`url(#${uid}-arrow-${color})`}
                  />
                  <text
                    x={mid.x}
                    y={mid.y - 3}
                    className={cn("sq-graph-caption", onExplain ? "fill-primary" : "fill-muted-foreground")}
                    fontSize={10}
                    textAnchor="middle"
                  >
                    {label}
                  </text>
                </g>
              );
            })}

            {nodes.map((n) => {
              const { key, term } = n.node;
              const at = positions.get(key);
              if (!at) return null;
              const { halfWidth, halfHeight } = outlineOf(n);
              return (
                <g
                  key={key}
                  transform={`translate(${at.x} ${at.y})`}
                  data-graph-node={term.nt}
                  data-shape={isBox(n.node) ? "box" : n.mark.shape}
                  {...(onNodeActivate && {
                    ...itemProps(`node ${key}`),
                    role: "button",
                    className: "group/item cursor-pointer outline-none",
                    onClick: () => onNodeActivate(key),
                    onKeyDown: activateOnKey(() => onNodeActivate(key)),
                    "aria-label": n.description,
                    "aria-expanded": n.state && n.state === "open",
                    "aria-busy": n.state === "loading" || undefined,
                    "aria-current": n.selected || undefined,
                  })}
                >
                  <title>{n.description}</title>
                  {onNodeActivate && (
                    <rect
                      x={-halfWidth - 4}
                      y={-halfHeight - 4}
                      width={2 * halfWidth + 8}
                      height={2 * halfHeight + 8}
                      rx={6}
                      // Also the hit area, larger than the mark.
                      fill="transparent"
                      stroke="var(--ring)"
                      strokeWidth={2}
                      strokeOpacity={n.selected ? 1 : 0}
                      className="group-focus-visible/item:[stroke-dasharray:3_2] group-focus-visible/item:[stroke-opacity:1]"
                    />
                  )}
                  {isBox(n.node) ? (
                    <>
                      <rect
                        x={-halfWidth + 2}
                        y={-halfHeight + 2}
                        width={2 * halfWidth - 4}
                        height={2 * halfHeight - 4}
                        rx={4}
                        fill="var(--accent)"
                        stroke="var(--border)"
                      />
                      <text
                        className="fill-accent-foreground"
                        fontSize={10}
                        textAnchor="middle"
                        dominantBaseline="central"
                      >
                        {n.label}
                      </text>
                    </>
                  ) : (
                    <>
                      <MarkGlyph {...n.mark} r={n.radius} />
                      <text
                        y={-n.radius - 7}
                        className="sq-graph-caption fill-foreground"
                        fontSize={11}
                        textAnchor="middle"
                      >
                        {n.label}
                      </text>
                    </>
                  )}
                  {n.state && (
                    <text
                      x={halfWidth + 2}
                      y={4}
                      className="sq-graph-caption fill-muted-foreground"
                      fontSize={12}
                      aria-hidden="true"
                    >
                      {{ open: "−", closed: "+", loading: "…" }[n.state]}
                    </text>
                  )}
                </g>
              );
            })}

            {/* Badges last, so that nothing covers them. */}
            {drawnEdges.map(({ edge, mid }) => {
              if (edge.annotations.length === 0) return null;
              const count = countAnnotationFacts(edge.annotations);
              const text = `${count}${edge.annotationsCut ? "+" : ""}`;
              return (
                <g
                  key={edge.key}
                  {...itemProps(`badge ${edge.key}`)}
                  transform={`translate(${mid.x} ${mid.y + 9})`}
                  className="group/item cursor-help outline-none"
                  role="button"
                  aria-label={`Annotations on ${edgeCaption(edge)}: ${text}`}
                  aria-describedby={popover?.key === edge.key ? popoverId : undefined}
                  data-annotation-badge={`${edge.s.nt} ${edge.p.nt} ${edge.o.nt}`}
                  data-annotation-keep
                  onPointerEnter={(e) => showPopover(edge.key, e.currentTarget)}
                  onPointerLeave={hidePopover}
                  onClick={(e) => showPopover(edge.key, e.currentTarget)}
                  onKeyDown={(e) => activateOnKey(() => showPopover(edge.key, e.currentTarget))(e)}
                  onFocus={(e) => {
                    setActiveId(`badge ${edge.key}`);
                    showPopover(edge.key, e.currentTarget);
                  }}
                  onBlur={() => setPopover(null)}
                >
                  <rect
                    x={-15}
                    y={-8}
                    width={30}
                    height={16}
                    rx={8}
                    fill="var(--card)"
                    stroke="var(--foreground)"
                    className="group-focus-visible/item:stroke-ring group-focus-visible/item:[stroke-width:3]"
                  />
                  <text
                    className="fill-foreground"
                    fontSize={10}
                    textAnchor="middle"
                    dominantBaseline="central"
                    aria-hidden="true"
                  >
                    ✎ {text}
                  </text>
                </g>
              );
            })}
          </svg>
          {popover && popoverEdge && (
            <div
              id={popoverId}
              role="tooltip"
              style={popover.style}
              className="absolute z-10 max-h-56 w-72 overflow-auto rounded-md border bg-popover p-2 text-xs text-popover-foreground shadow-md"
              data-annotation-popover
              data-annotation-keep
              onPointerLeave={hidePopover}
            >
              <p className="mb-1 font-medium">{edgeCaption(popoverEdge)}</p>
              <AnnotationFacts annotations={popoverEdge.annotations} />
              <CutNote edge={popoverEdge} />
            </div>
          )}
        </div>
      </div>
      <div className="flex flex-wrap items-center gap-x-3 gap-y-1 border-t bg-card px-3 py-1 text-[11px] text-muted-foreground">
        {children}
        <Button
          type="button"
          variant="outline"
          size="sm"
          className="ml-auto h-6 px-2 text-[11px]"
          aria-pressed={fit}
          onClick={() => setFit((on) => !on)}
        >
          Fit to width
        </Button>
      </div>
    </div>
  );
}

/** Legend entries for what the drawing itself uses, shown only when present. */
export function EdgeLegend({ edges, partial = false }: EdgesProps) {
  return (
    <>
      {edges.some((e) => e.edge.annotations.length > 0) && (
        <span>✎ marks an annotated link: point at it or focus it to read the annotations.</span>
      )}
      {edges.some((e) => !e.edge.asserted) && (
        <span data-graph-unasserted-legend>
          Dotted links are described by an annotation, but not stated as facts in{" "}
          {partial ? "the part of the result that was read" : "this result"}.
        </span>
      )}
    </>
  );
}
