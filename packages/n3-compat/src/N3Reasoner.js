// **N3Reasoner** applies rules to the quads of a store until nothing new follows.
import DF from './N3DataFactory';
import N3Store from './N3Store';
import QuadIndex, { hash } from './QuadIndex';

/**
 * Gets rules from a dataset. This will only collect horn rules declared using log:implies.
 */
export function getRulesFromDataset(dataset) {
  function read(...pattern) {
    return dataset.getQuads ? dataset.getQuads(...pattern) : [...dataset.match(...pattern)];
  }
  return read(null, DF.namedNode('http://www.w3.org/2000/10/swap/log#implies'), null, DF.defaultGraph())
    .map(({ subject, object }) => ({
      premise: read(null, null, null, subject),
      conclusion: read(null, null, null, object),
    }));
}

// Finds the quads with certain numbers in some of their places, which are the bits of `places`.
// Quads with the same numbers there form a chain that starts with the newest.
class Chains {
  constructor(index, places) {
    this.index = index;
    this.places = places;
    this.length = 0;
    // The first slot of every chain and the next one of every slot, counted from 1
    this.heads = this.next = new Uint32Array(0);
  }

  hash(subject, predicate, object, graph) {
    const { places } = this;
    return hash(places & 1 && subject, places & 2 && predicate, places & 4 && object, graph) & this.heads.length - 1;
  }

  // Returns the first slot of the chain in which quads with these numbers are
  first(subject, predicate, object, graph) {
    const { quads, length } = this.index;
    if (length > this.heads.length) {
      const size = 2 ** Math.ceil(Math.log2(length + 8));
      this.heads = new Uint32Array(size);
      this.next = new Uint32Array(size);
      this.length = 0;
    }
    for (; this.length < length; this.length++) {
      const at = this.length * 4, place = this.hash(quads[at], quads[at + 1], quads[at + 2], quads[at + 3]);
      this.next[this.length] = this.heads[place];
      this.heads[place] = this.length + 1;
    }
    return this.heads[this.hash(subject, predicate, object, graph)];
  }
}

export default class N3Reasoner {
  constructor(store, options = {}) {
    this._store = store;
    // Optional safety budgets for reasoning over untrusted rules or data
    this._maxDerivations = options.maxDerivations === undefined ? Infinity : options.maxDerivations;
    // Caps a rule's premise count, as `_join` recurses once per premise
    this._maxPremiseDepth = options.maxPremiseDepth === undefined ? Infinity : options.maxPremiseDepth;
  }

  reason(rules) {
    if (!Array.isArray(rules))
      rules = getRulesFromDataset(rules);

    // A store from another copy of N3 has other indexes, so derive from a copy of its quads
    const store = this._store;
    if (!(store._index instanceof QuadIndex)) {
      const copy = new N3Store(store.getQuads()), { _index: index } = copy, { length } = index;
      try {
        new N3Reasoner(copy, { maxDerivations: this._maxDerivations, maxPremiseDepth: this._maxPremiseDepth })
          .reason(rules);
      }
      finally {
        const read = copy._createReader();
        for (let slot = length; slot < index.length; slot++)
          store.addQuad(read(index.quads, slot * 4));
      }
      return;
    }

    rules = rules.map(rule => this._createRule(rule));
    // Reject rules with more body triples than the configured premise depth:
    // `_join` recurses once per premise, so an over-long rule would
    // otherwise overflow the stack with an uncatchable RangeError.
    for (const rule of rules) {
      if (rule.premise.length > this._maxPremiseDepth)
        throw new Error(`Reasoning rule exceeds the maximum premise depth of ${this._maxPremiseDepth}`);
    }

    this._derivations = 0;
    this._chains = [];
    store._index.compact();
    for (const graph of store._index.graphIds())
      this._reasonGraph(rules, graph);
  }

  // ### `_createRule` replaces the terms by their numbers, and the variables by -1, -2 and so on
  _createRule({ premise, conclusion }) {
    const variables = [], numbers = new Map();
    const toNumber = term => {
      if (term.termType !== 'Variable')
        return this._store._termToNewNumericId(term);
      if (!numbers.has(term.value))
        numbers.set(term.value, -variables.push(term));
      return numbers.get(term.value);
    };
    const toPattern = ({ subject, predicate, object }) => [toNumber(subject), toNumber(predicate), toNumber(object)];
    return { premise: premise.map(toPattern), conclusion: conclusion.map(toPattern), variables };
  }

  // ### `_reasonGraph` applies the rules to a graph, and then to every quad that follows
  _reasonGraph(rules, graph) {
    const { _index: index } = this._store;
    this._graph = graph;
    let slot = this._limit = index.length;

    // Which premises the quads with a certain predicate can match, with those for all predicates under 0
    const triggers = new Map([[0, []]]);
    for (const { premise, conclusion, variables } of rules) {
      const counts = premise.map(pattern => this._count(pattern));
      const createPlan = first => {
        const pattern = first < 0 ? [] : premise[first], steps = createSteps(premise, counts, first);
        return { pattern, isNew: areNew(pattern), steps, conclusion, values: new Array(variables.length + 1).fill(0) };
      };
      this._join(createPlan(-1), 0);
      premise.forEach((pattern, i) => {
        const predicate = Math.max(pattern[1], 0);
        if (!triggers.has(predicate))
          triggers.set(predicate, []);
        triggers.get(predicate).push(createPlan(i));
      });
    }

    // The other premises only need to match quads up to this one, since later ones have their turn
    for (; slot < index.length; slot++) {
      this._limit = slot + 1;
      const { quads } = index, at = slot * 4;
      for (const predicate of [0, quads[at + 1]]) {
        const plans = triggers.get(predicate);
        if (plans) {
          for (const plan of plans)
            if (bind(plan.pattern, plan.isNew, plan.values.fill(0), quads, at))
              this._join(plan, 0);
        }
      }
    }
  }

  // ### `_find` returns the first slot of a chain with the quads that have the numbers in the given places
  _find(places, subject, predicate, object) {
    const chains = this._chains[places] || (this._chains[places] = new Chains(this._store._index, places));
    return chains.first(subject, predicate, object, this._graph);
  }

  // ### `_count` estimates how many quads match the constants of a pattern
  _count(pattern) {
    const [subject, predicate, object] = pattern, places = (subject > 0) + 2 * (predicate > 0) + 4 * (object > 0);
    let slot = this._find(places, subject, predicate, object), count = 0;
    for (; slot !== 0 && count < 10000; count++)
      slot = this._chains[places].next[slot - 1];
    return count;
  }

  // ### `_join` finds all matches of the premises from the given step on, and adds what follows from them
  _join(plan, i) {
    const { steps, values } = plan;
    if (i === steps.length) {
      this._conclude(plan);
      return;
    }
    const { pattern, isNew, places } = steps[i], { _index: index } = this._store;
    const subject = getValue(pattern[0], values), predicate = getValue(pattern[1], values),
        object = getValue(pattern[2], values);
    if (places === 7) {
      if (index.has(subject, predicate, object, this._graph))
        this._join(plan, i + 1);
      return;
    }
    // What follows from a match can make the arrays longer, but the old ones have the rest of the chain
    const { quads } = index, limit = this._limit, graph = this._graph;
    let slot = this._find(places, subject, predicate, object);
    for (const { next } = this._chains[places]; slot !== 0; slot = next[slot - 1]) {
      const at = slot * 4 - 4;
      if (slot <= limit && quads[at + 3] === graph && bind(pattern, isNew, values, quads, at))
        this._join(plan, i + 1);
    }
  }

  // ### `_conclude` adds the conclusions with the current values of the variables
  _conclude({ conclusion, values }) {
    for (let i = 0; i < conclusion.length; i++) {
      const pattern = conclusion[i], subject = getValue(pattern[0], values),
          predicate = getValue(pattern[1], values), object = getValue(pattern[2], values);
      // Variables that are only in the conclusion have no value.
      // The quad beyond the budget is added as well, so the store has everything that was counted.
      if (subject !== 0 && predicate !== 0 && object !== 0 &&
          this._store._addQuad(subject, predicate, object, this._graph) && ++this._derivations > this._maxDerivations)
        throw new Error(`Reasoning exceeded the maximum of ${this._maxDerivations} derivations`);
    }
  }
}

// Returns the value of a variable, which is a negative number, or the constant itself
function getValue(term, values) {
  return term < 0 ? values[-term] : term;
}

// Compares a quad with a pattern, and sets the variables that are new in it
function bind(pattern, isNew, values, quads, at) {
  for (let i = 0; i < 3; i++) {
    const term = pattern[i], id = quads[at + i];
    if (isNew[i])
      values[-term] = id;
    else if (getValue(term, values) !== id)
      return false;
  }
  return true;
}

// Returns for every place of a pattern whether a variable gets its value there
function areNew(pattern, known = new Set()) {
  return pattern.map((term, i) => term < 0 && !known.has(term) && pattern.indexOf(term) === i);
}

// Puts the premises other than the first in an order in which each has few matches
function createSteps(premise, counts, first) {
  const known = new Set(premise[first]), steps = [], left = new Set(premise.keys());
  left.delete(first);
  function estimate(i) {
    // Every variable with a value makes it much more selective than its constants
    return counts[i] / 100 ** premise[i].filter(term => term < 0 && known.has(term)).length;
  }
  while (left.size !== 0) {
    const next = [...left].reduce((best, i) => estimate(i) < estimate(best) ? i : best);
    left.delete(next);
    const pattern = premise[next], [subject, predicate, object] = pattern.map(term => term > 0 || known.has(term));
    steps.push({ pattern, isNew: areNew(pattern, known), places: subject + 2 * predicate + 4 * object });
    pattern.forEach(term => known.add(term));
  }
  return steps;
}
