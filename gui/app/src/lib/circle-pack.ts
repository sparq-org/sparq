// (#2703) Nested bubble layout for the class overview. A class with instances is one filled
// bubble whose AREA is proportional to its direct instance count; a class with subclasses adds
// a ring around its own bubble and theirs. Ring size is layout only and carries no number.
//
// Deterministic (no animation, no randomness) and small on purpose: a few hundred bubbles.

export interface Circle {
  x: number;
  y: number;
  r: number;
}

export interface PackInput {
  id: string;
  /** Area of this item's own bubble; 0 draws none. */
  value: number;
  children: readonly PackInput[];
}

export interface PackedCircle extends Circle {
  id: string;
  kind: "bubble" | "ring";
  depth: number;
}

/**
 * Places circles without overlap, `gap` apart, in the given order (largest first packs best).
 * Each one goes to the free spot nearest the centre that touches two placed circles.
 */
export function packSiblings(radii: readonly number[], gap: number): Circle[] {
  const placed: Circle[] = [];
  for (const r of radii) {
    if (placed.length === 0) placed.push({ x: 0, y: 0, r });
    else if (placed.length === 1) placed.push({ x: placed[0].r + gap + r, y: 0, r });
    else placed.push(nearestFreeSpot(placed, r, gap));
  }
  return placed;
}

function nearestFreeSpot(placed: readonly Circle[], r: number, gap: number): Circle {
  // The centre of area so far, so a lopsided first pair does not pull the cluster sideways.
  const area = placed.reduce((sum, c) => sum + c.r * c.r, 0) || 1;
  const cx = placed.reduce((sum, c) => sum + c.x * c.r * c.r, 0) / area;
  const cy = placed.reduce((sum, c) => sum + c.y * c.r * c.r, 0) / area;
  let best: Circle | null = null;
  let bestDistance = Infinity;
  for (let i = 0; i < placed.length; i++) {
    for (let j = i + 1; j < placed.length; j++) {
      for (const spot of tangentSpots(placed[i], placed[j], r, gap)) {
        const distance = Math.hypot(spot.x - cx, spot.y - cy);
        if (distance < bestDistance && placed.every((c) => isClear(spot, c, gap))) {
          best = spot;
          bestDistance = distance;
        }
      }
    }
  }
  if (best) return best;
  // Unreachable for finite radii (the outer hull always has a free tangent spot); keep the
  // no-overlap promise even so.
  const right = Math.max(...placed.map((c) => c.x + c.r));
  return { x: right + gap + r, y: cy, r };
}

const EPSILON = 1e-6;

function isClear(a: Circle, b: Circle, gap: number): boolean {
  return Math.hypot(a.x - b.x, a.y - b.y) >= a.r + b.r + gap - EPSILON;
}

/** The two spots where a circle of radius `r` keeps exactly `gap` to both `a` and `b`. */
function tangentSpots(a: Circle, b: Circle, r: number, gap: number): Circle[] {
  const ra = a.r + r + gap;
  const rb = b.r + r + gap;
  const dx = b.x - a.x;
  const dy = b.y - a.y;
  const d = Math.hypot(dx, dy);
  if (d === 0 || d > ra + rb) return []; // too far apart to touch both
  const along = (d * d + ra * ra - rb * rb) / (2 * d);
  const across = Math.sqrt(Math.max(0, ra * ra - along * along));
  const x = a.x + (along * dx) / d;
  const y = a.y + (along * dy) / d;
  return [
    { x: x - (across * dy) / d, y: y + (across * dx) / d, r },
    { x: x + (across * dy) / d, y: y - (across * dx) / d, r },
  ];
}

/**
 * A circle holding all the given ones, close to the smallest: the centre walks toward the
 * farthest circle in shrinking steps, then the radius is measured, so it always encloses.
 */
export function encloseCircles(circles: readonly Circle[]): Circle {
  if (circles.length === 0) return { x: 0, y: 0, r: 0 };
  if (circles.length === 1) return { ...circles[0] };
  let { x, y } = circles[0];
  const reach = (c: Circle) => Math.hypot(c.x - x, c.y - y) + c.r;
  for (let step = 1; step <= 300; step++) {
    let far = circles[0];
    for (const c of circles) if (reach(c) > reach(far)) far = c;
    x += (far.x - x) / (step + 1);
    y += (far.y - y) / (step + 1);
  }
  return { x, y, r: Math.max(...circles.map(reach)) };
}

/** Lays out the forest inside a `size` × `size` square. Rings come before what they hold. */
export function packHierarchy(roots: readonly PackInput[], size: number): PackedCircle[] {
  let largest = 0;
  const visit = (item: PackInput) => {
    largest = Math.max(largest, item.value);
    item.children.forEach(visit);
  };
  roots.forEach(visit);
  if (largest === 0) return [];
  const gap = Math.sqrt(largest) * 0.08;

  const layOut = (item: PackInput, depth: number): PackedCircle[] => {
    const own: PackedCircle[] =
      item.value > 0
        ? [{ id: item.id, kind: "bubble", depth, x: 0, y: 0, r: Math.sqrt(item.value) }]
        : [];
    const groups = item.children.map((c) => layOut(c, depth + 1)).filter((g) => g.length > 0);
    if (groups.length === 0) return own;
    if (own.length > 0) groups.push(own);
    const inside = joinGroups(groups, gap);
    const hull = encloseCircles(inside);
    return [{ id: item.id, kind: "ring", depth, x: hull.x, y: hull.y, r: hull.r + gap }, ...inside];
  };

  const all = joinGroups(
    roots.map((root) => layOut(root, 0)).filter((g) => g.length > 0),
    gap,
  );
  const hull = encloseCircles(all);
  const scale = size / 2 / hull.r;
  return all.map((c) => ({
    ...c,
    x: (c.x - hull.x) * scale + size / 2,
    y: (c.y - hull.y) * scale + size / 2,
    r: c.r * scale,
  }));
}

/** Packs whole groups side by side. A group's first circle encloses the rest of it. */
function joinGroups(groups: PackedCircle[][], gap: number): PackedCircle[] {
  const ordered = [...groups].sort((a, b) => b[0].r - a[0].r);
  const spots = packSiblings(ordered.map((g) => g[0].r), gap);
  return ordered.flatMap((group, i) => {
    const dx = spots[i].x - group[0].x;
    const dy = spots[i].y - group[0].y;
    return group.map((c) => ({ ...c, x: c.x + dx, y: c.y + dy }));
  });
}
