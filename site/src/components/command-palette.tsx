"use client";

// [OPUS-4.8] sq-vw3ax.1 — the Cmd-K command palette.
//
// WHY IT IS LOAD-BEARING (research/website-redesign.md §2, §7). The redesign collapses a
// tripled navigation (full-tree sidebar + top-tab bar + 14-card landing grid) into one slim
// top bar. That is only safe once there is a fast path to every surface that loses a visible
// nav entry — a fuzzy command palette that jumps to any surface by name in 0 clicks. So this
// ships FIRST (this bead), BEFORE the sidebar is removed (sq-vw3ax.7).
//
// SINGLE SOURCE. Everything it indexes derives from the one canonical IA source
// `@/data/surfaces` — the 5 capability THEMES (`GROUPS`) and the flagship showcases
// (`FLAGSHIPS`) — plus the fixed top-level pages and a small set of actions. Re-grouping in
// surfaces.ts restructures this palette in one edit, exactly like the Home theme grid.
//
// POST-COLLAPSE (sq-vw3ax.7). With the sidebar removed, this palette is the 0-click fast path
// to every surface, so it routes to each surface's POST-redesign home (surfaceHref): the 5
// retained deep pages keep /surface/<slug>, every other surface jumps to /capabilities#<theme>.
//
// MOUNTED ONCE. It is a global overlay mounted once in the
// AppShell so the ⌘K / Ctrl-K binding is global.
//
// LOADED LATE. This file is on every page, so it holds only the shortcut, the trigger and the open
// state. The dialog itself is in command-palette-dialog.tsx.

import * as React from "react";
import { Search } from "lucide-react";

import { cn } from "@/lib/utils";
import { useWhenIdle } from "@/lib/use-when-idle";

const loadDialog = () => import("@/components/command-palette-dialog");

// A tiny context so a header trigger button (or anything else in the shell) can open the
// palette without prop-drilling — the palette owns the state, exposes setOpen via context.
const CommandPaletteContext = React.createContext<{
  open: boolean;
  setOpen: (open: boolean) => void;
} | null>(null);

/** Open / toggle the global command palette from anywhere inside <CommandPalette>. */
export function useCommandPalette() {
  const ctx = React.useContext(CommandPaletteContext);
  if (!ctx) {
    throw new Error("useCommandPalette must be used within <CommandPalette>");
  }
  return ctx;
}

export function CommandPalette({ children }: { children: React.ReactNode }) {
  const [open, setOpenState] = React.useState(false);

  // [FABLE-5] sq-ymr2e.9 — ESC must RESTORE focus to the INVOKER (WAI-ARIA dialog focus
  // contract; asserted by e2e/a11y-keyboard.spec.ts). The palette has no Radix
  // <Dialog.Trigger> (it opens from a global ⌘K/Ctrl-K listener or the header button), and
  // without one the close left focus on <body> — invisible to a keyboard/AT user. So every
  // open path records document.activeElement and onCloseAutoFocus returns focus there.
  const invokerRef = React.useRef<HTMLElement | null>(null);
  const setOpen = React.useCallback((next: boolean | ((v: boolean) => boolean)) => {
    setOpenState((v) => {
      const n = typeof next === "function" ? next(v) : next;
      if (n && !v) {
        // Capturing inside the updater keeps the ⌘K toggle race-free; it is idempotent, so a
        // StrictMode double-invoke is harmless.
        invokerRef.current =
          document.activeElement instanceof HTMLElement ? document.activeElement : null;
      }
      return n;
    });
  }, []);

  const ctx = React.useMemo(() => ({ open, setOpen }), [open, setOpen]);

  // Global ⌘K (macOS) / Ctrl-K (Windows/Linux) toggles the palette. We also let the platform
  // browser-search shortcut stay free: only K with the platform modifier is intercepted.
  React.useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key.toLowerCase() === "k" && (e.metaKey || e.ctrlKey)) {
        e.preventDefault();
        setOpen((v) => !v);
      }
    };
    document.addEventListener("keydown", onKeyDown);
    return () => document.removeEventListener("keydown", onKeyDown);
  }, [setOpen]);

  const dialog = useWhenIdle(
    loadDialog,
    open,
    React.useCallback(() => setOpen(false), [setOpen]),
  );

  return (
    <CommandPaletteContext.Provider value={ctx}>
      {children}
      {dialog && (
        <dialog.CommandPaletteDialog open={open} setOpen={setOpen} invokerRef={invokerRef} />
      )}
    </CommandPaletteContext.Provider>
  );
}

/**
 * The header trigger — a slim "search" affordance showing the ⌘K hint, plus an icon-only
 * variant for the mobile bar. Clicking it opens the same palette the keyboard shortcut does.
 */
export function CommandPaletteTrigger({ className }: { className?: string }) {
  const { open, setOpen } = useCommandPalette();
  return (
    <button
      type="button"
      onClick={() => setOpen(true)}
      aria-haspopup="dialog"
      aria-expanded={open}
      aria-keyshortcuts="Meta+K Control+K"
      className={cn(
        "inline-flex h-9 items-center gap-2 rounded-md border bg-background px-3 text-sm text-muted-foreground transition-colors hover:bg-muted hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring/50",
        className,
      )}
    >
      <Search className="size-4" aria-hidden />
      <span className="sr-only sm:not-sr-only">Search…</span>
      <kbd className="ml-1 hidden rounded border px-1.5 py-0.5 text-[10px] font-medium sm:inline-block">
        ⌘K
      </kbd>
    </button>
  );
}
