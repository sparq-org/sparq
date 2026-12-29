"use client";
// Buttons of the Forms tool disable or remove themselves when they are used. The browser then
// drops keyboard focus to the top of the page; this keeps it where the person was working.
import * as React from "react";

const CONTROL = "input, select, textarea, button";

/**
 * Watches `container` and, when the element with focus is disabled or removed, moves focus to a
 * control of the same field, or else to the container, which needs `tabIndex={-1}`.
 */
export function useKeptFocus(container: React.RefObject<HTMLElement | null>): void {
  React.useEffect(() => {
    const root = container.current;
    if (!root) return;
    let last: { element: Element; field: Element | null } | null = null;
    const onFocus = (event: FocusEvent) => {
      const element = event.target as Element;
      last = { element, field: element.closest("[data-form-field]") };
    };
    const restore = () => {
      if (!last || (last.element.isConnected && !last.element.matches(":disabled"))) return;
      const active = document.activeElement; // focus that has moved elsewhere stays there
      if (active && active !== document.body && active !== last.element) return;
      const { field } = last;
      const control = field?.isConnected
        ? [...field.querySelectorAll<HTMLElement>(`[data-field-editor] :is(${CONTROL})`)]
          .find((element) => !element.matches(":disabled"))
        : undefined;
      (control ?? root).focus({ preventScroll: true });
    };
    const observer = new MutationObserver(restore);
    observer.observe(root, {
      subtree: true, childList: true, attributes: true, attributeFilter: ["disabled"],
    });
    root.addEventListener("focusin", onFocus);
    return () => {
      observer.disconnect();
      root.removeEventListener("focusin", onFocus);
    };
  }, [container]);
}
