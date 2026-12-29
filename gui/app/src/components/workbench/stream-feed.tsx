"use client";

// The shell's side of a running stream (lib/stream-store.ts): the bridge that feeds it store
// updates and ends it with its workspace, and the status-bar indicator that shows it while the
// Streaming tab is closed.

import * as React from "react";
import { Radio, X } from "lucide-react";

import { useWorkbench } from "@/components/workbench/workbench-context";
import { useEngine } from "@/lib/engine-context";
import type { FeedInfo, StreamSession, StreamView } from "@/lib/rsp-session";
import { currentStream, endOtherStreams, subscribeStream } from "@/lib/stream-store";
import { useWorkspace } from "@/lib/workspace-context";

const NEVER = () => () => {};

/** The live stream session, or `null`. */
export function useStream(): StreamSession | null {
  return React.useSyncExternalStore(subscribeStream, currentStream, () => null);
}

/** The state of `session`, re-rendering as it changes. */
export function useStreamView(session: StreamSession | null): StreamView | null {
  return React.useSyncExternalStore(
    session?.subscribe ?? NEVER,
    () => session?.getView() ?? null,
    () => null,
  );
}

/** One line of feed accounting: what streamed, what is still waiting and what did not stream. */
export function feedSummary(feed: FeedInfo): string {
  const count = (n: number) => n.toLocaleString();
  const parts = [
    `tick ${count(feed.tick)}`,
    `${count(feed.pushed)} triple${feed.pushed === 1 ? "" : "s"} streamed`,
  ];
  if (feed.pending > 0) parts.push(`${count(feed.pending)} to go`);
  if (feed.queued > 0) parts.push(`${count(feed.queued)} update${feed.queued === 1 ? "" : "s"} waiting`);
  if (feed.rejected > 0) parts.push(`${count(feed.rejected)} rejected`);
  if (feed.unreadable > 0) parts.push(`${count(feed.unreadable)} unreadable`);
  if (feed.unsent > 0) parts.push(`${count(feed.unsent)} not streamed (feed stopped)`);
  if (feed.unsentUpdates > 0) {
    parts.push(
      `${count(feed.unsentUpdates)} update${feed.unsentUpdates === 1 ? "" : "s"} not compared (feed stopped)`,
    );
  }
  return parts.join(" · ");
}

/** Mounted once in the shell: hands store updates to the stream and ends it at the right time. */
export function StreamFeedBridge() {
  const { storeEpoch } = useEngine();
  const { workspace } = useWorkspace();
  const workspaceId = workspace?.id ?? null;

  React.useEffect(() => {
    // Order matters: switching workspace replaces the store content in the same render, and that
    // content must not stream into the previous workspace's query.
    endOtherStreams(workspaceId);
    currentStream()?.storeChanged(storeEpoch);
  }, [workspaceId, storeEpoch]);

  React.useEffect(() => {
    // A page kept in the back/forward cache may be shown again, so its stream has to survive.
    const onPageHide = (event: PageTransitionEvent) => {
      if (!event.persisted) endOtherStreams(null);
    };
    window.addEventListener("pagehide", onPageHide);
    return () => window.removeEventListener("pagehide", onPageHide);
  }, []);

  return null;
}

/** The status-bar chip of a running workspace feed: opens the Streaming tab, or stops the feed. */
export function StreamIndicator() {
  const session = useStream();
  const view = useStreamView(session);
  const workbench = useWorkbench();
  if (!session || !view?.feedOn) return null;
  return (
    <span className="flex min-w-0 items-center gap-1" data-status-stream>
      <button
        type="button"
        onClick={() => workbench?.openTool("streaming")}
        title={`Streaming workspace updates into: ${view.applied.sparql}`}
        className="flex min-w-0 items-center gap-1.5 hover:text-foreground"
      >
        <Radio className="size-3 shrink-0 text-primary" aria-hidden />
        <span className="sr-only">Open the Streaming tool, </span>
        <span className="truncate">
          stream: {feedSummary(view.feed)} · {view.windows.length.toLocaleString()} window
          {view.windows.length === 1 ? "" : "s"}
        </span>
      </button>
      <button
        type="button"
        onClick={(event) => {
          // This button is about to go: keep the keyboard focus where the user is.
          event.currentTarget.closest("footer")?.focus();
          session.stopFeed();
        }}
        aria-label="Stop the workspace stream"
        title="Stop the workspace stream"
        className="shrink-0 rounded p-0.5 hover:bg-accent hover:text-foreground"
      >
        <X className="size-3" aria-hidden />
      </button>
    </span>
  );
}
