// Unit tests for the graph placement and its geometry.
//
// Run via:   npm run test:unit   (gui/app)
import { test } from "node:test";
import assert from "node:assert/strict";

import {
  edgeBows,
  edgePath,
  layoutBounds,
  placeNodes,
  pointInDirection,
  type Point,
} from "./graph-layout.js";

const node = (key: string) => ({ key });
const edge = (from: string, to: string) => ({ from, to });

function assertApart(positions: ReadonlyMap<string, Point>) {
  const all = [...positions];
  for (const [i, [a, p]] of all.entries()) {
    for (const [b, q] of all.slice(i + 1)) {
      assert.ok(Math.abs(p.x - q.x) >= 100 || Math.abs(p.y - q.y) >= 40, `${a} overlaps ${b}`);
    }
  }
}

test("the busiest node is in the middle and no two nodes overlap", () => {
  const keys = Array.from({ length: 60 }, (_, i) => `n${i}`);
  const edges = keys.slice(1).map((k, i) => edge(i % 3 === 0 ? "n5" : keys[i], k));
  const positions = placeNodes(keys.map(node), edges);
  assert.equal(positions.size, 60);
  assert.deepEqual(positions.get("n5"), { x: 0, y: 0 });
  assertApart(positions);
  assert.deepEqual(positions, placeNodes(keys.map(node), edges), "same input, same picture");
});

test("placed nodes keep their place when others are added or removed", () => {
  const before = placeNodes(["a", "b", "c"].map(node), [edge("a", "b"), edge("a", "c")]);
  const more = placeNodes(
    ["a", "b", "c", "d", "e", "f"].map(node),
    [edge("a", "b"), edge("a", "c"), edge("b", "d"), edge("b", "e"), edge("b", "f")],
    before,
  );
  for (const key of ["a", "b", "c"]) assert.deepEqual(more.get(key), before.get(key));
  assertApart(more);
  const fewer = placeNodes(["b", "e"].map(node), [edge("b", "e")], more);
  assert.deepEqual([...fewer], [["b", more.get("b")], ["e", more.get("e")]]);
});

test("a link does not pass through a node it does not belong to", () => {
  const edges = "ab ac ad ce ef ag eg af".split(" ").map(([from, to]) => edge(from, to));
  // Opened step by step, the way a person does it.
  let at = new Map<string, Point>();
  for (const count of [3, 5, 7]) {
    const keys = new Set([..."abcdefg"].slice(0, count));
    const drawn = edges.filter(({ from, to }) => keys.has(from) && keys.has(to));
    at = placeNodes([...keys].map(node), drawn, at);
  }
  for (const { from, to } of edges) {
    const [a, b] = [at.get(from)!, at.get(to)!];
    for (const [key, p] of at) {
      if (key === from || key === to) continue;
      const length = Math.hypot(b.x - a.x, b.y - a.y);
      const along = ((p.x - a.x) * (b.x - a.x) + (p.y - a.y) * (b.y - a.y)) / length;
      const across = Math.abs((p.x - a.x) * (b.y - a.y) - (p.y - a.y) * (b.x - a.x)) / length;
      assert.ok(along < 0 || along > length || across > 15, `${from}-${to} passes through ${key}`);
    }
  }
});

test("bounds hold every point, and are empty for no points", () => {
  assert.deepEqual(layoutBounds([]), { minX: 0, minY: 0, width: 0, height: 0 });
  const { minX, minY, width, height } = layoutBounds([{ x: -50, y: 10 }, { x: 70, y: 20 }]);
  assert.ok(minX < -50 && minX + width > 70 && minY < 10 && minY + height > 20);
});

test("edges between the same two nodes take different ways, in both directions", () => {
  const [a, b] = [{ x: 0, y: 0 }, { x: 200, y: 0 }];
  const at = new Map([["a", a], ["b", b]]);
  const edges = [edge("a", "b"), edge("b", "a"), edge("a", "b")];
  const r = { halfWidth: 8, halfHeight: 8 };
  const mids = edgeBows(edges).map((bow, i) => {
    const { from, to } = edges[i];
    return edgePath(at.get(from)!, at.get(to)!, bow, r, r).mid.y;
  });
  assert.equal(new Set(mids).size, 3);
  assert.deepEqual(edgeBows([edge("a", "b")]), [0]);
});

test("an edge ends at the outline of its node, not under it", () => {
  const { d } = edgePath(
    { x: 0, y: 0 },
    { x: 200, y: 0 },
    0,
    { halfWidth: 8, halfHeight: 8 },
    { halfWidth: 40, halfHeight: 12 },
  );
  assert.equal(d, "M 8 0 Q 100 0 160 0");
});

test("a link from a node to itself is a loop above it", () => {
  const r = { halfWidth: 8, halfHeight: 8 };
  const { d, mid } = edgePath({ x: 5, y: 5 }, { x: 5, y: 5 }, 0, r, r);
  assert.match(d, /^M .* C /);
  assert.ok(mid.y < -3 && !d.includes("NaN"));
});

test("arrow keys go to the nearest point that way, and stay put when there is none", () => {
  const points = [{ x: 0, y: 0 }, { x: 100, y: 10 }, { x: 60, y: 90 }, { x: -40, y: 0 }];
  assert.equal(pointInDirection(points, 0, "ArrowRight"), 1);
  assert.equal(pointInDirection(points, 0, "ArrowLeft"), 3);
  assert.equal(pointInDirection(points, 0, "ArrowDown"), 1);
  assert.equal(pointInDirection(points, 1, "ArrowDown"), 2);
  assert.equal(pointInDirection(points, 0, "ArrowUp"), 0);
  assert.equal(pointInDirection([], 0, "ArrowUp"), -1);
});

test("a link to a removed node does not put the node back", () => {
  const places = placeNodes([node("a")], [edge("a", "gone"), edge("absent", "a")]);
  assert.deepEqual([...places.keys()], ["a"]);
});
