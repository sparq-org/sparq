"use client";

// [OPUS-4.8] sq-ixc3.12 — the workbench SPARQL editor, the operational sibling of the site's
// `site/src/components/sparql-editor.tsx` (sq-n5aw). Same dependency-free overlay technique: a
// highlighted `<pre>` rendered behind a transparent-text `<textarea>`, both sharing identical
// font metrics / padding / scroll so glyphs align exactly. The tokenizer + the missing-prefix
// helper are the framework-agnostic `@sparq/client` core (`tokenizeSparql` /
// `missingCommonPrefixes` / `withPrefixes`), so the SAME highlighting serves the site and this
// Tauri webview — the design's load-bearing "part (A) transfers unchanged" property.
//
// It is DEPENDENCY-FREE (no CodeMirror / Monaco): no new npm dependency, no bundle-size hit,
// and static-export-safe. The workbench differs from the site editor only in chrome: it is
// FULL-HEIGHT (the query pane drives the height) rather than a fixed `rows` document, so the
// editing surface fills the workbench's top pane.

import * as React from "react";
import { Sparkles } from "lucide-react";

import { Button } from "@/components/ui/button";
import { EDITOR_LAYER_CLASS, HighlightLayer } from "@/components/workbench/highlight-layer";
import { cn } from "@/lib/utils";
import { handleEditorKeyDown } from "@/lib/editor-keys";
import { useSparqlCompletion } from "@/components/workbench/sparql-completion";
import {
  tokenizeSparql,
  missingCommonPrefixes,
  withPrefixes,
} from "@sparq/client";

export interface SparqlEditorProps {
  /** Current query text (controlled). */
  value: string;
  /** Called with the new text on edit (and when a prefix block is inserted). */
  onChange: (next: string) => void;
  /** ⌘/Ctrl-Enter (and any other) keydown handler on the editing textarea. */
  onKeyDown?: (e: React.KeyboardEvent<HTMLTextAreaElement>) => void;
  /** Accessible label for the editing surface. */
  ariaLabel?: string;
  /** id for the textarea (so the e2e harness + an external `<label htmlFor>` can target it). */
  id?: string;
  className?: string;
  /** `data-*` hooks for the textarea (the outer `className` sizes the editor). */
  textareaData?: Record<`data-${string}`, string>;
  /**
   * Whether Tab / Shift+Tab indent. Turn it off where the editor is one field of a form, so the
   * keyboard can still move past it. Defaults to true.
   */
  tabIndents?: boolean;
}

/**
 * A FULL-HEIGHT syntax-highlighting SPARQL editor: a transparent-caret `<textarea>` over a
 * highlighted `<pre>`. Fully controlled; emits edits (and prefix insertions) through
 * {@link SparqlEditorProps.onChange}. Fills the height of its (flex) parent.
 */
export function WorkbenchSparqlEditor({
  value,
  onChange,
  onKeyDown,
  ariaLabel = "SPARQL query editor",
  id,
  className,
  textareaData,
  tabIndents = true,
}: SparqlEditorProps) {
  const preRef = React.useRef<HTMLPreElement>(null);
  const textareaRef = React.useRef<HTMLTextAreaElement>(null);
  const completion = useSparqlCompletion({ value, onChange, textareaRef, mirrorRef: preRef });

  // Keep the highlight layer's scroll offset in lockstep with the textarea (long queries that
  // overflow vertically/horizontally must scroll both layers together).
  const syncScroll = React.useCallback((el: HTMLTextAreaElement) => {
    if (preRef.current) {
      preRef.current.scrollTop = el.scrollTop;
      preRef.current.scrollLeft = el.scrollLeft;
    }
  }, []);

  // The completion popup sees a key first, then the editor hotkeys (Ctrl+/, Tab, Shift+Tab),
  // then the parent (e.g. Ctrl+Enter → run query). (sq-rcuvq)
  const mergedKeyDown = (e: React.KeyboardEvent<HTMLTextAreaElement>) => {
    if (completion.onKeyDown(e)) return;
    if (tabIndents || e.key !== "Tab") handleEditorKeyDown(e, "#", onChange);
    onKeyDown?.(e);
  };

  // The well-known prefixes the query USES but does not DECLARE — the one-click "add prefixes"
  // affordance. Empty (hidden) when the query already declares everything it uses.
  const missing = React.useMemo(() => missingCommonPrefixes(value), [value]);

  const addMissingPrefixes = React.useCallback(() => {
    if (missing.length === 0) return;
    onChange(withPrefixes(value, missing));
  }, [missing, onChange, value]);

  return (
    <div className={cn("flex min-h-0 flex-1 flex-col", className)}>
      <div className="relative min-h-0 flex-1 bg-background">
        <HighlightLayer ref={preRef} text={value} tokenize={tokenizeSparql} />

        {/* Editing layer: transparent text (so the highlight shows through) but a visible caret.
            `spellCheck` off — SPARQL is not prose. The id stays `repl-query` so the existing
            tauri-driver e2e (gui/e2e/run-e2e.mjs) keeps finding the editor. */}
        <textarea
          {...textareaData}
          ref={textareaRef}
          id={id}
          aria-label={ariaLabel}
          value={value}
          spellCheck={false}
          autoCapitalize="off"
          autoCorrect="off"
          {...completion.textareaProps}
          onChange={(e) => {
            onChange(e.target.value);
            completion.onInput(e.target);
          }}
          onKeyDown={mergedKeyDown}
          onScroll={(e) => {
            syncScroll(e.currentTarget);
            completion.onScroll();
          }}
          className={cn(
            "absolute inset-0 block h-full w-full resize-none bg-transparent text-transparent caret-foreground outline-none",
            "selection:bg-primary/30",
            EDITOR_LAYER_CLASS,
          )}
        />
        {completion.popup}
      </div>

      {missing.length > 0 && (
        <div className="flex items-center gap-2 border-t bg-card px-3 py-1 text-xs text-muted-foreground">
          <span>
            Uses{" "}
            <span className="font-mono text-foreground">
              {missing.map((b) => `${b.prefix}:`).join(" ")}
            </span>{" "}
            without a declaration.
          </span>
          <Button
            type="button"
            variant="outline"
            size="sm"
            className="ml-auto h-6 gap-1 px-2 text-xs"
            onClick={addMissingPrefixes}
          >
            <Sparkles className="size-3" />
            Add {missing.length === 1 ? "prefix" : `${missing.length} prefixes`}
          </Button>
        </div>
      )}
    </div>
  );
}
