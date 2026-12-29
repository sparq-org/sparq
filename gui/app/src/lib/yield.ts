// Hand the main thread back to the browser between chunks of synchronous work.

/**
 * Resolve in a fresh macrotask, so queued input, timers and rendering get a turn first.
 *
 * A message, not a timer: browsers throttle chained timers in a background tab to about one a
 * second, which would stall a long chunked job as soon as the user looks at another tab.
 */
export function yieldToBrowser(): Promise<void> {
  return new Promise((resolve) => {
    const { port1, port2 } = new MessageChannel();
    port1.onmessage = () => {
      port1.close();
      resolve();
    };
    port2.postMessage(null);
  });
}

/**
 * Resolve once the browser has had the chance to paint what has changed so far. Call it before
 * long synchronous work, or the last state the user sees is the one before it.
 */
export function nextPaint(): Promise<void> {
  return new Promise((resolve) => {
    // A hidden tab gets no animation frames, and there is nothing to paint then either.
    const fallback = setTimeout(done, 100);
    function done() {
      clearTimeout(fallback);
      resolve();
    }
    requestAnimationFrame(() => void yieldToBrowser().then(done));
  });
}
