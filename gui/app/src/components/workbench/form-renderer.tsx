"use client";
// [GPT-5.6] sq-lsp7k.1.2 — shared Tauri/hosted-web renderer for F1 JSON.
import * as React from "react";
import { ChevronDown, ExternalLink, Plus, Trash2 } from "lucide-react";
import { Button } from "@/components/ui/button";
import { FormHints } from "@/components/workbench/form-hints";
import { IriInput } from "@/components/workbench/form-iri-input";
import { ComputedValues, CreateNode, ValueAnnotations } from "@/components/workbench/form-value-extras";
import { languageTag, termKey, termLabel, type FormDescription, type FormField, type FormMode, type FormValue, type TermRef, type TextDirection } from "@/lib/form-description";
import { hintsForValue, isViolation, withTerm } from "@/lib/form-draft";
import { creationKind, dashName, dateTimeLexical, editorKind, emptyTermFor, isWritable, normalizeBooleanLexical, viewerKind, widgetChoiceOptions, withDirection, withLanguage } from "@/lib/form-render-model";
import { cn } from "@/lib/utils";
const CONTROL = "h-8 w-full rounded-md border bg-background px-2 text-xs outline-none focus-visible:ring-2 focus-visible:ring-ring disabled:opacity-60 aria-invalid:border-destructive";

export interface FormRendererProps {
  description: FormDescription;
  mode?: FormMode;
  onDescriptionChange?: (description: FormDescription) => void;
  onModeRequest?: (mode: FormMode) => void;
  onShapeRequest?: (shape: TermRef) => void;
  showToolbar?: boolean;
}
function safeHref(value: string): string | null {
  try { const url = new URL(value); return url.protocol === "http:" || url.protocol === "https:" ? url.href : null; } catch { return null; }
}
function replaceField(description: FormDescription, gi: number, fi: number, field: FormField): FormDescription {
  return { ...description, groups: description.groups.map((group, index) => index === gi ? { ...group, fields: group.fields.map((f, i) => i === fi ? field : f) } : group) };
}

export function FormRenderer({ description, mode, onDescriptionChange, onModeRequest, onShapeRequest, showToolbar = true }: FormRendererProps) {
  const [draft, setDraft] = React.useState(description);
  const [localMode, setLocalMode] = React.useState<FormMode>(mode ?? description.mode);
  const [previousDescription, setPreviousDescription] = React.useState(description);
  const [previousMode, setPreviousMode] = React.useState({ mode, descriptionMode: description.mode });
  if (previousDescription !== description) {
    setPreviousDescription(description);
    setDraft(description);
  }
  if (previousMode.mode !== mode || previousMode.descriptionMode !== description.mode) {
    setPreviousMode({ mode, descriptionMode: description.mode });
    setLocalMode(mode ?? description.mode);
  }
  const updateField = (gi: number, fi: number, field: FormField) => {
    const next = replaceField(draft, gi, fi, field); setDraft(next); onDescriptionChange?.(next);
  };
  return <div className="space-y-3" data-form-renderer data-form-mode={localMode}>
    {showToolbar ? <div className="flex flex-wrap items-center gap-2 rounded-md border bg-card p-2">
      <div className="min-w-0 flex-1"><p className="text-[10px] font-semibold uppercase tracking-wider text-muted-foreground">Focus node</p>{draft.label ? <p className="truncate text-sm font-medium" data-form-label>{draft.label}</p> : null}<p className="truncate font-mono text-xs" title={draft.focus.value} data-form-focus>{draft.focus.value}</p></div>
      {draft.shapes.length > 1 ? <label className="min-w-44 text-[10px] font-medium text-muted-foreground">Shape
        <select className={cn(CONTROL, "mt-1")} value={draft.shape ? termKey(draft.shape) : ""} onChange={(event) => {
          const selected = draft.shapes.find((shape) => termKey(shape.shape) === event.currentTarget.value); if (selected) onShapeRequest?.(selected.shape);
        }} data-form-shape-switcher>{draft.shapes.map((shape) => <option key={termKey(shape.shape)} value={termKey(shape.shape)}>{shape.label ?? termLabel(shape.shape)}</option>)}</select>
      </label> : null}
      <fieldset className="flex rounded-md border p-0.5" aria-label="Form mode">{(["view", "edit"] as const).map((choice) => <button key={choice} type="button" aria-pressed={localMode === choice} onClick={() => { if (onModeRequest) onModeRequest(choice); else setLocalMode(choice); }} className={cn("rounded px-2.5 py-1 text-xs capitalize text-muted-foreground", localMode === choice && "bg-primary text-primary-foreground")} data-form-mode-choice={choice}>{choice}</button>)}</fieldset>
    </div> : null}
    {draft.sub_forms_cut ? <p className="text-xs text-muted-foreground" data-form-parts-cut>This resource has too many nested parts to show them all. Some are listed without their own fields.</p> : null}
    {draft.validation?.length ? <div className="rounded-md border bg-card p-2" data-form-node-hints><p className="mb-1 text-[10px] font-medium text-muted-foreground">This resource as a whole</p><FormHints hints={draft.validation} /></div> : null}
    {draft.groups.map((group, gi) => <details key={`${group.kind}-${group.group ? termKey(group.group) : gi}`} open={group.kind !== "other"} className="group rounded-md border bg-card" data-form-group={group.kind}>
      <summary className="flex cursor-pointer list-none items-center gap-2 px-3 py-2 text-xs font-semibold [&::-webkit-details-marker]:hidden"><ChevronDown className="size-3.5 transition-transform group-open:rotate-180" />{group.label ?? (group.kind === "default" ? "Properties" : "Other properties")}<span className="ml-auto font-normal text-muted-foreground">{group.fields.length} {group.fields.length === 1 ? "field" : "fields"}</span></summary>
      <div className="divide-y border-t">{group.fields.map((field, fi) => field.hidden && !field.validation?.length ? null : <FieldRow key={`${field.property_shape ? termKey(field.property_shape) : field.path}-${fi}`} field={field} mode={localMode} onChange={(next) => updateField(gi, fi, next)} />)}</div>
    </details>)}
  </div>;
}

function FieldRow({ field, mode, onChange }: { field: FormField; mode: FormMode; onChange: (field: FormField) => void }) {
  const editing = mode === "edit" && isWritable(field) && !!field.widget.editor;
  const hintsId = React.useId();
  const row = React.useRef<HTMLDivElement>(null);
  /** For a button that its own click removes: the keyboard stays at the field. */
  const andStayHere = (change: () => void) => { change(); row.current?.focus(); };
  // The widget object is preserved when only values change. Depending on the whole field here
  // would rebuild `options` and erase a user's alternative.
  const options = React.useMemo(() => widgetChoiceOptions(field.widget, editing ? "edit" : "view"), [field.widget, editing]);
  const automatic = editing ? field.widget.editor : field.widget.viewer;
  const [widget, setWidget] = React.useState(automatic ?? options[0] ?? "");
  const [previousChoice, setPreviousChoice] = React.useState({ automatic, options });
  if (previousChoice.automatic !== automatic || previousChoice.options !== options) {
    setPreviousChoice({ automatic, options });
    setWidget(automatic ?? options[0] ?? "");
  }
  const addValue = (value: FormValue) => onChange({ ...field, values: [...field.values, value] });
  const updateValue = (index: number, value: FormValue) => { const values = field.values.slice(); values[index] = value; onChange({ ...field, values }); };
  const updateTerm = (index: number, term: TermRef) => updateValue(index, withTerm(field.values[index], term));
  const annotationsOf = (value: FormValue, index: number, edited: boolean) => <ValueAnnotations field={field} value={value} position={index + 1} onChange={edited ? (annotations) => updateValue(index, { ...value, annotations }) : undefined} onRemove={(annotations) => andStayHere(() => updateValue(index, { ...value, annotations }))} renderForm={(description, formMode, change) => <FormRenderer description={description} mode={edited ? formMode : "view"} showToolbar={false} onDescriptionChange={change} />} />;
  const minimum = field.constraints.min_count ?? (field.required ? 1 : 0);
  const values = editing && field.values.length === 0 ? [{ term: emptyTermFor(field, widget), placeholder: true }] : field.values;
  const hints = field.validation ?? [];
  const accessible = (value: FormValue): React.AriaAttributes => {
    const about = hintsForValue(field, value);
    return about.length === 0 ? {} : { "aria-invalid": about.some(isViolation), "aria-describedby": hintsId };
  };
  const viewKind = viewerKind(widget);
  const defaultValue = field.values.every((value) => value.placeholder) && field.default_value?.kind !== "bnode" ? field.default_value : undefined;
  return <div ref={row} role="group" aria-label={field.label} tabIndex={-1} className="grid gap-2 px-3 py-3 outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring md:grid-cols-[minmax(9rem,0.34fr)_minmax(0,1fr)]" data-form-field={field.label}>
    <div className="min-w-0"><div className="flex items-baseline gap-1.5"><span className="text-xs font-medium">{field.label}</span>{field.required ? <span className="text-destructive" title="Required" aria-label="required">*</span> : null}{field.inverse ? <span className="rounded bg-muted px-1 text-[9px] uppercase text-muted-foreground">incoming</span> : null}</div>{field.description ? <p className="mt-0.5 text-[11px] text-muted-foreground">{field.description}</p> : null}<p className="mt-1 truncate font-mono text-[9px] text-muted-foreground" title={field.path}>{field.path}</p></div>
    <div className="min-w-0 space-y-2">
      {options.length > 1 ? <label className="flex items-center justify-end gap-2 text-[10px] text-muted-foreground">Widget<select className="h-6 max-w-48 rounded border bg-background px-1.5 text-[10px]" value={widget} onChange={(event) => setWidget(event.currentTarget.value)} data-widget-switcher>{options.map((option) => <option key={option} value={option}>{dashName(option)}</option>)}</select></label> : null}
      {editing ? <div className="space-y-2" data-field-editor={editorKind(widget)}>{values.map((value, index) => <div key={`${field.path}-${index}`} className="space-y-1.5"><div className="flex items-start gap-1.5"><div className="min-w-0 flex-1"><EditorValue field={field} value={value} widget={widget} accessible={accessible(value)} onChange={(term) => updateTerm(index, term)} onValueChange={(next) => updateValue(index, next)} onCreate={(next) => andStayHere(() => updateValue(index, next))} /></div>{field.multi || value.nested || (!value.placeholder && value.term.kind === "bnode") ? <Button type="button" variant="ghost" size="sm" className="size-8 shrink-0 p-0" aria-label={`Remove ${field.label} value ${index + 1}`} onClick={() => andStayHere(() => onChange({ ...field, values: field.values.filter((_, i) => i !== index) }))} disabled={field.values.length <= minimum} data-remove-value><Trash2 className="size-3.5" /></Button> : null}</div>{annotationsOf(value, index, true)}</div>)}{field.multi ? <Button type="button" variant="outline" size="sm" onClick={() => addValue({ term: emptyTermFor(field, widget), placeholder: true })} data-add-value><Plus className="size-3.5" />Add value</Button> : null}{defaultValue ? <Button type="button" variant="outline" size="sm" onClick={() => andStayHere(() => onChange({ ...field, values: [withTerm(field.values[0], defaultValue)] }))} data-use-default>Use default: {termLabel(defaultValue)}</Button> : null}</div>
      : viewKind === "value-table" ? <ValueTable values={field.values} annotations={(value, index) => annotationsOf(value, index, false)} /> : field.values.length === 0 ? <p className="text-xs italic text-muted-foreground">No value</p> : <ul className="space-y-1.5" data-field-viewer={viewKind}>{field.values.map((value, index) => <li key={`${termKey(value.term)}-${index}`}><ViewerValue value={value} kind={viewKind} />{annotationsOf(value, index, false)}</li>)}</ul>}
      {field.computed ? <ComputedValues computed={field.computed} /> : null}
      <FormHints id={hintsId} hints={hints} />
    </div>
  </div>;
}

function EditorValue({ field, value, widget, accessible, onChange, onValueChange, onCreate }: { field: FormField; value: FormValue; widget: string; accessible: React.AriaAttributes; onChange: (term: TermRef) => void; onValueChange: (value: FormValue) => void; onCreate: (value: FormValue) => void }) {
  const kind = editorKind(widget); const term = value.term; const update = (next: string) => onChange({ ...term, value: next });
  if (kind === "nested" && value.nested) return <div className="rounded-md border bg-background p-2" data-nested-form><p className="mb-2 truncate font-mono text-[10px] text-muted-foreground">{value.label ? <span className="mr-1 font-sans font-medium text-foreground">{value.label}</span> : null}{term.kind === "bnode" ? `_:${term.value}` : term.value}</p><FormRenderer description={value.nested} mode="edit" showToolbar={false} onDescriptionChange={(nested) => onValueChange({ ...value, nested })} /></div>;
  const create = value.placeholder && creationKind(field, kind);
  const creator = create ? <CreateNode field={field} named={create === "iri"} accessible={accessible}
    onCreate={(next) => onCreate({ ...withTerm(value, next.term), ...next })} /> : null;
  if ((kind === "nested" || kind === "blank-node" || kind === "iri-ref") && term.kind === "bnode") {
    if (creator) return creator;
    return <p className="truncate py-1.5 font-mono text-xs" title={`_:${term.value}`} data-blank-node>
      {value.label ?? (term.value.startsWith("new-") ? "New unnamed node" : `_:${term.value}`)}
    </p>;
  }
  if (kind === "enum") { const allowed = field.constraints.in_values ?? []; return <select className={CONTROL} value={value.placeholder ? "" : termKey(term)} onChange={(event) => { if (event.currentTarget.value === "") { update(""); return; } const selected = allowed.find((candidate) => termKey(candidate) === event.currentTarget.value); if (selected) onChange(selected); }} aria-label={field.label} {...accessible}><option value="">Choose…</option>{!value.placeholder && !allowed.some((candidate) => termKey(candidate) === termKey(term)) ? <option value={termKey(term)}>{termLabel(term)} (not allowed)</option> : null}{allowed.map((candidate) => <option key={termKey(candidate)} value={termKey(candidate)}>{termLabel(candidate)}</option>)}</select>; }
  if (kind === "boolean") return <select className={CONTROL} value={normalizeBooleanLexical(term.value)} onChange={(event) => update(event.currentTarget.value)} aria-label={field.label} {...accessible}><option value="">Choose…</option><option value="true">True</option><option value="false">False</option></select>;
  if (kind === "lang-text" || kind === "lang-textarea" || (term.language !== undefined && (kind === "text" || kind === "textarea"))) return <div className="grid gap-1.5 sm:grid-cols-[minmax(0,1fr)_6rem_5.5rem]">{kind === "lang-textarea" || kind === "textarea" ? <textarea className={cn(CONTROL, "h-20 py-1.5")} value={term.value} onChange={(event) => update(event.currentTarget.value)} aria-label={field.label} lang={term.language || undefined} dir={term.direction} {...accessible} /> : <input className={CONTROL} value={term.value} onChange={(event) => update(event.currentTarget.value)} aria-label={field.label} lang={term.language || undefined} dir={term.direction} {...accessible} />}<input className={CONTROL} value={term.language ?? ""} onChange={(event) => onChange(withLanguage(term, event.currentTarget.value, field))} aria-label={`${field.label} language`} placeholder="lang" /><select className={CONTROL} value={term.direction ?? ""} onChange={(event) => onChange(withDirection(term, (event.currentTarget.value || undefined) as TextDirection | undefined))} disabled={!term.language} aria-label={`${field.label} text direction`}><option value="">no dir</option><option value="ltr">ltr</option><option value="rtl">rtl</option></select></div>;
  if (kind === "textarea") return <textarea className={cn(CONTROL, "h-20 py-1.5")} value={term.value} onChange={(event) => update(event.currentTarget.value)} aria-label={field.label} {...accessible} />;
  const type = kind === "date" ? "date" : kind === "datetime" ? "datetime-local" : "text";
  const change = (next: string) => update(kind === "datetime" ? dateTimeLexical(next, term.value) : next);
  const control = kind === "iri-ref"
    ? <IriInput className={CONTROL} value={term.value} constraints={field.constraints} label={field.label} accessible={accessible} onChange={(iri) => onChange({ kind: "iri", value: iri })} />
    : <input className={CONTROL} type={type} value={kind === "datetime" ? term.value.replace(/Z$/, "").slice(0, 16) : term.value} onChange={(event) => change(event.currentTarget.value)} aria-label={field.label} {...accessible} />;
  // Always wrapped: a label that comes or goes while typing must not remount the control.
  return <div className="space-y-1.5">{control}{value.label ? <p className="mt-0.5 truncate text-[11px] text-muted-foreground" data-value-label>{value.label}</p> : null}{creator}</div>;
}

function ViewerValue({ value, kind }: { value: FormValue; kind: ReturnType<typeof viewerKind> }) {
  if (kind === "nested" && value.nested) return <div className="rounded-md border bg-background p-2" data-nested-form>{value.label ? <p className="mb-1 text-xs font-medium" title={value.term.value}>{value.label}</p> : null}<FormRenderer description={value.nested} mode="view" showToolbar={false} /></div>;
  const term = value.term; const href = term.kind === "iri" ? safeHref(term.value) : null;
  if (kind === "hyperlink" && href) return <a href={href} target="_blank" rel="noreferrer" className="inline-flex max-w-full items-center gap-1 text-xs text-primary hover:underline" title={term.value}><span className="truncate">{value.label ?? termLabel(term)}</span><ExternalLink className="size-3" aria-hidden /></a>;
  if (kind === "image" && href) return <span className="text-xs"><a href={href} target="_blank" rel="noreferrer" className="text-primary hover:underline">{value.label ?? termLabel(term)}</a></span>;
  if (kind === "html") return <code lang={term.language} dir={term.direction} className="block whitespace-pre-wrap break-words rounded bg-muted px-2 py-1 text-xs">{term.value}</code>;
  return <span className={cn("break-all text-xs", term.kind !== "literal" && !value.label && "font-mono")} title={term.value}><bdi lang={term.language} dir={term.direction}>{value.label ?? (kind === "label" ? termLabel(term) : term.value)}</bdi>{term.language ? <span className="ml-1 text-[10px] text-muted-foreground">{languageTag(term)}</span> : null}</span>;
}
function ValueTable({ values, annotations }: {
  values: FormValue[];
  annotations: (value: FormValue, index: number) => React.ReactNode;
}) {
  return <div className="overflow-x-auto rounded-md border" data-value-table><table className="w-full text-left text-[11px]"><thead className="bg-muted text-muted-foreground"><tr><th className="px-2 py-1">Kind</th><th className="px-2 py-1">Value</th><th className="px-2 py-1">Language / datatype</th></tr></thead><tbody className="divide-y">{values.map((value, index) => <tr key={`${termKey(value.term)}-${index}`}><td className="px-2 py-1 font-mono">{value.term.kind}</td><td className="break-all px-2 py-1"><bdi title={value.term.value} lang={value.term.language} dir={value.term.direction}>{value.label ?? value.term.value}</bdi>{annotations(value, index)}</td><td className="break-all px-2 py-1 text-muted-foreground">{languageTag(value.term) || (value.term.datatype ?? "—")}</td></tr>)}</tbody></table></div>;
}
