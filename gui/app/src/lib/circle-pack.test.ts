// Unit tests for the bubble layout (#2703).
//
// Run via:   npm run test:unit   (gui/app)
import { test } from "node:test";
import assert from "node:assert/strict";

import { encloseCircles, packHierarchy, packSiblings, type Circle, type PackInput } from "./circle-pack.js";

const distance = (a: Circle, b: Circle) => Math.hypot(a.x - b.x, a.y - b.y);

function assertApart(circles: readonly Circle[], gap: number) {
  circles.forEach((a, i) => {
    for (const b of circles.slice(i + 1)) {
      assert.ok(distance(a, b) >= a.r + b.r + gap - 1e-5, `${JSON.stringify(a)} overlaps ${JSON.stringify(b)}`);
    }
  });
}

const leaf = (id: string, value: number): PackInput => ({ id, value, children: [] });

test("packSiblings: no overlaps, for equal, mixed and extreme sizes", () => {
  const sizes = [
    Array.from({ length: 60 }, () => 1),
    Array.from({ length: 60 }, (_, i) => 60 - i),
    [1000, 500, ...Array.from({ length: 40 }, () => 0.5)],
    [5, 5],
    [3],
  ];
  for (const radii of sizes) {
    const circles = packSiblings(radii, 0.5);
    assert.deepEqual(circles.map((c) => c.r), radii);
    assertApart(circles, 0.5);
  }
});

test("packSiblings: stays compact instead of forming a line", () => {
  const circles = packSiblings(Array.from({ length: 50 }, () => 1), 0);
  // 50 unit circles fill 50/r² of the enclosing circle; a good packing passes half.
  assert.ok(50 / encloseCircles(circles).r ** 2 > 0.5);
});

test("encloseCircles: holds every circle, close to the smallest radius", () => {
  assert.deepEqual(encloseCircles([]), { x: 0, y: 0, r: 0 });
  const pair = [{ x: 0, y: 0, r: 1 }, { x: 10, y: 0, r: 3 }];
  const hull = encloseCircles(pair);
  for (const c of pair) assert.ok(distance(hull, c) + c.r <= hull.r + 1e-9);
  assert.ok(hull.r < 7 * 1.02); // the exact answer is (1 + 10 + 3) / 2
});

test("packHierarchy: area follows the count, and rings hold their subclasses", () => {
  const circles = packHierarchy(
    [
      { id: "Animal", value: 4, children: [leaf("Cat", 16), leaf("Dog", 9), leaf("Dodo", 0)] },
      leaf("Rock", 25),
      { id: "Empty", value: 0, children: [leaf("AlsoEmpty", 0)] },
    ],
    400,
  );
  const bubbles = circles.filter((c) => c.kind === "bubble");
  assert.deepEqual(bubbles.map((c) => c.id).sort(), ["Animal", "Cat", "Dog", "Rock"]);
  const area = (id: string) => bubbles.find((c) => c.id === id)!.r ** 2;
  assert.ok(Math.abs(area("Rock") / area("Animal") - 25 / 4) < 1e-6);
  assert.ok(Math.abs(area("Cat") / area("Dog") - 16 / 9) < 1e-6);
  assertApart(bubbles, 0);

  const rings = circles.filter((c) => c.kind === "ring");
  assert.deepEqual(rings.map((c) => c.id), ["Animal"]);
  for (const id of ["Animal", "Cat", "Dog"]) {
    const bubble = bubbles.find((c) => c.id === id)!;
    assert.ok(distance(rings[0], bubble) + bubble.r <= rings[0].r + 1e-6, `${id} is inside its ring`);
  }
  assertApart([rings[0], bubbles.find((c) => c.id === "Rock")!], 0);
  for (const c of circles) {
    assert.ok(c.x - c.r >= -1e-6 && c.x + c.r <= 400 + 1e-6 && c.y - c.r >= -1e-6 && c.y + c.r <= 400 + 1e-6);
  }
  assert.deepEqual(packHierarchy([leaf("None", 0)], 400), []);
});

test("zero-area siblings keep finite positions and leave the requested gap", () => {
  const circles = packSiblings([0, 0, 1], 1);
  assertApart(circles, 1);
});
