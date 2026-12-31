"use client";

// The Import drawer's Pod tab: open a Solid pod by its owner's WebID or its address, sign in if it
// is not public, and import documents and folders of it. Loaded when the tab is first shown.
// (research/gui-design.md §2b)

import * as React from "react";
import { ArrowUp, FileText, Folder, Loader2, Upload } from "lucide-react";

import { IngestMeter } from "@/components/workbench/ingest-meter";
import { Button } from "@/components/ui/button";
import { useEngine } from "@/lib/engine-context";
import { open, openFolder, signInAt, signOut } from "@/lib/solid/actions";
import { importFromPod, type PodImportReport } from "@/lib/solid/import";
import { nameOf, parentOf, type Opened, type PodFolder } from "@/lib/solid/pod";
import { podState, setPodState, subscribePod, type PodState } from "@/lib/solid/session";
import { cn } from "@/lib/utils";
import { useWorkspace } from "@/lib/workspace-context";

const FIELD =
  "w-full min-w-0 rounded-md border bg-background px-3 py-1.5 text-sm outline-none focus-visible:ring-2 focus-visible:ring-ring/50";
const LINK = "font-medium text-foreground underline underline-offset-2 hover:text-primary";

export function PodPane() {
  const { trackIngest, refreshDiskUsage } = useEngine();
  const { workspace, importQuads } = useWorkspace();
  const pod = React.useSyncExternalStore(subscribePod, podState, podState);
  const { opened, pending, error } = pod;
  const folder = opened?.kind === "folder" ? opened.folder : null;

  // A choice belongs to the folder that it was made in.
  const [choice, setChoice] = React.useState<{ in: PodFolder; urls: string[] } | null>(null);
  const available = folder?.entries.flatMap(({ url, rdf }) => (rdf ? [url] : [])) ?? [];
  const chosen = choice && choice.in === folder ? choice.urls : available.length === 1 ? available : [];

  const [report, setReport] = React.useState<PodImportReport | null>(null);
  const [importing, setImporting] = React.useState<AbortController | null>(null);

  const onImport = async () => {
    if (!folder) return;
    // The folder itself, not each part of it, so that a re-fetch finds what is new there.
    const everything = available.length > 1 && chosen.length === available.length;
    const stop = new AbortController();
    setImporting(stop);
    setReport(null);
    try {
      const selection = everything ? [folder.url] : chosen;
      const host = { trackIngest, importQuads, workspaceId: workspace?.id ?? null };
      setReport(await importFromPod(selection, host, stop.signal));
      refreshDiskUsage();
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      setReport({ complete: false, message });
    } finally {
      setImporting(null);
    }
  };

  return (
    <>
      <div className="flex-1 space-y-4 overflow-y-auto p-4 text-xs" data-pod-pane>
        <form
          className="flex items-center gap-2"
          onSubmit={(event) => {
            event.preventDefault();
            setReport(null);
            void open(pod.address);
          }}
        >
          <input
            aria-label="WebID or address of a pod"
            placeholder="WebID or address of a pod"
            inputMode="url"
            autoCapitalize="none"
            spellCheck={false}
            value={pod.address}
            onChange={(event) => setPodState({ address: event.target.value })}
            className={FIELD}
          />
          <Button type="submit" size="sm" variant="outline" disabled={!pod.address.trim()}>
            Open
          </Button>
        </form>

        <Account pod={pod} />

        {error && (
          <p role="alert" className="text-destructive [overflow-wrap:anywhere]">
            {error}
          </p>
        )}
        {pending?.kind === "open" && (
          <p role="status" className="flex items-center gap-2 text-muted-foreground">
            <Loader2 className="size-3.5 animate-spin" /> Opening…
          </p>
        )}

        {opened?.kind === "locked" && opened.from && (
          <button className={LINK} onClick={() => void openFolder(opened.from!)}>
            Back to {nameOf(opened.from)}
          </button>
        )}
        {opened?.profile && opened.profile.pods.length > 1 && (
          <p className="flex flex-wrap gap-x-3 gap-y-1">
            {opened.profile.pods.map((url) => (
              <button key={url} className={LINK} onClick={() => void openFolder(url)}>
                {new URL(url).host + new URL(url).pathname}
              </button>
            ))}
          </p>
        )}
        {folder && (
          <Contents
            folder={folder}
            chosen={chosen}
            onChoose={(urls) => setChoice({ in: folder, urls })}
          />
        )}
      </div>

      <div className="space-y-3 border-t p-4">
        <p className="text-xs text-muted-foreground">
          Each document becomes a graph named by its address:{" "}
          <code className="whitespace-nowrap">{"GRAPH ?g { … }"}</code>
        </p>
        {report && (
          <p
            role="status"
            data-import-feedback={report.complete ? "ok" : "error"}
            className={cn(
              "rounded-md border px-3 py-2 text-xs [overflow-wrap:anywhere]",
              report.complete
                ? "border-[var(--success)]/40 text-[var(--success)]"
                : "border-destructive/40 text-destructive",
            )}
          >
            {report.message}
          </p>
        )}
        <IngestMeter className="min-w-0 text-xs" />
        {importing ? (
          <Button
            className="w-full"
            variant="outline"
            onClick={() => importing.abort(new Error("Stopped. Nothing was imported."))}
          >
            Stop
          </Button>
        ) : (
          <Button className="w-full" disabled={chosen.length === 0} onClick={() => void onImport()}>
            <Upload className="size-4" /> Import
            {chosen.length > 0 && ` ${chosen.length} item${chosen.length === 1 ? "" : "s"}`}
          </Button>
        )}
      </div>
    </>
  );
}

/** Who is signed in, or how to do that. */
function Account({ pod }: { pod: PodState }) {
  const { session, opened, pending, page } = pod;
  const [asked, setAsked] = React.useState(false);
  const known = opened?.kind === "folder" ? [] : (opened?.providers ?? []);
  const providers = known.length > 0 ? known : (opened?.profile?.providers ?? []);
  // What the user typed, or the first provider that the pod or the profile names.
  const [typed, setTyped] = React.useState<{ over: Opened | null; text: string } | null>(null);
  const provider = typed && typed.over === opened ? typed.text : (providers[0] ?? "");
  const why = opened && explain(opened, session !== null);

  if (pending?.kind === "sign-in") {
    return (
      <div role="status" className="flex items-center gap-3">
        <span className="flex-1">
          {page ? (
            <a href={page} target="_blank" rel="noreferrer" className={LINK}>
              Open the sign-in page
            </a>
          ) : (
            "Sign in on your provider's page."
          )}
        </span>
        <Button size="sm" variant="outline" onClick={pending.cancel}>
          Cancel
        </Button>
      </div>
    );
  }
  if (session) {
    return (
      <>
        <p className="flex items-center gap-3 text-muted-foreground">
          <span className="min-w-0 flex-1 truncate" title={session.webId} data-signed-in={session.webId}>
            Signed in as {session.webId.replace(/^https?:\/\//, "")}
          </span>
          <button className={LINK} onClick={() => void signOut()}>
            Sign out
          </button>
        </p>
        {why && <p role="status">{why}</p>}
      </>
    );
  }
  if (!asked && !why) {
    return (
      <p className="text-muted-foreground">
        Public documents only.{" "}
        <button className={LINK} onClick={() => setAsked(true)}>
          Sign in
        </button>
      </p>
    );
  }
  return (
    <form
      className="space-y-2"
      onSubmit={(event) => {
        event.preventDefault();
        void signInAt(provider);
      }}
    >
      {why && <p role="status">{why}</p>}
      <div className="flex items-center gap-2">
        <input
          aria-label="Identity provider"
          placeholder="Identity provider"
          inputMode="url"
          autoCapitalize="none"
          spellCheck={false}
          list="pod-providers"
          value={provider}
          onChange={(event) => setTyped({ over: opened, text: event.target.value })}
          className={FIELD}
        />
        <datalist id="pod-providers">
          {providers.map((url) => (
            <option key={url} value={url} />
          ))}
        </datalist>
        <Button type="submit" size="sm" variant="outline" disabled={!provider.trim()}>
          Sign in
        </Button>
      </div>
    </form>
  );
}

/** Why there is no folder to see. */
function explain(opened: Opened, signedIn: boolean): string | null {
  if (opened.kind === "folder") return null;
  if (opened.kind === "provider") return "Sign in to open your pod.";
  if (opened.profile?.pods.length === 0) {
    return signedIn
      ? "This WebID names no pod. Enter the address of the pod."
      : "This WebID names no pod. Sign in, or enter the address of the pod.";
  }
  return signedIn ? "You may not read this." : "This is private. Sign in to open it.";
}

/** A folder's documents and folders, to choose from. */
function Contents({
  folder,
  chosen,
  onChoose,
}: {
  folder: PodFolder;
  chosen: string[];
  onChoose: (urls: string[]) => void;
}) {
  const parent = parentOf(folder.url);
  const available = folder.entries.flatMap(({ url, rdf }) => (rdf ? [url] : []));
  const all = available.length > 0 && chosen.length === available.length;
  return (
    <section aria-label={`Folder ${nameOf(folder.url)}`} data-pod-folder={folder.url}>
      <div className="flex items-center gap-2 border-b pb-1.5 font-medium">
        <input
          type="checkbox"
          aria-label="Choose everything here"
          className="size-3.5 accent-[var(--primary)]"
          checked={all}
          disabled={available.length === 0}
          ref={(box) => {
            if (box) box.indeterminate = !all && chosen.length > 0;
          }}
          onChange={() => onChoose(all ? [] : available)}
        />
        <span className="min-w-0 flex-1 truncate" title={folder.url}>
          {nameOf(folder.url)}
        </span>
        {parent && (
          <button
            aria-label="Up to the folder above"
            title={parent}
            className="text-muted-foreground hover:text-foreground"
            onClick={() => void openFolder(parent)}
          >
            <ArrowUp className="size-3.5" />
          </button>
        )}
      </div>
      {folder.entries.length === 0 && <p className="py-2 text-muted-foreground">Nothing here.</p>}
      <ul>
        {folder.entries.map(({ url, folder, rdf }) => {
          const name = nameOf(url);
          const Icon = folder ? Folder : FileText;
          return (
            <li
              key={url}
              data-pod-entry={url}
              className={cn("flex items-center gap-2 py-1", !rdf && "text-muted-foreground")}
            >
              <input
                type="checkbox"
                aria-label={`Choose ${name}`}
                className="size-3.5 accent-[var(--primary)]"
                disabled={!rdf}
                checked={chosen.includes(url)}
                onChange={() =>
                  onChoose(chosen.includes(url) ? chosen.filter((other) => other !== url) : [...chosen, url])
                }
              />
              <Icon className="size-3.5 shrink-0 text-muted-foreground" aria-hidden />
              {folder ? (
                <button className={cn(LINK, "min-w-0 truncate")} onClick={() => void openFolder(url)}>
                  {name}
                </button>
              ) : (
                <span className="min-w-0 truncate" title={rdf ? url : "Not RDF"}>
                  {name}
                </span>
              )}
            </li>
          );
        })}
      </ul>
    </section>
  );
}
