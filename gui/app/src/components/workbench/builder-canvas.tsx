"use client";

// (#2700) The builder's drawing: one box per term, one arrow per statement between terms. It is
// one of two views of the same model (builder-list.tsx is the other), and everything it does by
// dragging can be done in the form beside it.

import * as React from "react";

import { abbreviateIri } from "@/lib/iri-label";
import { captionIris } from "@/lib/explore-query";
import {
  classesOf,
  detailText,
  groupLabel,
  nodeDetails,
  REQUIRED,
  type BuilderModel,
  type BuilderNode,
  type NodeDetail,
  type NodeTerm,
  type Statement,
} from "@/lib/builder-model";
import { NODE_HEIGHT as H, NODE_WIDTH as W } from "@/lib/builder-layout";
import { cn } from "@/lib/utils";

export type Selection = { kind: "node" | "link"; id: string } | null;
type Link = Extract<Statement, { kind: "link" }>;
interface Point {
  x: number;
  y: number;
}

/** Captions for every IRI of the model, no two alike. */
export function modelCaptions(model: BuilderModel): (iri: string) => string {
  const iris = model.nodes.flatMap((n) => (n.term.kind === "iri" ? [n.term.iri] : []));
  for (const s of model.statements) {
    if (s.kind === "class") iris.push(s.iri);
    else if (s.predicate?.kind === "iri") iris.push(s.predicate.iri);
  }
  return captionIris(iris);
}

export function termCaption(term: NodeTerm, caption: (iri: string) => string = abbreviateIri): string {
  if (term.kind === "variable") return `?${term.name}`;
  if (term.kind === "iri") return term.iri === "" ? "(no IRI yet)" : caption(term.iri);
  return `“${term.value}”${term.language ? `@${term.language}` : ""}`;
}

export function predicateCaption(link: Link, caption: (iri: string) => string): string {
  if (link.predicate === null) return "choose a predicate";
  return link.predicate.kind === "iri" ? caption(link.predicate.iri) : `?${link.predicate.name}`;
}

const shorten = (text: string, max: number) => {
  const chars = [...text];
  return chars.length > max ? `${chars.slice(0, max - 1).join("")}…` : text;
};

/**
 * What fits under a node's name: one line, or two when a class is in an optional or either/or
 * part, so that it does not look required.
 */
function detailLines(details: readonly NodeDetail[]): string[] {
  const line = ({ text, part }: NodeDetail) => detailText({ text: shorten(text, part ? 24 - part.length : 26), part });
  if (details.some((d) => d.part !== undefined)) {
    return details.length <= 2 ? details.map(line) : [line(details[0]), `and ${details.length - 1} more`];
  }
  const [kind, filters] = details;
  return [filters ? `${shorten(kind.text, 16)} · ${filters.text}` : line(kind)];
}

const center = (p: Point): Point => ({ x: p.x + W / 2, y: p.y + H / 2 });

/** Where the line from the centre of box `at` towards `to` leaves the box. */
function boxEdge(at: Point, to: Point): Point {
  const c = center(at);
  const dx = to.x - c.x;
  const dy = to.y - c.y;
  if (dx === 0 && dy === 0) return c;
  const t = Math.min(W / 2 / Math.abs(dx), H / 2 / Math.abs(dy));
  return { x: c.x + dx * t, y: c.y + dy * t };
}

/** The path of a link and the place of its label. Links between the same two boxes fan out. */
function linkPath(from: Point, to: Point, bend: number): { d: string; label: Point } {
  if (from.x === to.x && from.y === to.y) {
    const top = { x: from.x + W / 2, y: from.y };
    const rise = 44 + Math.abs(bend);
    return {
      d: `M${top.x - 24} ${top.y} C${top.x - 44} ${top.y - rise} ${top.x + 44} ${top.y - rise} ${top.x + 24} ${top.y}`,
      label: { x: top.x, y: top.y - rise * 0.75 },
    };
  }
  const a = center(from);
  const b = center(to);
  const length = Math.hypot(b.x - a.x, b.y - a.y) || 1;
  const control = {
    x: (a.x + b.x) / 2 - ((b.y - a.y) / length) * bend * 2,
    y: (a.y + b.y) / 2 + ((b.x - a.x) / length) * bend * 2,
  };
  const start = boxEdge(from, control);
  const end = boxEdge(to, control);
  return {
    d: `M${start.x} ${start.y} Q${control.x} ${control.y} ${end.x} ${end.y}`,
    label: { x: (start.x + 2 * control.x + end.x) / 4, y: (start.y + 2 * control.y + end.y) / 4 },
  };
}

/** How far each link bends, so that several between the same boxes do not lie on each other. */
function linkBends(links: readonly Link[]): Map<string, number> {
  const pairs = new Map<string, Link[]>();
  for (const link of links) {
    const key = [link.from, link.to].sort().join(" ");
    pairs.set(key, [...(pairs.get(key) ?? []), link]);
  }
  const bends = new Map<string, number>();
  for (const pair of pairs.values()) {
    pair.forEach((link, i) => {
      // The bend is to the left of the arrow, so a link the other way round bends the other way.
      const side = link.from <= link.to ? 1 : -1;
      bends.set(link.id, side * (i - (pair.length - 1) / 2) * 30);
    });
  }
  return bends;
}

const MOVE_STEP = 20;

export function BuilderCanvas({
  model,
  selection,
  unused,
  onSelect,
  onMove,
  onLink,
  onRemove,
}: {
  model: BuilderModel;
  selection: Selection;
  /** Ids of nodes and links that are not in the query. */
  unused: ReadonlySet<string>;
  /** `open`: with the keyboard, to go on in the form. */
  onSelect: (selection: Selection, open?: boolean) => void;
  /** `key`: moved by the arrow keys, one step of many. */
  onMove: (id: string, to: Point, key: boolean) => void;
  /** `to` is a node, or null for a new variable at `at`. */
  onLink: (from: string, to: string | null, at: Point) => void;
  onRemove: (selection: NonNullable<Selection>) => void;
}) {
  const svg = React.useRef<SVGSVGElement>(null);
  const helpId = React.useId();
  const arrowId = React.useId();
  const [drag, setDrag] = React.useState<
    | { kind: "move"; id: string; grab: Point; at: Point; moved: boolean }
    | { kind: "link"; from: string; at: Point }
    | null
  >(null);

  const caption = React.useMemo(() => modelCaptions(model), [model]);
  const links = React.useMemo(() => model.statements.filter((s) => s.kind === "link"), [model.statements]);
  const bends = React.useMemo(() => linkBends(links), [links]);

  const placeOf = (node: BuilderNode): Point =>
    drag?.kind === "move" && drag.id === node.id && drag.moved ? drag.at : node;
  const places = new Map(model.nodes.map((n) => [n.id, placeOf(n)]));
  const nodeAt = (p: Point) =>
    [...model.nodes].reverse().find((n) => p.x >= n.x && p.x <= n.x + W && p.y >= n.y && p.y <= n.y + H);

  const pointer = (event: React.PointerEvent): Point => {
    const box = svg.current!.getBoundingClientRect();
    return { x: event.clientX - box.left, y: event.clientY - box.top };
  };

  const onPointerMove = (event: React.PointerEvent) => {
    if (!drag) return;
    const p = pointer(event);
    if (drag.kind === "link") {
      setDrag({ ...drag, at: p });
      return;
    }
    const at = { x: Math.max(0, p.x - drag.grab.x), y: Math.max(0, p.y - drag.grab.y) };
    const start = model.nodes.find((n) => n.id === drag.id);
    // A press that shakes a little is still a press.
    const moved = drag.moved || (start !== undefined && Math.hypot(at.x - start.x, at.y - start.y) > 4);
    setDrag({ ...drag, at, moved });
  };

  const onPointerUp = (event: React.PointerEvent) => {
    if (!drag) return;
    setDrag(null);
    if (drag.kind === "move") {
      if (drag.moved) onMove(drag.id, drag.at, false);
      return;
    }
    const p = pointer(event);
    const target = nodeAt(p);
    const from = places.get(drag.from);
    if (target) {
      if (target.id !== drag.from) onLink(drag.from, target.id, p);
    } else if (from && Math.hypot(p.x - from.x - W, p.y - from.y - H / 2) > 40) {
      onLink(drag.from, null, { x: p.x, y: p.y - H / 2 });
    }
  };

  const onItemKey = (event: React.KeyboardEvent, item: NonNullable<Selection>) => {
    if (event.key === "Enter" || event.key === " ") {
      event.preventDefault();
      onSelect(item, true);
    } else if (event.key === "Delete" || event.key === "Backspace") {
      event.preventDefault();
      onRemove(item);
    } else if (item.kind === "node") {
      const step = { ArrowLeft: [-1, 0], ArrowRight: [1, 0], ArrowUp: [0, -1], ArrowDown: [0, 1] }[event.key];
      const node = model.nodes.find((n) => n.id === item.id);
      if (!step || !node) return;
      event.preventDefault();
      onMove(node.id, { x: node.x + step[0] * MOVE_STEP, y: node.y + step[1] * MOVE_STEP }, true);
    }
  };

  const extent = (axis: "x" | "y", size: number) =>
    Math.max(0, ...[...places.values()].map((p) => p[axis] + size));
  const isSelected = (kind: "node" | "link", id: string) => selection?.kind === kind && selection.id === id;

  return (
    <div className="h-full overflow-auto" data-builder-canvas>
      <p id={helpId} className="sr-only">
        Arrow keys move a node, Delete removes it, Enter opens it in the form. Links are made in the form.
      </p>
      <svg
        ref={svg}
        role="group"
        aria-label="Query pattern"
        aria-describedby={helpId}
        className="block min-h-full min-w-full select-none"
        width={extent("x", W + 40)}
        height={extent("y", H + 24)}
        onPointerMove={onPointerMove}
        onPointerUp={onPointerUp}
        onPointerCancel={() => setDrag(null)}
        onPointerDown={(e) => {
          if (e.target === svg.current) onSelect(null);
        }}
      >
        <defs>
          <marker id={arrowId} viewBox="0 0 10 10" refX="9" refY="5" markerWidth="10" markerHeight="10" markerUnits="userSpaceOnUse" orient="auto-start-reverse">
            <path d="M0 1 L9 5 L0 9 Z" className="fill-muted-foreground" />
          </marker>
        </defs>

        {links.map((link) => {
          const from = places.get(link.from);
          const to = places.get(link.to);
          if (!from || !to) return null;
          const { d, label } = linkPath(from, to, bends.get(link.id) ?? 0);
          const text = predicateCaption(link, caption);
          const shown = shorten(text, 26);
          const part = link.group === REQUIRED ? null : groupLabel(model, link.group);
          const selected = isSelected("link", link.id);
          const width = Math.max(shown.length, part?.length ?? 0) * 6.4 + 14;
          return (
            <g key={link.id}>
              <path
                d={d}
                fill="none"
                markerEnd={`url(#${arrowId})`}
                strokeWidth={selected ? 2.5 : 1.5}
                strokeDasharray={part?.startsWith("Optional") ? "6 4" : unused.has(link.id) ? "2 4" : undefined}
                className={selected ? "stroke-primary" : "stroke-muted-foreground"}
              />
              <g
                role="button"
                tabIndex={0}
                aria-pressed={selected}
                aria-label={`Link: ${endCaption(model, link.from, caption)} ${text} ${endCaption(model, link.to, caption)}${part ? `, ${part}` : ""}${unused.has(link.id) ? ", not in the query" : ""}`}
                className="group cursor-pointer outline-none"
                onClick={() => onSelect({ kind: "link", id: link.id })}
                onKeyDown={(e) => onItemKey(e, { kind: "link", id: link.id })}
                data-canvas-link={link.id}
              >
                <title>{link.predicate?.kind === "iri" ? link.predicate.iri : text}</title>
                <rect
                  x={label.x - width / 2}
                  y={label.y - (part ? 16 : 10)}
                  width={width}
                  height={part ? 32 : 20}
                  rx={5}
                  className={cn(
                    "fill-card stroke-border group-focus-visible:stroke-ring group-focus-visible:stroke-2",
                    selected && "stroke-primary",
                  )}
                />
                <text
                  x={label.x}
                  y={label.y + (part ? -2 : 4)}
                  textAnchor="middle"
                  className={cn("text-[11px]", link.predicate ? "fill-foreground" : "fill-muted-foreground italic")}
                >
                  {shown}
                </text>
                {part ? (
                  <text x={label.x} y={label.y + 11} textAnchor="middle" className="fill-muted-foreground text-[10px]">
                    {part}
                  </text>
                ) : null}
              </g>
            </g>
          );
        })}

        {model.nodes.map((node) => {
          const { x, y } = placeOf(node);
          const selected = isSelected("node", node.id);
          const details = nodeDetails(model, node, caption);
          if (classesOf(model, node.id).length === 0) {
            details.unshift({ text: { literal: "value", iri: "resource", variable: "any class" }[node.term.kind] });
          }
          const lines = detailLines(details);
          const title = termCaption(node.term, caption);
          return (
            <g key={node.id} transform={`translate(${x} ${y})`}>
              <g
                role="button"
                tabIndex={0}
                aria-pressed={selected}
                aria-label={`${[title, ...details.map(detailText)].join(", ")}${unused.has(node.id) ? ", not in the query" : ""}`}
                className="group cursor-grab touch-none outline-none"
                onPointerDown={(e) => {
                  if (e.button !== 0) return;
                  const p = pointer(e);
                  svg.current!.setPointerCapture(e.pointerId);
                  setDrag({ kind: "move", id: node.id, grab: { x: p.x - x, y: p.y - y }, at: { x, y }, moved: false });
                  onSelect({ kind: "node", id: node.id });
                }}
                // Assistive technology activates with a click that has no pointer press.
                onClick={() => onSelect({ kind: "node", id: node.id })}
                onKeyDown={(e) => onItemKey(e, { kind: "node", id: node.id })}
                data-canvas-node={title}
              >
                <title>{node.term.kind === "iri" ? node.term.iri : title}</title>
                <rect
                  width={W}
                  height={H}
                  rx={node.term.kind === "variable" ? 24 : 6}
                  strokeWidth={selected ? 2 : 1}
                  strokeDasharray={unused.has(node.id) ? "4 4" : undefined}
                  className={cn(
                    "group-focus-visible:stroke-ring group-focus-visible:stroke-[3px]",
                    node.term.kind === "variable" ? "fill-card" : "fill-muted",
                    selected ? "stroke-primary" : "stroke-muted-foreground/60",
                  )}
                />
                <text x={W / 2} y={lines.length === 1 ? 22 : 18} textAnchor="middle" className="fill-foreground font-mono text-xs font-medium">
                  {shorten(title, 20)}
                </text>
                {lines.map((line, i) => (
                  <text key={i} x={W / 2} y={(lines.length === 1 ? 38 : 31) + i * 12} textAnchor="middle" className="fill-muted-foreground text-[10px]">
                    {line}
                  </text>
                ))}
              </g>
              {node.term.kind === "literal" ? null : (
                // Pointer only: the form's "Add a link" is the way to do this without one.
                <circle
                  aria-hidden
                  cx={W}
                  cy={H / 2}
                  r={7}
                  className="cursor-crosshair touch-none fill-primary stroke-card"
                  strokeWidth={2}
                  onPointerDown={(e) => {
                    if (e.button !== 0) return;
                    e.stopPropagation();
                    svg.current!.setPointerCapture(e.pointerId);
                    setDrag({ kind: "link", from: node.id, at: pointer(e) });
                  }}
                  data-link-handle={title}
                >
                  <title>Drag to another node, or to an empty place for a new one</title>
                </circle>
              )}
            </g>
          );
        })}

        {drag?.kind === "link" && places.has(drag.from) ? (
          <path
            d={`M${places.get(drag.from)!.x + W} ${places.get(drag.from)!.y + H / 2} L${drag.at.x} ${drag.at.y}`}
            className="pointer-events-none stroke-primary"
            strokeWidth={2}
            strokeDasharray="4 4"
          />
        ) : null}
      </svg>
    </div>
  );
}

export function endCaption(model: BuilderModel, id: string, caption: (iri: string) => string): string {
  const node = model.nodes.find((n) => n.id === id);
  return node ? termCaption(node.term, caption) : "";
}
