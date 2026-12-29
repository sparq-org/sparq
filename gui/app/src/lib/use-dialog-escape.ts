import * as React from "react";

/**
 * Closes a dialog on Escape while it is the open dialog on top. Radix hands the key to a new
 * dialog only a moment after it opens; until then the one below, or one that is closing, takes
 * it. This decides from the page itself, where the dialog opened last comes last. Spread the
 * result on the dialog's `Content`: it turns Radix's own Escape handling off.
 */
export function useDialogEscape(open: boolean, close: () => void) {
  const ref = React.useRef<HTMLDivElement>(null);
  React.useLayoutEffect(() => {
    if (!open) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key !== "Escape" || e.isComposing) return;
      const openDialogs = document.querySelectorAll('[role="dialog"][data-state="open"]');
      if (openDialogs[openDialogs.length - 1] === ref.current) close();
    };
    document.addEventListener("keydown", onKeyDown, true);
    return () => document.removeEventListener("keydown", onKeyDown, true);
  }, [open, close]);
  return { ref, onEscapeKeyDown: (e: Event) => e.preventDefault() };
}
