// (#2700) Where the query builder puts nodes nobody has placed. A query text holds no positions,
// so a query read from text is laid out in columns by distance from its first subject.

export const NODE_WIDTH = 168;
export const NODE_HEIGHT = 52;
export const SPACING_X = 280;
export const SPACING_Y = 92;

interface Point {
  x: number;
  y: number;
}

/** `at`, or the first free place below it. */
export function freeSpot(taken: readonly Point[], at: Point): Point {
  const x = Math.max(0, Math.round(at.x));
  let y = Math.max(0, Math.round(at.y));
  const clash = (p: Point) =>
    Math.abs(p.x - x) < NODE_WIDTH + 16 && Math.abs(p.y - y) < NODE_HEIGHT + 16;
  while (taken.some(clash)) y += SPACING_Y;
  return { x, y };
}

/**
 * Positions for `ids` in columns: subjects before what they point at. `known` positions are
 * kept, so reading an edited text back does not move what the user arranged.
 */
export function layOut(
  ids: readonly string[],
  links: readonly { from: string; to: string }[],
  known: ReadonlyMap<string, Point>,
): Map<string, Point> {
  const column = new Map<string, number>();
  for (const root of ids) {
    if (column.has(root)) continue;
    const queue: [string, number][] = [[root, 0]];
    for (let next = queue.shift(); next; next = queue.shift()) {
      const [id, depth] = next;
      if (column.has(id)) continue;
      column.set(id, depth);
      for (const link of links) {
        if (link.from === id) queue.push([link.to, depth + 1]);
        if (link.to === id) queue.push([link.from, Math.max(0, depth - 1)]);
      }
    }
  }
  const placed = new Map<string, Point>();
  for (const id of ids) {
    const at = known.get(id);
    if (at) placed.set(id, at);
  }
  for (const id of ids) {
    if (placed.has(id)) continue;
    const at = { x: 40 + column.get(id)! * SPACING_X, y: 40 };
    placed.set(id, freeSpot([...placed.values()], at));
  }
  return placed;
}
