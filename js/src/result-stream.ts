/**
 * sq-7lk: the RDF/JS event streams of this package, over a pull iterator. {@link ResultStream}
 * carries query results, and `QuadStream` in `source.ts` quads.
 *
 * The RDF/JS types extend Node's `EventEmitter`, but importing `node:events` at runtime would
 * break the package's browser build. This class implements the same methods, plus Node-style
 * `pause` / `resume` / `destroy`.
 *
 * As in Node, a stream waits for its reader: nothing is read before there is a `data` listener or a
 * call of `read()` or `resume()`. So a listener that is attached late misses nothing. While there is
 * a `readable` listener, only `read()` reads.
 */
import type * as RDF from '@rdfjs/types';

type EventName = string | symbol;
// `any`, as in the declaration of Node's `EventEmitter`.
type StreamListener = ((...args: any[]) => void) & { listener?: StreamListener };

/** RDF/JS `ResultStream` with the pull backpressure controls this implementation exposes. */
export interface SparqResultStream<T> extends RDF.ResultStream<T> {
  pause(): this;
  resume(): this;
  destroy(error?: Error): this;
}

export class ResultStream<T> implements SparqResultStream<T> {
  readonly #source: (() => Iterator<T>) | null;
  readonly #listeners = new Map<EventName, StreamListener[]>();
  #iterator: Iterator<T> | undefined;
  #maxListeners = 10;
  /** `undefined` until somebody asks for data or pauses the stream. */
  #flowing: boolean | undefined;
  #pumpScheduled = false;
  #readableScheduled = false;
  #completionScheduled = false;
  #terminal = false;
  /** The stream ended when nobody listened for it. */
  #endUnheard = false;

  /**
   * @param source opens the iterator, when the first item is asked for. With `null` the stream has
   *   no items, and its creator reports the outcome with `emit('end')` or `emit('error', …)`.
   */
  constructor(source: (() => Iterator<T>) | null) {
    this.#source = source;
  }

  /**
   * Pulls one result, or `null` after exhaustion/error as required by RDF/JS. As in Node, the
   * `data` listeners get it as well, so that they see every item exactly once.
   */
  read(): T | null {
    if (this.#terminal || this.#completionScheduled || !this.#source) return null;
    let item: T;
    try {
      const next = this.#next(this.#source);
      if (next.done) {
        this.#scheduleEnd();
        return null;
      }
      item = next.value;
    } catch (error) {
      this.#scheduleError(error);
      return null;
    }
    this.emit('data', item);
    this.#scheduleReadable();
    return item;
  }

  on(event: EventName, listener: StreamListener): this {
    return this.#add(event, listener, false);
  }

  addListener(event: EventName, listener: StreamListener): this {
    return this.#add(event, listener, false);
  }

  once(event: EventName, listener: StreamListener): this {
    return this.#add(event, this.#onceOnly(event, listener), false);
  }

  prependListener(event: EventName, listener: StreamListener): this {
    return this.#add(event, listener, true);
  }

  prependOnceListener(event: EventName, listener: StreamListener): this {
    return this.#add(event, this.#onceOnly(event, listener), true);
  }

  #onceOnly(event: EventName, listener: StreamListener): StreamListener {
    let called = false;
    const wrapper: StreamListener = (...args) => {
      // An event during this one can have been faster.
      if (called) return;
      called = true;
      this.removeListener(event, wrapper);
      listener.apply(this, args);
    };
    wrapper.listener = listener;
    return wrapper;
  }

  #add(event: EventName, listener: StreamListener, first: boolean): this {
    let listeners = this.#listeners.get(event);
    if (!listeners) this.#listeners.set(event, (listeners = []));
    if (first) listeners.unshift(listener);
    else listeners.push(listener);
    // Like a Node readable, adding a data listener enters flowing mode, unless the stream is paused.
    // Pulling starts in a later microtask so chained end/error listeners are installed before the
    // first result.
    if (event === 'data' && this.#flowing !== false) this.resume();
    if (event === 'readable') this.#scheduleReadable();
    if (event === 'end' && this.#endUnheard) {
      this.#endUnheard = false;
      queueMicrotask(() => this.emit('end'));
    }
    return this;
  }

  removeListener(event: EventName, listener: StreamListener): this {
    const listeners = this.#listeners.get(event);
    if (!listeners) return this;
    for (let i = listeners.length - 1; i >= 0; i--) {
      const current = listeners[i]!;
      if (current === listener || current.listener === listener) {
        listeners.splice(i, 1);
        break;
      }
    }
    if (listeners.length === 0) this.#listeners.delete(event);
    this.#schedulePump();
    return this;
  }

  off(event: EventName, listener: StreamListener): this {
    return this.removeListener(event, listener);
  }

  removeAllListeners(event?: EventName): this {
    if (event === undefined) this.#listeners.clear();
    else this.#listeners.delete(event);
    this.#schedulePump();
    return this;
  }

  listeners(event: EventName): StreamListener[] {
    return (this.#listeners.get(event) ?? []).map((listener) => listener.listener ?? listener);
  }

  rawListeners(event: EventName): StreamListener[] {
    return [...(this.#listeners.get(event) ?? [])];
  }

  listenerCount(event: EventName, listener?: StreamListener): number {
    const listeners = this.#listeners.get(event) ?? [];
    if (!listener) return listeners.length;
    return listeners.filter((current) => current === listener || current.listener === listener).length;
  }

  eventNames(): EventName[] {
    return [...this.#listeners.keys()];
  }

  setMaxListeners(count: number): this {
    if (!Number.isInteger(count) || count < 0) throw new RangeError('max listeners must be a non-negative integer');
    this.#maxListeners = count;
    return this;
  }

  getMaxListeners(): number {
    return this.#maxListeners;
  }

  emit(event: EventName, ...args: unknown[]): boolean {
    const listeners = this.#listeners.get(event);
    if (!listeners || listeners.length === 0) {
      if (event === 'error') {
        const error = args[0];
        throw error instanceof Error ? error : new Error(`Unhandled ResultStream error: ${String(error)}`);
      }
      if (event === 'end') this.#endUnheard = true;
      return false;
    }
    // Snapshot like EventEmitter: listener changes during an emission affect later events only.
    for (const listener of [...listeners]) listener.apply(this, args);
    return true;
  }

  /** Stops cursor advancement after the currently emitted result. */
  pause(): this {
    this.#flowing = false;
    return this;
  }

  /** Emits results, from the next microtask on, until paused or exhausted. */
  resume(): this {
    if (!this.#terminal) {
      this.#flowing = true;
      this.#schedulePump();
    }
    return this;
  }

  /** Closes an abandoned cursor immediately, then emits `end` (or the supplied `error`). */
  destroy(error?: Error): this {
    // A mutation notification has no reader to close. Only the producer knows
    // whether its pending writes succeed, even if a caller supplies an error.
    if (!this.#source || this.#terminal) return this;
    try {
      this.#iterator?.return?.();
    } catch (closeError) {
      this.#fail(closeError);
      return this;
    }
    if (error) this.#fail(error);
    else this.#end();
    return this;
  }

  #next(source: () => Iterator<T>): IteratorResult<T> {
    this.#iterator ??= source();
    return this.#iterator.next();
  }

  /** Tells `readable` listeners that `read()` has something, once for each time that it is so. */
  #scheduleReadable(): void {
    if (!this.#source || this.#terminal || this.#readableScheduled || !this.#listeners.has('readable')) return;
    this.#readableScheduled = true;
    queueMicrotask(() => {
      this.#readableScheduled = false;
      if (!this.#terminal) this.emit('readable');
    });
  }

  /** Whether items go to the `data` listeners without a call of `read()`. */
  get #pumping(): boolean {
    return this.#flowing === true && !this.#terminal && !this.#completionScheduled && !this.#listeners.has('readable');
  }

  #schedulePump(): void {
    const source = this.#source;
    if (!source || !this.#pumping || this.#pumpScheduled) return;
    this.#pumpScheduled = true;
    queueMicrotask(() => {
      this.#pumpScheduled = false;
      while (this.#pumping) {
        let next: IteratorResult<T>;
        try {
          next = this.#next(source);
        } catch (error) {
          this.#fail(error);
          return;
        }
        if (next.done) this.#end();
        else this.emit('data', next.value);
      }
    });
  }

  #scheduleEnd(): void {
    if (this.#terminal || this.#completionScheduled) return;
    this.#completionScheduled = true;
    queueMicrotask(() => {
      this.#completionScheduled = false;
      this.#end();
    });
  }

  #scheduleError(error: unknown): void {
    if (this.#terminal || this.#completionScheduled) return;
    this.#completionScheduled = true;
    queueMicrotask(() => {
      this.#completionScheduled = false;
      this.#fail(error);
    });
  }

  #end(): void {
    if (this.#terminal) return;
    this.#terminal = true;
    this.#flowing = false;
    this.emit('end');
  }

  #fail(error: unknown): void {
    if (this.#terminal) return;
    this.#terminal = true;
    this.#flowing = false;
    this.emit('error', error instanceof Error ? error : new Error(String(error)));
  }
}
