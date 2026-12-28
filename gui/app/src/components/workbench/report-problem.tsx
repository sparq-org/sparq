"use client";

// "Report a problem" (#4137): the title-bar button, its Cmd-K command, and the dialog.
//
// The dialog shows the exact text that would be shared, in editable boxes: the link and the
// clipboard are built from those boxes and nothing else. The app itself sends nothing. The user
// copies the text, or opens a prefilled GitHub form in their own browser and submits it there.

import * as React from "react";
import { Dialog as DialogPrimitive } from "radix-ui";
import { Bug, ExternalLink, X } from "lucide-react";

import { Button } from "@/components/ui/button";
import { useRegisterPaletteCommands } from "@/components/workbench/command-palette";
import { recentAppErrors, watchUnhandledErrors } from "@/lib/app-errors";
import { useEngine } from "@/lib/engine-context";
import type { PaletteCommand } from "@/lib/palette-commands";
import {
  diagnosticText,
  issueUrl,
  maxUrlLength,
  SECURITY_POLICY_URL,
  type ReportKind,
} from "@/lib/problem-report";
import { isTauriRuntime, nativeOpenProjectPage } from "@/lib/tauri-ipc";
import { useWorkspace } from "@/lib/workspace-context";

const FIELD_CLASS =
  "w-full resize-y rounded-md border bg-background p-2 font-mono text-xs outline-none focus-visible:ring-2 focus-visible:ring-ring";

export function ReportProblem({ activeTool }: { activeTool: string }) {
  const [open, setOpen] = React.useState(false);

  // Mounted with the shell, so errors from before the dialog opens are there to report.
  React.useEffect(() => watchUnhandledErrors(window), []);

  // The dialog's own Escape handling starts a moment after it opens. Until then the closing
  // command palette would take the key.
  React.useLayoutEffect(() => {
    if (!open) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape" && !e.isComposing) setOpen(false);
    };
    document.addEventListener("keydown", onKeyDown, true);
    return () => document.removeEventListener("keydown", onKeyDown, true);
  }, [open]);

  const commands = React.useMemo<PaletteCommand[]>(
    () => [
      {
        id: "action.report-problem",
        group: "Actions",
        title: "Report a problem…",
        blurb: "Review the diagnostics, then copy them or open a GitHub issue form.",
        keywords: ["report", "problem", "bug", "issue", "feature", "feedback", "diagnostics", "logs"],
        icon: Bug,
        run: () => setOpen(true),
      },
    ],
    [],
  );
  useRegisterPaletteCommands("report-problem", commands);

  return (
    <DialogPrimitive.Root open={open} onOpenChange={setOpen}>
      <DialogPrimitive.Trigger
        className="flex items-center gap-1 rounded px-1.5 py-0.5 text-[11px] text-muted-foreground outline-none hover:bg-accent/50 hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring"
        data-report-trigger
      >
        <Bug className="size-3" aria-hidden />
        Report a problem
      </DialogPrimitive.Trigger>
      <DialogPrimitive.Portal>
        <DialogPrimitive.Overlay className="fixed inset-0 z-50 bg-black/40 backdrop-blur-sm" />
        <DialogPrimitive.Content
          className="fixed left-1/2 top-1/2 z-50 flex max-h-[90vh] w-[min(42rem,calc(100vw-2rem))] -translate-x-1/2 -translate-y-1/2 flex-col gap-3 overflow-y-auto rounded-xl bg-card p-4 text-sm text-card-foreground shadow-2xl ring-1 ring-foreground/10"
          data-report-dialog
        >
          {/* Mounted per opening, so every report starts from the state at that moment. */}
          <ReportForm activeTool={activeTool} />
          <DialogPrimitive.Close
            aria-label="Close"
            className="absolute right-3 top-3 rounded p-1 text-muted-foreground outline-none hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring"
          >
            <X className="size-4" aria-hidden />
          </DialogPrimitive.Close>
        </DialogPrimitive.Content>
      </DialogPrimitive.Portal>
    </DialogPrimitive.Root>
  );
}

function ReportForm({ activeTool }: { activeTool: string }) {
  const { status, storeSize, inferenceMode } = useEngine();
  const { workspace } = useWorkspace();
  const desktop = isTauriRuntime();

  const [kind, setKind] = React.useState<ReportKind>("bug");
  const [diagnostics, setDiagnostics] = React.useState(() =>
    diagnosticText({
      version: process.env.NEXT_PUBLIC_APP_VERSION ?? "unknown",
      desktop,
      platform: navigator.platform || "unknown",
      userAgent: navigator.userAgent,
      activeTool,
      engine: status,
      storeQuads: storeSize,
      inferenceMode,
      errors: recentAppErrors(),
    }),
  );
  // The query is a separate field, so unticking the box removes all of it. The workspace learns
  // of an edit in the query editor with a short delay, so read it live until it is edited here.
  const [includeQuery, setIncludeQuery] = React.useState(false);
  const [editedQuery, setEditedQuery] = React.useState<string | null>(null);
  const query = editedQuery ?? `Current query:\n${workspace?.editor.query ?? ""}`;
  const [notice, setNotice] = React.useState("");

  const text = includeQuery ? `${diagnostics}\n\n${query}` : diagnostics;
  const { url, truncated } = issueUrl(kind, text, maxUrlLength(desktop, navigator.userAgent));

  const copy = (value: string, what: string) => {
    // Not every system webview grants clipboard access (and the API is absent without it).
    Promise.resolve()
      .then(() => navigator.clipboard.writeText(value))
      .then(
        () => setNotice(`Copied the ${what}.`),
        () => setNotice(`Could not reach the clipboard. Select the ${what} and copy it.`),
      );
  };

  // In the desktop webview a new-tab link goes nowhere, so the shell hands it to the browser.
  const openOnDesktop = (e: React.MouseEvent<HTMLAnchorElement>) => {
    if (!desktop) return;
    e.preventDefault();
    nativeOpenProjectPage(e.currentTarget.href).then(
      () => setNotice("Asked your browser to open the page. If nothing opened, use the link below."),
      () => setNotice("Could not start a browser from the app. Use the link below."),
    );
  };

  return (
    <>
      <DialogPrimitive.Title className="pr-8 text-base font-semibold">
        Report a problem
      </DialogPrimitive.Title>
      <DialogPrimitive.Description className="text-xs text-muted-foreground">
        This is exactly what would be shared; read it first and edit it as you like. By default it
        leaves out your query, workspace name and endpoints, and cuts error messages down to common
        words and positions. A common word from your data can remain. The app sends nothing
        itself. Opening the form passes this text to github.com, and a submitted issue is public.
      </DialogPrimitive.Description>

      <fieldset className="flex items-center gap-4 text-xs">
        <legend className="sr-only">Kind of report</legend>
        {(
          [
            ["bug", "Something is wrong"],
            ["feature", "Suggest a feature"],
          ] as const
        ).map(([value, label]) => (
          <label key={value} className="flex items-center gap-1.5">
            <input
              type="radio"
              name="report-kind"
              checked={kind === value}
              onChange={() => setKind(value)}
            />
            {label}
          </label>
        ))}
      </fieldset>

      <textarea
        aria-label="Text to share"
        value={diagnostics}
        onChange={(e) => setDiagnostics(e.target.value)}
        rows={11}
        spellCheck={false}
        className={FIELD_CLASS}
        data-report-text
      />

      <label className="flex items-start gap-1.5 text-xs">
        <input
          type="checkbox"
          checked={includeQuery}
          onChange={(e) => setIncludeQuery(e.target.checked)}
          data-report-include-query
        />
        Also share the current query. It can contain private data, so check it first.
      </label>
      {includeQuery && (
        <textarea
          aria-label="Query to share"
          value={query}
          onChange={(e) => setEditedQuery(e.target.value)}
          rows={6}
          spellCheck={false}
          className={FIELD_CLASS}
          data-report-query
        />
      )}

      {truncated && (
        <p className="text-xs text-[var(--warning)]" data-report-truncated>
          This text is too long for a link, so the form will contain only the first part. Copy the
          text as well and paste it into the form.
        </p>
      )}

      <div className="flex flex-wrap items-center gap-2">
        <Button asChild size="sm">
          <a
            href={url}
            target="_blank"
            rel="noreferrer noopener"
            onClick={openOnDesktop}
            data-report-open
          >
            Open the GitHub form <ExternalLink className="size-3" aria-hidden />
          </a>
        </Button>
        <Button variant="outline" size="sm" onClick={() => copy(text, "text")} data-report-copy>
          Copy text
        </Button>
        {desktop && (
          <Button variant="outline" size="sm" onClick={() => copy(url, "link")}>
            Copy link
          </Button>
        )}
      </div>
      <p role="status" className="min-h-4 text-xs text-muted-foreground" data-report-notice>
        {notice}
      </p>
      {desktop && (
        <input
          aria-label="Link to the GitHub form"
          readOnly
          value={url}
          onFocus={(e) => e.currentTarget.select()}
          className={FIELD_CLASS}
          data-report-link
        />
      )}

      <p className="border-t pt-3 text-xs text-muted-foreground">
        Found a security vulnerability? Do not report it here. Follow the private route in{" "}
        <a
          href={SECURITY_POLICY_URL}
          target="_blank"
          rel="noreferrer noopener"
          onClick={openOnDesktop}
          className="text-primary underline underline-offset-2"
          data-report-security
        >
          SECURITY.md
        </a>
        {desktop && ` (${SECURITY_POLICY_URL})`}.
      </p>
    </>
  );
}
