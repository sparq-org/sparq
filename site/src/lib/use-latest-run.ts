import * as React from "react";

/**
 * For work whose answer can arrive after the reader has moved on, for example to another example.
 *
 * Each call of the returned function starts a new run and makes the earlier ones out of date. It
 * returns a check that says whether its own run is still the newest. An answer that isn't must not
 * be shown, because it belongs to other input than what is on the page.
 */
export function useLatestRun(): () => () => boolean {
  const latest = React.useRef(0);
  return React.useCallback(() => {
    const run = ++latest.current;
    return () => run === latest.current;
  }, []);
}
