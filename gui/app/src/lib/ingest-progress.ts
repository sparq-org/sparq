// How far an import has got, as measured, for the ingest meter.
//
// An import runs in steps, and a total is only ever known for one step at a time (the bytes of a
// file, the text to parse). So a percentage and a time left describe the current step, are shown
// next to its name, and exist only where the step has a known total. Everything else stays
// indeterminate.

/** A step of an import. */
export type IngestPhase = "read" | "download" | "decompress" | "parse" | "merge";

/** What has been measured of the current step. */
export interface IngestProgress {
  phase: IngestPhase;
  /** Units completed: bytes, or characters of text for an in-tab parse. */
  done: number;
  /** All units of this step, or `null` when nobody knows. */
  total: number | null;
  /** performance.now() when the step began. */
  startedAt: number;
}

/** Report how far the current step has got. Cheap: it renders nothing within a step. */
export type ReportProgress = (phase: IngestPhase, done?: number, total?: number | null) => void;

/** The latest progress of one import. The meter polls it, so progress never re-renders the app. */
export interface ProgressCell {
  current: IngestProgress | null;
}

/** A reporter writing to `cell`; `onStep` fires when a new step begins. */
export function progressReporter(cell: ProgressCell, onStep: () => void): ReportProgress {
  return (phase, done = 0, total = null) => {
    const previous = cell.current;
    // Going backwards within a phase means the next file of the same kind: a new step.
    const same = previous?.phase === phase && done >= previous.done;
    const startedAt = same ? previous.startedAt : performance.now();
    cell.current = { phase, done, total, startedAt };
    if (!same) onStep();
  };
}

const STEP_NAME: Record<IngestPhase, string> = {
  read: "reading",
  download: "downloading",
  decompress: "decompressing",
  parse: "parsing",
  merge: "adding to the store",
};

/** Before this, one slow or fast chunk decides the rate, and the estimate jumps about. */
const MIN_ELAPSED_FOR_ESTIMATE_MS = 1_000;

/** What the meter may truthfully say about a step. */
export interface StepDescription {
  name: string;
  /** Whole per cent of this step, or `null` without a known total. */
  percent: number | null;
  /** Seconds left in this step at the rate measured so far, or `null` when unknown. */
  secondsLeft: number | null;
}

export function describeStep(progress: IngestProgress, now: number): StepDescription {
  const { phase, done, total, startedAt } = progress;
  const known = total !== null && total > 0 && done <= total;
  const elapsed = now - startedAt;
  return {
    name: STEP_NAME[phase],
    percent: known ? Math.floor((100 * done) / total) : null,
    secondsLeft:
      known && done > 0 && elapsed >= MIN_ELAPSED_FOR_ESTIMATE_MS
        ? Math.ceil((elapsed * (total - done)) / done / 1_000)
        : null,
  };
}
