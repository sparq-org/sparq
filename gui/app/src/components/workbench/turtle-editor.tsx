"use client";

// [HAIKU-4.5] sq-5sjub — the workbench Turtle/SHACL/N3 editor, the operational sibling of
// `sparql-editor.tsx` (sq-ixc3.12). Same dependency-free overlay technique: a highlighted
// `<pre>` rendered behind a transparent-text `<textarea>`, both sharing identical font metrics
// / padding / scroll so glyphs align exactly. The tokenizer is the framework-agnostic
// `@sparq/client` core (`tokenizeTurtle`), which emits the same token classes as
// `tokenizeSparql`, so the EXISTING `.sq-tok-*` CSS palette applies unchanged.
//
// SHACL shapes are Turtle; N3 rules are Turtle with a superset of syntax (forward/backward
// rules, builtins, formula terms). The tokenizer treats N3 as Turtle (an acceptable
// approximation documented here) — no new tokenizer work.
//
// It is DEPENDENCY-FREE (no CodeMirror / Monaco): no new npm dependency, no bundle-size hit,
// and static-export-safe. The workbench differs from the site editor only in chrome: it is
// FULL-HEIGHT (the panel drives the height) rather than a fixed `rows` document, so the
// editing surface fills its parent container.

import * as React from "react";

import { EDITOR_LAYER_CLASS, HighlightLayer } from "@/components/workbench/highlight-layer";
import { cn } from "@/lib/utils";
import { handleEditorKeyDown } from "@/lib/editor-keys";
import { tokenizeTurtle } from "@sparq/client";

export interface TurtleEditorProps {
  /** Current Turtle/N3 text (controlled). */
  value: string;
  /** Called with the new text on edit. */
  onChange: (next: string) => void;
  /** ⌘/Ctrl-Enter (and any other) keydown handler on the editing textarea. */
  onKeyDown?: (e: React.KeyboardEvent<HTMLTextAreaElement>) => void;
  /** Accessible label for the editing surface. */
  ariaLabel?: string;
  /** id for the textarea (so the e2e harness + an external `<label htmlFor>` can target it). */
  id?: string;
  /** Placeholder text shown when the textarea is empty. */
  placeholder?: string;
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
 * A FULL-HEIGHT syntax-highlighting Turtle/SHACL/N3 editor: a transparent-caret `<textarea>`
 * over a highlighted `<pre>`. Fully controlled; emits edits through
 * {@link TurtleEditorProps.onChange}. Fills the height of its (flex) parent.
 *
 * SHACL shapes are Turtle; N3 rules use Turtle with a superset of syntax (forward/backward
 * rules, builtins, formula terms). The tokenizer treats N3 as Turtle — an acceptable
 * approximation since highlighting is purely lexical.
 */
export function WorkbenchTurtleEditor({
  value,
  onChange,
  onKeyDown,
  ariaLabel = "Turtle/SHACL/N3 editor",
  id,
  placeholder,
  className,
  textareaData,
  tabIndents = true,
}: TurtleEditorProps) {
  const preRef = React.useRef<HTMLPreElement>(null);

  // Keep the highlight layer's scroll offset in lockstep with the textarea (long documents that
  // overflow vertically/horizontally must scroll both layers together).
  const syncScroll = React.useCallback((el: HTMLTextAreaElement) => {
    if (preRef.current) {
      preRef.current.scrollTop = el.scrollTop;
      preRef.current.scrollLeft = el.scrollLeft;
    }
  }, []);

  // (sq-rcuvq) Merge editor hotkeys (Ctrl+/, Tab, Shift+Tab) with any parent-provided handler.
  // Turtle/SHACL/N3 comments also use '#'. The parent handler (e.g. Ctrl+Enter → validate) is
  // always called after so its own keys still fire.
  const mergedKeyDown = React.useCallback(
    (e: React.KeyboardEvent<HTMLTextAreaElement>) => {
      if (tabIndents || e.key !== "Tab") handleEditorKeyDown(e, "#", onChange);
      onKeyDown?.(e);
    },
    [onChange, onKeyDown, tabIndents],
  );

  return (
    <div className={cn("flex min-h-0 flex-1 flex-col", className)}>
      <div className="relative min-h-0 flex-1 bg-background">
        <HighlightLayer ref={preRef} text={value} tokenize={tokenizeTurtle} />

        {/* Editing layer: transparent text (so the highlight shows through) but a visible caret.
            `spellCheck` off — Turtle is not prose. */}
        <textarea
          {...textareaData}
          id={id}
          aria-label={ariaLabel}
          value={value}
          placeholder={placeholder}
          spellCheck={false}
          autoCapitalize="off"
          autoCorrect="off"
          onChange={(e) => onChange(e.target.value)}
          onKeyDown={mergedKeyDown}
          onScroll={(e) => syncScroll(e.currentTarget)}
          className={cn(
            "absolute inset-0 block h-full w-full resize-none bg-transparent text-transparent caret-foreground outline-none",
            "selection:bg-primary/30",
            EDITOR_LAYER_CLASS,
          )}
        />
      </div>
    </div>
  );
}
