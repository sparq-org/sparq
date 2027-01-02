// The event streams of quads and of query results behave like Node's readable streams: they wait for
// their reader, and every way of reading gets every item once.
import assert from 'node:assert/strict';
import { EventEmitter, once } from 'node:events';
import { Readable } from 'node:stream';
import { setTimeout as later } from 'node:timers/promises';
import { test } from 'node:test';
import { Store as N3Store } from 'n3';
import { DataFactory as DF, Dataset, QuadStream, SparqStore } from '../dist/index.js';

const COUNT = 50;
const n = (name) => DF.namedNode(`http://e/${name}`);
const quads = Array.from({ length: COUNT }, (_, i) => DF.quad(n(`s${i}`), n('p'), DF.literal(`${i}`)));
const store = await SparqStore.fromQuads(quads);
const dataset = await Dataset.fromQuads(quads);

/** Everything in the package that returns a stream of items, `COUNT` of them. */
const streams = {
  'Source.match()': async () => store.asSource().match(),
  'Dataset.toStream()': async () => dataset.toStream(),
  'new QuadStream(array)': async () => new QuadStream(quads),
  'queryBindings()': () => store.queryBindings('SELECT * { ?s ?p ?o }'),
};
const collect = (stream) =>
  new Promise((resolve, reject) => {
    const items = [];
    stream.on('data', (item) => items.push(item)).on('end', () => resolve(items)).on('error', reject);
  });

for (const [name, open] of Object.entries(streams)) {
  test(`${name}: a listener that comes later misses nothing`, async () => {
    const stream = await open();
    await later(5);
    assert.equal((await collect(stream)).length, COUNT);
  });

  test(`${name}: 'readable' and read() deliver everything, then 'end'`, async () => {
    for (const all of [true, false]) {
      const stream = await open();
      await later(1);
      let read = 0;
      stream.on('readable', () => {
        while (stream.read() !== null) {
          read++;
          if (!all) break; // one item for each event is enough as well
        }
      });
      await once(stream, 'end');
      assert.equal(read, COUNT);
    }
  });

  test(`${name}: an item taken with read() goes to the 'data' listeners too, and only once`, async () => {
    const before = await open();
    assert.ok(before.read());
    assert.equal((await collect(before)).length, COUNT - 1); // read before anybody listened

    const stream = await open();
    const all = collect(stream);
    assert.ok(stream.read());
    assert.equal((await all).length, COUNT);
  });

  test(`${name}: pause() holds the stream, also before the first listener`, async () => {
    const stream = await open();
    stream.pause();
    let seen = 0;
    stream.on('data', () => {
      if (++seen === 3) stream.pause();
    });
    await later(1);
    assert.equal(seen, 0);
    stream.resume();
    await later(1);
    assert.equal(seen, 3);
    stream.resume();
    await once(stream, 'end');
    assert.equal(seen, COUNT);
  });

  test(`${name}: can be wrapped in a stream of Node`, async () => {
    const readable = new Readable({ objectMode: true, highWaterMark: 4 }).wrap(await open());
    let count = 0;
    for await (const item of readable) {
      assert.ok(item);
      count++;
    }
    assert.equal(count, COUNT);
  });

  test(`${name}: has every method of an EventEmitter`, async () => {
    const stream = await open();
    for (const method of ['on', 'once', 'off', 'emit', 'addListener', 'removeListener', 'removeAllListeners', 'prependListener', 'prependOnceListener', 'listeners', 'rawListeners', 'listenerCount', 'eventNames', 'setMaxListeners', 'getMaxListeners']) {
      assert.equal(typeof EventEmitter.prototype[method], 'function');
      assert.equal(typeof stream[method], 'function', method);
    }
    let calls = 0;
    const listener = function (...args) {
      assert.equal(this, stream);
      assert.deepEqual(args, [1, 2]);
      calls++;
    };
    stream.once('custom', listener).off('custom', listener);
    assert.equal(stream.emit('custom', 1, 2), false);
    stream.once('custom', listener);
    assert.equal(stream.emit('custom', 1, 2), true);
    assert.equal(stream.emit('custom', 1, 2), false);
    assert.equal(calls, 1);
    stream.destroy();
  });
}

test('match() opens no cursor until somebody reads, and destroy() closes it', async () => {
  const own = await SparqStore.fromQuads(quads);
  const original = own.matchStream.bind(own);
  const log = [];
  own.matchStream = function* (...pattern) {
    log.push('open');
    try {
      yield* original(...pattern);
    } finally {
      log.push('closed');
    }
  };
  const stream = own.asSource().match();
  await later(1);
  assert.deepEqual(log, []);
  stream.read();
  stream.destroy();
  assert.deepEqual(log, ['open', 'closed']);
  own.free();
});

test('streams go into and come out of the stores of N3.js', async () => {
  const n3 = new N3Store();
  await once(n3.import(store.asSource().match()), 'end');
  assert.equal(n3.size, COUNT);
  const target = await SparqStore.empty();
  await once(target.asSource().import(n3.match()), 'end');
  assert.equal(target.size, COUNT);
  target.free();
});

test('the end of a change reaches a listener that comes later, once', async () => {
  const target = await SparqStore.empty();
  const source = target.asSource();
  for (const change of [
    () => source.import(new QuadStream(quads)),
    () => source.removeMatches(n('s0')),
    () => source.remove(new QuadStream(quads.slice(1, 3))),
    () => source.deleteGraph(''),
  ]) {
    const stream = change();
    await later(5);
    let ends = 0;
    stream.on('end', () => ends++);
    stream.on('end', () => ends++);
    await later(1);
    assert.equal(ends, 2); // each of the two listeners, one time
  }
  assert.equal(target.size, 0);
  target.free();
});

test('an exception of an end listener does not come back as an error of the change', async () => {
  const target = await SparqStore.empty();
  const incoming = new EventEmitter();
  const errors = [];
  target.asSource().import(incoming).on('end', () => { throw new Error('mine'); }).on('error', (error) => errors.push(error));
  assert.throws(() => incoming.emit('end'), /mine/);
  assert.deepEqual(errors, []);
  target.free();
});

test('an error that nobody listens for is thrown, as in Node, and not lost', async () => {
  const target = await SparqStore.empty();
  const incoming = new EventEmitter();
  target.asSource().import(incoming);
  assert.throws(() => incoming.emit('error', new Error('broken source')), /broken source/);
  target.free();
});

test("with a 'readable' listener only read() reads, and the 'data' listeners get the same items", async () => {
  // Node's own stream is the measure.
  for (const stream of [new QuadStream(quads), Readable.from(quads)]) {
    const [data, taken] = [[], []];
    const drain = () => {
      for (let quad; (quad = stream.read()) !== null; ) taken.push(quad);
    };
    stream.on('data', (quad) => data.push(quad)).on('readable', drain);
    await once(stream, 'end');
    assert.equal(taken.length, COUNT);
    assert.deepEqual(data, taken);
  }
  // Without it the stream flows again.
  const stream = new QuadStream(quads);
  const data = [];
  const listener = () => {};
  stream.on('data', (quad) => data.push(quad)).on('readable', listener);
  await later(5);
  assert.equal(data.length, 0);
  stream.off('readable', listener);
  await once(stream, 'end');
  assert.equal(data.length, COUNT);
});

test('a listener for one event gets one, also when read() is called during that event', async () => {
  for (const stream of [new QuadStream(quads.slice(0, 2)), Readable.from(quads.slice(0, 2))]) {
    const got = [];
    stream.once('data', () => stream.read());
    stream.once('data', (quad) => got.push(quad));
    stream.resume();
    await once(stream, 'end');
    assert.equal(got.length, 1);
  }
});

test('an error in the data stops a change, also when others read the stream', async () => {
  function* broken() {
    yield quads[0];
    throw new Error('cut off');
  }
  const source = (await SparqStore.empty({ dataset: true })).asSource();
  const input = new QuadStream(broken());
  const change = source.import(input);
  input.read();
  input.read();
  input.read();
  const [error] = await once(change, 'error');
  assert.match(error.message, /cut off/);
  assert.equal(source.store.size, 0);
});

for (const method of ['import', 'remove', 'removeMatches', 'deleteGraph']) {
  for (const error of [undefined, new Error('reader stopped')]) {
    test(`${method} reports only its outcome after destroy(${error ? 'error' : ''})`, async () => {
      const inserting = method === 'import';
      const target = await SparqStore.fromQuads(inserting ? [] : [quads[0]]);
      const source = target.asSource();
      const input = new EventEmitter();
      const change = method === 'deleteGraph' ? source.deleteGraph('')
        : method === 'removeMatches' ? source.removeMatches() : source[method](input);
      const events = [];
      change.on('end', () => events.push(target.size)).on('error', error => events.push(error));
      change.destroy(error);
      input.emit('data', quads[0]);
      input.emit('end');
      await Promise.resolve();
      change.destroy();
      assert.deepEqual(events, [inserting ? 1 : 0]);
      target.free();
    });
  }
}

test('the input cannot apply or report a second outcome after end', async () => {
  const target = await SparqStore.empty();
  const input = new EventEmitter();
  const change = target.asSource().import(input, { chunkSize: 1 });
  const events = [];
  change.on('end', () => events.push('end')).on('error', error => events.push(error));
  input.emit('end');
  input.emit('data', quads[0]);
  input.emit('end');
  input.emit('error', new Error('late'));
  assert.deepEqual(events, ['end']);
  assert.equal(target.size, 0);
  target.free();
});

test('destroying a pending notification cannot hide the input failure', async () => {
  const target = await SparqStore.empty();
  const input = new EventEmitter();
  const change = target.asSource().import(input, { chunkSize: 0 });
  const events = [];
  change.on('end', () => events.push('end')).on('error', error => events.push(error));
  input.emit('data', quads[0]);
  change.destroy(new Error('reader stopped'));
  const failure = new Error('input failed');
  input.emit('error', failure);
  input.emit('end');
  assert.deepEqual(events, [failure]);
  assert.equal(target.size, 0);
  target.free();
});

for (const reason of [undefined, new Error('reader stopped')]) {
  test(`destroy(${reason ? 'error' : ''}) cannot replace a read failure during atomic import`, async () => {
    const failure = new Error('input interrupted');
    function* broken() {
      yield quads[0];
      throw failure;
    }
    const target = await SparqStore.empty();
    try {
      const input = new QuadStream(broken());
      const change = target.asSource().import(input, { chunkSize: 0 });
      const events = [];
      change.on('end', () => events.push('end')).on('error', error => events.push(error));
      assert.equal(input.read(), quads[0]);
      assert.equal(input.read(), null);
      input.destroy(reason);
      assert.deepEqual(events, []);
      await Promise.resolve();
      assert.equal(target.size, 0);
      assert.equal(events.length, 1);
      assert.equal(events[0], failure);
    } finally {
      target.free();
    }
  });
}
