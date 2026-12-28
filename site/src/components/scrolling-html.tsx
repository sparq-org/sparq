"use client";

import * as React from "react";

/**
 * Renders a generated document fragment. The build makes every code block and table in it
 * focusable (scripts/scrollable-html.mjs), so that the keyboard can scroll them. Here, those that
 * fit leave the Tab order, and return to it when the window becomes too narrow for them.
 */
export function ScrollingHtml({ html, className }: { html: string; className: string }) {
  const ref = React.useRef<HTMLElement>(null);
  React.useEffect(() => {
    const observer = new ResizeObserver((entries) => {
      for (const { target } of entries) {
        const box = target.closest<HTMLElement>("pre, .table-scroll");
        // Taking the attribute away from the focused element would drop the focus.
        if (!box || box === document.activeElement) continue;
        if (box.scrollWidth > box.clientWidth) box.tabIndex = 0;
        else box.removeAttribute("tabindex");
      }
    });
    for (const box of ref.current?.querySelectorAll("pre, .table-scroll") ?? []) {
      observer.observe(box);
      // The content can grow without its box, for example when a font loads.
      if (box.firstElementChild) observer.observe(box.firstElementChild);
    }
    return () => observer.disconnect();
  }, [html]);
  return <article ref={ref} className={className} dangerouslySetInnerHTML={{ __html: html }} />;
}
