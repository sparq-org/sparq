// Deterministic incremental placement for the node-link views: no physics, no randomness, and a
// node that has a place keeps it. Expanding a node therefore only adds to the picture. Also the
// small geometry the renderer needs. Pure and unit-tested.

export interface Point {
  x: number;
  y: number;
}

export interface Bounds {
  minX: number;
  minY: number;
  width: number;
  height: number;
}

interface EdgeEnds {
  from: string;
  to: string;
}

// Captions are wide and short, so the free space around a node is too.
const CLEAR_X = 136;
const CLEAR_Y = 52;
const RING_X = 146;
const RING_Y = 76;
const MARGIN = 80;

/** Squared distance from `p` to the segment a-b. */
function segmentDistance2(p: Point, a: Point, b: Point): number {
  const dx = b.x - a.x;
  const dy = b.y - a.y;
  const len2 = dx * dx + dy * dy;
  const t = len2 === 0 ? 0 : Math.max(0, Math.min(1, ((p.x - a.x) * dx + (p.y - a.y) * dy) / len2));
  return (p.x - a.x - t * dx) ** 2 + (p.y - a.y - t * dy) ** 2;
}

/** A line that comes closer to an unrelated node than this seems to be linked to it. */
const EDGE_CLEAR = 24;
const CROSSED = 1e6;

/**
 * A free spot near `anchor` that keeps edges to `linked` short, and keeps those and the `drawn`
 * edges clear of nodes they do not belong to.
 */
function freeSpot(
  anchor: Point,
  linked: readonly Point[],
  taken: readonly Point[],
  drawn: readonly (readonly [Point, Point])[],
): Point {
  const tooClose = (p: Point, a: Point, b: Point) => segmentDistance2(p, a, b) < EDGE_CLEAR ** 2;
  const isFree = (p: Point) =>
    taken.every((q) => Math.abs(p.x - q.x) >= CLEAR_X || Math.abs(p.y - q.y) >= CLEAR_Y);
  if (isFree(anchor)) return { ...anchor };
  let best: Point | null = null;
  let bestCost = Infinity;
  let lastRing = Infinity;
  for (let ring = 1; ; ring += 1) {
    const slots = 6 * ring;
    for (let i = 0; i < slots; i += 1) {
      // Start at the right and go clockwise. Rounded so equal inputs give equal coordinates.
      const angle = (2 * Math.PI * i) / slots;
      const p = {
        x: Math.round(anchor.x + RING_X * ring * Math.cos(angle)),
        y: Math.round(anchor.y + RING_Y * ring * Math.sin(angle)),
      };
      if (!isFree(p)) continue;
      let cost = 0;
      for (const q of linked) {
        cost += Math.hypot(p.x - q.x, p.y - q.y);
        for (const other of taken) if (other !== q && tooClose(other, p, q)) cost += CROSSED;
      }
      for (const [a, b] of drawn) if (tooClose(p, a, b)) cost += CROSSED;
      if (cost < bestCost) {
        best = p;
        bestCost = cost;
      }
    }
    // A spot further out is worth it when every near one has a line through a node.
    if (best && (bestCost < CROSSED || ring >= lastRing)) return best;
    if (best && lastRing === Infinity) lastRing = ring + 2;
  }
}

/**
 * Give every node of `nodes` a position. Nodes in `placed` keep theirs; the others go next to a
 * neighbour that already has one, busiest first within a new component. Positions of nodes that
 * are gone are dropped, so their space can be used again.
 */
export function placeNodes(
  nodes: readonly { key: string }[],
  edges: readonly EdgeEnds[],
  placed: ReadonlyMap<string, Point> = new Map(),
): Map<string, Point> {
  const neighbours = new Map<string, string[]>(nodes.map((n) => [n.key, []]));
  for (const { from, to } of edges) {
    if (from === to || !neighbours.has(from) || !neighbours.has(to)) continue;
    neighbours.get(from)?.push(to);
    neighbours.get(to)?.push(from);
  }
  const positions = new Map<string, Point>();
  for (const { key } of nodes) {
    const at = placed.get(key);
    if (at) positions.set(key, at);
  }
  const drawn = edges.flatMap(({ from, to }): [Point, Point][] => {
    const [a, b] = [positions.get(from), positions.get(to)];
    return a && b && from !== to ? [[a, b]] : [];
  });
  const queue = [...positions.keys()];
  // Array.prototype.sort is stable, so equal degrees keep the order of the answer.
  const byDegree = nodes
    .map((n) => n.key)
    .sort((a, b) => (neighbours.get(b)?.length ?? 0) - (neighbours.get(a)?.length ?? 0));

  const place = (key: string, anchor: Point) => {
    const linked = [...new Set(neighbours.get(key))].flatMap((k) => positions.get(k) ?? []);
    const at = freeSpot(anchor, linked, [...positions.values()], drawn);
    positions.set(key, at);
    for (const q of linked) drawn.push([at, q]);
    queue.push(key);
  };
  const spread = () => {
    for (let next = queue.shift(); next !== undefined; next = queue.shift()) {
      const at = positions.get(next);
      if (!at) continue;
      for (const k of neighbours.get(next) ?? []) if (!positions.has(k)) place(k, at);
    }
  };
  spread();
  for (const key of byDegree) {
    if (positions.has(key)) continue;
    place(key, { x: 0, y: 0 });
    spread();
  }
  return positions;
}

/** The drawing area around a set of points, with room for captions. */
export function layoutBounds(points: Iterable<Point>): Bounds {
  let [minX, minY, maxX, maxY] = [Infinity, Infinity, -Infinity, -Infinity];
  for (const { x, y } of points) {
    minX = Math.min(minX, x);
    minY = Math.min(minY, y);
    maxX = Math.max(maxX, x);
    maxY = Math.max(maxY, y);
  }
  if (minX === Infinity) return { minX: 0, minY: 0, width: 0, height: 0 };
  return {
    minX: minX - MARGIN,
    minY: minY - MARGIN,
    width: maxX - minX + 2 * MARGIN,
    height: maxY - minY + 2 * MARGIN,
  };
}

/** For each edge, how far to bow it so that edges between the same two nodes stay apart. */
export function edgeBows(edges: readonly EdgeEnds[]): number[] {
  const pairOf = ({ from, to }: EdgeEnds) => JSON.stringify(from < to ? [from, to] : [to, from]);
  const totals = new Map<string, number>();
  for (const e of edges) totals.set(pairOf(e), (totals.get(pairOf(e)) ?? 0) + 1);
  const seen = new Map<string, number>();
  return edges.map((e) => {
    const pair = pairOf(e);
    const index = seen.get(pair) ?? 0;
    seen.set(pair, index + 1);
    if (e.from === e.to) return index;
    const bow = (index - ((totals.get(pair) ?? 1) - 1) / 2) * 30;
    // The bow is measured from one fixed side of the pair, whichever way the edge points.
    return e.from < e.to || bow === 0 ? bow : -bow;
  });
}

export interface EdgePath {
  d: string;
  /** Where the edge's caption and badge go. */
  mid: Point;
}

/** Half the size of a node's outline: a circle-like mark, or a box. */
export interface Outline {
  halfWidth: number;
  halfHeight: number;
}

/** The point where the line from `from` towards the centre `to` meets the outline of `to`. */
function outlinePoint(from: Point, to: Point, { halfWidth, halfHeight }: Outline): Point {
  const dx = from.x - to.x;
  const dy = from.y - to.y;
  if (dx === 0 && dy === 0) return to;
  const scale =
    halfWidth === halfHeight
      ? halfWidth / Math.hypot(dx, dy)
      : Math.min(halfWidth / Math.abs(dx || 1e-9), halfHeight / Math.abs(dy || 1e-9));
  return { x: to.x + dx * scale, y: to.y + dy * scale };
}

/** The curve of an edge, ending at the outlines of its nodes so that arrowheads stay visible. */
export function edgePath(
  a: Point,
  b: Point,
  bow: number,
  outlineA: Outline,
  outlineB: Outline,
): EdgePath {
  const f = (n: number) => Math.round(n * 10) / 10;
  if (a.x === b.x && a.y === b.y) {
    // A link from a node to itself: a loop above it, wider for each further one.
    const h = 44 + 24 * bow;
    const top = a.y - outlineA.halfHeight;
    return {
      d: `M ${f(a.x - 5)} ${f(top)} C ${f(a.x - h)} ${f(top - h)} ${f(a.x + h)} ${f(top - h)} ${f(a.x + 5)} ${f(top)}`,
      mid: { x: a.x, y: f(top - 0.75 * h) },
    };
  }
  const length = Math.hypot(b.x - a.x, b.y - a.y);
  const normal = { x: -(b.y - a.y) / length, y: (b.x - a.x) / length };
  // A quadratic curve passes half way to its control point.
  const control = {
    x: (a.x + b.x) / 2 + 2 * bow * normal.x,
    y: (a.y + b.y) / 2 + 2 * bow * normal.y,
  };
  const start = outlinePoint(control, a, outlineA);
  const end = outlinePoint(control, b, outlineB);
  return {
    d: `M ${f(start.x)} ${f(start.y)} Q ${f(control.x)} ${f(control.y)} ${f(end.x)} ${f(end.y)}`,
    mid: {
      x: f(start.x / 4 + control.x / 2 + end.x / 4),
      y: f(start.y / 4 + control.y / 2 + end.y / 4),
    },
  };
}

export type ArrowKey = "ArrowLeft" | "ArrowRight" | "ArrowUp" | "ArrowDown";

/** The index of the point an arrow key moves to from `current`, or `current` if there is none. */
export function pointInDirection(
  points: readonly Point[],
  current: number,
  key: ArrowKey,
): number {
  const from = points[current];
  if (!from) return points.length > 0 ? 0 : -1;
  const horizontal = key === "ArrowLeft" || key === "ArrowRight";
  const sign = key === "ArrowRight" || key === "ArrowDown" ? 1 : -1;
  let best = current;
  let bestCost = Infinity;
  points.forEach((p, i) => {
    const along = sign * (horizontal ? p.x - from.x : p.y - from.y);
    const across = Math.abs(horizontal ? p.y - from.y : p.x - from.x);
    if (i === current || along <= 0) return;
    const cost = along + 2 * across;
    if (cost < bestCost) {
      best = i;
      bestCost = cost;
    }
  });
  return best;
}
