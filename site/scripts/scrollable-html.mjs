// Makes the parts of an exported document that can scroll sideways usable from the keyboard.
// Shared by build-specs.mjs and build-papers.mjs, so no document source has to think of it.

/**
 * A code block scrolls when a line does not fit, and a wide table scrolls inside a wrapper that
 * this adds. The keyboard can scroll only what it can focus, and what it can focus needs a name
 * (WCAG 2.1.1, 4.1.2). Each one is therefore named after the section that contains it. In the
 * browser, components/scrolling-html.tsx takes those that fit out of the Tab order.
 *
 * They are a `group` and not a `region`: a specification can have dozens of them, and each region
 * would be one more landmark to step through.
 */
export function makeScrollersFocusable(html) {
  let section = "";
  let tableDepth = 0;
  const uses = new Map(); // name -> how many elements have had it
  const focusable = (kind) => {
    const name = section ? `${kind} in ${section}` : kind;
    const n = (uses.get(name) ?? 0) + 1;
    uses.set(name, n);
    return `tabindex="0" role="group" aria-label="${name}${n > 1 ? ` (${n})` : ""}"`;
  };
  return html.replace(
    /<(h[1-6])(?:\s[^>]*)?>([\s\S]*?)<\/\1>|<pre((?:\s[^>]*)?)>|<table(?:\s[^>]*)?>|<\/table>/g,
    (match, heading, headingHtml, preAttrs) => {
      if (heading) {
        section = headingHtml
          .replace(/<[^>]+>/g, "")
          .replace(/"/g, "&quot;")
          .replace(/\s+/g, " ")
          .trim();
        return match;
      }
      if (match === "</table>") return --tableDepth === 0 ? `${match}</div>` : match;
      if (match.startsWith("<table")) {
        return tableDepth++ === 0
          ? `<div class="table-scroll" ${focusable("Table")}>${match}`
          : match;
      }
      return `<pre${preAttrs} ${focusable("Code")}>`;
    },
  );
}
