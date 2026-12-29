"use client";

// The Streaming tool's panel: register a continuous RSP-QL query (window spec, max_delay, R2S
// operator), stream the live workspace into it, inject events by hand, read the closed windows.
//
// The panel only renders. The query, the workspace feed and the results belong to the workspace's
// StreamSession (lib/rsp-session.ts), which outlives this component: with the feed on, closing the
// tab leaves the stream running and the status bar shows it. The sparq-rsp-wasm bundle is loaded
// on demand and degrades honestly to "unavailable" when this build lacks it. Every window result
// is real engine output — never a canned replay.

import * as React from "react";
import { Radio, Info, RefreshCw } from "lucide-react";

import { Badge } from "@/components/ui/badge";
import { useEngine } from "@/lib/engine-context";
import { FEED_BUSY_MESSAGE, INITIAL_VIEW, StreamSession, type RspConfig } from "@/lib/rsp-session";
import { loadRspModule } from "@/lib/rsp-wasm";
import { acquireStream } from "@/lib/stream-store";
import { useWorkspace } from "@/lib/workspace-context";
import { yieldToBrowser } from "@/lib/yield";
import { feedSummary, useStream, useStreamView } from "@/components/workbench/stream-feed";
import { toolById, TIER_META } from "@/data/tools";
// [FABLE-5] sq-qgkwy.2 — the override lives in the sibling `.meta.ts` (eagerly bundled for the
// rail/tab honesty read path) so THIS panel module can stay behind a lazy dynamic import().
// Imported (the panel reads its own effective tier below) and re-exported for compat.
import { STREAMING_TOOL_OVERRIDE } from "@/components/workbench/streaming-tool.meta";
export { STREAMING_TOOL_OVERRIDE };

/** The text-field form of a query configuration. */
function configForm(config: RspConfig) {
  return {
    sparql: config.sparql,
    range: String(config.range),
    step: String(config.step),
    maxDelay: String(config.maxDelay),
    r2s: config.r2s,
  };
}

export function StreamingTool() {
  const { storeEpoch, snapshotStore } = useEngine();
  const { workspace } = useWorkspace();
  const workspaceId = workspace?.id ?? null;

  // Hold the workspace's session while this panel is mounted; see StreamSession.attach.
  React.useEffect(() => {
    if (workspaceId === null) return;
    return acquireStream(
      workspaceId,
      () =>
        new StreamSession(workspaceId, {
          loadEngine: loadRspModule,
          readSnapshot: snapshotStore,
          yieldToBrowser,
        }),
    ).attach();
  }, [workspaceId, snapshotStore]);

  const session = useStream();
  const view = useStreamView(session) ?? INITIAL_VIEW;
  const { status, applied, windows, lateDropped, feedOn, feed } = view;
  const feedBusy = feed.pending > 0 || feed.queued > 0;

  // The editable form. It starts from (and follows) the query that is actually registered, so a
  // re-opened tab shows the running query rather than the defaults.
  const [form, setForm] = React.useState(() => configForm(applied));
  const [formSource, setFormSource] = React.useState(applied);
  if (formSource !== applied) {
    setFormSource(applied);
    setForm(configForm(applied));
  }
  const [formError, setFormError] = React.useState("");
  const actionError = formError || view.actionError;

  // Push form state (pre-filled defaults for the demo).
  const [pushS, setPushS] = React.useState("<http://ex/s1>");
  const [pushP, setPushP] = React.useState("<http://ex/reading>");
  const [pushO, setPushO] = React.useState("10");
  const [pushTs, setPushTs] = React.useState("0");

  const tool = toolById("streaming");
  const effectiveTier = STREAMING_TOOL_OVERRIDE?.tier ?? tool?.tier ?? "live-new-wasm";
  const tier = TIER_META[effectiveTier];

  /** Apply the config form: parse + validate the numeric fields, then re-register. */
  function handleApply() {
    const range = Number(form.range);
    const step = Number(form.step);
    const maxDelay = Number(form.maxDelay);
    for (const [label, v] of [
      ["range", range],
      ["step", step],
      ["max delay", maxDelay],
    ] as const) {
      if (!Number.isInteger(v) || v < 0) {
        setFormError(`${label} must be a non-negative whole number`);
        return;
      }
    }
    // Zero range/step is rejected by the engine too, but say it plainly here.
    if (range === 0 || step === 0) {
      setFormError("range and step must be greater than zero");
      return;
    }
    setFormError("");
    session?.register({ sparql: form.sparql, range, step, maxDelay, r2s: form.r2s });
  }

  /** Register the applied query afresh, clearing its output. */
  function handleReset() {
    setFormError("");
    session?.register(applied);
  }

  function handlePush() {
    setFormError("");
    session?.push(pushS, pushP, pushO, Number(pushTs));
  }

  function handleFlush() {
    setFormError("");
    session?.flush();
  }

  function handleFeedToggle() {
    if (feedOn) session?.stopFeed();
    else session?.startFeed(storeEpoch);
  }

  const windowShape = applied.step === applied.range ? "Tumbling" : "Sliding";

  return (
    <div className="h-full overflow-auto">
      <div className="mx-auto max-w-2xl space-y-5 p-6">
        {/* Header */}
        <div className="space-y-1">
          <div className="flex items-center gap-2">
            <Radio className="size-5 text-primary" />
            <h2 className="text-lg font-semibold">Streaming</h2>
            {tier ? (
              <span className="flex items-center gap-1.5 text-xs text-muted-foreground">
                <span className={`size-2 rounded-full ${tier.dot}`} aria-hidden />
                {tier.label}
              </span>
            ) : null}
          </div>
          <p className="text-sm text-muted-foreground">
            RSP-QL windowed stream processing over the live workspace, powered by the{" "}
            <code className="rounded bg-muted px-1 py-0.5 text-[11px]">sparq-rsp-wasm</code>{" "}
            bundle. Every result is live engine output — not a replay.
          </p>
        </div>

        {/* Status + content — single element always carries data-rsp-status */}
        <div data-rsp-status={status}>
          {status === "loading" && (
            <p className="text-sm text-muted-foreground">Loading RSP engine…</p>
          )}

          {status === "unavailable" && (
            <div className="rounded-md border border-[var(--warning)]/40 bg-[var(--warning)]/5 p-3 text-xs text-muted-foreground">
              The RSP bundle is unavailable in this build. Rebuild with{" "}
              <code className="rounded bg-muted px-1 py-0.5">npm run build:rsp-wasm</code> in{" "}
              <code className="rounded bg-muted px-1 py-0.5">js/</code> to enable the live tick
              view.
            </div>
          )}

          {status === "error" && (
            <div className="rounded-md border border-destructive/40 bg-destructive/5 p-3 text-xs text-muted-foreground">
              RSP engine error: {view.errorMessage}
            </div>
          )}

          {status === "ready" && (
            <div className="space-y-4">
              {/* Window/query configuration */}
              <div className="rounded-lg border bg-background p-4 space-y-3">
                <h3 className="text-xs font-semibold uppercase tracking-wide text-muted-foreground">
                  Continuous query
                </h3>
                <div className="flex flex-col gap-1">
                  <label className="text-[11px] text-muted-foreground" htmlFor="rsp-cfg-sparql">
                    SPARQL (SELECT over the window)
                  </label>
                  <textarea
                    id="rsp-cfg-sparql"
                    data-rsp-config-sparql=""
                    rows={2}
                    className="rounded border bg-muted px-2 py-1 text-xs font-mono"
                    value={form.sparql}
                    onChange={(e) => setForm((f) => ({ ...f, sparql: e.target.value }))}
                  />
                </div>
                <div className="grid grid-cols-2 gap-2 sm:grid-cols-4">
                  <div className="flex flex-col gap-1">
                    <label className="text-[11px] text-muted-foreground">Range (ticks)</label>
                    <input
                      data-rsp-config-range=""
                      className="rounded border bg-muted px-2 py-1 text-xs font-mono"
                      value={form.range}
                      onChange={(e) => setForm((f) => ({ ...f, range: e.target.value }))}
                    />
                  </div>
                  <div className="flex flex-col gap-1">
                    <label className="text-[11px] text-muted-foreground">Step (ticks)</label>
                    <input
                      data-rsp-config-step=""
                      className="rounded border bg-muted px-2 py-1 text-xs font-mono"
                      value={form.step}
                      onChange={(e) => setForm((f) => ({ ...f, step: e.target.value }))}
                    />
                  </div>
                  <div className="flex flex-col gap-1">
                    <label className="text-[11px] text-muted-foreground">Max delay</label>
                    <input
                      data-rsp-config-delay=""
                      className="rounded border bg-muted px-2 py-1 text-xs font-mono"
                      value={form.maxDelay}
                      onChange={(e) => setForm((f) => ({ ...f, maxDelay: e.target.value }))}
                    />
                  </div>
                  <div className="flex flex-col gap-1">
                    <label className="text-[11px] text-muted-foreground">R2S</label>
                    <select
                      data-rsp-config-r2s=""
                      className="rounded border bg-muted px-2 py-1 text-xs font-mono"
                      value={form.r2s}
                      onChange={(e) => setForm((f) => ({ ...f, r2s: e.target.value }))}
                    >
                      <option value="rstream">RSTREAM</option>
                      <option value="istream">ISTREAM</option>
                      <option value="dstream">DSTREAM</option>
                    </select>
                  </div>
                </div>
                <div className="flex items-center gap-2">
                  <button
                    data-rsp-apply=""
                    onClick={handleApply}
                    className="rounded bg-primary px-3 py-1 text-xs text-primary-foreground hover:bg-primary/90"
                  >
                    Register
                  </button>
                  <p data-rsp-applied="" className="text-[11px] text-muted-foreground">
                    {windowShape} window — range={applied.range}, step={applied.step}, max_delay=
                    {applied.maxDelay}, r2s={applied.r2s}
                  </p>
                </div>
              </div>

              {/* Workspace feed */}
              <div className="rounded-lg border bg-background p-4 space-y-2">
                <div className="flex items-center justify-between gap-2">
                  <h3 className="text-xs font-semibold uppercase tracking-wide text-muted-foreground">
                    Workspace feed
                  </h3>
                  <button
                    data-rsp-feed-toggle=""
                    aria-pressed={feedOn}
                    onClick={handleFeedToggle}
                    className={
                      feedOn
                        ? "rounded bg-primary px-3 py-1 text-xs text-primary-foreground hover:bg-primary/90"
                        : "rounded border px-3 py-1 text-xs hover:bg-muted"
                    }
                  >
                    {feedOn ? "Feed: on" : "Feed: off"}
                  </button>
                </div>
                <p className="text-[11px] text-muted-foreground">
                  Streams every triple ADDED to the live store (imports, INSERTs, merges) into
                  the registered query — one logical tick per update batch. Named graphs are
                  folded; only additions after the feed is enabled stream. The feed keeps running
                  when this tab is closed (stop it here or in the status bar) and ends when you
                  switch workspace.
                </p>
                {feedOn || feed.pushed > 0 || feed.unsent > 0 || feed.unsentUpdates > 0 ? (
                  <p data-rsp-feed-status="" className="text-[11px] text-muted-foreground">
                    {feedSummary(feed)}
                  </p>
                ) : null}
              </div>

              {/* Push form */}
              <div className="rounded-lg border bg-background p-4 space-y-3">
                <h3 className="text-xs font-semibold uppercase tracking-wide text-muted-foreground">
                  Push event
                </h3>
                <div className="grid grid-cols-2 gap-2">
                  <div className="flex flex-col gap-1">
                    <label className="text-[11px] text-muted-foreground">Subject</label>
                    <input
                      data-rsp-push-s=""
                      className="rounded border bg-muted px-2 py-1 text-xs font-mono"
                      value={pushS}
                      onChange={(e) => setPushS(e.target.value)}
                    />
                  </div>
                  <div className="flex flex-col gap-1">
                    <label className="text-[11px] text-muted-foreground">Predicate</label>
                    <input
                      data-rsp-push-p=""
                      className="rounded border bg-muted px-2 py-1 text-xs font-mono"
                      value={pushP}
                      onChange={(e) => setPushP(e.target.value)}
                    />
                  </div>
                  <div className="flex flex-col gap-1">
                    <label className="text-[11px] text-muted-foreground">Object</label>
                    <input
                      data-rsp-push-o=""
                      className="rounded border bg-muted px-2 py-1 text-xs font-mono"
                      value={pushO}
                      onChange={(e) => setPushO(e.target.value)}
                    />
                  </div>
                  <div className="flex flex-col gap-1">
                    <label className="text-[11px] text-muted-foreground">Timestamp</label>
                    <input
                      data-rsp-push-ts=""
                      className="rounded border bg-muted px-2 py-1 text-xs font-mono"
                      value={pushTs}
                      onChange={(e) => setPushTs(e.target.value)}
                    />
                  </div>
                </div>
                <div className="flex gap-2 flex-wrap">
                  <button
                    data-rsp-push-button=""
                    onClick={handlePush}
                    disabled={feedBusy}
                    title={feedBusy ? FEED_BUSY_MESSAGE : undefined}
                    className="rounded bg-primary px-3 py-1 text-xs text-primary-foreground hover:bg-primary/90 disabled:opacity-50"
                  >
                    Push
                  </button>
                  <button
                    data-rsp-flush-button=""
                    onClick={handleFlush}
                    disabled={feedBusy}
                    title={feedBusy ? FEED_BUSY_MESSAGE : undefined}
                    className="rounded border px-3 py-1 text-xs hover:bg-muted disabled:opacity-50"
                  >
                    Flush
                  </button>
                  <button
                    onClick={handleReset}
                    className="ml-auto flex items-center gap-1 rounded border px-3 py-1 text-xs hover:bg-muted"
                  >
                    <RefreshCw className="size-3" aria-hidden /> Reset
                  </button>
                </div>
                {actionError ? (
                  <p
                    data-rsp-push-error=""
                    className="rounded border border-destructive/40 bg-destructive/5 p-2 text-[11px] text-muted-foreground"
                  >
                    {actionError}
                  </p>
                ) : null}
                {lateDropped > 0 && (
                  <p className="text-[11px] text-muted-foreground">
                    Late-dropped arrivals: {lateDropped}
                  </p>
                )}
              </div>

              {/* Closed-window tick output */}
              <div>
                <h3 className="text-xs font-semibold uppercase tracking-wide text-muted-foreground mb-2">
                  Closed windows
                </h3>
                <div data-rsp-window-list="" className="space-y-2">
                  {windows.length === 0 ? (
                    <p className="text-xs text-muted-foreground">
                      No windows closed yet — push events to fill a window.
                    </p>
                  ) : (
                    windows.map((w, i) => (
                      <div
                        key={i}
                        data-rsp-window-item=""
                        className="rounded-lg border bg-background p-3 space-y-2"
                      >
                        <p className="text-xs font-semibold">
                          Window [{w.start}, {w.end})
                        </p>
                        {w.results.results.bindings.length === 0 ? (
                          <p className="text-xs text-muted-foreground">No results.</p>
                        ) : (
                          <table className="w-full text-xs">
                            <thead>
                              <tr>
                                {w.results.head.vars.map((v) => (
                                  <th
                                    key={v}
                                    className="text-left text-muted-foreground font-normal pb-1 pr-4"
                                  >
                                    ?{v}
                                  </th>
                                ))}
                              </tr>
                            </thead>
                            <tbody>
                              {w.results.results.bindings.map((binding, j) => (
                                <tr key={j}>
                                  {w.results.head.vars.map((v) => (
                                    <td key={v} className="font-mono pr-4">
                                      {binding[v]?.value ?? ""}
                                    </td>
                                  ))}
                                </tr>
                              ))}
                            </tbody>
                          </table>
                        )}
                      </div>
                    ))
                  )}
                </div>
              </div>
            </div>
          )}
        </div>

        {/* Honest caveats */}
        <div className="space-y-1.5 rounded-md border bg-muted/30 p-3 text-xs text-muted-foreground">
          <div className="flex items-center gap-1.5 font-medium text-foreground">
            <Info className="size-3.5" aria-hidden /> How this works
          </div>
          <ul className="list-disc space-y-1 pl-5">
            <li>
              Real RSP-QL: every window result is computed by the live{" "}
              <code className="rounded bg-muted px-1 py-0.5">sparq-rsp-wasm</code> engine — not a
              canned replay.
            </li>
            <li>
              Time is LOGICAL: a window [t, t+range) closes when an arrival with ts ≥ end +
              max_delay lands (the workspace feed stamps one tick per update batch; manual
              pushes use their explicit ts). Flush closes all remaining open windows.
            </li>
            <li>
              R2S: RSTREAM emits the full result per window; ISTREAM the rows added vs the
              previous window; DSTREAM the rows dropped. step &lt; range slides, step = range
              tumbles.
            </li>
            <li>
              The workspace feed is append-only: a DELETE cannot retract an already-streamed
              arrival (stream semantics), and pre-feed store content does not replay. A large
              import is pushed in slices between which the app stays responsive; it is still one
              tick, and an update that arrives meanwhile waits its turn as the next one.
            </li>
          </ul>
          <div className="pt-1">
            <Badge variant="outline">sq-kwb74</Badge> <Badge variant="outline">sq-ixc3.16</Badge>
          </div>
        </div>
      </div>
    </div>
  );
}
