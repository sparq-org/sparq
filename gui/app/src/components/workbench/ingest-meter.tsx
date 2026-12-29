"use client";

// The import in flight: its name, the current step, and the measured time so far. The bar fills
// and a time left appears only while the step has a known total; otherwise the bar sweeps.
// Shown in the status bar and, because the open drawer covers that, in the Import drawer.

import * as React from "react";

import { useEngine } from "@/lib/engine-context";
import { describeStep, type StepDescription } from "@/lib/ingest-progress";
import { cn } from "@/lib/utils";

const POLL_MS = 250;

function formatSecondsLeft(seconds: number): string {
  return seconds < 60 ? `${seconds} s` : `${Math.ceil(seconds / 60)} min`;
}

export function IngestMeter({ className }: { className?: string }) {
  const { ingest } = useEngine();
  const [now, setNow] = React.useState(0);
  const [step, setStep] = React.useState<StepDescription | null>(null);
  React.useEffect(() => {
    if (!ingest) return;
    const tick = () => {
      const time = performance.now();
      const progress = ingest.progress.current;
      setNow(time);
      setStep(progress && describeStep(progress, time));
    };
    tick();
    const id = window.setInterval(tick, POLL_MS);
    return () => window.clearInterval(id);
  }, [ingest]);
  if (!ingest) return null;

  const elapsed = `${(Math.max(0, now - ingest.startedAt) / 1000).toFixed(1)} s so far`;
  const percent = step?.percent ?? null;
  const parts = [
    step && (percent === null ? step.name : `${step.name} ${percent}%`),
    step?.secondsLeft != null && `about ${formatSecondsLeft(step.secondsLeft)} left`,
  ].filter(Boolean);
  return (
    <span
      className={cn("flex min-w-0 items-center gap-2 text-muted-foreground", className)}
      title={
        `Importing ${ingest.label}: ${elapsed} (measured). ` +
        (percent === null
          ? "The size of this step is not known in advance."
          : "The percentage and the time left are for this step alone.")
      }
      data-ingest-meter
    >
      <span className="min-w-0 max-w-[10rem] truncate">↧ {ingest.label}</span>
      <span
        className="sq-ingest-bar shrink-0"
        role="progressbar"
        aria-label={`Importing ${ingest.label}`}
        aria-valuenow={percent ?? undefined}
        aria-valuetext={parts.join(", ") || undefined}
      >
        <span
          className="sq-ingest-fill"
          data-determinate={percent === null ? undefined : ""}
          style={percent === null ? undefined : { width: `${percent}%` }}
        />
      </span>
      <span className="tabular min-w-0 truncate" data-ingest-step>
        {[...parts, elapsed].join(" · ")}
      </span>
    </span>
  );
}
