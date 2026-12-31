"use client";
// The editing session of the Forms tool: one draft over one stored form, re-checked by the host
// after every change, and written through the ordinary SPARQL UPDATE path.
import * as React from "react";

import { useEngine, type RunOptions } from "@/lib/engine-context";
import { useWorkspace } from "@/lib/workspace-context";
import {
  composeChanges,
  isDirty,
  latestOnly,
  mirrorEdit,
  needsRederive,
  newFormDraftGraph,
  NO_CHANGES,
  sameValues,
  submittable,
  validationSummary,
  withValidation,
  type FormReview,
} from "@/lib/form-draft";
import {
  reviewForm,
  type ReviewFormRequest,
  type WasmReviewForm,
} from "@/lib/forms-bridge";
import {
  termKey,
  type ChangeSet,
  type FormDescription,
  type Suggestion,
  type TermRef,
} from "@/lib/form-description";

/** A form the host derived, with the store epoch and the request it was derived for. */
export interface StoredForm {
  description: FormDescription;
  epoch: number;
  /** The workspace it was derived from, as N-Quads. */
  data: string;
  focus: TermRef;
  shape?: TermRef;
}

interface Session {
  /** What the draft started from. */
  baseline: StoredForm;
  draft: FormDescription;
  /** Accepted changes that no field of the form shows. */
  patch: ChangeSet;
  workingCopy: string | null;
  review: FormReview | null;
  /** The stored values changed under the draft: the newer form, until a choice is made. */
  conflict: StoredForm | null;
  /** A partial rebase awaiting confirmation. Keep the original draft until then. */
  carry?: FormReview;
  /** The draft is being written, so the next stored form replaces it. */
  committing: boolean;
}

export type FormNotice = { kind: "done" | "blocked" | "error"; message: string } | null;

interface Review {
  request: ReviewFormRequest;
  /** Take the host's re-derived form as the draft, not only its validation. */
  replace: boolean;
  /** Session fields to set together with the result. */
  then?: Partial<Session>;
  webReview: WasmReviewForm;
}

function startSession(stored: StoredForm): Session {
  return {
    baseline: stored,
    draft: stored.description,
    patch: NO_CHANGES,
    workingCopy: null,
    review: null,
    conflict: null,
    committing: false,
  };
}

function sameTarget(a: StoredForm, b: StoredForm): boolean {
  const key = ({ focus, shape }: StoredForm) => [focus, shape].map((term) => term && termKey(term));
  return key(a).join() === key(b).join();
}

function messageOf(cause: unknown): string {
  return cause instanceof Error ? cause.message : String(cause);
}

/** `deriving`: a newer `stored` is on its way, so this one must not be edited or committed. */
export function useFormDraft(stored: StoredForm | null, deriving: boolean, wasmReviewForm: WasmReviewForm) {
  const { run } = useEngine();
  const { recordUpdateSnapshot } = useWorkspace();
  const [session, setSession] = React.useState<Session | null>(stored && startSession(stored));
  const [checking, setChecking] = React.useState(false);
  const [writing, setWriting] = React.useState(false);
  const busy = writing || deriving || (checking && !!session?.conflict);
  const canRepair = !busy && !checking && !!session && !session.conflict &&
    (session.review !== null || session.draft === session.baseline.description);
  const [notice, setNotice] = React.useState<FormNotice>(null);

  const dirty = session !== null &&
    isDirty(session.baseline.description, session.draft, session.patch);

  const [previousStored, setPreviousStored] = React.useState(stored);
  if (previousStored !== stored) {
    setPreviousStored(stored);
    setChecking(false);
    if (!stored || !session || !sameTarget(stored, session.baseline)) setNotice(null);
    if (!stored || !session || !dirty || session.committing || !sameTarget(stored, session.baseline)) {
      setSession(stored && startSession(stored));
    } else if (sameValues(stored.description, session.baseline.description)) {
      // Keep the edits, but check them against the new snapshot.
      setChecking(true);
      setSession({ ...session, baseline: stored, conflict: null, review: null, carry: undefined });
    } else {
      setSession({ ...session, conflict: stored, review: null, carry: undefined });
    }
  }

  const [request] = React.useState(() => latestOnly<Review, FormReview>(
    async (input) => {
      // Let keystrokes that are already queued replace this request before the work starts.
      await new Promise((resolve) => setTimeout(resolve, 0));
      return reviewForm(input.request, input.webReview);
    },
    (result, input) => {
      setChecking(false);
      if ("error" in result) {
        setNotice({ kind: "error", message: messageOf(result.error) });
        return;
      }
      const review = result.output;
      if (input.request.options?.rebase && review.refusals?.length) {
        setNotice({ kind: "blocked", message: review.refusals[0].message });
        return;
      }
      if (input.request.options?.rebase && review.unavailable?.length) {
        setSession((current) => current && { ...current, carry: review });
        return;
      }
      setSession((current) => current && {
        ...current,
        ...input.then,
        draft: input.replace
          ? review.description
          : withValidation(current.draft, review.description),
        patch: review.outside,
        review,
      });
    },
  ));

  // Invalidate even a queued keystroke when the target or workspace changes.
  const revision = React.useRef(0);
  React.useLayoutEffect(() => () => {
    request(null);
    revision.current++;
  }, [request, stored, deriving]);

  const about = ({ data, focus, shape }: StoredForm) => ({ data, focus, shape });
  const base = (from: Session): ReviewFormRequest => ({
    ...about(from.baseline),
    before: from.baseline.description,
    edited: submittable(from.draft),
    patch: from.patch,
  });
  const check = (review: Omit<Review, "webReview">) => {
    setChecking(true);
    request({ ...review, webReview: wasmReviewForm });
  };

  const recheck = React.useEffectEvent(() => {
    if (!session || session.baseline !== stored || !dirty || session.conflict) return;
    request({ request: base(session), replace: false, webReview: wasmReviewForm });
  });
  React.useLayoutEffect(() => {
    if (!deriving) recheck();
  }, [stored, deriving]);

  const change = (edited: FormDescription) => {
    if (!session || busy) return;
    setNotice(null);
    const draft = mirrorEdit(session.draft, edited);
    const next = { ...session, draft, review: null, carry: undefined };
    setSession(next);
    if (session.conflict) return; // checked once the person has chosen which data to build on
    const rederive = needsRederive(draft);
    check({ request: { ...base(next), options: { rederive } }, replace: rederive });
  };

  const applySuggestion = (suggestion: Suggestion) => {
    if (!session || !canRepair) return;
    setNotice(null);
    check({
      request: {
        ...base(session),
        patch: composeChanges(session.patch, suggestion.changes, true),
        options: { rederive: true },
      },
      replace: true,
    });
  };

  const discard = () => {
    if (!session) return;
    request(null);
    setChecking(false);
    setNotice(null);
    setSession(startSession(session.conflict ?? session.baseline));
  };

  /** Carries the draft's changes over to the data as it is now. */
  const keepEdits = () => {
    if (!session?.conflict || busy) return;
    setNotice(null);
    if (session.carry) {
      const review = session.carry;
      setSession({
        ...session, baseline: session.conflict, conflict: null, carry: undefined,
        draft: review.description, patch: review.outside, review,
      });
      return;
    }
    check({
      request: { ...base(session), ...about(session.conflict), options: { rebase: true } },
      replace: true,
      then: { baseline: session.conflict, conflict: null },
    });
  };

  const openWorkingCopy = (graph: string) => {
    if (!session) return;
    setNotice(null);
    check({
      request: {
        ...about(session.baseline),
        options: { working_copy: graph, load_working_copy: true },
      },
      replace: true,
      then: { workingCopy: graph },
    });
  };

  /** Runs one update through the engine's own update path. */
  const execute = async (update: string, options: RunOptions): Promise<void> => {
    const { outcome } = await run(update, options);
    if (outcome.kind !== "update") {
      throw new Error(outcome.kind === "error" ? outcome.message : "The update did not run.");
    }
  };
  const write = async (update: string, options: RunOptions): Promise<void> => {
    await execute(update, options);
    await recordUpdateSnapshot();
  };

  const exclusive = async (work: (current: Session) => Promise<FormNotice>) => {
    if (!session || busy) return;
    request(null); // the review below replaces any that is running
    setChecking(false);
    setWriting(true);
    try {
      setNotice(await work(session));
    } catch (cause) {
      setNotice({ kind: "error", message: messageOf(cause) });
    } finally {
      setWriting(false);
    }
  };

  /** A review of the draft as it is, shown in the form; null when it cannot be written. */
  const reviewNow = async (current: Session, options: ReviewFormRequest["options"]) => {
    const ticket = revision.current;
    const review = await reviewForm({ ...base(current), options }, wasmReviewForm);
    if (ticket !== revision.current) throw new Error("The form changed during review.");
    setSession((latest) => latest && {
      ...latest, draft: withValidation(latest.draft, review.description), review,
    });
    return review;
  };

  const commit = (guard: boolean) => exclusive(async (current) => {
    const review = await reviewNow(current, {
      guard,
      working_copy: current.workingCopy ?? undefined,
    });
    if (review.refusals?.length) {
      return { kind: "blocked", message: "Not committed: this edit cannot be written." };
    }
    if (review.guard && !review.guard.passes) {
      return { kind: "blocked", message: "Not committed: the edit would add new violations." };
    }
    const update = current.workingCopy ? review.working_copy?.apply : review.update;
    if (!update) return { kind: "done", message: "Nothing to commit: the data already matches." };
    // The form derived from the changed store may arrive while the workspace is still being saved.
    const committing = (value: boolean) =>
      setSession((latest) => latest && { ...latest, committing: value });
    committing(true);
    try {
      await execute(update, { expectedEpoch: current.baseline.epoch });
    } catch (cause) {
      committing(false);
      throw cause;
    }
    await recordUpdateSnapshot();
    const { added, removed } = review.changes;
    const unchecked = review.guard?.unchecked?.length ?? 0;
    return {
      kind: "done",
      message: `Committed: ${added.length} added, ${removed.length} removed.` +
        (unchecked ? ` ${unchecked} constraint(s) could not be checked.` : ""),
    };
  });

  const saveWorkingCopy = () => exclusive(async (current) => {
    const graph = current.workingCopy ?? newFormDraftGraph();
    const review = await reviewNow(current, { working_copy: graph });
    if (!review.working_copy) {
      return { kind: "blocked", message: "Not saved: this edit cannot be written." };
    }
    await write(review.working_copy.save, { expectedEpoch: current.baseline.epoch });
    setSession((latest) => latest && { ...latest, workingCopy: graph });
    return { kind: "done", message: "Saved as a working copy. The data is unchanged." };
  });

  const discardWorkingCopy = (graph: string) => exclusive(async (current) => {
    await write(`DROP SILENT GRAPH <${graph}>`, {});
    if (current.workingCopy === graph) {
      setSession((latest) => latest && startSession(latest.baseline));
    }
    return { kind: "done", message: "Working copy deleted. The data is unchanged." };
  });

  return {
    session, dirty, checking, busy, canRepair, notice,
    summary: session ? validationSummary(session.draft) : "",
    change, applySuggestion, discard, keepEdits, openWorkingCopy,
    commit, saveWorkingCopy, discardWorkingCopy,
  };
}

export type FormDraftSession = ReturnType<typeof useFormDraft>;
