// The streams for browsers emit the same events in the same order as those of readable-stream.
import assert from 'node:assert/strict'
import { createRequire } from 'node:module'
import { test } from 'node:test'
import * as small from '../esm/streams.js'
import { random } from './random.mjs'

// readable-stream uses this queue in Node.js. The two can only be compared on the same one.
globalThis.queueMicrotask = process.nextTick

const full = createRequire(import.meta.url)('readable-stream')
const settled = () => new Promise(resolve => setImmediate(resolve))
// The messages about wrong arguments are shorter
const show = value => value instanceof Error ? `${value.name} ${value.code ?? value.message}`
  : value instanceof Uint8Array ? `bytes ${Buffer.from(value)}`
    : typeof value === 'object' && value?.on ? 'a stream' : JSON.stringify(value)
const properties = [
  'readable', 'readableAborted', 'readableDidRead', 'readableEnded', 'readableFlowing', 'readableHighWaterMark',
  'readableLength', 'readableObjectMode', 'closed', 'destroyed', 'errored', 'writable', 'writableCorked',
  'writableEnded', 'writableFinished', 'writableHighWaterMark', 'writableLength', 'writableNeedDrain', 'writableObjectMode'
]
const events = ['data', 'readable', 'end', 'close', 'finish', 'drain', 'pause', 'resume', 'pipe', 'unpipe', 'prefinish']

// Does the same random things with the streams of `library`, and returns what happened
async function script (library, seed) {
  const { below, chance, pick } = random(seed)
  const log = []
  const note = (...parts) => log.push(parts.join(' '))
  const watch = (name, stream) => {
    const { emit } = stream
    stream.emit = function (event, ...args) {
      note(name, 'emits', String(event), args.map(show).join())
      return emit.call(this, event, ...args)
    }
    return stream.on('error', () => {})
  }
  const later = act => pick([act => act(), queueMicrotask, setImmediate])(act)

  let count = 0
  const objectMode = chance(0.6)
  const item = () => objectMode ? { item: count++ } : 'text'.repeat(1 + below(4)) + count++
  const last = below(60)
  const highWaterMark = chance(0.5) ? 1 + below(20) : undefined
  const bytes = !objectMode && chance(0.5)

  const makeSource = () => {
    const source = new library.Readable({ objectMode, highWaterMark, encoding: objectMode ? undefined : 'utf8' })
    source._read = () => {
      const amount = below(4)
      later(() => {
        for (let i = 0; i <= amount && !source.readableEnded; i++) {
          if (count >= last) return source._readableState.ended || source.push(null)
          source.push(item())
        }
      })
    }
    return source
  }
  const makeTransform = () => {
    const transform = new library.Transform(bytes ? { encoding: 'utf8', highWaterMark } : { objectMode: true, highWaterMark })
    transform._transform = (chunk, encoding, done) => {
      note('transforms', show(chunk), encoding)
      const text = chunk instanceof Uint8Array ? Buffer.from(chunk).toString() : chunk
      const amount = below(3)
      const fails = chance(0.01)
      later(() => {
        for (let i = 0; i < amount; i++) transform.push(text)
        fails ? done(new Error('broken')) : chance(0.3) ? done(null, text) : done()
      })
    }
    if (chance(0.6)) transform._flush = done => later(() => chance(0.5) ? done(null, 'last') : done())
    return transform
  }
  const makeSink = () => new full.Writable({
    objectMode: true,
    highWaterMark: 1 + below(4),
    write (chunk, encoding, done) {
      note('sink gets', show(chunk))
      later(done)
    }
  })

  const streams = []
  const add = (name, stream) => streams.push([`${name}${streams.length}`, watch(`${name}${streams.length}`, stream)])
  add('source', makeSource())
  add('transform', makeTransform())
  if (chance(0.7)) add('sink', makeSink())
  const listeners = []

  for (let step = 0; step < 25; step++) {
    const [name, stream] = pick(streams)
    const isReadable = !name.startsWith('sink')
    const isWritable = !name.startsWith('source')
    const operations = {
      listen: () => {
        const event = pick(events)
        const id = listeners.length
        const listener = value => {
          note(name, 'listener', id, event, show(value))
          if (event === 'readable' && isReadable) {
            for (let i = below(4); i > 0; i--) note('reads', show(stream.read()))
          }
        }
        listeners.push([stream, event, listener])
        stream[pick(['on', 'on', 'once', 'prependListener'])](event, listener)
      },
      forget: () => {
        if (listeners.length === 0) return
        const [stream, event, listener] = pick(listeners)
        stream.off(event, listener)
      },
      pipe: () => {
        const targets = streams.filter(([other]) => other > name && !other.startsWith('source'))
        if (isReadable && targets.length > 0) stream.pipe(pick(targets)[1], chance(0.8) ? undefined : { end: false })
      },
      unpipe: () => isReadable && stream.unpipe(chance(0.5) ? undefined : pick(streams)[1]),
      read: () => isReadable && note(name, 'read', show(stream.read(objectMode || chance(0.5) ? undefined : below(12)))),
      pause: () => isReadable && note(name, 'isPaused', stream.pause().isPaused()),
      resume: () => isReadable && note(name, 'isPaused', stream.resume().isPaused()),
      unshift: () => isReadable && chance(0.3) && note(name, 'unshift', stream.unshift(name.startsWith('source') ? item() : 'first')),
      write: () => {
        if (!isWritable) return
        for (let i = below(6); i >= 0; i--) {
          const id = count++
          note(name, 'write', stream.write(`${id}`, ...chance(0.5) ? [] : [error => note('written', id, show(error))]))
        }
      },
      cork: () => isWritable && chance(0.3) && stream.cork(),
      uncork: () => isWritable && stream.uncork(),
      end: () => isWritable && chance(0.3) && stream.end(...chance(0.5) ? [] : [`${count++}`, error => note('ended', show(error))]),
      destroy: () => chance(0.1) && stream.destroy(chance(0.5) ? undefined : new Error('stop'))
    }
    const operation = pick(Object.keys(operations))
    note(`-- ${operation} ${name}`)
    try {
      operations[operation]()
    } catch (error) {
      note('throws', show(error))
    }
    if (chance(0.6)) {
      for (let i = 0; i < 4; i++) await settled()
      for (const [name, stream] of streams) note(name, properties.map(property => show(stream[property])).join())
    }
  }
  for (let i = 0; i < 30; i++) await settled()
  return log
}

test('random use of pipes, listeners, reads and writes', async () => {
  for (let seed = 0; seed < 1500; seed++) {
    const expected = await script(full, seed)
    assert.deepEqual(await script(small, seed), expected, `seed ${seed}`)
  }
})

test('iteration, operators and streams of iterables', async () => {
  const outcome = async act => {
    try {
      return [await act()]
    } catch (error) {
      return show(error)
    }
  }
  const uses = {
    toArray: stream => stream.toArray(),
    map: stream => stream.map(async item => item * 2).toArray(),
    filter: stream => stream.filter(item => item % 3 === 0).toArray(),
    flatMap: stream => stream.flatMap(item => [item, item]).toArray(),
    asIndexedPairs: stream => stream.asIndexedPairs().toArray(),
    drop: stream => stream.drop(3).toArray(),
    take: stream => stream.take(3).toArray(),
    takeNone: stream => stream.take(0).toArray(),
    takeWrong: stream => stream.take(-1).toArray(),
    some: stream => stream.some(item => item > 20),
    every: stream => stream.every(item => item < 20),
    find: stream => stream.find(async item => item > 5),
    reduce: stream => stream.reduce((sum, item) => sum + item),
    reduceFrom: stream => stream.reduce((sum, item) => sum + item, 100),
    forEach: async stream => {
      const seen = []
      await stream.forEach(item => { seen.push(item) })
      return seen
    },
    fails: stream => stream.map(item => { if (item > 2) throw new Error('no') }).toArray(),
    noFunction: stream => stream.filter('item').toArray(),
    aborted: stream => stream.toArray({ signal: AbortSignal.abort() }),
    stops: async stream => {
      for await (const item of stream) if (item > 4) return [item, stream.destroyed]
    },
    staysOpen: async stream => {
      for await (const item of stream.iterator({ destroyOnReturn: false })) if (item > 4) break
      return [stream.destroyed, stream.read()]
    },
    twice: async stream => [await stream.toArray(), await stream.toArray()],
    destroyed: stream => stream.destroy().toArray(),
    destroyedLater: async stream => {
      const items = []
      for await (const item of stream) {
        items.push(item)
        if (item === 3) stream.destroy(new Error('stop'))
      }
      return items
    }
  }
  const sources = {
    empty: () => [],
    array: () => Array.from({ length: 25 }, (_, i) => i),
    promises: () => [1, Promise.resolve(2), 3],
    async * later () {
      for (let i = 0; i < 25; i++) {
        if (i % 3 === 0) await settled()
        yield i
      }
    },
    async * broken () {
      yield 1
      throw new Error('broken')
    },
    hasNull: () => [1, null, 2]
  }
  for (const [name, source] of Object.entries(sources)) {
    for (const [use, act] of Object.entries(uses)) {
      const [expected, actual] = await Promise.all([full, small].map(async ({ Readable }) => {
        const stream = Readable.from(source())
        stream.on('error', () => {})
        const result = await outcome(() => act(stream))
        await settled()
        return { result, destroyed: stream.destroyed }
      }))
      assert.deepEqual(actual, expected, `${use} of ${name}`)
    }
  }
  for (const library of [full, small]) {
    const old = Object.assign(new full.Stream(), { pause () {}, resume () {} })
    const stream = new library.Readable({ objectMode: true }).wrap(old)
    setImmediate(() => { for (const event of ['data', 'data', 'end']) old.emit(event, event) })
    assert.deepEqual(await stream.toArray(), ['data', 'data'])
  }
  for (const wrong of [undefined, null, 5, {}]) assert.throws(() => small.Readable.from(wrong), { code: 'ERR_INVALID_ARG_TYPE' })
  assert.deepEqual(await small.Readable.from('text').toArray(), ['text'])
})
