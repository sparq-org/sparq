"use client";

import * as React from "react";

const SCROLLERS = "pre, .table-scroll, .math-scroll";

/**
 * The first thing in the document. On a first visit it marks the article, so that the text shows
 * before the browser has laid out what is below the screen (globals.css). It does not mark it on a
 * reload or on the way back, when the browser returns to where the reader was and needs every
 * height for that. After a link inside the site it does not run at all: innerHTML starts no script.
 */
const MARK_FIRST_VISIT =
  '<script>performance.getEntriesByType("navigation")[0]?.type==="navigate"&&' +
  'document.currentScript.parentElement.setAttribute("data-late-layout","")</script>';

/** How many blocks to lay out at once. Few enough to answer a tap or a key in between. */
const BLOCKS_AT_ONCE = 8;

/** Lays out the rest of a marked article, whenever the browser has nothing else to do. */
function layOutTheRest(article: HTMLElement): () => void {
  if (!article.hasAttribute("data-late-layout")) return () => {};
  if (!("requestIdleCallback" in window)) {
    article.removeAttribute("data-late-layout");
    return () => {};
  }
  const blocks = [...article.children] as HTMLElement[];
  const next = () => {
    for (const block of blocks.splice(0, BLOCKS_AT_ONCE)) block.style.contentVisibility = "visible";
    if (blocks.length > 0) callback = requestIdleCallback(next);
  };
  let callback = requestIdleCallback(next);
  return () => cancelIdleCallback(callback);
}

/**
 * Renders a generated document fragment. The build makes every code block, table and long
 * formula in it focusable (scripts/scrollable-html.mjs), so that the keyboard can scroll them.
 * Here, those that fit leave the Tab order, and return to it when the window becomes too narrow
 * for them.
 */
export function ScrollingHtml({ html, className }: { html: string; className: string }) {
  const ref = React.useRef<HTMLElement>(null);
  React.useEffect(() => {
    const observer = new ResizeObserver((entries) => {
      for (const { target } of entries) {
        const box = target.closest<HTMLElement>(SCROLLERS);
        // Taking the attribute away from the focused element would drop the focus.
        if (!box || box === document.activeElement) continue;
        // Without a layout its width means nothing yet. (Older browsers don't have this method.)
        const content = box.firstElementChild ?? box;
        if (content.checkVisibility?.({ contentVisibilityAuto: true }) === false) continue;
        if (box.scrollWidth > box.clientWidth) box.tabIndex = 0;
        else box.removeAttribute("tabindex");
      }
    });
    for (const box of ref.current?.querySelectorAll(SCROLLERS) ?? []) {
      observer.observe(box);
      // The content can grow without its box, for example when a font loads.
      if (box.firstElementChild) observer.observe(box.firstElementChild);
    }
    return () => observer.disconnect();
  }, [html]);
  React.useEffect(() => (ref.current ? layOutTheRest(ref.current) : undefined), [html]);
  return (
    <article
      ref={ref}
      className={className}
      // The mark of a first visit is not in the server's markup.
      suppressHydrationWarning
      dangerouslySetInnerHTML={{ __html: MARK_FIRST_VISIT + html }}
    />
  );
}
