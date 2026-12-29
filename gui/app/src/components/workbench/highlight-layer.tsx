"use client";

// The coloured text behind the workbench editors' transparent textarea, shared by
// sparql-editor.tsx and turtle-editor.tsx.

import * as React from "react";

import { cn } from "@/lib/utils";
import { highlightChunks } from "@/lib/highlight-chunks";
import type { SparqlToken } from "@sparq/client";

/** Font, wrapping and padding. Both layers must use exactly this, or their glyphs drift apart. */
export const EDITOR_LAYER_CLASS =
  "p-3 font-mono text-[13px] leading-relaxed whitespace-pre-wrap break-words [tab-size:2]";

const TOKEN_CLASS: Record<SparqlToken["type"], string> = {
  keyword: "sq-tok-keyword",
  variable: "sq-tok-variable",
  iri: "sq-tok-iri",
  prefixed: "sq-tok-prefixed",
  string: "sq-tok-string",
  number: "sq-tok-number",
  comment: "sq-tok-comment",
  punctuation: "",
  plain: "",
};

export function HighlightLayer({
  ref,
  text,
  tokenize,
}: {
  ref: React.Ref<HTMLPreElement>;
  text: string;
  tokenize: (text: string) => SparqlToken[];
}) {
  const chunks = React.useMemo(() => highlightChunks(text, tokenize), [text, tokenize]);
  return (
    <>
      {/* aria-hidden: the textarea is the accessible control. The trailing newline keeps the
          last line's height stable while typing at the very end. */}
      <pre
        ref={ref}
        aria-hidden="true"
        // Overflowing scrollers become Tab stops in Chromium; the textarea is the one control.
        tabIndex={-1}
        className={cn(
          "pointer-events-none absolute inset-0 m-0 overflow-auto",
          EDITOR_LAYER_CLASS,
        )}
      >
        {chunks === null
          ? text
          : chunks.map((tokens, c) => (
              <span key={c}>
                {tokens.map((t, i) => (
                  <span key={i} className={TOKEN_CLASS[t.type] || undefined}>
                    {t.text}
                  </span>
                ))}
              </span>
            ))}
        {"\n"}
      </pre>
      {chunks === null && (
        <p
          className="pointer-events-none absolute bottom-1 right-4 z-10 rounded border bg-card px-1.5 text-[11px] text-muted-foreground"
          data-highlight-off
        >
          Long text: shown without colours
        </p>
      )}
    </>
  );
}
