// **N3Store** objects store N3 quads by graph in memory.
import { Readable } from 'readable-stream';
import { default as N3DataFactory, Term, NamedNode, termToId, termFromId } from './N3DataFactory';
import namespaces from './IRIs';
import { isDefaultGraph } from './N3Util';
import N3Writer from './N3Writer';
import QuadIndex from './QuadIndex';

const ITERATOR = Symbol('iter');
// Properties of the nested objects that `_graphs` returns
const SIZE = Symbol('size'), GRAPH = Symbol('graph');

// Neither a registration nor its cleanup record may keep a view or store alive.
// Initialize lazily so importing N3 and using lazy views needs no weak-reference APIs.
let observerRegistry;
function finalizeObserver({ store, observer }) {
  const target = store.deref();
  if (target)
    target._removeObserver(observer);
}

// Returns the key of a term in the entity index.
// Keys mark the term type by their first character, so the IRI of a named node
// that starts with such a marker (as relative IRIs can) is wrapped in < and >.
const markedIRI = /^[?_"[.<]/;
function entityKey(term) {
  // The IDs of most terms of this library are their keys, except those of quads, which are empty.
  // IRIs usually start with a letter, which never marks a term type.
  if (term instanceof Term) {
    const { id } = term;
    if (id === '' ? term.termType !== 'Quad' : id.charCodeAt(0) >= 0x61 || !(term instanceof NamedNode))
      return id;
  }
  // Strings are term ids, which only need wrapping when they are IRIs starting with < or .
  if (typeof term === 'string') {
    const first = term.charCodeAt(0);
    return first !== 0x3C && first !== 0x2E || term === '<>' ? term : `<${term}>`;
  }
  const id = termToId(term);
  if (!term)
    return id;
  // Keys of quoted triples are built from the keys of their components
  if (term.termType === 'Quad')
    return JSON.stringify(quadKeyParts(term));
  return term.termType !== 'NamedNode' || !markedIRI.test(term.value) ? id : `<${term.value}>`;
}

// Returns the keys of the components of a quad, nested like the parts of its internal id
function quadKeyParts(quad) {
  const parts = [nestedKey(quad.subject), nestedKey(quad.predicate), nestedKey(quad.object)];
  if (quad.graph && !isDefaultGraph(quad.graph))
    parts.push(nestedKey(quad.graph));
  return parts;
}
function nestedKey(term) {
  return term.termType === 'Quad' ? quadKeyParts(term) : entityKey(term);
}

// ## Constructor
export class N3EntityIndex {
  constructor(options = {}) {
    // `_ids` maps the keys of entities such as `http://xmlns.com/foaf/0.1/name` to numbers,
    // so that the index of quads only has numbers. The default graph has the number 1.
    this._ids = Object.create(null);
    this._ids[''] = 1;
    // inverse of `_ids`
    this._entities = ['', ''];
    // `_terms` keeps terms, unless a custom factory creates them
    this._terms = [null, null];
    // `_blankNodeIndex` is the index of the last automatically named blank node
    this._blankNodeIndex = 0;
    this._factory = options.factory || N3DataFactory;
    this._keepsTerms = this._factory === N3DataFactory;
  }

  // ### `_id` is the last number
  get _id() {
    return this._entities.length - 1;
  }

  // ### `_term` returns the term with the given number
  _term(number) {
    if (!this._keepsTerms)
      return this._termFromId(this._entities[number]);
    return this._terms[number] || (this._terms[number] = this._termFromId(this._entities[number]));
  }

  _termFromId(id) {
    // A key in < and > is a named node
    if (id[0] === '<')
      return this._factory.namedNode(id.substring(1, id.length - 1));
    // A key starting with . is a quoted triple
    if (id[0] === '.') {
      const numbers = id.split('.');
      return this._factory.quad(
        this._term(numbers[1]),
        this._term(numbers[2]),
        this._term(numbers[3]),
        numbers[4] && this._term(numbers[4]),
      );
    }
    return termFromId(id, this._factory);
  }

  // ### `_key` returns the key of a term, or undefined if the term has parts without number.
  // With `add`, the parts get numbers.
  _key(term, add) {
    if (term && !term.id && term.termType === 'Quad') {
      let key = '';
      const parts = [term.subject, term.predicate, term.object];
      // This assumes that no graph term is present - we may wish to error if there is one
      if (!isDefaultGraph(term.graph))
        parts.push(term.graph);
      for (const part of parts) {
        const number = add ? this._termToNewNumericId(part) : this._termToNumericId(part);
        if (!number)
          return undefined;
        key += `.${number}`;
      }
      return key;
    }
    return entityKey(term);
  }

  // ### `_termToNumericId` returns the number of a term, or undefined if it has none
  _termToNumericId(term) {
    if (typeof term !== 'string')
      return this._ids[this._key(term, false)];
    // The string is the key unless it starts with < or . as an IRI (see `entityKey`). Read the first
    // character from the key after a match, which is cheaper than from a concatenated string.
    const number = this._ids[term], first = (number ? this._entities[number] : term).charCodeAt(0);
    return first !== 0x3C && first !== 0x2E ? number : this._ids[entityKey(term)];
  }

  // ### `_termToNewNumericId` returns the number of a term, and adds the term if it has none
  _termToNewNumericId(term) {
    if (typeof term === 'string')
      return this._termToNumericId(term) || this._addEntity(entityKey(term), null);
    const key = this._key(term, true);
    return this._ids[key] || this._addEntity(key, term);
  }

  // ### `_addEntity` gives the next number to a key.
  // Terms of the default factory can be returned as they are.
  _addEntity(key, term) {
    this._terms.push(this._keepsTerms && term instanceof Term && term.termType !== 'Quad' ? term : null);
    return this._ids[key] = this._entities.push(key) - 1;
  }

  createBlankNode(suggestedName) {
    let name, index;
    // Generate a name based on the suggested name
    if (suggestedName) {
      name = suggestedName = `_:${suggestedName}`, index = 1;
      while (this._ids[name])
        name = suggestedName + index++;
    }
    // Generate a generic blank node name
    else {
      do { name = `_:b${this._blankNodeIndex++}`; }
      while (this._ids[name]);
    }
    // Add the blank node to the entities, avoiding the generation of duplicates
    this._addEntity(name, null);
    return this._factory.blankNode(name.substr(2));
  }
}

// Returns the size of a store from this copy of N3 if it is known without counting,
// or null otherwise
function knownSize(dataset) {
  return dataset instanceof N3Store ? dataset._size : null;
}

// ## Constructor
export default class N3Store {
  constructor(quads, options) {
    // The number of quads is initially zero
    this._size = 0;
    // `_index` contains the numbers of the quads
    this._index = new QuadIndex();
    // `_observers` contains weak references to views notified before every mutation
    this._observers = null;

    // Shift parameters if `quads` is not given
    if (!options && quads && !quads[0] && !(typeof quads.match === 'function'))
      options = quads, quads = null;
    options = options || {};
    this._factory = options.factory || N3DataFactory;
    this._matchSemantics = validateMatchSemantics(options.matchSemantics);
    this._entityIndex = options.entityIndex || new N3EntityIndex({ factory: this._factory });

    // Add quads if passed
    if (quads)
      this.addAll(quads);
  }

  // ## Public properties

  // ### `size` returns the number of quads in the store
  get size() {
    // The quad count is kept up to date by every change,
    // except by reasoners from earlier versions of N3, which set it to null
    if (this._size === null)
      this._size = this.countQuads();
    return this._size;
  }

  // ## Private methods

  // ### `_termToNumericId` returns the number of a term, or undefined if it has none
  _termToNumericId(term) {
    return this._entityIndex._termToNumericId(term);
  }

  // ### `_termToNewNumericId` returns the number of a term, and adds the term if it has none
  _termToNewNumericId(term) {
    return this._entityIndex._termToNewNumericId(term);
  }

  // ### `_graphs` returns the quads as nested objects, like the indexes of other versions of N3.
  // It is only for code that was written for them, such as their reasoners.
  get _graphs() {
    const graphs = Object.create(null), cursor = this._index.match();
    for (let at; (at = cursor.next()) >= 0;) {
      const [subject, predicate, object, graph] = cursor.quads.subarray(at, at + 4);
      const content = graphs[graph] || (graphs[graph] = {
        subjects: { [SIZE]: 0 }, predicates: { [SIZE]: 0 }, objects: { [SIZE]: 0 },
      });
      this._addToIndex(content.subjects,   subject,   predicate, object);
      this._addToIndex(content.predicates, predicate, object,    subject);
      this._addToIndex(content.objects,    object,    subject,   predicate);
    }
    // Adding to the subjects adds to the store from now on
    for (const graph in graphs)
      graphs[graph].subjects[GRAPH] = Number(graph);
    return graphs;
  }

  // ### `_getGraphs` returns all graphs as nested objects
  _getGraphs() {
    return this._graphs;
  }

  // ### `_addToIndex` adds a quad to one of the nested objects of `_graphs`.
  // Returns if the index has changed, if the entry did not already exist.
  _addToIndex(index0, key0, key1, key2) {
    const index1 = index0[key0] || (index0[SIZE]++, index0[key0] = { [SIZE]: 0 });
    const index2 = index1[key1] || (index1[SIZE]++, index1[key1] = { [SIZE]: 0 });
    if (key2 in index2)
      return false;
    index2[key2] = null;
    index2[SIZE]++;
    if (index0[GRAPH])
      this._index.add(Number(key0), Number(key1), Number(key2), index0[GRAPH]);
    return true;
  }

  // ### `_pattern` returns the numbers of a pattern, or null if nothing can match it.
  // Terms that are `undefined` or `null` match everything.
  _pattern(subject, predicate, object, graph) {
    if (subject   && !(subject   = this._termToNumericId(subject))   ||
        predicate && !(predicate = this._termToNumericId(predicate)) ||
        object    && !(object    = this._termToNumericId(object)))
      return null;
    if (graph === '')
      graph = 1;
    else if (graph && !(graph = this._termToNumericId(graph)))
      return null;
    return [subject || 0, predicate || 0, object || 0, graph || 0];
  }

  // ### `_createReader` returns a function that returns the quad at a place of an array of numbers.
  // It gets the terms from the previous quad where the numbers are the same.
  _createReader() {
    const entities = this._entityIndex, factory = this._factory;
    let subject, predicate, object, graph;
    let subjectId = 0, predicateId = 0, objectId = 0, graphId = 0;
    return (ids, i) => {
      if (graphId !== ids[i + 3])
        graph = entities._term(graphId = ids[i + 3]);
      if (subjectId !== ids[i])
        subject = entities._term(subjectId = ids[i]);
      if (predicateId !== ids[i + 1])
        predicate = entities._term(predicateId = ids[i + 1]);
      if (objectId !== ids[i + 2])
        object = entities._term(objectId = ids[i + 2]);
      return factory.quad(subject, predicate, object, graph);
    };
  }

  // ### `_addObserver` registers a mutation observer.
  _addObserver(view) {
    const observer = new WeakRef(view);
    const registry = observerRegistry || (observerRegistry = new FinalizationRegistry(finalizeObserver));
    registry.register(view, { store: new WeakRef(this), observer }, observer);
    (this._observers || (this._observers = new Set())).add(observer);
    return observer;
  }

  // ### `_removeObserver` unregisters a mutation observer.
  _removeObserver(observer) {
    observerRegistry.unregister(observer);
    if (this._observers) {
      this._observers.delete(observer);
      if (this._observers.size === 0)
        this._observers = null;
    }
  }

  // ### `_notifyObservers` notifies observers of a mutation.
  _notifyObservers(subjectId, predicateId, objectId, graphId, added) {
    // Observers can remove themselves during Set iteration
    for (const observer of this._observers) {
      const view = observer.deref();
      if (view)
        view._onParentMutation(subjectId, predicateId, objectId, graphId, added);
      else
        // Finalization may be delayed; also prune collected views during notification.
        this._removeObserver(observer);
    }
  }

  // ## Public methods

  // ### `add` adds the specified quad to the dataset.
  // Returns the dataset instance it was called on.
  // Existing quads, as defined in Quad.equals, will be ignored.
  add(quad) {
    this.addQuad(quad);
    return this;
  }

  // ### `addQuad` adds a new quad to the store.
  // Returns if the quad index has changed, if the quad did not already exist.
  addQuad(subject, predicate, object, graph) {
    // Shift arguments if a quad object is given instead of components
    if (!predicate)
      graph = subject.graph, object = subject.object,
        predicate = subject.predicate, subject = subject.subject;

    // Convert terms to internal string representation
    graph = graph ? this._termToNewNumericId(graph) : 1;

    // Map long IRIs to shared numeric identifiers before updating the indexes.
    subject   = this._termToNewNumericId(subject);
    predicate = this._termToNewNumericId(predicate);
    object    = this._termToNewNumericId(object);
    return this._addQuad(subject, predicate, object, graph);
  }

  // ### `_addQuad` adds a quad using identifiers from this store's entity index.
  _addQuad(subject, predicate, object, graph) {
    // Notify observers before inserting a new quad so snapshots retain their prior contents
    if (this._observers !== null) {
      if (this._index.has(subject, predicate, object, graph))
        return false;
      this._notifyObservers(subject, predicate, object, graph, true);
    }
    if (!this._index.add(subject, predicate, object, graph))
      return false;
    if (this._size !== null) this._size++;
    return true;
  }

  // ### `_addFrom` adds the quads of a store that shares this store's entity index,
  // so no terms need to be converted. With `other`, it only adds the quads that are not in that store.
  _addFrom(store, other = null) {
    if (other === null && this._size === 0 && this._observers === null)
      this._index = store._index.clone(), this._size = this._index.size;
    else {
      const cursor = store._index.match(), { quads } = cursor;
      for (let at; (at = cursor.next()) >= 0;) {
        const subject = quads[at], predicate = quads[at + 1], object = quads[at + 2], graph = quads[at + 3];
        if (other === null || !other._index.has(subject, predicate, object, graph))
          this._addQuad(subject, predicate, object, graph);
      }
    }
    return this;
  }

  // ### `addQuads` adds multiple quads to the store
  addQuads(quads) {
    for (let i = 0; i < quads.length; i++)
      this.addQuad(quads[i]);
  }

  // ### `delete` removes the specified quad from the dataset.
  // Returns the dataset instance it was called on.
  delete(quad) {
    this.removeQuad(quad);
    return this;
  }

  // ### `has` determines whether a dataset includes a certain quad or quad pattern.
  has(subjectOrQuad, predicate, object, graph) {
    // A quad with no other bound terms is the whole quad; otherwise it is a quoted subject
    if (subjectOrQuad && subjectOrQuad.subject &&
        (predicate === undefined || predicate === null) &&
        (object === undefined || object === null) &&
        (graph === undefined || graph === null))
      ({ subject: subjectOrQuad, predicate, object, graph } = subjectOrQuad);
    // Fully bound quads need no pattern
    if (subjectOrQuad && predicate && object && graph !== undefined && graph !== null) {
      const subjectId = this._termToNumericId(subjectOrQuad), predicateId = this._termToNumericId(predicate),
          objectId = this._termToNumericId(object), graphId = this._termToNumericId(graph);
      return !!subjectId && !!predicateId && !!objectId && !!graphId &&
        this._index.has(subjectId, predicateId, objectId, graphId);
    }
    const pattern = this._pattern(subjectOrQuad, predicate, object, graph);
    return pattern !== null && this._index.match(...pattern).next() >= 0;
  }

  // ### `import` adds a stream of quads to the store
  import(stream) {
    stream.on('data', quad => { this.addQuad(quad); });
    return stream;
  }

  // ### `removeQuad` removes a quad from the store if it exists
  removeQuad(subject, predicate, object, graph) {
    // Shift arguments if a quad object is given instead of components
    if (!predicate)
      ({ subject, predicate, object, graph } = subject);
    // Convert terms to internal string representation
    graph = graph ? this._termToNumericId(graph) : 1;

    if (!(subject   = subject && this._termToNumericId(subject)) ||
        !(predicate = predicate && this._termToNumericId(predicate)) ||
        !(object    = object && this._termToNumericId(object)))
      return false;
    return this._removeQuad(subject, predicate, object, graph);
  }

  // ### `_removeQuad` removes a quad using identifiers from this store's entity index.
  _removeQuad(subject, predicate, object, graph) {
    // Notify observers before the mutation
    if (this._observers !== null && this._index.has(subject, predicate, object, graph))
      this._notifyObservers(subject, predicate, object, graph, false);
    if (!this._index.remove(subject, predicate, object, graph))
      return false;
    if (this._size !== null) this._size--;
    return true;
  }

  // ### `removeQuads` removes multiple quads from the store
  removeQuads(quads) {
    for (let i = 0; i < quads.length; i++)
      this.removeQuad(quads[i]);
  }

  // ### `remove` removes a stream of quads from the store
  remove(stream) {
    stream.on('data', quad => { this.removeQuad(quad); });
    return stream;
  }

  // ### `removeMatches` removes all matching quads from the store
  // Setting any field to `undefined` or `null` indicates a wildcard.
  removeMatches(subject, predicate, object, graph) {
    const stream = new Readable({ objectMode: true });

    const iterable = this.readQuads(subject, predicate, object, graph);
    stream._read = size => {
      while (--size >= 0) {
        const { done, value } = iterable.next();
        if (done) {
          stream.push(null);
          return;
        }
        stream.push(value);
      }
    };

    return this.remove(stream);
  }

  // ### `deleteGraph` removes all triples with the given graph from the store
  deleteGraph(graph) {
    return this.removeMatches(null, null, null, graph);
  }

  // ### `getQuads` returns an array of quads matching a pattern.
  // Setting any field to `undefined` or `null` indicates a wildcard.
  getQuads(subject, predicate, object, graph) {
    const pattern = this._pattern(subject, predicate, object, graph), results = [];
    if (pattern !== null) {
      const cursor = this._index.match(...pattern), read = this._createReader();
      for (let at; (at = cursor.next()) >= 0;)
        results.push(read(cursor.quads, at));
    }
    return results;
  }

  /**
   * `readQuads` returns a generator of quads matching a pattern.
   * Setting any field to `undefined` or `null` indicates a wildcard.
   * @deprecated Use `match` instead.
   */
  *readQuads(subject, predicate, object, graph) {
    const pattern = this._pattern(subject, predicate, object, graph);
    if (pattern !== null) {
      const cursor = this._index.match(...pattern), read = this._createReader();
      for (let at; (at = cursor.next()) >= 0;)
        yield read(cursor.quads, at);
    }
  }

  // ### `match` returns a new dataset that is comprised of all quads in the current instance matching the given arguments.
  // The logic described in Quad Matching is applied for each quad in this dataset to check if it should be included in the output dataset.
  // Note: This method always returns a new DatasetCore, even if that dataset contains no quads.
  // Note: Since a DatasetCore is an unordered set, the order of the quads within the returned sequence is arbitrary.
  // Setting any field to `undefined` or `null` indicates a wildcard.
  // For backwards compatibility, the object return also implements the Readable stream interface.
  // `options.matchSemantics` controls how the view reacts to later mutations.
  match(subject, predicate, object, graph, options = null) {
    return new DatasetCoreAndReadableStream(this, subject, predicate, object, graph, {
      entityIndex: this._entityIndex,
      matchSemantics: options && options.matchSemantics !== undefined ?
        options.matchSemantics : this._matchSemantics,
    });
  }

  // ### `countQuads` returns the number of quads matching a pattern.
  // Setting any field to `undefined` or `null` indicates a wildcard.
  countQuads(subject, predicate, object, graph) {
    const pattern = this._pattern(subject, predicate, object, graph);
    return pattern === null ? 0 : this._index.count(...pattern);
  }

  // ### `forEach` executes the callback on all quads.
  // Setting any field to `undefined` or `null` indicates a wildcard.
  forEach(callback, subject, predicate, object, graph) {
    this.some(quad => {
      callback(quad, this);
      return false;
    }, subject, predicate, object, graph);
  }

  // ### `every` executes the callback on all quads,
  // and returns `true` if it returns truthy for all them.
  // Setting any field to `undefined` or `null` indicates a wildcard.
  every(callback, subject, predicate, object, graph) {
    return !this.some(quad => !callback(quad, this), subject, predicate, object, graph);
  }

  // ### `some` executes the callback on all quads,
  // and returns `true` if it returns truthy for any of them.
  // Setting any field to `undefined` or `null` indicates a wildcard.
  some(callback, subject, predicate, object, graph) {
    for (const quad of this.readQuads(subject, predicate, object, graph))
      if (callback(quad, this))
        return true;
    return false;
  }

  // ### `_forTerms` executes the callback on all terms in the given place of the quads
  // that match the pattern, without repeating terms.
  _forTerms(place, callback, subject, predicate, object, graph) {
    const pattern = this._pattern(subject, predicate, object, graph), found = new Set();
    if (pattern !== null) {
      this._index.forEach(place, ...pattern, id => {
        if (!found.has(id)) {
          found.add(id);
          callback(this._entityIndex._term(id));
        }
      });
    }
  }

  // ### `getSubjects` returns all subjects that match the pattern.
  // Setting any field to `undefined` or `null` indicates a wildcard.
  getSubjects(predicate, object, graph) {
    const results = [];
    this.forSubjects(s => { results.push(s); }, predicate, object, graph);
    return results;
  }

  // ### `forSubjects` executes the callback on all subjects that match the pattern.
  // Setting any field to `undefined` or `null` indicates a wildcard.
  forSubjects(callback, predicate, object, graph) {
    this._forTerms(0, callback, null, predicate, object, graph);
  }

  // ### `getPredicates` returns all predicates that match the pattern.
  // Setting any field to `undefined` or `null` indicates a wildcard.
  getPredicates(subject, object, graph) {
    const results = [];
    this.forPredicates(p => { results.push(p); }, subject, object, graph);
    return results;
  }

  // ### `forPredicates` executes the callback on all predicates that match the pattern.
  // Setting any field to `undefined` or `null` indicates a wildcard.
  forPredicates(callback, subject, object, graph) {
    this._forTerms(1, callback, subject, null, object, graph);
  }

  // ### `getObjects` returns all objects that match the pattern.
  // Setting any field to `undefined` or `null` indicates a wildcard.
  getObjects(subject, predicate, graph) {
    const results = [];
    this.forObjects(o => { results.push(o); }, subject, predicate, graph);
    return results;
  }

  // ### `forObjects` executes the callback on all objects that match the pattern.
  // Setting any field to `undefined` or `null` indicates a wildcard.
  forObjects(callback, subject, predicate, graph) {
    this._forTerms(2, callback, subject, predicate, null, graph);
  }

  // ### `getGraphs` returns all graphs that match the pattern.
  // Setting any field to `undefined` or `null` indicates a wildcard.
  getGraphs(subject, predicate, object) {
    const results = [];
    this.forGraphs(g => { results.push(g); }, subject, predicate, object);
    return results;
  }

  // ### `forGraphs` executes the callback on all graphs that match the pattern.
  // Setting any field to `undefined` or `null` indicates a wildcard.
  forGraphs(callback, subject, predicate, object) {
    const pattern = this._pattern(subject, predicate, object);
    if (pattern !== null) {
      for (const graph of this._index.graphIds()) {
        pattern[3] = graph;
        if (this._index.match(...pattern).next() >= 0)
          callback(this._entityIndex._term(graph));
      }
    }
  }

  // ### `createBlankNode` creates a new blank node, returning its name
  createBlankNode(suggestedName) {
    return this._entityIndex.createBlankNode(suggestedName);
  }

  // ### `extractLists` finds and removes all list triples
  // and returns the items per list.
  // With `allowExtraArcs`, lists whose nodes carry arcs other than
  // rdf:first/rdf:rest are returned as well,
  // but left intact when `remove` is set. Ambiguous unreferenced list heads
  // with multiple non-list arcs remain errors.
  extractLists({ remove = false, ignoreErrors = false, allowExtraArcs = false } = {}) {
    // Keys are the list heads' term values, so a null-prototype map keeps
    // them from colliding with inherited Object members such as `toString`
    const lists = Object.create(null);
    const onError = ignoreErrors ? (() => true) :
                  ((node, message) => { throw new Error(`${node.value} ${message}`); });

    // Traverse each list from its tail
    const tails = this.getQuads(null, namespaces.rdf.rest, namespaces.rdf.nil, null);
    const toRemove = [];
    tails.forEach(tailQuad => {
      const items = [];             // the members found as objects of rdf:first quads
      let malformed = false;      // signals whether the current list is malformed
      let extraArcs = false;      // signals whether the current list has extra arcs
      let head;                   // the head of the list (_:b1 in above example)
      let headPos;                // set to subject or object when head is set
      const graph = tailQuad.graph; // make sure list is in exactly one graph
      const listQuads = [];       // rdf:first/rdf:rest quads of this list

      // Traverse the list from tail to end
      let current = tailQuad.subject;
      while (current && !malformed) {
        const objectQuads = this.getQuads(null, null, current, null);
        const subjectQuads = this.getQuads(current, null, null, null);
        let quad, first = null, rest = null, parent = null;

        // Find the first and rest of this list node
        for (let i = 0; i < subjectQuads.length && !malformed; i++) {
          quad = subjectQuads[i];
          if (!quad.graph.equals(graph))
            malformed = onError(current, 'not confined to single graph');
          else if (head)
            malformed = onError(current, 'has non-list arcs out');

          // one rdf:first
          else if (quad.predicate.value === namespaces.rdf.first) {
            if (first)
              malformed = onError(current, 'has multiple rdf:first arcs');
            else
              first = quad;
            if (remove && first === quad)
              listQuads.push(quad);
          }

          // one rdf:rest
          else if (quad.predicate.value === namespaces.rdf.rest) {
            if (rest)
              malformed = onError(current, 'has multiple rdf:rest arcs');
            else
              rest = quad;
            if (remove && rest === quad)
              listQuads.push(quad);
          }

          // alien triple
          else if (objectQuads.length) {
            if (allowExtraArcs)
              extraArcs = true;
            else
              malformed = onError(current, `has non-list arc ${quad.predicate.value}`);
          }
          else {
            head = quad; // e.g. { (1 2 3) :p :o }
            headPos = 'subject';
          }
        }

        // { :s :p (1 2) } arrives here with no head
        // { (1 2) :p :o } arrives here with head set to the list.
        for (let i = 0; i < objectQuads.length && !malformed; ++i) {
          quad = objectQuads[i];
          if (head)
            malformed = onError(current, 'can\'t have coreferences');
          // one rdf:rest
          else if (quad.predicate.value === namespaces.rdf.rest) {
            if (parent)
              malformed = onError(current, 'has incoming rdf:rest arcs');
            else
              parent = quad;
          }
          else {
            head = quad; // e.g. { :s :p (1 2) }
            headPos = 'object';
          }
        }

        // Store the list item and continue with parent
        if (!first)
          malformed = onError(current, 'has no list head');
        else
          items.push(first.object);
        current = parent && parent.subject;
      }

      // Don't remove any quads if the list is malformed
      if (malformed)
        remove = false;
      else {
        // Items were collected from the tail to the head
        items.reverse();
        // Store the list under the value of its head
        if (head)
          lists[head[headPos].value] = items;
        // Leave lists with extra arcs fully intact; otherwise queue this list once.
        if (remove && !extraArcs) {
          for (let i = 0; i < listQuads.length; i++)
            toRemove.push(listQuads[i]);
        }
      }
    });

    // Remove list quads if requested
    if (remove)
      this.removeQuads(toRemove);
    return lists;
  }

  /**
   * Returns `true` if the current dataset is a superset of the given dataset; in other words, returns `true` if
   * the given dataset is a subset of, i.e., is contained within, the current dataset.
   *
   * Blank Nodes will be normalized.
   */
  addAll(quads) {
    if (quads instanceof DatasetCoreAndReadableStream)
      quads = quads.filtered;

    if (Array.isArray(quads))
      this.addQuads(quads);
    // A store with the same entity index can be copied by identifier
    else if (quads instanceof N3Store && quads._entityIndex === this._entityIndex)
      this._addFrom(quads);
    else {
      for (const quad of quads)
        this.add(quad);
    }
    return this;
  }

  /**
   * Returns `true` if the current dataset is a superset of the given dataset; in other words, returns `true` if
   * the given dataset is a subset of, i.e., is contained within, the current dataset.
   *
   * Blank Nodes will be normalized.
   */
  contains(other) {
    if (other instanceof DatasetCoreAndReadableStream)
      other = other.filtered;

    if (other === this)
      return true;

    if (!(other instanceof N3Store) || this._entityIndex !== other._entityIndex) {
      // A larger set cannot be a subset, but only compare sizes that are known without counting
      const otherSize = knownSize(other), thisSize = this._size;
      if (otherSize !== null && thisSize !== null && otherSize > thisSize)
        return false;
      return other.every(quad => this.has(quad));
    }

    if (other._index.size > this._index.size)
      return false;
    const cursor = other._index.match(), { quads } = cursor;
    for (let at; (at = cursor.next()) >= 0;)
      if (!this._index.has(quads[at], quads[at + 1], quads[at + 2], quads[at + 3]))
        return false;
    return true;
  }

  /**
   * This method removes the quads in the current dataset that match the given arguments.
   *
   * The logic described in {@link https://rdf.js.org/dataset-spec/#quad-matching|Quad Matching} is applied for each
   * quad in this dataset, to select the quads which will be deleted.
   *
   * @param subject   The optional exact subject to match.
   * @param predicate The optional exact predicate to match.
   * @param object    The optional exact object to match.
   * @param graph     The optional exact graph to match.
   */
  deleteMatches(subject, predicate, object, graph) {
    for (const quad of this.match(subject, predicate, object, graph, { matchSemantics: 'lazy' }))
      this.removeQuad(quad);
    return this;
  }

  /**
   * Returns a new dataset that contains all quads from the current dataset that are not included in the given dataset.
   */
  difference(other) {
    if (other && other instanceof DatasetCoreAndReadableStream)
      other = other.filtered;

    if (other === this)
      return new N3Store({ entityIndex: this._entityIndex });

    if ((other instanceof N3Store) && other._entityIndex === this._entityIndex) {
      return new N3Store({ entityIndex: this._entityIndex })._addFrom(this, other);
    }

    return this.filter(quad => !other.has(quad));
  }

  /**
   * Returns true if the current dataset contains the same graph structure as the given dataset.
   *
   * Blank Nodes will be normalized.
   */
  equals(other) {
    if (other instanceof DatasetCoreAndReadableStream)
      other = other.filtered;

    return other === this || (this.size === other.size && this.contains(other));
  }

  /**
   * Creates a new dataset with all the quads that pass the test implemented by the provided `iteratee`.
   *
   * This method is aligned with Array.prototype.filter() in ECMAScript-262.
   */
  filter(iteratee) {
    const store = new N3Store({ entityIndex: this._entityIndex });
    for (const quad of this)
      if (iteratee(quad, this))
        store.add(quad);
    return store;
  }

  /**
   * Returns a new dataset containing all quads from the current dataset that are also included in the given dataset.
   */
  intersection(other) {
    if (other instanceof DatasetCoreAndReadableStream)
      other = other.filtered;

    if (other instanceof N3Store && this._entityIndex === other._entityIndex) {
      const store = new N3Store({ entityIndex: this._entityIndex });
      if (other === this)
        return store._addFrom(this);
      this._index.intersect(other._index, store._index);
      store._size = store._index.size;
      return store;
    }

    // Test the quads of the smaller dataset against the larger one
    // when both sizes are known without counting
    const otherSize = knownSize(other), thisSize = this._size;
    if (otherSize !== null && thisSize !== null && otherSize < thisSize && typeof other[Symbol.iterator] === 'function' &&
        // unless it is a store whose custom factories may not create RDF/JS quads,
        // either for its quads or, through its entity index, for their terms
        other._factory === N3DataFactory && other._entityIndex._factory === N3DataFactory) {
      const store = new N3Store({ entityIndex: this._entityIndex });
      for (const quad of other)
        if (this.has(quad))
          store.add(quad);
      return store;
    }
    return this.filter(quad => other.has(quad));
  }

  /**
   * Returns a new dataset containing all quads returned by applying `iteratee` to each quad in the current dataset.
   */
  map(iteratee) {
    const store = new N3Store({ entityIndex: this._entityIndex });
    for (const quad of this)
      store.add(iteratee(quad, this));
    return store;
  }

  /**
   * This method calls the `iteratee` method on each `quad` of the `Dataset`. The first time the `iteratee` method
   * is called, the `accumulator` value is the `initialValue`, or, if not given, equals the first quad of the `Dataset`.
   * The return value of each call to the `iteratee` method is used as the `accumulator` value for the next call.
   *
   * This method returns the return value of the last `iteratee` call.
   *
   * This method is aligned with `Array.prototype.reduce()` in ECMAScript-262.
   */
  reduce(callback, initialValue) {
    const iter = this.readQuads();
    let accumulator = initialValue === undefined ? iter.next().value : initialValue;
    for (const quad of iter)
      accumulator = callback(accumulator, quad, this);
    return accumulator;
  }

  /**
   * Returns the set of quads within the dataset as a host-language-native sequence, for example an `Array` in
   * ECMAScript-262.
   *
   * Since a `Dataset` is an unordered set, the order of the quads within the returned sequence is arbitrary.
   */
  toArray() {
    return this.getQuads();
  }

  /**
   * Returns an N-Quads string representation of the dataset, preprocessed with the
   * {@link https://json-ld.github.io/normalization/spec/|RDF Dataset Normalization} algorithm.
   */
  toCanonical() {
    throw new Error('not implemented');
  }

  /**
   * Returns a stream that contains all quads of the dataset.
   */
  toStream() {
    return this.match(null, null, null, null, { matchSemantics: 'lazy' });
  }

  /**
   * Returns an N-Quads string representation of the dataset.
   *
   * No prior normalization is required, therefore the results for the same quads may vary depending on the `Dataset`
   * implementation.
   */
  toString() {
    return (new N3Writer()).quadsToString(this);
  }

  /**
   * Returns a new `Dataset` that is a concatenation of this dataset and the quads given as an argument.
   */
  union(quads) {
    return new N3Store({ entityIndex: this._entityIndex })._addFrom(this).addAll(quads);
  }

  // ### Store is an iterable.
  // Returns the quad iterator directly; order is not guaranteed.
  [Symbol.iterator]() {
    return this.readQuads();
  }
}

// Capture a read in the same index order as readQuads, without constructing RDF terms.
// Only active reads are frozen: notifications run before deletion, and entity IDs are never removed.
function snapshotMatch(store, subject, predicate, object, graph) {
  const pattern = store._pattern(subject, predicate, object, graph), ids = [];
  if (pattern !== null) {
    const cursor = store._index.match(...pattern), { quads } = cursor;
    for (let at; (at = cursor.next()) >= 0;)
      ids.push(quads[at], quads[at + 1], quads[at + 2], quads[at + 3]);
  }
  return { store, ids };
}

// Skip already-yielded IDs in constant time; only materialize the requested tail.
function* iterateSnapshot({ store, ids }, offset) {
  const read = store._createReader();
  for (let i = offset * 4; i < ids.length; i += 4)
    yield read(ids, i);
}

function validateMatchSemantics(semantics = 'lazy') {
  if (semantics !== 'lazy' && semantics !== 'snapshot' && semantics !== 'forwarded')
    throw new Error(`Unknown matchSemantics: ${semantics}`);
  if (semantics !== 'lazy' && (typeof WeakRef !== 'function' || typeof FinalizationRegistry !== 'function'))
    throw new Error('Non-lazy matchSemantics requires WeakRef and FinalizationRegistry support');
  return semantics;
}

// Returns the intersection of two quad patterns, or false if they conflict.
function intersectMatchPatterns(left, right) {
  const result = new Array(4);
  for (let i = 0; i < 4; i++) {
    const leftTerm = left[i], rightTerm = right[i];
    if (leftTerm === null || leftTerm === undefined)
      result[i] = rightTerm;
    else if (rightTerm === null || rightTerm === undefined || entityKey(leftTerm) === entityKey(rightTerm))
      result[i] = leftTerm;
    else
      return false;
  }
  return result;
}

/**
 * A class that implements both DatasetCore and Readable.
 */
class DatasetCoreAndReadableStream extends Readable {
  constructor(n3Store, subject, predicate, object, graph, options) {
    super({ objectMode: true });
    Object.assign(this, { n3Store, subject, predicate, object, graph, options });
    const semantics = this._semantics = validateMatchSemantics(options.matchSemantics);

    if (options.matchesNothing) {
      this._matchesNothing = true;
      this._filtered = new N3Store({ factory: n3Store._factory, entityIndex: options.entityIndex });
    }

    if (semantics !== 'lazy') {
      // Active reads share a snapshot only when their source changes.
      this._readers = null;
      // Cache pattern ids on first use
      this._subjectId = this._predicateId = this._objectId = this._graphId = undefined;
      if (!this._matchesNothing) {
        this._observer = n3Store._addObserver(this);
      }
    }
  }

  // ### `_matchesPattern` tests quad ids against this view.
  _matchesPattern(subjectId, predicateId, objectId, graphId) {
    const { subject, predicate, object, graph, n3Store } = this;
    if (subject && subjectId !== (this._subjectId || (this._subjectId = n3Store._termToNumericId(subject))))
      return false;
    if (predicate && predicateId !== (this._predicateId || (this._predicateId = n3Store._termToNumericId(predicate))))
      return false;
    if (object && objectId !== (this._objectId || (this._objectId = n3Store._termToNumericId(object))))
      return false;
    return graph === null || graph === undefined ||
      graphId === (this._graphId || (this._graphId =
        graph === '' || isDefaultGraph(graph) ? 1 : n3Store._termToNumericId(graph)));
  }

  // ### `_matchesQuad` tests a Quad against this view.
  _matchesQuad(quad) {
    const { subject, predicate, object, graph } = this;
    return !this._matchesNothing &&
      (subject === null || subject === undefined || entityKey(subject) === entityKey(quad.subject)) &&
      (predicate === null || predicate === undefined || entityKey(predicate) === entityKey(quad.predicate)) &&
      (object === null || object === undefined || entityKey(object) === entityKey(quad.object)) &&
      (graph === null || graph === undefined || entityKey(graph) === entityKey(quad.graph));
  }

  // ### `_assertMatchesPattern` rejects a Quad outside this view.
  _assertMatchesPattern(quad) {
    if (!this._matchesQuad(quad))
      throw new Error('Quad does not match the forwarded view pattern');
  }

  // ### `_sourceIterator` returns an iterator over the current backing store.
  _sourceIterator() {
    return this._filtered ? this._filtered[Symbol.iterator]() :
      this.n3Store.readQuads(this.subject, this.predicate, this.object, this.graph);
  }

  // ### `_freezeCurrentIterators` freezes only readers still using the live source.
  _freezeCurrentIterators() {
    if (this._readers) {
      this._readers.snapshot = this._filtered ? snapshotMatch(this._filtered) :
        snapshotMatch(this.n3Store, this.subject, this.predicate, this.object, this.graph);
      // Each iterator retains its own group. New reads must see the new source;
      // the view must not retain snapshots belonging to suspended or abandoned reads.
      this._readers = null;
    }
  }

  // ### `_onParentMutation` applies a parent mutation to this view.
  _onParentMutation(subjectId, predicateId, objectId, graphId, added) {
    if (!this._matchesPattern(subjectId, predicateId, objectId, graphId))
      return;

    this._freezeCurrentIterators();

    // Keep using the parent until materialization
    if (this._semantics === 'forwarded') {
      if (this._filtered) {
        if (added)
          this._filtered._addQuad(subjectId, predicateId, objectId, graphId);
        else
          this._filtered._removeQuad(subjectId, predicateId, objectId, graphId);
      }
      return;
    }

    // Capture the pre-mutation snapshot
    this._filtered = this.filtered;
  }

  get filtered() {
    if (!this._filtered) {
      const { n3Store, graph, object, predicate, subject } = this;
      if (this._semantics !== 'lazy')
        this._freezeCurrentIterators();
      const newStore = this._filtered = new N3Store({ factory: n3Store._factory, entityIndex: this.options.entityIndex });

      if (this._semantics === 'snapshot')
        this._detachObserver();

      const pattern = n3Store._pattern(subject, predicate, object, graph);
      if (pattern !== null) {
        if (pattern.some(id => id !== 0)) {
          const cursor = n3Store._index.match(...pattern), { quads } = cursor;
          for (let at; (at = cursor.next()) >= 0;)
            newStore._index.append(quads[at], quads[at + 1], quads[at + 2], quads[at + 3]);
          newStore._size = newStore._index.size;
        }
        else
          newStore._addFrom(n3Store);
      }
    }
    return this._filtered;
  }

  get size() {
    return this.filtered.size;
  }

  _read(size) {
    if (size > 0 && !this[ITERATOR])
      this[ITERATOR] = this[Symbol.iterator]();
    const iterable = this[ITERATOR];
    while (--size >= 0) {
      const { done, value } = iterable.next();
      if (done) {
        this.push(null);
        return;
      }
      this.push(value);
    }
  }

  // ### `_destroy` closes the cached iterator.
  _destroy(error, callback) {
    if (this[ITERATOR]) {
      this[ITERATOR].return();
      this[ITERATOR] = null;
    }
    callback(error);
  }

  // ### `_detachObserver` stops observing the parent store.
  _detachObserver() {
    if (this._observer) {
      this.n3Store._removeObserver(this._observer);
      this._observer = null;
    }
  }

  // ### `_detach` freezes the view and stops observing the parent.
  _detach() {
    this._filtered = this.filtered;
    this._detachObserver();
    // Lazy views deferred this state
    if (this._semantics === 'lazy')
      this._readers = null;
    this._semantics = 'snapshot';
    return this;
  }

  addAll(quads) {
    if (this._semantics === 'forwarded') {
      for (const quad of quads) {
        this._assertMatchesPattern(quad);
        this.n3Store.addQuad(quad);
      }
      return this;
    }
    return this.filtered.addAll(quads);
  }

  contains(other) {
    return this.filtered.contains(other);
  }

  deleteMatches(subject, predicate, object, graph) {
    if (this._semantics === 'forwarded') {
      // No deletion pattern can match a view with conflicting ancestor patterns.
      if (this._matchesNothing)
        throw new Error('Cannot delete from a conflicting forwarded view pattern');
      const pattern = intersectMatchPatterns(
        [this.subject, this.predicate, this.object, this.graph],
        [subject, predicate, object, graph],
      );
      if (!pattern)
        throw new Error('Deletion pattern does not match the forwarded view pattern');
      this.n3Store.deleteMatches(...pattern);
      return this;
    }
    return this.filtered.deleteMatches(subject, predicate, object, graph);
  }

  difference(other) {
    return this.filtered.difference(other);
  }

  equals(other) {
    return this.filtered.equals(other);
  }

  every(callback, subject, predicate, object, graph) {
    return this.filtered.every(this._semantics === 'forwarded' ?
      quad => callback(quad, this) : callback, subject, predicate, object, graph);
  }

  filter(iteratee) {
    return this.filtered.filter(this._semantics === 'forwarded' ?
      quad => iteratee(quad, this) : iteratee);
  }

  forEach(callback, subject, predicate, object, graph) {
    return this.filtered.forEach(this._semantics === 'forwarded' ?
      quad => callback(quad, this) : callback, subject, predicate, object, graph);
  }

  import(stream) {
    if (this._semantics !== 'forwarded')
      return this.filtered.import(stream);

    const view = this;
    function onData(quad) {
      try {
        view._assertMatchesPattern(quad);
        view.n3Store.addQuad(quad);
      }
      catch (error) {
        // Stop this import; RDF/JS streams need not implement destroy()
        stream.removeListener('data', onData);
        if (typeof stream.destroy === 'function')
          stream.destroy(error);
        else
          stream.emit('error', error);
      }
    }
    stream.on('data', onData);
    return stream;
  }

  intersection(other) {
    return this.filtered.intersection(other);
  }

  map(iteratee) {
    return this.filtered.map(this._semantics === 'forwarded' ?
      quad => iteratee(quad, this) : iteratee);
  }

  some(callback, subject, predicate, object, graph) {
    return this.filtered.some(this._semantics === 'forwarded' ?
      quad => callback(quad, this) : callback, subject, predicate, object, graph);
  }

  toCanonical() {
    return this.filtered.toCanonical();
  }

  toStream() {
    if (this._semantics !== 'lazy')
      // Use a fresh sync iterator instead of consuming this view's own readable stream.
      return Readable.from(this[Symbol.iterator]());
    return this._filtered ?
      this._filtered.toStream()
      : this.n3Store.match(this.subject, this.predicate, this.object, this.graph, { matchSemantics: 'lazy' });
  }

  union(quads) {
    return this._filtered ?
      this._filtered.union(quads)
      : this.n3Store.match(this.subject, this.predicate, this.object, this.graph, { matchSemantics: 'lazy' }).addAll(quads);
  }

  toArray() {
    if (this._semantics !== 'lazy')
      return [...this];
    return this._filtered ? this._filtered.toArray() : this.n3Store.getQuads(this.subject, this.predicate, this.object, this.graph);
  }

  reduce(callback, initialValue) {
    return this.filtered.reduce(this._semantics === 'forwarded' ?
      (accumulator, quad) => callback(accumulator, quad, this) : callback, initialValue);
  }

  toString() {
    return (new N3Writer()).quadsToString(this);
  }

  add(quad) {
    if (this._semantics === 'forwarded') {
      this._assertMatchesPattern(quad);
      this.n3Store.addQuad(quad);
      return this;
    }
    return this.filtered.add(quad);
  }

  delete(quad) {
    if (this._semantics === 'forwarded') {
      this._assertMatchesPattern(quad);
      this.n3Store.removeQuad(quad);
      return this;
    }
    return this.filtered.delete(quad);
  }

  has(quad) {
    return this.filtered.has(quad);
  }

  match(subject, predicate, object, graph, options = null) {
    const requestedSemantics = options && options.matchSemantics;
    if (options && requestedSemantics !== undefined) {
      validateMatchSemantics(requestedSemantics);
      if (requestedSemantics !== this._semantics)
        throw new Error(`Cannot override matchSemantics on a view: inherited "${this._semantics}", received "${requestedSemantics}"`);
    }

    if (this._semantics !== 'forwarded')
      return new DatasetCoreAndReadableStream(this.filtered, subject, predicate, object, graph, {
        entityIndex: this.options.entityIndex,
        matchSemantics: this._semantics,
      });

    const pattern = !this._matchesNothing && intersectMatchPatterns(
      [this.subject, this.predicate, this.object, this.graph],
      [subject, predicate, object, graph],
    );
    const [matchedSubject, matchedPredicate, matchedObject, matchedGraph] = pattern || [null, null, null, null];
    return new DatasetCoreAndReadableStream(
      this.n3Store, matchedSubject, matchedPredicate, matchedObject, matchedGraph, {
        entityIndex: this.options.entityIndex,
        matchSemantics: 'forwarded',
        matchesNothing: !pattern,
      });
  }

  [Symbol.iterator]() {
    return this._semantics === 'lazy' ? this._sourceIterator() : this._iterateStable();
  }

  *_iterateStable() {
    const readers = this._readers || (this._readers = { count: 0, snapshot: null });
    const source = this._sourceIterator();
    let yielded = 0;
    readers.count++;
    try {
      while (!readers.snapshot) {
        const { value, done } = source.next();
        // A custom factory can mutate the store inside next(), even on its first call.
        if (readers.snapshot || done)
          break;
        yielded++;
        yield value;
      }
      if (readers.snapshot)
        yield* iterateSnapshot(readers.snapshot, yielded);
    }
    finally {
      source.return();
      if (--readers.count === 0) {
        readers.snapshot = null;
        if (this._readers === readers)
          this._readers = null;
      }
    }
  }
}
