"use client";

import * as React from "react";

/**
 * A part of the page that nobody needs at first, such as a dialog: null until its code is there.
 *
 * The code loads once the browser is idle, so that the part opens without a wait, or at once when
 * `now` is true. `failed` runs when it can't load: offline, or on a page from before the last
 * deployment.
 *
 * `load` and `failed` have to stay the same from render to render.
 */
export function useWhenIdle<T>(load: () => Promise<T>, now: boolean, failed: () => void): T | null {
  const [part, setPart] = React.useState<{ value: T } | null>(null);
  React.useEffect(() => {
    if (part) return;
    const start = () => void load().then((value) => setPart({ value }), failed);
    // Safari has no requestIdleCallback.
    if (now || !window.requestIdleCallback) return start();
    const idle = window.requestIdleCallback(start);
    return () => window.cancelIdleCallback(idle);
  }, [part, load, now, failed]);
  return part && part.value;
}
