"use client";

// The completion popup of the SPARQL editor. Focus never leaves the textarea: the popup is a
// listbox the textarea points into with `aria-activedescendant`. A popup that opened by itself
// has no active option, so Enter and Tab keep their editing meaning until an arrow key picks
// one. Ctrl+Space (or Alt+Down) opens it anywhere, with the first option active.
//
// The textarea keeps its native role, which HTML does not allow to be replaced by `combobox`;
// the number of completions is announced through a status region instead of `aria-expanded`.

import * as React from "react";
import { createPortal } from "react-dom";

import { cn } from "@/lib/utils";
import { useEngine } from "@/lib/engine-context";
import { findDatasetTerms } from "@/lib/dataset-terms";
import { loadTermCompletion } from "@/lib/text-wasm";
import {
  type CompletionContext,
  type CompletionItem,
  type DatasetTerm,
  completionContext,
  datasetPrefix,
  localCompletions,
  MAX_COMPLETIONS,
  opensWhileTyping,
  termCompletions,
} from "@/lib/sparql-completion";

interface Session {
  context: CompletionContext;
  /** The text and caret it was computed for; it is stale once either differs. */
  text: string;
  caret: number;
  /** Opened by the shortcut rather than by typing. */
  explicit: boolean;
  items: CompletionItem[];
  /** There were more than `items` shows. */
  cut: boolean;
  /** Index into `items`, or -1. */
  active: number;
  /** Why there are no dataset terms (yet). Shown only when `explicit`. */
  note: string | null;
}

interface CompletionOptions {
  value: string;
  onChange: (next: string) => void;
  textareaRef: React.RefObject<HTMLTextAreaElement | null>;
  /** The highlight layer, whose glyphs are laid out exactly like the textarea's. */
  mirrorRef: React.RefObject<HTMLElement | null>;
}

/** Where the character at `offset` of `root`'s text is drawn. */
function characterRect(root: HTMLElement, offset: number): DOMRect {
  const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
  let left = offset;
  for (let node = walker.nextNode(); node; node = walker.nextNode()) {
    const length = node.textContent?.length ?? 0;
    if (left < length) {
      const range = document.createRange();
      range.setStart(node, left);
      range.setEnd(node, left + 1);
      return range.getClientRects()[0] ?? range.getBoundingClientRect();
    }
    left -= length;
  }
  return root.getBoundingClientRect();
}

export function useSparqlCompletion({ value, onChange, textareaRef, mirrorRef }: CompletionOptions) {
  const { storeEpoch, storeSize, serializeStore } = useEngine();
  const listId = React.useId();
  const popupRef = React.useRef<HTMLDivElement>(null);
  const [session, setSession] = React.useState<Session | null>(null);
  // The same session for event handlers, which can run several times before a render.
  const sessionRef = React.useRef<Session | null>(null);
  const lookupRef = React.useRef(0);
  /** Start of the token Escape closed the popup on; typing on does not reopen it. */
  const dismissedRef = React.useRef<number | null>(null);
  const insertingRef = React.useRef(false);

  const show = React.useCallback((next: Session | null) => {
    sessionRef.current = next;
    setSession(next);
  }, []);

  const close = React.useCallback(() => {
    lookupRef.current += 1;
    show(null);
  }, [show]);

  const update = React.useCallback(
    (text: string, caret: number, shortcut: boolean) => {
      const lookup = ++lookupRef.current;
      const context = completionContext(text, caret);
      if (shortcut || context?.start !== dismissedRef.current) dismissedRef.current = null;
      const previous = sessionRef.current;
      const explicit =
        shortcut || (previous?.explicit === true && previous.context.start === context?.start);
      if (
        !context ||
        (!explicit && (dismissedRef.current !== null || !opensWhileTyping(context, text, caret)))
      ) {
        show(null);
        return;
      }

      const local = localCompletions(text, context);
      const prefix = datasetPrefix(text, context);
      // A bare word is usually a keyword being typed, so look it up only when asked to.
      const lookUp = prefix !== null && (explicit || context.kind !== "word");
      const next: Session = {
        context,
        text,
        caret,
        explicit,
        items: local.slice(0, MAX_COMPLETIONS),
        cut: local.length > MAX_COMPLETIONS,
        active: explicit ? 0 : -1,
        note: lookUp ? "Looking up dataset terms…" : null,
      };
      show(next);
      if (!lookUp) return;

      const settle = (terms: DatasetTerm[], note: string | null) => {
        const now = sessionRef.current;
        if (lookupRef.current !== lookup || !now) return;
        const items = [...local, ...termCompletions(text, context, terms)];
        const cut = Math.max(items.length, terms.length) > MAX_COMPLETIONS;
        show({ ...now, items: items.slice(0, MAX_COMPLETIONS), cut, note });
      };
      const source = { storeEpoch, storeSize, serializeStore };
      findDatasetTerms(source, prefix, MAX_COMPLETIONS + 1, loadTermCompletion).then(
        (terms) => settle(terms, null),
        (error: unknown) => settle([], error instanceof Error ? error.message : String(error)),
      );
    },
    [show, storeEpoch, storeSize, serializeStore],
  );

  const accept = React.useCallback(
    (item: CompletionItem) => {
      const textarea = textareaRef.current;
      const now = sessionRef.current;
      close();
      if (!textarea || !now || textarea.value !== now.text) return;
      const { start, end } = now.context;
      textarea.focus();
      textarea.setSelectionRange(start, end);
      // Unlike setting the value, this goes through the browser's undo history. It fires `input`.
      insertingRef.current = true;
      const inserted = document.execCommand("insertText", false, item.insert);
      insertingRef.current = false;
      if (inserted) return;
      onChange(now.text.slice(0, start) + item.insert + now.text.slice(end));
      const caret = start + item.insert.length;
      requestAnimationFrame(() => textarea.setSelectionRange(caret, caret));
    },
    [close, onChange, textareaRef],
  );

  const place = React.useCallback(() => {
    const popup = popupRef.current;
    const mirror = mirrorRef.current;
    const now = sessionRef.current;
    if (!popup || !mirror || !now) return;
    const at = characterRect(mirror, now.context.start);
    const editor = mirror.getBoundingClientRect();
    const below = at.bottom + 4;
    const top =
      below + popup.offsetHeight <= window.innerHeight
        ? below
        : Math.max(8, at.top - 4 - popup.offsetHeight);
    const left = Math.max(8, Math.min(at.left, window.innerWidth - popup.offsetWidth - 8));
    popup.style.top = `${top}px`;
    popup.style.left = `${left}px`;
    // The token can be scrolled out of the editor while the popup is open.
    const visible = at.bottom > editor.top && at.top < editor.bottom;
    popup.style.visibility = visible ? "visible" : "hidden";
  }, [mirrorRef]);

  // A parent may have replaced the text (an example query, a history entry) in the meantime.
  const open =
    session?.text === value && (session.items.length > 0 || session.explicit) ? session : null;
  const activeId = open?.items[open.active] ? `${listId}-${open.active}` : undefined;

  React.useLayoutEffect(() => {
    if (!open) return;
    place();
    if (activeId) document.getElementById(activeId)?.scrollIntoView({ block: "nearest" });
    window.addEventListener("resize", place);
    return () => window.removeEventListener("resize", place);
  }, [open, activeId, place]);

  /** Returns true when the key was for the popup and must not reach the editor's handlers. */
  const onKeyDown = (e: React.KeyboardEvent<HTMLTextAreaElement>): boolean => {
    if (e.nativeEvent.isComposing) return false;
    const { selectionStart, selectionEnd } = e.currentTarget;
    const shortcut =
      (e.key === " " && e.ctrlKey && !e.altKey && !e.metaKey) ||
      (e.key === "ArrowDown" && e.altKey && !e.ctrlKey && !e.metaKey);
    if (shortcut && selectionStart === selectionEnd) {
      e.preventDefault();
      update(e.currentTarget.value, selectionStart, true);
      return true;
    }
    if (!open) return false;
    if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      dismissedRef.current = open.context.start;
      close();
      return true;
    }
    if (e.ctrlKey || e.metaKey || e.altKey || e.shiftKey) {
      if (e.key === "Enter") close();
      return false;
    }
    const count = open.items.length;
    if ((e.key === "ArrowDown" || e.key === "ArrowUp") && count > 0) {
      e.preventDefault();
      const active =
        e.key === "ArrowDown"
          ? (open.active + 1) % count
          : (Math.max(open.active, 0) - 1 + count) % count;
      show({ ...open, active });
      return true;
    }
    const item = open.items[open.active];
    if ((e.key === "Enter" || e.key === "Tab") && item) {
      e.preventDefault();
      accept(item);
      return true;
    }
    return false;
  };

  const textareaProps = {
    "aria-autocomplete": "list",
    "aria-haspopup": "listbox",
    "aria-keyshortcuts": "Control+Space Alt+ArrowDown",
    "aria-controls": open ? listId : undefined,
    "aria-activedescendant": activeId,
    onBlur: close,
    onSelect: (e: React.SyntheticEvent<HTMLTextAreaElement>) => {
      const { selectionStart, selectionEnd } = e.currentTarget;
      const caret = sessionRef.current?.caret;
      if (caret !== undefined && (selectionStart !== caret || selectionEnd !== caret)) close();
    },
  } as const;

  /** Call after the editor's own `onChange`. */
  const onInput = (textarea: HTMLTextAreaElement) => {
    if (!insertingRef.current) update(textarea.value, textarea.selectionStart, false);
  };

  const popup = (
    <>
      <span role="status" className="sr-only">
        {open ? (open.note ?? `${open.items.length} completions${open.cut ? ", type more to see others" : ""}`) : ""}
      </span>
      {open &&
        createPortal(
          <div
            ref={popupRef}
            data-completion-popup
            // Keep the focus, and with it the popup, in the textarea.
            onMouseDown={(e) => e.preventDefault()}
            className="fixed z-50 w-max min-w-56 max-w-[min(36rem,calc(100vw-1rem))] overflow-hidden rounded-md border bg-popover text-xs text-popover-foreground shadow-md"
          >
            <ul id={listId} role="listbox" aria-label="Completions" className="max-h-56 overflow-auto p-1">
              {open.items.map((item, index) => (
                <li
                  key={item.insert}
                  id={`${listId}-${index}`}
                  role="option"
                  aria-selected={index === open.active}
                  data-completion={item.kind}
                  onClick={() => accept(item)}
                  className={cn(
                    "flex cursor-default items-baseline gap-3 rounded px-2 py-1 hover:bg-accent/40",
                    index === open.active && "bg-accent text-accent-foreground",
                  )}
                >
                  <span className="truncate font-mono">{item.insert}</span>
                  {item.detail && (
                    <span className="ml-auto max-w-64 truncate text-muted-foreground">
                      {item.detail}
                    </span>
                  )}
                </li>
              ))}
            </ul>
            <p className="border-t px-3 py-1 text-[11px] text-muted-foreground">
              {(open.explicit && (open.note ?? (open.items.length === 0 && "No completions here."))) ||
                `↑↓ choose · Enter or Tab insert · Esc close${open.cut ? " · type more to see others" : ""}`}
            </p>
          </div>,
          document.body,
        )}
    </>
  );

  return { textareaProps, onKeyDown, onInput, onScroll: place, popup };
}
