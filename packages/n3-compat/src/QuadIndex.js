// **QuadIndex** stores quads of numbers in typed arrays.
//
// Every quad has a slot of four numbers: subject, predicate, object and graph. A hash table finds
// the slot of a quad. For patterns there are lists of slots in a sorted order. They are made when a
// pattern needs them, and new quads are sorted and merged into them at the next pattern, so that
// adding a quad stays cheap. No number is 0.

const EMPTY = new Uint32Array(0);

// Sorted orders by the places of their keys in a slot. The first three start with the graph,
// for patterns with a graph. The others end with it, for patterns that look in all graphs.
const ORDERS = [[3, 0, 1, 2], [3, 1, 2, 0], [3, 2, 0, 1], [0, 1, 2, 3], [1, 2, 0, 3], [2, 0, 1, 3]];
const GRAPH = [3];

// The factors of the hash function are random, so that nobody can prepare quads that collide
const factor = () => Math.random() * 0x100000000 | 1;
const F0 = factor(), F1 = factor(), F2 = factor(), F3 = factor();
export function hash(subject, predicate, object, graph) {
  let h = Math.imul(subject, F0) + Math.imul(predicate, F1) + Math.imul(object, F2) + Math.imul(graph, F3) | 0;
  h = Math.imul(h ^ h >>> 16, 0x85EBCA6B);
  h = Math.imul(h ^ h >>> 13, 0xC2B2AE35);
  return h ^ h >>> 16;
}

function compare(quads, x, y, order) {
  x *= 4, y *= 4;
  let difference = 0;
  for (let i = 0; i < 4 && difference === 0; i++)
    difference = quads[x + order[i]] - quads[y + order[i]];
  return difference;
}

// Sorts the slots by the given keys and returns them, perhaps in another array
const BITS = 11, counts = new Uint32Array(1 << BITS);
function sort(quads, slots, order) {
  const { length } = slots;
  // A document that lists its quads by subject is in order already
  let sorted = 1;
  if (order.length === 4)
    while (sorted < length && compare(quads, slots[sorted - 1], slots[sorted], order) < 0)
      sorted++;
  if (sorted >= length)
    return slots;
  if (length < 100 && order.length === 4) {
    for (; sorted < length; sorted++) {
      const slot = slots[sorted];
      let i = sorted;
      for (; i > 0 && compare(quads, slots[i - 1], slot, order) > 0; i--)
        slots[i] = slots[i - 1];
      slots[i] = slot;
    }
    return slots;
  }
  // Radix sort from the last key to the first
  let other = new Uint32Array(length);
  for (let key = order.length - 1; key >= 0; key--) {
    const place = order[key], first = quads[slots[0] * 4 + place];
    let different = 0;
    for (let i = 1; i < length; i++)
      different |= quads[slots[i] * 4 + place] ^ first;
    for (let shift = 0; shift < 32 && different >>> shift !== 0; shift += BITS) {
      counts.fill(0);
      for (let i = 0; i < length; i++)
        counts[quads[slots[i] * 4 + place] >>> shift & counts.length - 1]++;
      for (let i = 0, start = 0; i < counts.length; i++) {
        const count = counts[i];
        counts[i] = start, start += count;
      }
      for (let i = 0; i < length; i++) {
        const slot = slots[i];
        other[counts[quads[slot * 4 + place] >>> shift & counts.length - 1]++] = slot;
      }
      [slots, other] = [other, slots];
    }
  }
  return slots;
}

function merge(quads, left, right, order) {
  const merged = new Uint32Array(left.length + right.length);
  let i = 0, j = 0, length = 0;
  if (compare(quads, left[left.length - 1], right[0], order) < 0)
    merged.set(left), i = length = left.length;
  while (i < left.length && j < right.length)
    merged[length++] = compare(quads, left[i], right[j], order) < 0 ? left[i++] : right[j++];
  merged.set(i < left.length ? left.subarray(i) : right.subarray(j), length);
  return merged;
}

// Compares the first keys of a slot
function compareKeys(quads, slot, order, keys, depth) {
  let difference = 0;
  for (let i = 0; i < depth && difference === 0; i++)
    difference = quads[slot * 4 + order[i]] - keys[i];
  return difference;
}

// Returns the first place from which the slots have at least the given keys
function lowerBound(quads, slots, low, high, order, keys, depth) {
  while (low < high) {
    const middle = low + high >>> 1;
    if (compareKeys(quads, slots[middle], order, keys, depth) < 0)
      low = middle + 1;
    else
      high = middle;
  }
  return low;
}

// Returns the place after the last slot with the given keys, starting at their lower bound.
// This is fast for short ranges.
function upperBound(quads, slots, low, high, order, keys, depth) {
  if (low === high || compareKeys(quads, slots[low], order, keys, depth) !== 0)
    return low;
  let step = 1;
  while (low + step < high && compareKeys(quads, slots[low + step], order, keys, depth) === 0)
    low += step, step *= 2;
  if (low + step < high)
    high = low + step;
  while (low + 1 < high) {
    const middle = low + high >>> 1;
    if (compareKeys(quads, slots[middle], order, keys, depth) === 0)
      low = middle;
    else
      high = middle;
  }
  return high;
}

// **Cursor** goes through the quads that matched a pattern when it was made.
// It skips the quads that are removed before it reaches them.
class Cursor {
  constructor(index, order, parts) {
    this.index = index;
    this.quads = index.quads;
    this.state = index.state;
    this.removals = index.removals;
    this.order = order;
    // Lists of slots, each with its current place and its end
    this.parts = parts;
    this.slots = EMPTY;
    this.place = this.end = 0;
    if (parts.length === 1)
      [{ slots: this.slots, place: this.place, end: this.end }] = parts;
  }

  // Returns where the next quad is in `quads`, or -1
  next() {
    for (;;) {
      let slot;
      if (this.place < this.end)
        slot = this.slots[this.place++];
      else if (this.parts.length < 2 || (slot = this.nextOfParts()) < 0)
        return -1;
      const { index, state, quads } = this, removal = state.dead === null ? 0 : state.dead[slot], at = slot * 4;
      // If the quad was removed after the start, or got another slot, look whether it is there now
      if (removal === 0 && index.state === state || (removal === 0 || removal > this.removals) &&
          index.has(quads[at], quads[at + 1], quads[at + 2], quads[at + 3]))
        return at;
    }
  }

  nextOfParts() {
    let first = null, slot = -1;
    for (const part of this.parts) {
      if (part.place < part.end) {
        const candidate = part.slots[part.place];
        if (first === null || compare(this.quads, candidate, slot, this.order) < 0)
          first = part, slot = candidate;
      }
    }
    if (first !== null)
      first.place++;
    return slot;
  }
}

export default class QuadIndex {
  constructor() {
    this.quads = EMPTY;
    // The number of slots, and of quads
    this.length = this.size = 0;
    // The hash table has the numbers of slots, counted from 1. It is made when it is needed.
    this.table = null;
    // `dead` has the number of the removal for the slots of removed quads, and 0 for the others.
    // There is a new object when the quads get other slots.
    this.state = { dead: null };
    this.removals = 0;
    this.orders = null;
    // The number of quads in every graph
    this.graphs = null;
    this.graph = null;
  }

  // Returns the place of the quad in the hash table, or -1 minus the place where it belongs
  find(subject, predicate, object, graph) {
    const { table, quads } = this, mask = table.length - 1;
    let place = hash(subject, predicate, object, graph) & mask;
    for (;; place = place + 1 & mask) {
      const at = table[place] * 4 - 4;
      if (at < 0)
        return -1 - place;
      if (quads[at] === subject && quads[at + 1] === predicate && quads[at + 2] === object && quads[at + 3] === graph)
        return place;
    }
  }

  makeTable() {
    const { quads, length, state: { dead } } = this;
    let capacity = 16;
    while (capacity < this.size * 2 + 2)
      capacity *= 2;
    const table = this.table = new Uint32Array(capacity);
    for (let slot = 0, at = 0; slot < length; slot++, at += 4) {
      if (dead === null || dead[slot] === 0) {
        let place = hash(quads[at], quads[at + 1], quads[at + 2], quads[at + 3]) & capacity - 1;
        while (table[place] !== 0)
          place = place + 1 & capacity - 1;
        table[place] = slot + 1;
      }
    }
  }

  has(subject, predicate, object, graph) {
    if (this.size === 0)
      return false;
    if (this.table === null)
      this.makeTable();
    return this.find(subject, predicate, object, graph) >= 0;
  }

  // Adds a quad and returns whether it is new
  add(subject, predicate, object, graph) {
    if (this.table === null || this.size * 2 >= this.table.length)
      this.makeTable();
    const place = this.find(subject, predicate, object, graph);
    if (place >= 0)
      return false;
    this.append(subject, predicate, object, graph);
    this.table[-1 - place] = this.length;
    return true;
  }

  // Adds a quad that is known to be new, without the hash table
  append(subject, predicate, object, graph) {
    const at = this.length * 4;
    if (at === this.quads.length)
      this.reserve(Math.max(8, this.length * 2));
    const { quads } = this;
    quads[at] = subject;
    quads[at + 1] = predicate;
    quads[at + 2] = object;
    quads[at + 3] = graph;
    this.length++;
    this.size++;
    if (this.graph === null || this.graph.id !== graph) {
      if (this.graphs === null)
        this.graphs = new Map();
      this.graph = this.graphs.get(graph);
      if (this.graph === undefined)
        this.graphs.set(graph, this.graph = { id: graph, size: 0 });
    }
    this.graph.size++;
  }

  reserve(slots) {
    const { quads, state } = this, { dead } = state;
    (this.quads = new Uint32Array(slots * 4)).set(quads);
    if (dead !== null)
      (state.dead = new Uint32Array(slots)).set(dead);
  }

  // Removes a quad and returns whether it was there
  remove(subject, predicate, object, graph) {
    if (!this.has(subject, predicate, object, graph))
      return false;
    const { table, quads, state } = this, mask = table.length - 1;
    let free = this.find(subject, predicate, object, graph);
    if (state.dead === null)
      state.dead = new Uint32Array(quads.length / 4);
    state.dead[table[free] - 1] = ++this.removals;
    // Move the quads after it, so that the search for them doesn't end at the free place
    for (let place = free + 1 & mask, slot; (slot = table[place]) !== 0; place = place + 1 & mask) {
      const at = slot * 4 - 4, home = hash(quads[at], quads[at + 1], quads[at + 2], quads[at + 3]);
      if ((place - home & mask) >= (place - free & mask))
        table[free] = slot, free = place;
    }
    table[free] = 0;
    this.size--;

    const content = this.graphs.get(graph);
    if (--content.size === 0) {
      this.graphs.delete(graph);
      this.graph = null;
    }
    if (this.length - this.size > this.size + 64)
      this.compact();
    return true;
  }

  // Frees the slots of removed quads
  compact() {
    if (this.length === this.size)
      return;
    const { quads, length, size, state: { dead } } = this, slots = new Uint32Array(length + 1);
    this.quads = new Uint32Array(Math.max(8, size + (size >> 1)) * 4);
    let next = 0;
    for (let slot = 0; slot < length; slot++) {
      slots[slot] = next;
      if (dead[slot] === 0) {
        for (let i = 0; i < 4; i++)
          this.quads[next * 4 + i] = quads[slot * 4 + i];
        next++;
      }
    }
    slots[length] = next;
    if (this.orders !== null) {
      for (const order of this.orders) {
        if (order) {
          order.done = slots[order.done];
          order.runs = order.runs.map(run => run.filter(slot => dead[slot] === 0).map(slot => slots[slot]))
            .filter(run => run.length !== 0);
        }
      }
    }
    this.length = next;
    this.table = null;
    this.state = { dead: null };
  }

  // Returns the sorted lists of slots that together have all quads.
  // Every list is more than twice as long as the next.
  runs(number) {
    const orders = this.orders || (this.orders = ORDERS.map(() => null));
    const order = orders[number] || (orders[number] = { done: 0, runs: [] });
    const { quads, length, state: { dead } } = this, { runs, done } = order;
    if (done < length) {
      let slots = new Uint32Array(length - done), count = 0;
      for (let slot = done; slot < length; slot++)
        if (dead === null || dead[slot] === 0)
          slots[count++] = slot;
      order.done = length;
      if (count !== 0) {
        slots = sort(quads, count === slots.length ? slots : slots.slice(0, count), ORDERS[number]);
        while (runs.length !== 0 && runs[runs.length - 1].length <= 2 * slots.length)
          slots = merge(quads, runs.pop(), slots, ORDERS[number]);
        runs.push(slots);
      }
    }
    return runs;
  }

  // Returns the parts of the sorted lists in which the slots have the given first keys
  ranges(number, keys, depth) {
    const { quads } = this, order = ORDERS[number], parts = [];
    for (const slots of this.size === 0 ? [] : this.runs(number)) {
      let place = 0, end = slots.length;
      if (depth !== 0) {
        place = lowerBound(quads, slots, 0, end, order, keys, depth);
        end = upperBound(quads, slots, place, end, order, keys, depth);
      }
      if (place < end)
        parts.push({ slots, place, end });
    }
    return parts;
  }

  // Finds the quads that match the pattern, in which 0 and undefined match everything.
  // They come sorted by graph, and in every graph like in N3.js: patterns with an object and without
  // a predicate, or with a subject and an object, by object; other patterns with a predicate and
  // without a subject by predicate; all others by subject.
  match(subject, predicate, object, graph) {
    let number = object && (subject || !predicate) ? 2 : !subject && predicate ? 1 : 0, depth = 0;
    const first = number, keys = number === 0 ? [subject, predicate, object] :
        number === 1 ? [predicate, object, subject] : [object, subject, predicate];
    while (keys[depth])
      depth++;
    // With a single graph, its number can be given, which saves the orders for all graphs
    if (!graph && this.size !== 0 && this.graphs.size === 1)
      [graph] = this.graphIds();
    if (graph)
      keys.unshift(graph), depth++;
    else if (depth !== 0)
      number += 3;

    const parts = this.ranges(number, keys, depth), cursor = new Cursor(this, ORDERS[number], parts);
    if (number < 3 || parts.length === 0)
      return cursor;
    // Sort by graph
    let slots = new Uint32Array(parts.reduce((sum, { place, end }) => sum + end - place, 0)), length = 0;
    for (let at; (at = cursor.next()) >= 0;)
      slots[length++] = at / 4;
    slots = sort(this.quads, length === slots.length ? slots : slots.slice(0, length), GRAPH);
    return new Cursor(this, ORDERS[first], [{ slots, place: 0, end: length }]);
  }

  // Counts the quads that match the pattern
  count(subject, predicate, object, graph) {
    if (this.size === 0)
      return 0;
    if (!subject && !predicate && !object) {
      if (!graph)
        return this.size;
      const content = this.graphs.get(graph);
      return content ? content.size : 0;
    }
    if (subject && predicate && object && graph)
      return this.has(subject, predicate, object, graph) ? 1 : 0;
    if (!graph && this.graphs.size === 1)
      [graph] = this.graphIds();
    // The first keys of the order that has the given ones first
    let number = subject ? object && !predicate ? 2 : 0 : predicate ? 1 : 2, depth = 0;
    const keys = number === 0 ? [subject, predicate, object] :
        number === 1 ? [predicate, object, subject] : [object, subject, predicate];
    while (keys[depth])
      depth++;
    if (graph)
      keys.unshift(graph), depth++;
    else
      number += 3;
    const { dead } = this.state;
    let count = 0;
    for (const { slots, place, end } of this.ranges(number, keys, depth)) {
      count += end - place;
      if (this.length !== this.size)
        for (let i = place; i < end; i++)
          if (dead[slots[i]] !== 0)
            count--;
    }
    return count;
  }

  // Adds the quads that are in both indexes to an empty one
  intersect(other, result) {
    const [small, large] = this.size < other.size ? [this, other] : [other, this];
    if (small.size === 0)
      return;
    if (small.size < large.size >> 4) {
      const cursor = small.match(), { quads } = cursor;
      for (let at; (at = cursor.next()) >= 0;)
        if (large.has(quads[at], quads[at + 1], quads[at + 2], quads[at + 3]))
          result.append(quads[at], quads[at + 1], quads[at + 2], quads[at + 3]);
      return;
    }
    // Go through both in the same order, and skip what the other doesn't have
    let left = small, right = large, slots = left.sorted(), others = right.sorted(), i = 0, j = 0;
    const isDead = ({ state: { dead } }, slot) => dead !== null && dead[slot] !== 0;
    const keys = [0, 0, 0, 0], [order] = ORDERS;
    while (i < slots.length && j < others.length) {
      const at = slots[i] * 4, { quads } = left;
      for (let key = 0; key < 4; key++)
        keys[key] = quads[at + order[key]];
      // The first place in the other list that is not before this quad
      let step = 1;
      while (j < others.length && compareKeys(right.quads, others[j], order, keys, 4) < 0)
        j += step, step *= 2;
      if (step > 2)
        j = lowerBound(right.quads, others, j - (step >> 1) + 1, Math.min(j, others.length), order, keys, 4);
      if (j < others.length && compareKeys(right.quads, others[j], order, keys, 4) === 0) {
        if (!isDead(left, slots[i]) && !isDead(right, others[j]))
          result.append(quads[at], quads[at + 1], quads[at + 2], quads[at + 3]);
        j++;
      }
      i++;
      [left, right, slots, others, i, j] = [right, left, others, slots, j, i];
    }
  }

  // Returns all slots by graph and subject in a single list
  sorted() {
    const runs = this.runs(0);
    while (runs.length > 1) {
      const last = runs.pop();
      runs.push(merge(this.quads, runs.pop(), last, ORDERS[0]));
    }
    return runs[0];
  }

  // Calls the function with the numbers in the given place of all quads that match the pattern.
  // Numbers can come repeatedly. They are in the order of N3.js.
  forEach(place, subject, predicate, object, graph, callback) {
    const bound = [subject, predicate, object];
    // Look for an order in which the bound keys come first and then the wanted one
    for (let number = 0; number < 3; number++) {
      const order = ORDERS[number];
      let depth = 1;
      while (depth < 4 && bound[order[depth]])
        depth++;
      if (order[depth] === place && bound.every((key, i) => !key || order.indexOf(i) < depth)) {
        for (const id of graph ? [graph] : this.graphIds())
          this.forEachKey(number, depth, [id, ...order.slice(1, depth).map(i => bound[i])], callback);
        return;
      }
    }
    // All predicates and objects of a subject come by predicate in N3.js, the others by themselves
    for (const id of graph ? [graph] : this.graphIds()) {
      const cursor = this.match(subject, predicate, object, id), found = new Set();
      for (let at; (at = cursor.next()) >= 0;)
        found.add(cursor.quads[at + place]);
      const ids = [...found];
      if (!subject)
        ids.sort((a, b) => a - b);
      ids.forEach(callback);
    }
  }

  // Calls the function once with every number that follows the given keys in the order
  forEachKey(number, depth, keys, callback) {
    const { quads, state: { dead } } = this, order = ORDERS[number], runs = this.runs(number), found = [];
    for (const slots of runs) {
      let place = lowerBound(quads, slots, 0, slots.length, order, keys, depth);
      while (place < slots.length && compareKeys(quads, slots[place], order, keys, depth) === 0) {
        const key = keys[depth] = quads[slots[place] * 4 + order[depth]];
        const end = upperBound(quads, slots, place, slots.length, order, keys, depth + 1);
        // One of the quads with this key must still be there
        if (dead !== null)
          while (place < end && dead[slots[place]] !== 0)
            place++;
        if (place < end)
          found.push(key);
        place = end;
      }
    }
    if (runs.length > 1)
      found.sort((a, b) => a - b);
    for (let i = 0; i < found.length; i++)
      if (i === 0 || found[i] !== found[i - 1])
        callback(found[i]);
  }

  // The graphs in the order of their numbers
  graphIds() {
    const ids = this.size === 0 ? [] : [...this.graphs.keys()];
    return ids.length > 1 ? ids.sort((a, b) => a - b) : ids;
  }

  // Returns a copy, which shares the sorted lists because they don't change
  clone() {
    this.compact();
    const copy = new QuadIndex();
    copy.quads = this.quads.slice(0, this.length * 4);
    copy.length = copy.size = this.size;
    copy.table = this.table && this.table.slice();
    copy.orders = this.orders && this.orders.map(order => order && { done: order.done, runs: order.runs.slice() });
    if (this.size !== 0)
      copy.graphs = new Map([...this.graphs].map(([id, { size }]) => [id, { id, size }]));
    return copy;
  }
}
