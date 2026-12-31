"use client";

// [GPT-5.6] sq-3eukz — operational Forms panel derived from the active live workspace. Focus,
// mode, shape, and store-epoch changes always request a whole new FormDescription from the
// runtime host; the browser never rebuilds groups or chooses widgets.
import * as React from "react";
import { Braces, FilePenLine, LoaderCircle } from "lucide-react";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { FormDraftPanel } from "@/components/workbench/form-draft-panel";
import { ApplySuggestionContext } from "@/components/workbench/form-hints";
import { FormRenderer } from "@/components/workbench/form-renderer";
import { useFormDraft, type StoredForm } from "@/components/workbench/use-form-draft";
import { useKeptFocus } from "@/components/workbench/use-kept-focus";
import { useHandoff, useWorkbench } from "@/components/workbench/workbench-context";
import { createFormCache } from "@/lib/forms-wasm";
import { formLeaveDecision, mirrorEdit } from "@/lib/form-draft";
import { FORM_RESOURCE_LIMIT, useEngine, type FormResource } from "@/lib/engine-context";
import {
  deriveForm,
  formWorkspaceSnapshot,
  FormsBridgeUnavailableError,
  type DeriveFormResult,
} from "@/lib/forms-bridge";
import {
  parseFormDescription,
  termKey,
  termLabel,
  type FormDescription,
  type FormMode,
  type TermRef,
} from "@/lib/form-description";

interface DeriveSelection {
  focus: FormResource;
  mode: FormMode;
  shape?: TermRef;
}

type DeriveState =
  | { kind: "idle" }
  | { kind: "deriving" }
  | { kind: "ready"; source: DeriveFormResult["source"] }
  | { kind: "unavailable"; message: string }
  | { kind: "error"; message: string };

function resourceKey(resource: FormResource): string {
  return termKey(resource);
}

export function FormsTool() {
  const {
    status,
    storeEpoch,
    snapshotStore,
    listFormResources,
    listFormDrafts,
  } = useEngine();
  const [web] = React.useState(() => createFormCache());
  React.useEffect(() => () => web.free(), [web]);
  const [selection, setSelection] = React.useState<DeriveSelection | null>(null);
  // The form derived from the workspace, or one pasted as JSON; at most one is set.
  const [stored, setStored] = React.useState<StoredForm | null>(null);
  const [manual, setManual] = React.useState<{ form: FormDescription; edited: boolean } | null>(null);
  /** What to do once the person agrees to lose their unsaved edits, and what it opens. */
  const [leave, setLeave] = React.useState<{ go: () => void; opens?: string } | null>(null);
  const [derivation, setDerivation] = React.useState<{
    selection: DeriveSelection | null;
    storeEpoch: number;
    state: DeriveState;
  } | null>(null);
  const [manualJson, setManualJson] = React.useState("");
  const [manualError, setManualError] = React.useState<string | null>(null);
  const requestGeneration = React.useRef(0);
  const editor = React.useRef<HTMLDivElement>(null);
  useKeptFocus(editor);

  const ready = status.kind === "ready";

  const handoff = useHandoff("forms");
  const [appliedHandoff, setAppliedHandoff] = React.useState(0);
  const pickerRef = React.useRef<HTMLSelectElement>(null);
  /** A resource to offer in any case: the store may hold more than the picker lists. */
  const [opened, setOpened] = React.useState<FormResource | null>(null);

  // Every content epoch (workspace hydration, import, or update) replaces the candidate list.
  const candidates = React.useMemo(() => {
    try {
      const found = ready ? listFormResources() : [];
      return {
        storeEpoch,
        resources: found.slice(0, FORM_RESOURCE_LIMIT),
        cut: found.length > FORM_RESOURCE_LIMIT,
        drafts: ready ? listFormDrafts() : [],
        error: null,
      };
    } catch (cause) {
      return {
        storeEpoch, resources: [], cut: false, drafts: [],
        error: cause instanceof Error ? cause.message : String(cause),
      };
    }
  }, [ready, storeEpoch, listFormResources, listFormDrafts]);
  const { drafts } = candidates;
  const [previousCandidates, setPreviousCandidates] = React.useState<typeof candidates | null>(null);
  // Resolve resources and selection first; an unselected/manual form needs no dataset copy.
  // Wait for candidate reconciliation so a store epoch serializes only the resolved selection.
  const { snapshot, error: snapshotError } = React.useMemo(
    () => formWorkspaceSnapshot(
      ready && previousCandidates === candidates && candidates.error === null,
      selection,
      snapshotStore,
    ),
    [ready, previousCandidates, candidates, selection, snapshotStore],
  );
  let deriveState: DeriveState = { kind: "idle" };
  const error = candidates.error ?? snapshotError;
  if (error !== null) {
    deriveState = { kind: "error", message: error };
  } else if (ready && selection !== null) {
    deriveState = snapshot === null ? {
      kind: "error", message: "The active workspace could not be serialized for form derivation.",
    }
    : derivation?.selection === selection && derivation.storeEpoch === candidates.storeEpoch
      ? derivation.state : { kind: "deriving" };
  }

  const form = useFormDraft(stored, deriveState.kind !== "ready", web.review);
  const dirty = manual ? manual.edited : form.dirty;
  if (leave && !dirty) setLeave(null);
  const beforeClose = useWorkbench()?.beforeClose;
  React.useLayoutEffect(() => {
    if (dirty) return beforeClose?.("forms", (go) => setLeave({ go }));
  }, [beforeClose, dirty]);

  /** Runs `go` now, or after the person has agreed to discard unsaved edits. */
  const leaving = (go: () => void, target?: string | { iri: string }) => {
    const iri = typeof target === "object" ? target.iri : undefined;
    const decision = formLeaveDecision(dirty, manual?.form.focus ?? selection?.focus, iri);
    if (decision === "stay") setLeave(null);
    else if (decision === "ask") setLeave({ go, opens: typeof target === "string" ? target : iri });
    else go();
  };

  const resources = React.useMemo<FormResource[]>(() => {
    const listed = candidates.resources;
    return opened === null || listed.some((r) => resourceKey(r) === resourceKey(opened))
      ? listed
      : [opened, ...listed];
  }, [candidates, opened]);
  if (previousCandidates !== candidates) {
    setPreviousCandidates(candidates);
    // A form loaded from JSON does not depend on the store. An edited form stays too, even when
    // its resource is no longer listed: it then says that the data changed under it.
    if (ready && !manual && !(dirty && selection)) {
      const [first] = candidates.resources;
      if (!first) setOpened(null);
      const retained = first && selection
        ? resources.find((candidate) => resourceKey(candidate) === resourceKey(selection.focus))
        : undefined;
      setSelection(!first
        ? null
        : retained && selection
          ? { ...selection, focus: retained }
          : { focus: first, mode: selection?.mode ?? "edit" });
      if (!first && !candidates.error) setStored(null);
    } else if (ready && !manual && selection) setOpened(selection.focus);
  } else if (handoff && handoff.seq !== appliedHandoff) {
    // After the reconciliation above, which would otherwise put its own choice back.
    setAppliedHandoff(handoff.seq);
    leaving(() => {
      const focus: FormResource = { kind: "iri", value: handoff.iri };
      setOpened(focus);
      setSelection((current) => ({ focus, mode: current?.mode ?? "edit" }));
    }, handoff);
  }

  // This is the only operational derivation path. The exact same N-Quads snapshot is the data
  // and shapes input on both hosts, so a store epoch, focus, mode, or shape change replaces the
  // entire validated description returned by Tauri/wasm.
  React.useEffect(() => {
    if (!ready || selection === null || snapshot === null) {
      web.free();
      return;
    }

    const generation = ++requestGeneration.current;
    let cancelled = false;
    void deriveForm(
      {
        data: snapshot,
        shapes: snapshot,
        focus: selection.focus,
        mode: selection.mode,
        shape: selection.shape,
        format: "nquads",
      },
      web.derive,
    )
      .then((result) => {
        if (cancelled || generation !== requestGeneration.current) return;
        setStored({
          description: result.description,
          epoch: storeEpoch,
          data: snapshot,
          focus: selection.focus,
          shape: selection.shape,
        });
        setManual(null);
        setManualError(null);
        setDerivation({ selection, storeEpoch, state: { kind: "ready", source: result.source } });
      })
      .catch((cause: unknown) => {
        if (cancelled || generation !== requestGeneration.current) return;
        if (cause instanceof FormsBridgeUnavailableError) {
          setDerivation({
            selection, storeEpoch, state: { kind: "unavailable", message: cause.message },
          });
        } else {
          setDerivation({
            selection, storeEpoch,
            state: {
              kind: "error",
              message: cause instanceof Error ? cause.message : String(cause),
            },
          });
        }
      });

    return () => {
      cancelled = true;
    };
  }, [ready, selection, snapshot, storeEpoch, web]);

  const loadManualJson = () => {
    try {
      const parsed = parseFormDescription(manualJson);
      setManualError(null);
      leaving(() => {
        requestGeneration.current += 1;
        setSelection(null);
        setStored(null);
        setManual({ form: parsed, edited: false });
        setDerivation({ selection: null, storeEpoch, state: { kind: "idle" } });
      });
    } catch (cause) {
      setManualError(cause instanceof Error ? cause.message : String(cause));
    }
  };

  const mode = stored?.description.mode ?? selection?.mode ?? "edit";

  const chooseFocus = (key: string) => {
    const focus = resources.find((candidate) => resourceKey(candidate) === key);
    leaving(() => setSelection(focus ? { focus, mode } : null), focus && termLabel(focus));
  };

  const onModeRequest = (next: FormMode) => {
    if (selection === null) return;
    leaving(() => setSelection({ ...selection, mode: next, shape: stored?.description.shape }));
  };

  const onShapeRequest = (shape: TermRef) => {
    if (selection === null) return;
    leaving(() => setSelection({ ...selection, mode, shape }));
  };

  const draftGraphs = (resource: FormResource | undefined) => drafts
    .filter((draft) => resource && resourceKey(draft.focus) === resourceKey(resource))
    .map((draft) => draft.graph);

  return (
    <div className="flex h-full flex-col" data-tool-panel="forms">
      <div className="flex shrink-0 items-center gap-2 border-b bg-card px-3 py-1.5">
        <FilePenLine className="size-3.5 text-muted-foreground" aria-hidden />
        <span className="text-xs font-medium text-muted-foreground">Shape-directed form</span>
        <Badge variant="outline" className="h-5 text-[10px]">
          Active workspace
        </Badge>
        {deriveState.kind === "ready" ? (
          <Badge variant="muted" className="h-5 text-[10px]" data-form-derive-source>
            {deriveState.source === "desktop" ? "Tauri" : "WASM"}
          </Badge>
        ) : null}
      </div>

      <div className="min-h-0 flex-1 overflow-y-auto p-3">
        <div className="mx-auto max-w-5xl space-y-3">
          <section className="rounded-md border bg-card p-3" data-form-workspace-source>
            <div className="flex flex-wrap items-end gap-2">
              <label className="min-w-64 flex-1 text-[10px] font-medium text-muted-foreground">
                Focus resource
                <select
                  ref={pickerRef}
                  className="mt-1 h-8 w-full rounded-md border bg-background px-2 text-xs outline-none focus-visible:ring-2 focus-visible:ring-ring"
                  value={selection ? resourceKey(selection.focus) : ""}
                  onChange={(event) => chooseFocus(event.currentTarget.value)}
                  aria-label="Focus resource"
                  disabled={!ready || resources.length === 0}
                  data-form-focus-picker
                >
                  <option value="">
                    {ready ? "Select a workspace resource…" : "Waiting for the workspace…"}
                  </option>
                  {resources.map((resource) => (
                    <option key={resourceKey(resource)} value={resourceKey(resource)}>
                      {resource.kind === "bnode" ? `_:${resource.value}` : termLabel(resource)}
                      {draftGraphs(resource).length > 0 ? " · working copy" : ""}
                    </option>
                  ))}
                </select>
              </label>
              <p className="pb-1 text-[10px] text-muted-foreground">
                Data + shapes: current workspace snapshot
              </p>
            </div>
            {candidates.cut ? (
              <p className="mt-2 text-xs text-muted-foreground" data-form-resources-cut>
                Only the first {FORM_RESOURCE_LIMIT} resources are listed.
              </p>
            ) : null}

            {deriveState.kind === "deriving" ? (
              <p className="mt-2 flex items-center gap-2 text-xs text-muted-foreground" role="status">
                <LoaderCircle className="size-3.5 animate-spin" aria-hidden />
                Deriving the complete form from the active workspace…
              </p>
            ) : null}
            {deriveState.kind === "unavailable" ? (
              <p
                className="mt-2 rounded-md border border-warning/30 bg-warning/5 p-2 text-xs text-muted-foreground"
                role="status"
                data-form-unavailable
              >
                {deriveState.message}
              </p>
            ) : null}
            {deriveState.kind === "error" ? (
              <p className="mt-2 text-xs text-destructive" role="alert" data-form-derive-error>
                {deriveState.message}
              </p>
            ) : null}
            {deriveState.kind === "error" && selection && snapshot !== null ? (
              <Button
                type="button" size="sm" variant="outline"
                onClick={() => {
                  pickerRef.current?.focus();
                  setSelection({ ...selection });
                }}
              >
                Retry form
              </Button>
            ) : null}
            {ready && resources.length === 0 ? (
              <p className="mt-2 text-xs text-muted-foreground" data-form-no-resources>
                The active workspace has no subject resources to use as a form focus.
              </p>
            ) : null}
          </section>

          <details className="rounded-md border bg-card" data-form-json-source>
            <summary className="flex cursor-pointer list-none items-center gap-2 px-3 py-2 text-xs font-medium [&::-webkit-details-marker]:hidden">
              <Braces className="size-3.5 text-muted-foreground" aria-hidden />
              Manual: load FormDescription JSON
              <span className="ml-auto text-[10px] font-normal text-muted-foreground">
                Available even when no derivation bridge is installed
              </span>
            </summary>
            <div className="space-y-2 border-t p-3">
              <textarea
                value={manualJson}
                onChange={(event) => setManualJson(event.currentTarget.value)}
                className="h-48 w-full resize-y rounded-md border bg-background p-2 font-mono text-[10px] outline-none focus-visible:ring-2 focus-visible:ring-ring"
                aria-label="FormDescription JSON"
                placeholder="Paste snake_case FormDescription JSON…"
                spellCheck={false}
              />
              <div className="flex items-center gap-2">
                <Button type="button" size="sm" onClick={loadManualJson} data-load-form-json>
                  Render JSON
                </Button>
                {manualError ? (
                  <p role="alert" className="text-xs text-destructive">
                    {manualError}
                  </p>
                ) : null}
              </div>
            </div>
          </details>

          <div
            ref={editor} role="group" aria-label="Form editor" tabIndex={-1}
            className="space-y-3 rounded-md outline-none focus-visible:ring-2 focus-visible:ring-ring"
          >
            {leave ? (
              <div role="alert" className="flex flex-wrap items-center gap-2 rounded-md border border-warning/40 bg-warning/5 p-2 text-xs" data-form-leave>
                <span className="min-w-0 flex-1 break-all">
                  This form has unsaved edits.{leave.opens ? ` Opening ${leave.opens} discards them.` : ""}
                </span>
                <Button
                  type="button" size="sm" variant="destructive" data-form-leave-discard
                  onClick={() => {
                    form.discard();
                    setManual((shown) => shown && { ...shown, edited: false });
                    setLeave(null);
                    leave.go();
                    pickerRef.current?.focus();
                  }}
                >
                  Discard edits and continue
                </Button>
                <Button
                  type="button" size="sm" variant="outline" data-form-leave-stay
                  onClick={() => {
                    setLeave(null);
                    pickerRef.current?.focus();
                  }}
                >
                  Keep editing
                </Button>
              </div>
            ) : null}

            {manual ? (
              <>
                <p className="text-xs text-muted-foreground" data-form-manual-note>
                  Loaded from JSON. Edits here are not validated and cannot be committed.
                </p>
                <FormRenderer
                  description={manual.form}
                  onDescriptionChange={(next) => {
                    // A late workspace response must not replace edits made while it loaded.
                    requestGeneration.current += 1;
                    setSelection(null);
                    setManual({ form: mirrorEdit(manual.form, next), edited: true });
                  }}
                />
              </>
            ) : form.session ? (
              <div hidden={deriveState.kind === "error"} className="space-y-3">
                {form.session.draft.mode === "edit" ? (
                  <FormDraftPanel form={form} savedCopies={draftGraphs(selection?.focus)} />
                ) : null}
                {/* Nothing may be typed into a form that is being written, or derived again after that. */}
                <fieldset disabled={form.busy} className="min-w-0">
                  <ApplySuggestionContext value={{ apply: form.applySuggestion, enabled: form.canRepair }}>
                    <FormRenderer
                      description={form.session.draft}
                      onDescriptionChange={form.change}
                      onModeRequest={onModeRequest}
                      onShapeRequest={onShapeRequest}
                    />
                  </ApplySuggestionContext>
                </fieldset>
              </div>
            ) : null}
          </div>
        </div>
      </div>
    </div>
  );
}
