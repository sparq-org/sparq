// [GPT-5.6] sq-lsp7k.1.2 — renderer dispatch over F1's chosen DASH widget IRIs.
import type { FormField, FormMode, TermRef, TextDirection, WidgetChoice } from "./form-description.js";

export type EditorKind = "text" | "lang-text" | "textarea" | "lang-textarea" | "boolean" |
  "date" | "datetime" | "enum" | "iri-ref" | "nested" | "blank-node";
export type ViewerKind = "label" | "literal" | "hyperlink" | "value-table" | "nested" |
  "image" | "html" | "term";

export function dashName(iri: string | undefined): string {
  if (!iri) return "";
  const boundary = Math.max(iri.lastIndexOf("#"), iri.lastIndexOf("/"));
  return boundary >= 0 ? iri.slice(boundary + 1) : iri;
}
const DASH = "http://datashapes.org/dash#";

export function editorKind(widgetIri: string | undefined): EditorKind {
  if (!widgetIri?.startsWith(DASH)) return "text";
  switch (widgetIri.slice(DASH.length)) {
    case "TextAreaEditor": case "RichTextEditor": return "textarea";
    case "TextFieldWithLangEditor": return "lang-text";
    case "TextAreaWithLangEditor": return "lang-textarea";
    case "BooleanSelectEditor": return "boolean";
    case "DatePickerEditor": return "date";
    case "DateTimePickerEditor": return "datetime";
    case "EnumSelectEditor": return "enum";
    case "AutoCompleteEditor": case "InstancesSelectEditor": case "URIEditor":
    case "SubClassEditor": return "iri-ref";
    case "DetailsEditor": return "nested";
    case "BlankNodeEditor": return "blank-node";
    default: return "text";
  }
}
export function viewerKind(widgetIri: string | undefined): ViewerKind {
  if (!widgetIri?.startsWith(DASH)) return "term";
  switch (widgetIri.slice(DASH.length)) {
    case "LabelViewer": case "URIViewer": case "LangStringViewer": return "label";
    case "LiteralViewer": return "literal";
    case "HyperlinkViewer": return "hyperlink";
    case "ValueTableViewer": return "value-table";
    case "DetailsViewer": case "BlankNodeViewer": return "nested";
    case "ImageViewer": return "image";
    case "HTMLViewer": return "html";
    default: return "term";
  }
}
export function widgetOptions(field: FormField, mode: FormMode): string[] {
  return widgetChoiceOptions(field.widget, mode);
}
export function widgetChoiceOptions(widget: WidgetChoice, mode: FormMode): string[] {
  const selected = mode === "edit" ? widget.editor : widget.viewer;
  const alternatives = mode === "edit" ? widget.editor_alternatives ?? [] : widget.viewer_alternatives ?? [];
  return [...new Set([selected, ...alternatives].filter((value): value is string => !!value))];
}
/** Canonical control value for all four valid `xsd:boolean` lexical forms. */
export function normalizeBooleanLexical(value: string): "true" | "false" | "" {
  if (value === "true" || value === "1") return "true";
  if (value === "false" || value === "0") return "false";
  return "";
}
const XSD = "http://www.w3.org/2001/XMLSchema#";
const RDF_LANG = "http://www.w3.org/1999/02/22-rdf-syntax-ns#langString";
const RDF_DIR_LANG = "http://www.w3.org/1999/02/22-rdf-syntax-ns#dirLangString";
/** A class choice may accompany either a link editor or a nested form. */
export function creationKind(field: FormField, editor: EditorKind): "iri" | "bnode" | undefined {
  if (!isWritable(field) || !["iri-ref", "nested", "blank-node"].includes(editor)) return;
  if (editor === "iri-ref" && !field.instantiable) return;
  const kinds = field.constraints.node_kind ?? [];
  if (!kinds.length || kinds.some((kind) => kind.includes("BlankNode"))) return "bnode";
  if (field.instantiable && kinds.some((kind) => kind.includes("IRI"))) return "iri";
}

export function emptyTermFor(field: FormField, widgetIri = field.widget.editor): TermRef {
  switch (editorKind(widgetIri)) {
    case "iri-ref": {
      const kinds = field.constraints.node_kind ?? [];
      const blankOnly = creationKind(field, "iri-ref") === "bnode"
        && kinds.length > 0 && !kinds.some((kind) => kind.includes("IRI"));
      return { kind: blankOnly ? "bnode" : "iri", value: "" };
    }
    case "blank-node": case "nested": {
      // A part that must have an IRI is typed; any other is created as an unnamed node.
      const kinds = field.constraints.node_kind ?? [];
      const named = kinds.length > 0 && !kinds.some((kind) => kind.includes("BlankNode"));
      return { kind: named ? "iri" : "bnode", value: "" };
    }
    case "boolean": return { kind: "literal", value: "", datatype: `${XSD}boolean` };
    case "date": return { kind: "literal", value: "", datatype: `${XSD}date` };
    case "datetime": return { kind: "literal", value: "", datatype: `${XSD}dateTime` };
    case "lang-text": case "lang-textarea": return { kind: "literal", value: "", datatype: RDF_LANG, language: field.constraints.language_in?.[0] ?? "" };
    case "enum": return { kind: "literal", value: "" };
    default: return { kind: "literal", value: "", datatype: field.constraints.datatype?.[0] };
  }
}

/**
 * Whether an edit of this field can be written: it is editable and its path is one
 * forward predicate. The host refuses edits to any other field, so it stays read-only.
 */
export function isWritable(field: FormField): boolean {
  return field.editable && !field.inverse && /^<[^<>]+>$/.test(field.path);
}

/**
 * The `xsd:dateTime` for a `datetime-local` control's value, which has no seconds and no
 * time zone. Keep the components the control cannot edit.
 */
export function dateTimeLexical(control: string, previous: string): string {
  if (control === "") return "";
  const zone = /(Z|[+-]\d{2}:\d{2})$/.exec(previous)?.[1] ?? "";
  const seconds = /T\d{2}:\d{2}(:\d{2}(?:\.\d+)?)(?:Z|[+-]\d{2}:\d{2})?$/.exec(previous)?.[1] ?? ":00";
  return control + (/T\d{2}:\d{2}$/.test(control) ? seconds : "") + zone;
}

/** `term` with a language tag, or without one where the field also takes plain text. */
export function withLanguage(term: TermRef, language: string, field: FormField): TermRef {
  const plain = language === "" && field.constraints.datatype?.includes(`${XSD}string`);
  return plain
    ? { kind: "literal", value: term.value }
    : withDirection({ kind: "literal", value: term.value, language }, language ? term.direction : undefined);
}

/** `term`, which has a language tag, with a base direction or without one. */
export function withDirection(term: TermRef, direction: TextDirection | undefined): TermRef {
  const { value, language } = term;
  return direction
    ? { kind: "literal", value, datatype: RDF_DIR_LANG, language, direction }
    : { kind: "literal", value, datatype: RDF_LANG, language };
}
