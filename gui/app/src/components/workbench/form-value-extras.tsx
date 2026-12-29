"use client";
// What a form shows around a value: its RDF 1.2 annotations, the values sh:values computes
// next to it, and the control that creates a node.
import * as React from "react";
import { MessageSquarePlus, Plus, Trash2 } from "lucide-react";

import { Button } from "@/components/ui/button";
import { newAnnotation, newBlankNode } from "@/lib/form-draft";
import {
  termKey,
  termLabel,
  type ComputedValues as Computed,
  type FormDescription,
  type FormField,
  type FormMode,
  type FormValue,
} from "@/lib/form-description";

type RenderForm = (
  description: FormDescription,
  mode: FormMode,
  onChange?: (next: FormDescription) => void,
) => React.ReactNode;

export function ValueAnnotations({ field, value, position, onChange, onRemove, renderForm }: {
  field: FormField;
  value: FormValue;
  /** Which value of the field this is, counted from 1. */
  position: number;
  /** Absent where the form is only displayed. */
  onChange?: (annotations: FormDescription[]) => void;
  onRemove: (annotations: FormDescription[]) => void;
  /** Passed in, because the renderer of forms also renders this. */
  renderForm: RenderForm;
}) {
  const annotations = value.annotations ?? [];
  const canAdd = onChange && field.annotation_shape && !value.placeholder;
  const missing = field.annotation_required && !value.placeholder && annotations.length === 0;
  if (annotations.length === 0 && !canAdd && !missing) return null;
  const of = `${field.label} value ${position}`;
  return (
    <div className="ml-2 space-y-1.5 border-l-2 pl-2" data-form-annotations>
      {missing ? <p className="text-xs text-muted-foreground">This value needs an annotation.</p> : null}
      {annotations.map((annotation, index) => {
        const { focus, label } = annotation;
        const name = label ?? (focus.kind === "bnode" ? null : termLabel(focus));
        // The host hides the current link in the Other properties group.
        const shared = annotation.groups.some((group) => group.fields.some((field) =>
          field.path === "<http://www.w3.org/1999/02/22-rdf-syntax-ns#reifies>" &&
          field.values.length > (group.kind === "other" ? 0 : 1)));
        return (
          <section
            key={termKey(focus)} aria-label={`Annotation ${index + 1} of ${of}`}
            className="rounded-md border bg-background p-2" data-form-annotation
          >
            <div className="flex items-center gap-2 text-[10px] text-muted-foreground">
              <span className="min-w-0 flex-1 truncate" title={focus.value}>
                Annotation{name ? <span className="font-mono"> {name}</span> : null}
              </span>
              {onChange ? (
                <Button
                  type="button" variant="ghost" size="sm" className="h-6 px-1.5"
                  aria-label={`Remove annotation ${index + 1} of ${of}`}
                  onClick={() => onRemove(annotations.filter((other) => other !== annotation))}
                  data-remove-annotation
                >
                  <Trash2 className="size-3" />
                </Button>
              ) : null}
            </div>
            {shared ? (
              <p className="text-xs text-muted-foreground" data-shared-annotation>
                This annotation also describes another triple. Removing it here keeps its other fields.
              </p>
            ) : null}
            {annotation.groups.length > 0 || annotation.validation?.length ? (
              <div className="mt-1.5">
                {renderForm(annotation, annotation.mode, onChange && ((next) =>
                  onChange(annotations.map((other) => (other === annotation ? next : other)))))}
              </div>
            ) : null}
          </section>
        );
      })}
      {canAdd ? (
        <Button
          type="button" variant="ghost" size="sm" className="h-6 px-1.5 text-[11px]"
          aria-label={`Annotate ${of}`}
          onClick={() => onChange([...annotations, newAnnotation()])}
          data-add-annotation
        >
          <MessageSquarePlus className="size-3" />Annotate
        </Button>
      ) : null}
    </div>
  );
}

export function ComputedValues({ computed }: { computed: Computed }) {
  return (
    <div className="rounded-md border border-dashed p-2 text-xs" data-form-computed>
      <p className="text-[10px] font-medium text-muted-foreground">Computed, not stored</p>
      {computed.error ? (
        <p className="break-words text-destructive" data-form-computed-error>
          Could not be computed: {computed.error}
        </p>
      ) : computed.values.length === 0 ? (
        <p className="italic text-muted-foreground">No value</p>
      ) : (
        <ul className="space-y-0.5">
          {computed.values.map(({ term, label }, index) => (
            <li
              key={index} className="break-all" title={term.value}
              lang={term.language} dir={term.direction}
            >
              {label ?? termLabel(term)}
            </li>
          ))}
        </ul>
      )}
      {computed.cut ? (
        <p className="text-muted-foreground" data-form-computed-cut>
          Only the first {computed.values.length} values are shown.
        </p>
      ) : null}
    </div>
  );
}

/** Creates a resource of a class the field allows. */
export function CreateNode({ field, named, accessible, onCreate }: {
  field: FormField;
  named: boolean;
  accessible: React.AriaAttributes;
  onCreate: (value: FormValue) => void;
}) {
  const [picked, setPicked] = React.useState("");
  const [iri, setIri] = React.useState("");
  const { classes, cut } = field.instantiable ?? { classes: [], cut: false };
  if (field.instantiable && classes.length === 0) {
    return (
      <p className="py-1.5 text-xs text-muted-foreground" data-form-no-class {...accessible}>
        {cut ? "No concrete class was found before the search limit."
          : "Nothing can be created here. This field has no concrete class."}
      </p>
    );
  }
  const choice = classes.find((candidate) => termKey(candidate.class) === picked) ?? classes[0];
  return (
    <div className="space-y-1">
      <div className="flex flex-wrap items-center gap-1.5">
        {named ? (
          <input
            className="h-8 min-w-0 flex-1 rounded-md border bg-background px-2 text-xs"
            placeholder="IRI for the new resource" aria-label={`New ${field.label} IRI`}
            spellCheck={false} value={iri} onChange={(event) => setIri(event.currentTarget.value)}
          />
        ) : null}
        {classes.length > 1 ? (
          <select
            className="h-8 min-w-0 max-w-full rounded-md border bg-background px-2 text-xs outline-none focus-visible:ring-2 focus-visible:ring-ring"
            value={termKey(choice.class)}
            onChange={(event) => setPicked(event.currentTarget.value)}
            aria-label={`Class of the new ${field.label}`}
            data-form-class-picker
          >
            {classes.map((candidate) => (
              <option key={termKey(candidate.class)} value={termKey(candidate.class)}>
                {candidate.label ?? termLabel(candidate.class)}
              </option>
            ))}
          </select>
        ) : choice ? (
          <span className="text-xs" title={choice.class.value}>{choice.label ?? termLabel(choice.class)}</span>
        ) : null}
        <Button
          type="button" variant="outline" size="sm"
          disabled={named && !iri.trim()}
          onClick={() => onCreate({
            term: named ? { kind: "iri", value: iri.trim() } : newBlankNode(),
            ...(choice ? { instance_of: choice.class } : {}),
          })}
          data-create-node {...accessible}
        >
          <Plus className="size-3.5" />Create {field.label}
        </Button>
      </div>
      {cut ? (
        <p className="text-[11px] text-muted-foreground">
          Only the first {classes.length} classes are listed.
        </p>
      ) : null}
    </div>
  );
}
