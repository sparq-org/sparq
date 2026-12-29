"use client";
// The commit bar of the Forms tool: what the draft changes, whether it may be committed, and
// where it can go (the data, or a working copy). use-form-draft.ts does the work.
import * as React from "react";
import { Check, LoaderCircle, Save, Trash2, Undo2 } from "lucide-react";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { FormChanges } from "@/components/workbench/form-changes";
import type { FormDraftSession } from "@/components/workbench/use-form-draft";
import { termLabel } from "@/lib/form-description";
import { cn } from "@/lib/utils";

const count = (n: number, noun: string) => `${n} ${noun}${n === 1 ? "" : "s"}`;

export function FormDraftPanel({ form, savedCopies }: {
  form: FormDraftSession;
  /** Working copies of this resource stored in the workspace. */
  savedCopies: string[];
}) {
  const [guard, setGuard] = React.useState(true);
  const { session, dirty, checking, busy, notice } = form;
  const discard = React.useRef<HTMLButtonElement>(null);
  const nothingLeft = !!session?.carry && !session.carry.update;
  React.useLayoutEffect(() => {
    if (nothingLeft) discard.current?.focus();
  }, [nothingLeft]);
  if (!session) return null;
  const { review, conflict, workingCopy } = session;
  const changes = dirty ? review?.changes : undefined;
  const changed = (changes?.added.length ?? 0) + (changes?.removed.length ?? 0);
  const refusals = dirty ? (review?.refusals ?? []) : [];
  const failed = dirty && review?.guard && !review.guard.passes ? review.guard : null;
  const others = savedCopies.filter((graph) => graph !== workingCopy);

  return (
    <section className="space-y-2 rounded-md border bg-card p-3" aria-label="Draft" data-form-draft>
      {conflict ? (
        <div role="alert" aria-atomic="true" className="space-y-2 rounded-md border border-warning/40 bg-warning/5 p-2 text-xs" data-form-conflict>
          <p>The data of this resource changed while you were editing. Your edits are not lost.</p>
          {session.carry ? (
            <>
              <p>These edits are no longer possible because this part of the data is gone.</p>
              <ul className="list-disc break-words pl-5">
                {session.carry.unavailable?.map(({ label, value }, i) => (
                  <li key={i}>{label}{value !== undefined ? ` "${value}"` : ""}</li>
                ))}
              </ul>
              {nothingLeft ? <p>Nothing can be carried over. You can copy your text before discarding.</p> : null}
            </>
          ) : null}
          <div className="flex flex-wrap gap-1.5">
            {!nothingLeft ? (
              <Button type="button" size="sm" aria-disabled={busy} onClick={form.keepEdits} data-form-keep-edits>
                {session.carry ? "Carry over the rest" : "Apply my edits to the new data"}
              </Button>
            ) : null}
            <Button ref={discard} type="button" size="sm" variant="outline" disabled={busy} onClick={form.discard}>
              Discard my edits
            </Button>
          </div>
        </div>
      ) : null}

      <div className="flex flex-wrap items-center gap-2">
        <Badge variant={dirty ? "default" : "muted"} data-form-draft-state>
          {checking ? "Checking…" : dirty ? count(changed, "changed triple") : "No unsaved edits"}
        </Badge>
        {workingCopy ? <Badge variant="outline" data-form-working-copy>Working copy</Badge> : null}
        <div className="ml-auto flex flex-wrap items-center gap-1.5">
          <Button
            type="button" size="sm" variant="ghost"
            disabled={!dirty || busy || conflict !== null}
            onClick={form.discard}
            data-form-discard
          >
            <Undo2 />Discard edits
          </Button>
          <Button
            type="button" size="sm" variant="outline"
            disabled={!dirty || busy || conflict !== null}
            onClick={() => void form.saveWorkingCopy()}
            title="Keep these edits in the workspace without changing the data"
            data-form-save-copy
          >
            <Save />{workingCopy ? "Save working copy" : "Save as working copy"}
          </Button>
          <Button
            type="button" size="sm"
            disabled={!dirty || busy || checking || conflict !== null}
            onClick={() => void form.commit(guard)}
            data-form-commit
          >
            {busy ? <LoaderCircle className="animate-spin" /> : <Check />}
            {workingCopy ? "Apply to data" : "Commit"}
          </Button>
        </div>
      </div>

      <label className="flex w-fit items-center gap-2 text-xs text-muted-foreground">
        <input
          type="checkbox"
          checked={guard}
          disabled={busy}
          onChange={(event) => setGuard(event.currentTarget.checked)}
          data-form-guard
        />
        Block a commit that adds violations of any shape in the workspace
      </label>

      <p
        role="status"
        className={cn("text-xs", notice?.kind === "error" || notice?.kind === "blocked" ? "text-destructive" : "text-muted-foreground")}
        data-form-notice={notice?.kind ?? ""}
      >
        {notice?.message}
      </p>
      {/* Validation changes while typing, so it is announced politely and only as a summary. */}
      <p className="sr-only" aria-live="polite" data-form-validation-summary>
        {checking ? "" : form.summary}
      </p>

      {refusals.length > 0 ? (
        <ul className="space-y-1 text-xs text-destructive" data-form-refusals>
          {refusals.map((refusal, index) => (
            <li key={index}>
              {refusal.path ? <code className="mr-1 break-all">{refusal.path}</code> : null}
              {refusal.message}
            </li>
          ))}
        </ul>
      ) : null}

      {failed ? (
        <div className="space-y-1 rounded-md border border-destructive/30 p-2 text-xs" data-form-guard-report>
          <p className="font-medium">{count(failed.new.length, "new violation")}</p>
          <ul className="space-y-1">
            {failed.new.map((violation, index) => (
              <li key={index} className="break-words">
                <span className="font-mono">{termLabel(violation.focus)}</span>
                {violation.path ? <code className="ml-1 break-all text-muted-foreground">{violation.path}</code> : null}
                {": "}{violation.message}
              </li>
            ))}
          </ul>
          {failed.remaining > 0 ? (
            <p className="text-muted-foreground">
              {count(failed.remaining, "violation")} that the data already had {failed.remaining === 1 ? "does" : "do"} not block.
            </p>
          ) : null}
          {failed.unchecked?.length ? (
            <p className="text-muted-foreground">
              Not checked: {failed.unchecked.join("; ")}
            </p>
          ) : null}
        </div>
      ) : null}

      {changes && changed > 0 ? (
        <details data-form-diff>
          <summary className="cursor-pointer text-xs font-medium">Review the changes</summary>
          <div className="mt-2 space-y-2">
            {review?.notes?.map((note) => (
              <p key={note} className="break-words text-xs text-muted-foreground">{note}</p>
            ))}
            <FormChanges changes={changes} />
            {review?.update ? (
              <pre className="max-h-48 overflow-auto rounded-md bg-muted p-2 font-mono text-[10px]" data-form-update>
                {review.update}
              </pre>
            ) : null}
          </div>
        </details>
      ) : null}

      {workingCopy || others.length > 0 ? (
        <ul className="space-y-1 border-t pt-2 text-xs" data-form-copies>
          {[...others, ...(workingCopy ? [workingCopy] : [])].map((graph) => (
            <li key={graph} className="flex flex-wrap items-center gap-2">
              <span className="min-w-0 flex-1 truncate" title={graph}>
                {graph === workingCopy ? "Open working copy" : "Saved working copy"}
              </span>
              {graph === workingCopy ? null : (
                <Button
                  type="button" size="sm" variant="outline"
                  disabled={dirty || busy}
                  onClick={() => form.openWorkingCopy(graph)}
                  data-form-open-copy
                >
                  Open
                </Button>
              )}
              <Button
                type="button" size="sm" variant="ghost" disabled={busy}
                onClick={() => void form.discardWorkingCopy(graph)}
                data-form-delete-copy
              >
                <Trash2 />Delete working copy
              </Button>
            </li>
          ))}
        </ul>
      ) : null}
    </section>
  );
}
