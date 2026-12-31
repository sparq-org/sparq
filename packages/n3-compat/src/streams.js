// `Readable` and `Transform` for browsers, where the package readable-stream takes more space than
// the rest of N3.js.
//
// This is a port of what the streams of N3.js need from it: a readable side with objects or text,
// and a writable side with objects, text or bytes. Events come in the same order. It leaves out
// what no stream of N3.js uses: other options and encodings than theirs, `cork`ed writes in one
// piece, and `compose`.

const nextTick = (callback, ...args) => queueMicrotask(() => { callback(...args); });

// ## Errors
const failure = (code, message, Type = Error) => Object.assign(new Type(message), { code: `ERR_${code}` });
const wrongType = (name, types, value) =>
  failure('INVALID_ARG_TYPE', `The "${name}" argument must be of type ${types}. Received type ${typeof value}`, TypeError);
const notImplemented = name => failure('METHOD_NOT_IMPLEMENTED', `The ${name}() method is not implemented`);
const wasDestroyed = name => failure('STREAM_DESTROYED', `Cannot call ${name} after a stream was destroyed`);
const nullValue = () => failure('STREAM_NULL_VALUES', 'May not write null values to stream', TypeError);
const aborted = () => Object.assign(new Error('The operation was aborted'), { name: 'AbortError', code: 'ABORT_ERR' });

function checkFunction(name, value) {
  if (typeof value !== 'function')
    throw wrongType(name, 'function', value);
}

// ## Events
class EventEmitter {
  constructor() {
    this._events = Object.create(null);
  }

  _add(event, listener, first) {
    checkFunction('listener', listener);
    if (this._events.newListener)
      this.emit('newListener', event, listener.listener || listener);
    // An event that is being emitted goes on with the old list
    const old = this._events[event] || [];
    this._events[event] = first ? [listener, ...old] : [...old, listener];
    return this;
  }

  _once(event, listener) {
    checkFunction('listener', listener);
    const wrapper = (...args) => {
      this.removeListener(event, wrapper);
      return listener.apply(this, args);
    };
    wrapper.listener = listener;
    return wrapper;
  }

  on(event, listener) { return this._add(event, listener, false); }
  addListener(event, listener) { return this.on(event, listener); }
  once(event, listener) { return this.on(event, this._once(event, listener)); }
  prependListener(event, listener) { return this._add(event, listener, true); }
  prependOnceListener(event, listener) { return this._add(event, this._once(event, listener), true); }

  removeListener(event, listener) {
    const list = this._events[event] || [];
    let at = list.length;
    while (--at >= 0 && list[at] !== listener && list[at].listener !== listener);
    if (at >= 0) {
      if (list.length === 1)
        delete this._events[event];
      else
        this._events[event] = list.filter((_, i) => i !== at);
      if (this._events.removeListener)
        this.emit('removeListener', event, list[at].listener || listener);
    }
    return this;
  }
  off(event, listener) { return this.removeListener(event, listener); }

  removeAllListeners(event) {
    // Those of `removeListener` hear about the others
    const events = event === undefined ?
      [...this.eventNames().filter(name => name !== 'removeListener'), 'removeListener'] : [event];
    for (const name of events) {
      for (const listener of this.rawListeners(name).reverse())
        this.removeListener(name, listener);
    }
    return this;
  }

  emit(event, ...args) {
    const list = this._events[event];
    if (!list) {
      if (event !== 'error')
        return false;
      throw args[0] instanceof Error ? args[0] : failure('UNHANDLED_ERROR', `Unhandled error. (${args[0]})`);
    }
    for (const listener of list)
      listener.apply(this, args);
    return true;
  }

  eventNames() { return Reflect.ownKeys(this._events); }
  rawListeners(event) { return [...this._events[event] || []]; }
  listeners(event) { return this.rawListeners(event).map(listener => listener.listener || listener); }
  listenerCount(event) { return this.rawListeners(event).length; }
  // Many listeners cause no warning
  setMaxListeners() { return this; }
  getMaxListeners() { return Infinity; }
}

// ## The two sides of a stream
class ReadableState {
  constructor(objectMode, highWaterMark, encoding) {
    this.objectMode = objectMode;
    this.highWaterMark = highWaterMark;
    this.encoding = encoding;
    // The items from `first` on wait for their reader
    this.buffer = [];
    this.first = 0;
    this.length = 0;
    this.pipes = [];
    // The pipes that wait for `drain`, and whether there were several pipes since the last wait
    this.awaitDrain = new Set();
    this.hadPipes = false;
    this.flowing = this.paused = this.errored = null;
    this.sync = this.autoDestroy = this.emitClose = true;
    this.ended = this.endEmitted = this.reading = this.readingMore = this.needReadable = this.emittedReadable =
      this.readableListening = this.resumeScheduled = this.dataEmitted =
      this.destroyed = this.closed = this.closeEmitted = this.errorEmitted = false;
  }

  shift() {
    const item = this.buffer[this.first];
    this.buffer[this.first++] = undefined;
    // Moves the items rarely, since every time takes as long as there are items
    if (this.first === this.buffer.length || this.first > 1024 && this.first * 2 > this.buffer.length) {
      this.buffer = this.buffer.slice(this.first);
      this.first = 0;
    }
    return item;
  }

  // Takes an object, or `size` characters of text
  take(size) {
    if (this.objectMode)
      return this.shift();
    let text = '';
    while (text.length < size)
      text += this.shift();
    if (text.length > size) {
      this.buffer.splice(this.first, 0, text.slice(size));
      text = text.slice(0, size);
    }
    return text;
  }

  sizeToRead(size) {
    if (size <= 0 || this.length === 0 && this.ended)
      return 0;
    if (this.objectMode)
      return 1;
    if (Number.isNaN(size))
      return this.flowing && this.length ? this.buffer[this.first].length : this.length;
    return size <= this.length ? size : this.ended ? this.length : 0;
  }
}

class WritableState {
  constructor(objectMode, highWaterMark) {
    this.objectMode = objectMode;
    this.highWaterMark = highWaterMark;
    this.defaultEncoding = 'utf8';
    this.buffered = [];
    this.length = this.corked = this.pending = this.writeLength = 0;
    this.writeCallback = this.afterWrite = this.errored = null;
    this.onFinish = [];
    this.sync = this.autoDestroy = this.emitClose = true;
    this.ending = this.ended = this.finished = this.finalCalled = this.needDrain = this.writing = this.clearing =
      this.destroyed = this.closed = this.closeEmitted = this.errorEmitted = false;
  }

  get needsFinish() {
    return this.ending && this.length === 0 && this.buffered.length === 0 && !this.writing &&
      !this.finished && !this.destroyed && !this.errored && !this.errorEmitted && !this.closeEmitted;
  }
}

function emitClose(stream, error) {
  const states = stream._states;
  if (error && !states.some(state => state.errorEmitted)) {
    for (const state of states)
      state.errorEmitted = true;
    stream.emit('error', error);
  }
  for (const state of states)
    state.closeEmitted = true;
  stream.emit('close');
}

// ## Readable
export class Readable extends EventEmitter {
  constructor({ objectMode, readableObjectMode = objectMode, highWaterMark, encoding = null } = {}) {
    super();
    this._readableState = new ReadableState(!!readableObjectMode, highWaterMark || (readableObjectMode ? 16 : 16384), encoding);
    this._states = [this._readableState];
  }

  // Makes a stream of the items of an iterable
  static from(iterable) {
    const isAsync = Symbol.asyncIterator in Object(iterable);
    if (!isAsync && !(Symbol.iterator in Object(iterable)))
      throw wrongType('iterable', 'Iterable', iterable);
    const iterator = typeof iterable === 'string' ? [iterable][Symbol.iterator]() :
      iterable[isAsync ? Symbol.asyncIterator : Symbol.iterator]();
    const stream = new Readable({ objectMode: true, highWaterMark: 1 });
    let reading = false;
    stream._read = async () => {
      if (reading)
        return;
      reading = true;
      try {
        while (reading) {
          const { value, done } = isAsync ? await iterator.next() : iterator.next();
          const item = !done && value && typeof value.then === 'function' ? await value : value;
          if (done) {
            stream.push(null);
            return;
          }
          reading = item !== null && stream.push(item);
          if (item === null)
            throw nullValue();
        }
      }
      catch (error) {
        stream.destroy(error);
      }
    };
    stream._destroy = async (error, callback) => {
      try {
        const thrown = error && typeof iterator.throw === 'function' ? await iterator.throw(error) : {};
        await thrown.value;
        if (!thrown.done && typeof iterator.return === 'function')
          await (await iterator.return()).value;
      }
      catch (failed) {
        error = failed || error;
      }
      nextTick(callback, error);
    };
    return stream;
  }

  // ### Items come in
  _read() {
    throw notImplemented('_read');
  }

  push(chunk, encoding) {
    return this._addChunk(chunk, encoding, false);
  }

  unshift(chunk, encoding) {
    return this._addChunk(chunk, encoding, true);
  }

  _addChunk(chunk, encoding, first) {
    const state = this._readableState;
    if (!state.objectMode && typeof chunk !== 'string' && chunk !== null && chunk !== undefined)
      this.destroy(wrongType('chunk', 'string', chunk));
    else if (chunk === null) {
      state.reading = false;
      this._endOfInput();
    }
    else if (state.objectMode || chunk) {
      if (first ? state.endEmitted : state.ended) {
        this.destroy(first ? failure('STREAM_UNSHIFT_AFTER_END_EVENT', 'stream.unshift() after end event') :
          failure('STREAM_PUSH_AFTER_EOF', 'stream.push() after EOF'));
      }
      else if (state.destroyed || state.errored)
        return false;
      else {
        if (!first)
          state.reading = false;
        if (state.flowing && state.length === 0 && !state.sync && this.listenerCount('data') > 0) {
          state.awaitDrain.clear();
          state.dataEmitted = true;
          this.emit('data', chunk);
        }
        else {
          state.length += state.objectMode ? 1 : chunk.length;
          state.buffer.splice(first ? state.first : state.buffer.length, 0, chunk);
          if (state.needReadable)
            this._emitReadable();
        }
        this._readMore();
      }
    }
    else if (!first) {
      state.reading = false;
      this._readMore();
    }
    return !state.ended && (state.length < state.highWaterMark || state.length === 0);
  }

  _endOfInput() {
    const state = this._readableState;
    if (state.ended)
      return;
    state.ended = true;
    if (state.sync)
      this._emitReadable();
    else {
      state.needReadable = false;
      state.emittedReadable = true;
      this._emitReadableNow();
    }
  }

  _emitReadable() {
    const state = this._readableState;
    state.needReadable = false;
    if (!state.emittedReadable) {
      state.emittedReadable = true;
      nextTick(() => { this._emitReadableNow(); });
    }
  }

  _emitReadableNow() {
    const state = this._readableState;
    if (!state.destroyed && !state.errored && (state.length || state.ended)) {
      this.emit('readable');
      state.emittedReadable = false;
    }
    state.needReadable = !state.flowing && !state.ended && state.length <= state.highWaterMark;
    this._flow();
  }

  // Fills the buffer when nobody reads
  _readMore() {
    const state = this._readableState;
    if (state.readingMore)
      return;
    state.readingMore = true;
    nextTick(() => {
      let length = -1;
      while (length !== state.length && !state.reading && !state.ended &&
             (state.length < state.highWaterMark || state.flowing && state.length === 0)) {
        length = state.length;
        this.read(0);
      }
      state.readingMore = false;
    });
  }

  // ### Items go out
  read(size) {
    size = size === undefined ? NaN : Number.parseInt(size, 10);
    const state = this._readableState, asked = size;
    if (size > state.highWaterMark)
      state.highWaterMark = 2 ** Math.ceil(Math.log2(size));
    if (size !== 0)
      state.emittedReadable = false;
    else if (state.needReadable && (state.ended || state.length >= state.highWaterMark)) {
      if (state.length === 0 && state.ended)
        this._end();
      else
        this._emitReadable();
      return null;
    }

    size = state.sizeToRead(size);
    if (size === 0 && state.ended) {
      if (state.length === 0)
        this._end();
      return null;
    }
    if ((state.needReadable || state.length === 0 || state.length - size < state.highWaterMark) &&
        !state.ended && !state.reading && !state.destroyed && !state.errored) {
      state.reading = state.sync = true;
      if (state.length === 0)
        state.needReadable = true;
      try {
        this._read(state.highWaterMark);
      }
      catch (error) {
        this.destroy(error);
      }
      state.sync = false;
      // The new items may be there already
      if (!state.reading)
        size = state.sizeToRead(asked);
    }

    let item = null;
    if (size > 0 && state.length > 0) {
      item = state.take(size);
      state.length -= size;
      state.awaitDrain.clear();
    }
    else {
      state.needReadable = state.length <= state.highWaterMark;
      size = 0;
    }
    if (state.length === 0) {
      if (!state.ended)
        state.needReadable = true;
      else if (asked !== size)
        this._end();
    }
    if (item !== null && !state.errorEmitted && !state.closeEmitted) {
      state.dataEmitted = true;
      this.emit('data', item);
    }
    return item;
  }

  _end() {
    const state = this._readableState;
    if (state.endEmitted)
      return;
    state.ended = true;
    nextTick(() => {
      if (!state.errored && !state.closeEmitted && !state.endEmitted && state.length === 0) {
        state.endEmitted = true;
        this.emit('end');
        if (!this._writableState || this._writableState.finished)
          this.destroy();
      }
    });
  }

  on(event, listener) {
    super.on(event, listener);
    const state = this._readableState;
    if (event === 'data') {
      state.readableListening = this.listenerCount('readable') > 0;
      if (state.flowing !== false)
        this.resume();
    }
    else if (event === 'readable' && !state.endEmitted && !state.readableListening) {
      state.readableListening = state.needReadable = true;
      state.flowing = state.emittedReadable = false;
      if (state.length)
        this._emitReadable();
      else if (!state.reading)
        nextTick(() => { this.read(0); });
    }
    return this;
  }

  removeListener(event, listener) {
    super.removeListener(event, listener);
    if (event === 'readable')
      nextTick(() => { this._updateListening(); });
    return this;
  }

  removeAllListeners(event) {
    super.removeAllListeners(event);
    if (event === undefined)
      nextTick(() => { this._updateListening(); });
    return this;
  }

  _updateListening() {
    const state = this._readableState;
    state.readableListening = this.listenerCount('readable') > 0;
    if (state.resumeScheduled && state.paused === false)
      state.flowing = true;
    else if (this.listenerCount('data') > 0)
      this.resume();
    else if (!state.readableListening)
      state.flowing = null;
  }

  resume() {
    const state = this._readableState;
    if (!state.flowing) {
      state.flowing = !state.readableListening;
      if (!state.resumeScheduled) {
        state.resumeScheduled = true;
        nextTick(() => {
          if (!state.reading)
            this.read(0);
          state.resumeScheduled = false;
          this.emit('resume');
          this._flow();
          if (state.flowing && !state.reading)
            this.read(0);
        });
      }
    }
    state.paused = false;
    return this;
  }

  pause() {
    const state = this._readableState;
    if (state.flowing !== false) {
      state.flowing = false;
      this.emit('pause');
    }
    state.paused = true;
    return this;
  }

  isPaused() {
    const { paused, flowing } = this._readableState;
    return paused === true || flowing === false;
  }

  _flow() {
    while (this._readableState.flowing && this.read() !== null);
  }

  // Text is text in every encoding
  setEncoding() {
    return this;
  }

  // ### Other streams
  // Hands on the items of a stream without `read`
  wrap(stream) {
    let isPaused = false;
    for (const [event, listener] of Object.entries({
      data: chunk => {
        if (!this.push(chunk) && stream.pause) {
          isPaused = true;
          stream.pause();
        }
      },
      end: () => { this.push(null); },
      error: error => { this.destroy(error); },
      close: () => { this.destroy(); },
      destroy: () => { this.destroy(); },
    }))
      stream.on(event, listener);
    this._read = () => {
      if (isPaused && stream.resume) {
        isPaused = false;
        stream.resume();
      }
    };
    return this;
  }

  pipe(target, options) {
    const state = this._readableState;
    state.hadPipes = state.hadPipes || state.pipes.length === 1;
    state.pipes.push(target);
    const unpipe = () => { this.unpipe(target); };
    const end = !options || options.end !== false ? () => { target.end(); } : unpipe;
    if (state.endEmitted)
      nextTick(end);
    else
      this.once('end', end);

    let onDrain = null, isClean = false;
    const pause = () => {
      if (!isClean) {
        if (state.pipes.length === 1 && state.pipes[0] === target) {
          state.awaitDrain.clear();
          state.hadPipes = false;
        }
        if (state.pipes.includes(target))
          state.awaitDrain.add(target);
        this.pause();
      }
      if (!onDrain) {
        onDrain = () => {
          state.awaitDrain.delete(target);
          if (state.awaitDrain.size === 0 && this.listenerCount('data') > 0)
            this.resume();
        };
        target.on('drain', onDrain);
      }
    };
    const onData = chunk => {
      if (target.write(chunk) === false)
        pause();
    };
    const onError = error => {
      unpipe();
      target.removeListener('error', onError);
      if (target.listenerCount('error') === 0) {
        const other = target._writableState || target._readableState;
        if (!other || other.errorEmitted || other.autoDestroy === false)
          target.emit('error', error);
        else
          target.destroy(error);
      }
    };
    const onClose = () => {
      target.removeListener('finish', onFinish);
      unpipe();
    };
    const onFinish = () => {
      target.removeListener('close', onClose);
      unpipe();
    };
    const onUnpipe = (source, info) => {
      if (source !== this || !info || info.hasUnpiped !== false)
        return;
      info.hasUnpiped = isClean = true;
      for (const [event, listener] of [['close', onClose], ['finish', onFinish], ['error', onError], ['unpipe', onUnpipe]])
        target.removeListener(event, listener);
      this.removeListener('end', end);
      this.removeListener('data', onData);
      if (onDrain) {
        target.removeListener('drain', onDrain);
        if ((state.hadPipes || state.awaitDrain.size > 0) && (!target._writableState || target._writableState.needDrain))
          onDrain();
      }
    };
    target.on('unpipe', onUnpipe);
    this.on('data', onData);
    target.prependListener('error', onError);
    target.once('close', onClose);
    target.once('finish', onFinish);
    target.emit('pipe', this);
    if (target.writableNeedDrain === true)
      pause();
    else if (!state.flowing)
      this.resume();
    return target;
  }

  unpipe(target) {
    const state = this._readableState, { pipes } = state;
    if (pipes.length > 0 && (!target || pipes.includes(target))) {
      const at = pipes.indexOf(target);
      state.pipes = target ? pipes.filter((_, i) => i !== at) : [];
      if (state.pipes.length === 0)
        this.pause();
      for (const other of target ? [target] : pipes)
        other.emit('unpipe', this, { hasUnpiped: false });
    }
    return this;
  }

  // ### The end
  _destroy(error, callback) {
    callback(error);
  }

  destroy(error, callback) {
    const states = this._states;
    if (states.some(state => state.destroyed)) {
      callback && callback();
      return this;
    }
    const fail = failed => {
      for (const state of states)
        state.errored = state.errored || failed || null;
    };
    fail(error);
    for (const state of states)
      state.destroyed = true;
    let called = false;
    const done = failed => {
      if (called)
        return;
      called = true;
      fail(failed);
      for (const state of states)
        state.closed = true;
      callback && callback(failed);
      nextTick(emitClose, this, failed);
    };
    try {
      this._destroy(error || null, done);
    }
    catch (failed) {
      done(failed);
    }
    return this;
  }

  // ### Iteration
  [Symbol.asyncIterator]() {
    return this.iterator();
  }

  async *iterator({ destroyOnReturn = true } = {}) {
    const state = this._readableState;
    let wake = () => {}, end, isDone = false;
    const finish = error => {
      end = end || { error };
      wake();
    };
    const listeners = {
      readable: () => { wake(); },
      end: () => { finish(); },
      error: finish,
      close: () => { finish(state.errored || (state.endEmitted ? undefined : failure('STREAM_PREMATURE_CLOSE', 'Premature close'))); },
    };
    for (const event in listeners)
      this.on(event, listeners[event]);
    if (state.closeEmitted)
      nextTick(listeners.close);
    try {
      while (true) {
        const item = state.destroyed ? null : this.read();
        if (item !== null)
          yield item;
        else if (end) {
          isDone = true;
          if (end.error)
            throw end.error;
          return;
        }
        else
          await new Promise(resolve => { wake = resolve; });
      }
    }
    finally {
      if (isDone || destroyOnReturn !== false) {
        // An early return is no error for the one who caused it
        this.on('error', () => {});
        this.destroy(state.endEmitted ? null : aborted());
      }
      for (const event in listeners)
        this.removeListener(event, listeners[event]);
    }
  }

  // ### Operators
  map(...args) { return Readable.from(map(this, ...args)); }
  filter(...args) { return Readable.from(filter(this, ...args)); }
  flatMap(...args) { return Readable.from(flatten(map(this, ...args))); }
  asIndexedPairs(options) { return Readable.from(slice(this, 0, Infinity, options, (item, index) => [index, item])); }
  drop(count, options) { return Readable.from(slice(this, checkCount(count), Infinity, options)); }
  take(count, options) { return Readable.from(slice(this, 0, checkCount(count), options)); }

  async forEach(callback, options) {
    for await (const _ of map(this, callback, options));
  }

  async toArray(options) {
    const items = [];
    for await (const item of slice(this, 0, Infinity, options))
      items.push(item);
    return items;
  }

  async some(test, options) {
    for await (const _ of filter(this, test, options))
      return true;
    return false;
  }

  async every(test, options) {
    checkFunction('fn', test);
    return !await this.some(async (...args) => !await test(...args), options);
  }

  async find(test, options) {
    for await (const item of filter(this, test, options))
      return item;
    return undefined;
  }

  async reduce(reducer, ...rest) {
    checkFunction('reducer', reducer);
    let [result, options] = rest, isEmpty = rest.length === 0;
    for await (const item of slice(this, 0, Infinity, options)) {
      result = isEmpty ? item : await reducer(result, item, { signal: signalOf(options) });
      isEmpty = false;
    }
    if (isEmpty)
      throw failure('MISSING_ARGS', 'Reduce of an empty stream requires an initial value', TypeError);
    return result;
  }

  get readable() {
    const { destroyed, errorEmitted, endEmitted } = this._readableState;
    return !destroyed && !errorEmitted && !endEmitted;
  }
  get readableBuffer() { return this._readableState.buffer.slice(this._readableState.first); }
  get readableAborted() {
    const { destroyed, errored, endEmitted } = this._readableState;
    return !!(destroyed || errored) && !endEmitted;
  }
  get readableDidRead() { return this._readableState.dataEmitted; }
  get readableEncoding() { return this._readableState.encoding; }
  get readableEnded() { return this._readableState.endEmitted; }
  get readableFlowing() { return this._readableState.flowing; }
  get readableHighWaterMark() { return this._readableState.highWaterMark; }
  get readableLength() { return this._readableState.length; }
  get readableObjectMode() { return this._readableState.objectMode; }
  get closed() { return this._readableState.closed; }
  get destroyed() { return this._readableState.destroyed; }
  get errored() { return this._readableState.errored; }
}

const signalOf = options => options && options.signal || new AbortController().signal;

function checkCount(count) {
  count = Number(count) || 0;
  if (count < 0)
    throw failure('OUT_OF_RANGE', `The value of "number" is out of range. It must be >= 0. Received ${count}`, RangeError);
  return count;
}

async function* slice(stream, from, to, options, change = item => item) {
  const signal = signalOf(options);
  let index = 0;
  for await (const item of stream) {
    if (signal.aborted)
      throw aborted();
    if (index >= from && index < to)
      yield change(item, index);
    if (++index >= to)
      return;
  }
}

// The option `concurrency` is only about speed
function map(stream, callback, options) {
  checkFunction('fn', callback);
  const signal = signalOf(options);
  return (async function* () {
    for await (const item of slice(stream, 0, Infinity, { signal }))
      yield await callback(item, { signal });
  }());
}

function filter(stream, test, options) {
  checkFunction('fn', test);
  const signal = signalOf(options);
  return (async function* () {
    for await (const item of slice(stream, 0, Infinity, { signal })) {
      if (await test(item, { signal }))
        yield item;
    }
  }());
}

async function* flatten(items) {
  for await (const item of items)
    yield* item;
}

// ## Transform
const nothing = () => {};

function checkEncoding(encoding) {
  if (!/^utf-?8$/i.test(encoding))
    throw failure('UNKNOWN_ENCODING', `Unknown encoding: ${encoding}`, TypeError);
  return encoding;
}

export class Transform extends Readable {
  constructor(options = {}) {
    super(options);
    const { objectMode, writableObjectMode = objectMode, highWaterMark } = options;
    this._writableState = new WritableState(!!writableObjectMode, highWaterMark || (writableObjectMode ? 16 : 16384));
    this._states.push(this._writableState);
    this._readableState.sync = false;
    this._waiting = null;
  }

  _transform() {
    throw notImplemented('_transform');
  }

  _write(chunk, encoding, callback) {
    const state = this._readableState, { length } = state;
    this._transform(chunk, encoding, (error, result) => {
      if (error) {
        callback(error);
        return;
      }
      if (result !== null && result !== undefined)
        this.push(result);
      if (this._writableState.ended || length === state.length || state.length < state.highWaterMark)
        callback();
      else
        this._waiting = callback;
    });
  }

  _read() {
    const callback = this._waiting;
    this._waiting = null;
    callback && callback();
  }

  _final(callback) {
    const end = (error, result) => {
      if (!error) {
        if (result !== null && result !== undefined)
          this.push(result);
        this.push(null);
      }
      callback(error);
    };
    if (this._flush && !this.destroyed)
      this._flush(end);
    else
      end();
  }

  // ### Items come in
  write(chunk, encoding, callback) {
    return this._writeChunk(chunk, encoding, callback) === true;
  }

  // Returns an error, or whether there is room for more
  _writeChunk(chunk, encoding, callback) {
    const state = this._writableState;
    if (typeof encoding === 'function') {
      callback = encoding;
      encoding = null;
    }
    encoding = encoding && encoding !== 'buffer' ? checkEncoding(encoding) : encoding || state.defaultEncoding;
    callback = typeof callback === 'function' ? callback : nothing;
    if (chunk === null)
      throw nullValue();
    if (!state.objectMode) {
      if (typeof chunk === 'string')
        chunk = new TextEncoder().encode(chunk);
      else if (Object.prototype.toString.call(chunk) !== '[object Uint8Array]')
        throw wrongType('chunk', 'string or an instance of Uint8Array', chunk);
      encoding = 'buffer';
    }
    if (state.ending || state.destroyed) {
      const error = state.ending ? failure('STREAM_WRITE_AFTER_END', 'write after end') : wasDestroyed('write');
      nextTick(callback, error);
      this.destroy(error);
      return error;
    }

    state.pending++;
    const length = state.objectMode ? 1 : chunk.length;
    state.length += length;
    const hasRoom = state.length < state.highWaterMark;
    if (!hasRoom)
      state.needDrain = true;
    if (state.writing || state.corked || state.errored)
      state.buffered.push({ chunk, encoding, callback, length });
    else
      this._writeNow({ chunk, encoding, callback, length });
    return hasRoom && !state.errored && !state.destroyed;
  }

  _writeNow({ chunk, encoding, callback, length }) {
    const state = this._writableState;
    state.writeLength = length;
    state.writeCallback = callback;
    state.writing = state.sync = true;
    const done = error => { this._written(error); };
    if (state.destroyed)
      done(wasDestroyed('write'));
    else
      this._write(chunk, encoding, done);
    state.sync = false;
  }

  _written(error) {
    const state = this._writableState, { sync, writeCallback: callback } = state;
    if (!callback) {
      this.destroy(failure('MULTIPLE_CALLBACK', 'Callback called multiple times'));
      return;
    }
    state.writing = false;
    state.writeCallback = null;
    state.length -= state.writeLength;
    state.writeLength = 0;
    if (error) {
      for (const each of this._states)
        each.errored = each.errored || error;
      const fail = () => {
        state.pending--;
        callback(error);
        this._failWrites();
        this.destroy(error);
      };
      if (sync)
        nextTick(fail);
      else
        fail();
      return;
    }
    this._writeBuffered();
    if (!sync)
      this._afterWrite(1, callback);
    // Writes without a callback of their own share one tick
    else if (state.afterWrite && state.afterWrite.callback === callback)
      state.afterWrite.count++;
    else {
      const info = state.afterWrite = { count: 1, callback };
      nextTick(() => {
        state.afterWrite = null;
        this._afterWrite(info.count, callback);
      });
    }
  }

  _afterWrite(count, callback) {
    const state = this._writableState;
    if (!state.ending && !state.destroyed && state.length === 0 && state.needDrain) {
      state.needDrain = false;
      this.emit('drain');
    }
    while (count-- > 0) {
      state.pending--;
      callback();
    }
    if (state.destroyed)
      this._failWrites();
    this._finishMaybe();
  }

  _failWrites() {
    const state = this._writableState;
    if (state.writing)
      return;
    for (const { callback, length } of state.buffered.splice(0)) {
      state.length -= length;
      callback(state.errored || wasDestroyed('write'));
    }
    for (const callback of state.onFinish.splice(0))
      callback(state.errored || wasDestroyed('end'));
  }

  _writeBuffered() {
    const state = this._writableState;
    if (state.corked || state.clearing || state.destroyed)
      return;
    state.clearing = true;
    let at = 0;
    while (at < state.buffered.length && !state.writing)
      this._writeNow(state.buffered[at++]);
    state.buffered.splice(0, at);
    state.clearing = false;
  }

  cork() {
    this._writableState.corked++;
  }

  uncork() {
    const state = this._writableState;
    if (state.corked && --state.corked >= 0 && !state.writing)
      this._writeBuffered();
  }

  setDefaultEncoding(encoding) {
    this._writableState.defaultEncoding = checkEncoding(encoding);
    return this;
  }

  // ### The end of the input
  end(chunk, encoding, callback) {
    const state = this._writableState;
    if (typeof chunk === 'function')
      [chunk, encoding, callback] = [null, null, chunk];
    else if (typeof encoding === 'function')
      [encoding, callback] = [null, encoding];

    let error;
    if (chunk !== null && chunk !== undefined) {
      const result = this._writeChunk(chunk, encoding);
      error = result instanceof Error ? result : undefined;
    }
    if (state.corked) {
      state.corked = 1;
      this.uncork();
    }
    if (error);
    else if (!state.errored && !state.ending) {
      state.ending = true;
      this._finishMaybe(true);
      state.ended = true;
    }
    else if (state.finished)
      error = failure('STREAM_ALREADY_FINISHED', 'Cannot call end after a stream was finished');
    else if (state.destroyed)
      error = wasDestroyed('end');
    if (typeof callback === 'function') {
      if (error || state.finished)
        nextTick(callback, error);
      else
        state.onFinish.push(callback);
    }
    return this;
  }

  _finishMaybe(sync) {
    const state = this._writableState;
    if (!state.needsFinish)
      return;
    if (!state.finalCalled) {
      state.finalCalled = true;
      this._callFinal();
    }
    if (state.pending === 0) {
      if (sync) {
        state.pending++;
        nextTick(() => {
          if (state.needsFinish)
            this._finish();
          else
            state.pending--;
        });
      }
      else if (state.needsFinish) {
        state.pending++;
        this._finish();
      }
    }
  }

  _callFinal() {
    const state = this._writableState;
    let called = false;
    const done = error => {
      if (called) {
        this.destroy(error || failure('MULTIPLE_CALLBACK', 'Callback called multiple times'));
        return;
      }
      called = true;
      state.pending--;
      if (error) {
        for (const callback of state.onFinish.splice(0))
          callback(error);
        this.destroy(error);
      }
      else if (state.needsFinish) {
        this.emit('prefinish');
        state.pending++;
        nextTick(() => { this._finish(); });
      }
    };
    state.pending++;
    try {
      this._final(done);
    }
    catch (error) {
      done(error);
    }
  }

  _finish() {
    const state = this._writableState;
    state.pending--;
    state.finished = true;
    for (const callback of state.onFinish.splice(0))
      callback();
    this.emit('finish');
    if (this._readableState.endEmitted)
      this.destroy();
  }

  get writable() {
    const { destroyed, errored, ending } = this._writableState;
    return !destroyed && !errored && !ending;
  }
  get writableBuffer() { return [...this._writableState.buffered]; }
  get writableCorked() { return this._writableState.corked; }
  get writableEnded() { return this._writableState.ending; }
  get writableFinished() { return this._writableState.finished; }
  get writableHighWaterMark() { return this._writableState.highWaterMark; }
  get writableLength() { return this._writableState.length; }
  get writableNeedDrain() {
    const { destroyed, ending, needDrain } = this._writableState;
    return !destroyed && !ending && needDrain;
  }
  get writableObjectMode() { return this._writableState.objectMode; }
}
