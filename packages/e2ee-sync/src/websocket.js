/** Sent, but not on the network yet. More has to wait. */
const MAX_UNSENT_BYTES = 1 << 20;
/** Received, but not taken. No honest broker sends that much unasked. */
const MAX_UNREAD_BYTES = 64 << 20;
const POLL_MS = 20;

/** Frames of the broker protocol as binary WebSocket messages. */
export class WebSocketTransport {
  #socket;
  #patience;
  #frames = [];
  #unread = 0;
  #lost;
  /** Ends the wait in `next`. */
  #wake = () => {};

  /**
   * Connect to a broker, which must allow the origin of this page.
   * @param {string | URL} url
   * @param {{ patience?: number, signal?: AbortSignal }} [options] `patience` is how many
   *   milliseconds to wait for an answer before the request is sent again
   */
  static connect(url, { patience = 10_000, signal } = {}) {
    return new Promise((resolve, reject) => {
      signal?.throwIfAborted();
      const socket = new WebSocket(url);
      const transport = new WebSocketTransport(socket, patience);
      const abort = () => transport.#lose(signal.reason);
      signal?.addEventListener("abort", abort);
      socket.onopen = () => resolve(transport);
      socket.onclose = ({ code }) => {
        signal?.removeEventListener("abort", abort);
        transport.#lose(new Error(`the connection was closed (${code})`));
        reject(transport.#lost);
      };
    });
  }

  constructor(socket, patience) {
    this.#socket = socket;
    this.#patience = patience;
    socket.binaryType = "arraybuffer";
    socket.onmessage = ({ data }) => this.#receive(data);
  }

  async send(frame) {
    if (this.#lost) throw this.#lost;
    this.#socket.send(frame);
    let [unsent, since] = [Infinity, Date.now()];
    while (this.#socket.bufferedAmount > MAX_UNSENT_BYTES) {
      if (this.#socket.bufferedAmount < unsent) {
        [unsent, since] = [this.#socket.bufferedAmount, Date.now()];
      } else if (Date.now() - since > this.#patience) {
        this.#lose(new Error("the broker takes no more data"));
      }
      await new Promise((resolve) => setTimeout(resolve, POLL_MS));
      if (this.#lost) throw this.#lost;
    }
  }

  async next() {
    if (this.#frames.length === 0 && !this.#lost) {
      await new Promise((resolve) => {
        const timer = setTimeout(resolve, this.#patience);
        this.#wake = () => {
          clearTimeout(timer);
          resolve();
        };
      });
    }
    const frame = this.#frames.shift();
    if (frame) this.#unread -= frame.length;
    else if (this.#lost) throw this.#lost;
    return frame;
  }

  /** Let a pending `next` return at once. */
  wake() {
    this.#wake();
  }

  close() {
    this.#lose(new Error("the connection is closed"));
  }

  #receive(data) {
    if (this.#lost) return;
    // Text messages are not part of the protocol.
    const bytes = data instanceof ArrayBuffer ? data.byteLength : Infinity;
    this.#unread += bytes;
    if (this.#unread > MAX_UNREAD_BYTES) {
      this.#lose(new Error("the broker does not follow the protocol"));
      return;
    }
    this.#frames.push(new Uint8Array(data));
    this.#wake();
  }

  #lose(why) {
    if (this.#lost) return;
    this.#lost = why;
    this.#socket.close();
    this.#wake();
  }
}
