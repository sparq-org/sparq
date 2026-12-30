// Makes the parts of an exported document that can scroll sideways usable from the keyboard.
// Shared by build-specs.mjs and build-papers.mjs, so no document source has to think of it.

// A shorter formula fits on a narrow phone. A browser never breaks a formula over two lines.
const LONG_FORMULA = 16;

/**
 * A code block scrolls when a line does not fit, and a wide table or a long formula scrolls inside
 * a wrapper that this adds. The keyboard can scroll only what it can focus, and what it can focus
 * needs a name (WCAG 2.1.1, 4.1.2). Each one is therefore named after the section that contains
 * it. In the browser, components/scrolling-html.tsx takes those that fit out of the Tab order.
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
    /<(h[1-6])(?:\s[^>]*)?>([\s\S]*?)<\/\1>|<pre((?:\s[^>]*)?)>|<table(?:\s[^>]*)?>|<\/table>|<math(\s[^>]*)?>([\s\S]*?)<\/math>/g,
    (match, heading, headingHtml, preAttrs, mathAttrs, mathHtml) => {
      if (heading) {
        section = headingHtml
          .replace(/<[^>]+>/g, "")
          .replace(/"/g, "&quot;")
          .replace(/\s+/g, " ")
          .trim();
        return match;
      }
      if (match.startsWith("<math")) {
        // In a table the table scrolls.
        if (tableDepth > 0) return match;
        if (/display="block"/.test(mathAttrs ?? "")) {
          return `<div class="math-scroll" ${focusable("Formula")}>${match}</div>`;
        }
        const length = [...mathHtml.replace(/<[^>]+>/g, "").replace(/&[^;]+;/g, "x")].length;
        return length < LONG_FORMULA
          ? match
          : `<span class="math-scroll" ${focusable("Formula")}>${match}</span>`;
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
