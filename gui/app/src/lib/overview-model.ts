// (#2703) Turns the Overview queries' rows into what the views draw: a class tree and a
// class-link matrix. Pure, so the shapes are unit-tested without an engine.

import type { SparqlBinding } from "@sparq/client";

import { countOf, iriOf } from "./explore-query.js";

export interface CountedIri {
  iri: string;
  count: number;
}

/** Rows of `?<name> ?n` as counted IRIs. */
export function countedIris(rows: readonly SparqlBinding[], name: string): CountedIri[] {
  return rows.flatMap((row) => {
    const iri = iriOf(row, name);
    return iri === null ? [] : [{ iri, count: countOf(row) }];
  });
}

export interface ClassNode {
  iri: string;
  /** Direct instances. `null`: named only by a subclass link and not counted (list was cut). */
  count: number | null;
  /** Every direct superclass, including the ones the tree does not nest under. */
  parents: string[];
  children: ClassNode[];
  /** Direct instances of this class and everything nested below it, added up. */
  weight: number;
}

export interface SubclassLink {
  sub: string;
  super: string;
}

/**
 * The class tree. Each class is nested once, under its most specific superclass: with inference
 * on, a class also lists its superclasses' superclasses, and those are skipped. Remaining ties
 * go to the first IRI. A subclass cycle is cut at the class that would close it.
 */
export function buildClassTree(
  counts: readonly CountedIri[],
  links: readonly SubclassLink[],
  countsTruncated: boolean,
): ClassNode[] {
  const parentsOf = new Map<string, Set<string>>();
  for (const { iri } of counts) parentsOf.set(iri, new Set());
  for (const link of links) {
    if (!parentsOf.has(link.super)) parentsOf.set(link.super, new Set());
    if (!parentsOf.has(link.sub)) parentsOf.set(link.sub, new Set());
    parentsOf.get(link.sub)!.add(link.super);
  }

  const ancestorCache = new Map<string, Set<string>>();
  const ancestorsOf = (iri: string): Set<string> => {
    const cached = ancestorCache.get(iri);
    if (cached) return cached;
    const found = new Set<string>();
    const queue = [...(parentsOf.get(iri) ?? [])];
    for (let next = queue.pop(); next !== undefined; next = queue.pop()) {
      if (found.has(next)) continue;
      found.add(next);
      queue.push(...(parentsOf.get(next) ?? []));
    }
    ancestorCache.set(iri, found);
    return found;
  };

  const countOfClass = new Map(counts.map((c) => [c.iri, c.count]));
  const nodes = new Map<string, ClassNode>();
  const iris = [...parentsOf.keys()].sort();
  for (const iri of iris) {
    nodes.set(iri, {
      iri,
      count: countOfClass.get(iri) ?? (countsTruncated ? null : 0),
      parents: [...parentsOf.get(iri)!].sort(),
      children: [],
      weight: 0,
    });
  }

  const nestedUnder = new Map<string, string>();
  const wouldCycle = (iri: string, parent: string) => {
    for (let up: string | undefined = parent; up !== undefined; up = nestedUnder.get(up)) {
      if (up === iri) return true;
    }
    return false;
  };
  const roots: ClassNode[] = [];
  for (const iri of iris) {
    const node = nodes.get(iri)!;
    // `p` is redundant when a sibling parent sits strictly between it and this class.
    const specific = node.parents.filter(
      (p) => !node.parents.some((q) => q !== p && ancestorsOf(q).has(p) && !ancestorsOf(p).has(q)),
    );
    const parent = specific.find((p) => !wouldCycle(iri, p));
    if (parent === undefined) roots.push(node);
    else {
      nestedUnder.set(iri, parent);
      nodes.get(parent)!.children.push(node);
    }
  }

  const finish = (siblings: ClassNode[]) => {
    for (const node of siblings) {
      finish(node.children);
      node.weight = (node.count ?? 0) + node.children.reduce((sum, c) => sum + c.weight, 0);
    }
    siblings.sort((a, b) => b.weight - a.weight || (a.iri < b.iri ? -1 : 1));
  };
  finish(roots);
  return roots;
}

/** Depth-first rows for the tree table. */
export function flattenTree(
  roots: readonly ClassNode[],
  depth = 0,
): { node: ClassNode; depth: number }[] {
  return roots.flatMap((node) => [{ node, depth }, ...flattenTree(node.children, depth + 1)]);
}

export function findClass(roots: readonly ClassNode[], iri: string): ClassNode | null {
  for (const node of roots) {
    const found = node.iri === iri ? node : findClass(node.children, iri);
    if (found) return found;
  }
  return null;
}

/** The class and every class nested below it. */
export function subtreeIris(node: ClassNode): string[] {
  return flattenTree([node]).map(({ node: n }) => n.iri);
}

/** Number of tint steps a matrix cell can take. */
export const TINT_STEPS = 5;

export interface LinkMatrix {
  classes: string[];
  /** `cells[from][to]`: statements from an instance of one class to an instance of the other. */
  cells: number[][];
  max: number;
}

export function buildLinkMatrix(
  classes: readonly string[],
  rows: readonly SparqlBinding[],
): LinkMatrix {
  const index = new Map(classes.map((iri, i) => [iri, i]));
  const cells = classes.map(() => classes.map(() => 0));
  let max = 0;
  for (const row of rows) {
    const from = index.get(iriOf(row, "a") ?? "");
    const to = index.get(iriOf(row, "b") ?? "");
    if (from === undefined || to === undefined) continue;
    cells[from][to] = countOf(row);
    max = Math.max(max, cells[from][to]);
  }
  return { classes: [...classes], cells, max };
}

/**
 * 0 for no links, else 1 to {@link TINT_STEPS} on a logarithmic scale: link counts usually span
 * orders of magnitude, and a linear tint would leave all but the largest cell blank.
 */
export function tintStep(count: number, max: number): number {
  if (count <= 0) return 0;
  if (max <= 1) return TINT_STEPS;
  return 1 + Math.round((Math.log(count) / Math.log(max)) * (TINT_STEPS - 1));
}
