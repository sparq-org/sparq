"use client";

// (#2701, #2703) Background reads for the Overview and Browse tools: run the tool's own bounded
// SELECTs over the store the Query tool queries, without blocking the tab for one long stretch,
// and never show an answer that belongs to an earlier store or an earlier question.

import * as React from "react";
import type { SparqlBinding } from "@sparq/client";

import { useEngine } from "@/lib/engine-context";

/**
 * Above this many quads a tool asks before it reads the store. Each query runs on the tab's
 * main thread and cannot be interrupted, so a very large store can pause the interface.
 */
export const AUTO_READ_MAX_QUADS = 250_000;

/** Reads the store as it was when the reader was made; a new store gives a new reader. */
export interface StoreReader {
  epoch: number;
  /** Rows of a SELECT the caller has bounded. Rejects when the query fails or `signal` aborts. */
  select: (query: string, signal: AbortSignal) => Promise<SparqlBinding[]>;
}

export interface StoreReaderState {
  /** Null while there is nothing to read from yet, or until a large store is approved. */
  reader: StoreReader | null;
  /** Set when the store is large and the person has not said to go ahead. */
  largeStore: { size: number; approve: () => void } | null;
}

/** Lets the browser paint and handle input before the next query. */
const nextTurn = () => new Promise<void>((resolve) => setTimeout(resolve, 0));

export function useStoreReader(): StoreReaderState {
  const { run, status, storeEpoch, storeSize, inferenceMode, inferenceStatus } = useEngine();
  const [approved, setApproved] = React.useState(false);
  const approve = React.useCallback(() => setApproved(true), []);

  // With inference on, queries read the derived closure, so wait for that closure.
  const ready =
    status.kind === "ready" && (inferenceMode === "off" || inferenceStatus.kind !== "loading");
  const isLarge = storeSize > AUTO_READ_MAX_QUADS && !approved;

  const reader = React.useMemo<StoreReader | null>(() => {
    if (!ready || isLarge) return null;
    return {
      epoch: storeEpoch,
      select: async (query, signal) => {
        await nextTurn();
        signal.throwIfAborted();
        const { outcome } = await run(query, { quiet: true, signal });
        signal.throwIfAborted();
        if (outcome.kind === "select") return outcome.results.results.bindings;
        throw new Error(outcome.kind === "error" ? outcome.message : "The query was stopped.");
      },
    };
    // `inferenceStatus` changes identity when the closure is rebuilt (new rules, same store).
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [run, ready, isLarge, storeEpoch, inferenceStatus]);

  return { reader, largeStore: ready && isLarge ? { size: storeSize, approve } : null };
}

/** The store work behind one view. A new function means a new question. */
export type StoreTask<T> = (signal: AbortSignal) => Promise<T>;

export interface TaskState<T> {
  /** The last answer. While `pending`, it is the previous one: show it as out of date. */
  data: T | null;
  pending: boolean;
  error: string | null;
}

/**
 * Runs `task` when it changes and `active` is true. A newer task aborts the older one and its
 * late answer is dropped. A finished task is not run again when the tab is hidden and shown.
 */
export function useStoreTask<T>(task: StoreTask<T> | null, active: boolean): TaskState<T> {
  const [settled, setSettled] = React.useState<{
    task: StoreTask<T>;
    data: T | null;
    error: string | null;
  } | null>(null);

  const isSettled = task !== null && settled?.task === task;
  React.useEffect(() => {
    if (task === null || !active || isSettled) return;
    const controller = new AbortController();
    task(controller.signal).then(
      (data) => {
        if (!controller.signal.aborted) setSettled({ task, data, error: null });
      },
      (cause: unknown) => {
        if (controller.signal.aborted) return;
        setSettled({ task, data: null, error: cause instanceof Error ? cause.message : String(cause) });
      },
    );
    return () => controller.abort();
  }, [task, active, isSettled]);

  return {
    data: settled?.data ?? null,
    // Without a task (the store is being replaced) an earlier answer is out of date too.
    pending: task === null ? settled !== null : !isSettled,
    error: isSettled ? (settled?.error ?? null) : null,
  };
}

/** Whether the element is on screen: false while its tool tab is in the background. */
export function useOnScreen(ref: React.RefObject<HTMLElement | null>): boolean {
  const [onScreen, setOnScreen] = React.useState(false);
  React.useEffect(() => {
    if (!ref.current) return;
    const observer = new IntersectionObserver((entries) => {
      setOnScreen(entries[entries.length - 1].isIntersecting);
    });
    observer.observe(ref.current);
    return () => observer.disconnect();
  }, [ref]);
  return onScreen;
}
