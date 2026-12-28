"use client";

// (#2700) The form for one part of the pattern. It can make every edit the canvas can, so the
// drawing is never needed: add nodes and links, choose classes and predicates by what occurs in
// the store, filter values, and move statements between the required, optional and either/or
// parts.

import * as React from "react";
import { ArrowLeftRight, Plus, Trash2, X } from "lucide-react";
import type { SparqlBinding } from "@sparq/client";

import {
  endCaption,
  modelCaptions,
  predicateCaption,
  termCaption,
  type Selection,
} from "@/components/workbench/builder-canvas";
import {
  CheckedField,
  FIELD,
  IriField,
  IriPicker,
  PartSelect,
  useRows,
  ValueField,
  type PickerSource,
} from "@/components/workbench/builder-fields";
import { Button } from "@/components/ui/button";
import {
  addClass,
  addFilter,
  addLink,
  addNode,
  classesOf,
  freeName,
  moveToNewGroup,
  nameFromIri,
  nameProblem,
  removeFilter,
  removeNode,
  removeStatement,
  renameVariable,
  REQUIRED,
  setNodeTerm,
  updateFilter,
  updateStatement,
  type BuilderFilter,
  type BuilderModel,
  type BuilderNode,
  type CompareOperator,
  type Condition,
  type FilterValue,
  type PredicateTerm,
  type Statement,
} from "@/lib/builder-model";
import {
  betweenChoicesQuery,
  classChoicesQuery,
  describeContext,
  isOrdered,
  mergeSuggestions,
  nodeContext,
  predicateChoicesQuery,
  readShapeProperties,
  readValueTypes,
  shapePropertiesQuery,
  valueTypesQuery,
  type NodeContext,
  type ShapeProperty,
  type ValueType,
} from "@/lib/builder-schema";
import { shortIri, XSD } from "@/lib/builder-sparql";
import { bounded, type Bounded } from "@/lib/explore-query";
import { countedIris } from "@/lib/overview-model";

export type Edit = (change: (model: BuilderModel) => BuilderModel, tag?: string) => void;

const MAX_CHOICES = 200;
const MAX_SHAPE_ROWS = 500;
const NO_ROWS: SparqlBinding[] = [];
/** Properties the SHACL shapes in the store declare for a class. */
type Shapes = Bounded<ShapeProperty>;
const NO_SHAPES: Shapes = { rows: [], truncated: false };
const shapesNote = ({ truncated }: Shapes) =>
  truncated ? `The shapes for this class say more than is read here (first ${MAX_SHAPE_ROWS} statements).` : undefined;

interface EditorProps {
  model: BuilderModel;
  source: PickerSource;
  edit: Edit;
  select: (selection: Selection) => void;
}

export function BuilderInspector({ selection, ...props }: EditorProps & { selection: Selection }) {
  const { model } = props;
  if (selection?.kind === "node") {
    const node = model.nodes.find((n) => n.id === selection.id);
    if (node) return <NodeEditor key={node.id} node={node} {...props} />;
  }
  if (selection?.kind === "link") {
    const link = model.statements.find((s) => s.id === selection.id);
    if (link?.kind === "link") return <LinkEditor key={link.id} link={link} {...props} />;
  }
  return <NewNode {...props} />;
}

// ── Choices from the store ──────────────────────────────────────────────────────────────────

function useClassChoices(source: PickerSource, context: NodeContext, shapes: Shapes) {
  const state = useRows(source, classChoicesQuery(source.scope, context, MAX_CHOICES + 1));
  return React.useMemo(() => {
    const observed = bounded(countedIris(state.data ?? NO_ROWS, "c"), MAX_CHOICES);
    const declared = shapes.rows.flatMap((s) =>
      context.kind === "reached" && s.path === context.predicate && s.class !== undefined
        ? [{ iri: s.class, name: s.name }]
        : [],
    );
    return { state, truncated: observed.truncated, suggestions: mergeSuggestions(observed, declared) };
  }, [state, shapes, context]);
}

function usePredicateChoices(source: PickerSource, query: string, shapes: Shapes) {
  const state = useRows(source, query);
  return React.useMemo(() => {
    const observed = bounded(countedIris(state.data ?? NO_ROWS, "p"), MAX_CHOICES);
    const declared = shapes.rows.map((s) => ({ iri: s.path, name: s.name }));
    return { state, truncated: observed.truncated, suggestions: mergeSuggestions(observed, declared) };
  }, [state, shapes]);
}

/** What the SHACL shapes in the store say about a class (nothing without a class). */
function useShapes(source: PickerSource, classIri: string | null): Shapes {
  const { data } = useRows(source, classIri === null ? null : shapePropertiesQuery(classIri, MAX_SHAPE_ROWS + 1));
  return React.useMemo(() => {
    if (classIri === null) return NO_SHAPES;
    const { rows, truncated } = bounded(data ?? NO_ROWS, MAX_SHAPE_ROWS);
    return { rows: readShapeProperties(rows), truncated };
  }, [classIri, data]);
}

/** A context that only changes when what it says does, so typing elsewhere re-reads nothing. */
function useContextOf(model: BuilderModel, id: string, options?: Parameters<typeof nodeContext>[2]): NodeContext {
  const key = JSON.stringify(nodeContext(model, id, options));
  return React.useMemo(() => JSON.parse(key) as NodeContext, [key]);
}

const classOfContext = (context: NodeContext) => (context.kind === "class" ? context.iri : null);

// ── Panels ──────────────────────────────────────────────────────────────────────────────────

function Section({ title, children, ...rest }: { title: string } & React.ComponentProps<"section">) {
  return (
    <section aria-label={title} className="space-y-1.5" {...rest}>
      <h4 className="text-[11px] font-medium text-muted-foreground">{title}</h4>
      {children}
    </section>
  );
}

const ANYWHERE: NodeContext = { kind: "any" };

/** Shown when nothing is selected: the ways to put something on the canvas. */
function NewNode({ source, edit, select, model }: EditorProps) {
  const classes = useClassChoices(source, ANYWHERE, NO_SHAPES);
  const add = (term: BuilderNode["term"], classIri?: string) => {
    // Beside what is there, so that a new start does not land under an old one.
    const added = addNode(model, term, { x: 40, y: 40 });
    const next = classIri === undefined ? added.model : addClass(added.model, added.id, classIri);
    edit(() => next);
    select({ kind: "node", id: added.id });
  };
  const variable = (wish: string) => ({ kind: "variable", name: freeName(model, wish) }) as const;
  return (
    <div className="space-y-3" data-builder-start>
      <Section title="Add resources of a class">
        <IriPicker
          label="Class"
          context={describeContext(ANYWHERE)}
          suggestions={classes.suggestions}
          state={classes.state}
          truncated={classes.truncated}
          onPick={(iri) => add(variable(nameFromIri(iri)), iri)}
        />
      </Section>
      <Section title="Or add">
        <div className="flex flex-wrap gap-1.5">
          <Button size="sm" variant="outline" onClick={() => add(variable("x"))}>
            <Plus className="size-3.5" /> A variable
          </Button>
          <Button size="sm" variant="outline" onClick={() => add({ kind: "iri", iri: "" })}>
            <Plus className="size-3.5" /> A fixed value
          </Button>
        </div>
      </Section>
    </div>
  );
}

function PanelHead({ title, onRemove, removeLabel, onDone }: { title: string; onRemove: () => void; removeLabel: string; onDone: () => void }) {
  return (
    <div className="flex items-center gap-1">
      <h3 className="min-w-0 flex-1 truncate font-mono text-xs font-medium" title={title}>
        {title}
      </h3>
      <Button size="sm" variant="ghost" onClick={onRemove} aria-label={removeLabel} title={removeLabel}>
        <Trash2 className="size-3.5" />
      </Button>
      <Button size="sm" variant="ghost" onClick={onDone}>
        Done
      </Button>
    </div>
  );
}

function NodeEditor({ node, model, source, edit, select }: EditorProps & { node: BuilderNode }) {
  const caption = React.useMemo(() => modelCaptions(model), [model]);
  const { term } = node;
  const variable = term.kind === "variable" ? term.name : null;
  // What comes next is usually a link for a resource, and a filter for a value.
  const isResource = classesOf(model, node.id).length > 0;
  const filters =
    variable === null ? null : <Filters variable={variable} node={node} model={model} source={source} edit={edit} />;
  return (
    <div className="space-y-3" data-builder-node>
      <PanelHead
        title={termCaption(term, caption)}
        removeLabel="Remove this node"
        onRemove={() => {
          edit((m) => removeNode(m, node.id));
          select(null);
        }}
        onDone={() => select(null)}
      />
      <div className="flex items-start gap-1.5">
        <label className="flex flex-col gap-0.5 text-[11px] text-muted-foreground">
          This is
          <select
            className={FIELD}
            value={variable === null ? "value" : "variable"}
            onChange={(e) => {
              const next = e.currentTarget.value;
              edit((m) =>
                setNodeTerm(
                  m,
                  node.id,
                  next === "variable" ? { kind: "variable", name: freeName(m, "x") } : { kind: "iri", iri: "" },
                ),
              );
            }}
            data-node-kind
          >
            <option value="variable">a variable</option>
            <option value="value">a fixed value</option>
          </select>
        </label>
        {variable === null ? null : (
          <CheckedField
            label="Name"
            value={variable}
            className="flex-1"
            commit={(text) => {
              const name = text.trim().replace(/^[?$]/, "");
              const problem = nameProblem(model, name, variable);
              if (problem !== null) return { problem };
              edit((m) => renameVariable(m, variable, name), `name ${node.id}`);
              return { value: name };
            }}
            data-variable-name
          />
        )}
      </div>
      {term.kind === "variable" ? null : (
        <ValueField
          label="Value"
          value={term as FilterValue}
          onChange={(value) => edit((m) => setNodeTerm(m, node.id, value), `value ${node.id}`)}
        />
      )}
      {isResource ? null : filters}
      {term.kind === "literal" ? null : (
        <>
          <Classes node={node} model={model} source={source} edit={edit} />
          <AddLink node={node} model={model} source={source} edit={edit} />
          <Links node={node} model={model} select={select} caption={caption} />
        </>
      )}
      {isResource ? filters : null}
    </div>
  );
}

function Classes({ node, model, source, edit }: Omit<EditorProps, "select"> & { node: BuilderNode }) {
  const [open, setOpen] = React.useState(false);
  const stated = model.statements.filter((s) => s.kind === "class" && s.node === node.id);
  return (
    <Section title="Class">
      <ul className="space-y-1">
        {stated.map((s) =>
          s.kind === "class" ? (
            <li key={s.id} className="flex flex-wrap items-center gap-1.5 text-xs" data-node-class={s.iri}>
              <span className="min-w-0 truncate rounded bg-muted px-1.5 py-0.5" title={s.iri}>
                {shortIri(s.iri)}
              </span>
              <button
                type="button"
                className="rounded p-1 text-muted-foreground hover:bg-accent/40"
                aria-label={`Remove class ${shortIri(s.iri)}`}
                onClick={() => edit((m) => removeStatement(m, s.id))}
              >
                <X className="size-3" aria-hidden />
              </button>
              <StatementPart statement={s} model={model} edit={edit} />
            </li>
          ) : null,
        )}
      </ul>
      {open ? (
        <ClassChoices
          node={node}
          model={model}
          source={source}
          onPick={(iri) => {
            edit((m) => addClass(m, node.id, iri));
            setOpen(false);
          }}
        />
      ) : (
        <Button size="sm" variant="outline" onClick={() => setOpen(true)}>
          <Plus className="size-3.5" /> Class
        </Button>
      )}
    </Section>
  );
}

function ClassChoices({
  node,
  model,
  source,
  onPick,
}: {
  node: BuilderNode;
  model: BuilderModel;
  source: PickerSource;
  onPick: (iri: string) => void;
}) {
  const context = useContextOf(model, node.id, { ignoreClass: true });
  const shapes = useShapes(source, context.kind === "reached" ? context.from : null);
  const { state, truncated, suggestions } = useClassChoices(source, context, shapes);
  return (
    <IriPicker
      label="Class"
      context={describeContext(context)}
      suggestions={suggestions}
      note={shapesNote(shapes)}
      state={state}
      truncated={truncated}
      onPick={onPick}
      autoFocus
    />
  );
}

const NEW = "new";

function AddLink({ node, model, source, edit }: Omit<EditorProps, "select"> & { node: BuilderNode }) {
  const [direction, setDirection] = React.useState<"out" | "in">("out");
  const [other, setOther] = React.useState(NEW);
  const caption = React.useMemo(() => modelCaptions(model), [model]);
  const own = useContextOf(model, node.id);
  const far = useContextOf(model, other === NEW ? "" : other);
  const shapes = useShapes(source, direction === "out" && other === NEW ? classOfContext(own) : null);
  const [from, to] = direction === "out" ? [own, far] : [far, own];
  const query =
    other === NEW
      ? predicateChoicesQuery(source.scope, own, direction, MAX_CHOICES + 1)
      : betweenChoicesQuery(source.scope, from, to, MAX_CHOICES + 1);
  const { state, truncated, suggestions } = usePredicateChoices(source, query, shapes);

  const link = (predicate: PredicateTerm) => {
    setOther(NEW);
    if (direction === "out") {
      edit((m) => addLink(m, node.id, other === NEW ? null : other, predicate).model);
      return;
    }
    edit((m) => {
      if (other !== NEW) return addLink(m, other, node.id, predicate).model;
      const name = freeName(m, predicate.kind === "iri" ? `${nameFromIri(predicate.iri)}_of` : "source");
      const start = addNode(m, { kind: "variable", name }, { x: node.x, y: node.y + 100 });
      return addLink(start.model, start.id, node.id, predicate).model;
    });
  };

  return (
    <Section title="Add a link" data-add-link>
      <div className="flex flex-wrap items-center gap-1.5">
        <select
          className={FIELD}
          aria-label="Direction"
          value={direction}
          onChange={(e) => setDirection(e.currentTarget.value as "out" | "in")}
          data-link-direction
        >
          <option value="out">from here to</option>
          <option value="in">to here from</option>
        </select>
        <select className={FIELD} aria-label="Other node" value={other} onChange={(e) => setOther(e.currentTarget.value)} data-link-other>
          <option value={NEW}>a new variable</option>
          {model.nodes
            .filter((n) => direction === "out" || n.term.kind !== "literal")
            .map((n) => (
              <option key={n.id} value={n.id}>
                {n.id === node.id ? "itself" : termCaption(n.term, caption)}
              </option>
            ))}
        </select>
      </div>
      <IriPicker
        label="Predicate"
        context={other === NEW ? describeContext(own) : "between these two, by statement"}
        suggestions={suggestions}
        note={shapesNote(shapes)}
        state={state}
        truncated={truncated}
        onPick={(iri) => link({ kind: "iri", iri })}
      />
      <Button
        size="sm"
        variant="ghost"
        onClick={() => link({ kind: "variable", name: freeName(model, "predicate") })}
      >
        Any predicate, as a variable
      </Button>
    </Section>
  );
}

function Links({
  node,
  model,
  select,
  caption,
}: Pick<EditorProps, "model" | "select"> & { node: BuilderNode; caption: (iri: string) => string }) {
  const links = model.statements.filter((s) => s.kind === "link").filter((s) => s.from === node.id || s.to === node.id);
  if (links.length === 0) return null;
  return (
    <Section title="Links">
      <ul>
        {links.map((s) => {
          const text = `${endCaption(model, s.from, caption)} ${predicateCaption(s, caption)} ${endCaption(model, s.to, caption)}`;
          return (
            <li key={s.id}>
              <button
                type="button"
                className="w-full truncate rounded px-1.5 py-0.5 text-left font-mono text-[11px] hover:bg-accent/40 focus-visible:outline-2 focus-visible:outline-ring"
                onClick={() => select({ kind: "link", id: s.id })}
              >
                {text}
              </button>
            </li>
          );
        })}
      </ul>
    </Section>
  );
}

function StatementPart({ statement, model, edit }: { statement: Statement; model: BuilderModel; edit: Edit }) {
  const moveTo = (kind: "optional" | "union") => () => edit((m) => moveToNewGroup(m, statement.id, kind));
  return (
    <>
      <PartSelect
        model={model}
        value={statement.group}
        onChange={(group) => edit((m) => updateStatement(m, statement.id, { group }))}
      />
      {statement.group === REQUIRED ? (
        <>
          <Button size="sm" variant="ghost" onClick={moveTo("optional")}>
            Make optional
          </Button>
          <Button size="sm" variant="ghost" onClick={moveTo("union")}>
            Make either/or
          </Button>
        </>
      ) : null}
    </>
  );
}

function LinkEditor({ link, model, source, edit, select }: EditorProps & { link: Extract<Statement, { kind: "link" }> }) {
  const caption = React.useMemo(() => modelCaptions(model), [model]);
  const from = useContextOf(model, link.from, { ignoreLink: link.id });
  const to = useContextOf(model, link.to, { ignoreLink: link.id });
  const shapes = useShapes(source, classOfContext(from));
  const query = betweenChoicesQuery(source.scope, from, to, MAX_CHOICES + 1);
  const { state, truncated, suggestions } = usePredicateChoices(source, query, shapes);
  const { predicate } = link;
  const name = predicate?.kind === "variable" ? predicate.name : null;
  const target = model.nodes.find((n) => n.id === link.to);
  return (
    <div className="space-y-3" data-builder-link>
      <PanelHead
        title={`${endCaption(model, link.from, caption)} ${predicateCaption(link, caption)} ${endCaption(model, link.to, caption)}`}
        removeLabel="Remove this link"
        onRemove={() => {
          edit((m) => removeStatement(m, link.id));
          select(null);
        }}
        onDone={() => select(null)}
      />
      <div className="flex flex-wrap items-center gap-1.5">
        <StatementPart statement={link} model={model} edit={edit} />
        <Button
          size="sm"
          variant="outline"
          disabled={target?.term.kind === "literal"}
          title={target?.term.kind === "literal" ? "A link cannot start at a literal value" : undefined}
          onClick={() => edit((m) => updateStatement(m, link.id, { reverse: true }))}
        >
          <ArrowLeftRight className="size-3.5" /> Reverse
        </Button>
      </div>
      {name === null ? null : (
        <>
          <CheckedField
            label="Predicate variable"
            value={name}
            commit={(text) => {
              const next = text.trim().replace(/^[?$]/, "");
              const problem = nameProblem(model, next, name);
              if (problem !== null) return { problem };
              edit((m) => renameVariable(m, name, next), `name ${link.id}`);
              return { value: next };
            }}
          />
          <Filters variable={name} node={null} model={model} source={source} edit={edit} />
        </>
      )}
      <Section title={name === null ? "Predicate" : "Or a fixed predicate"}>
        <IriPicker
          label="Predicate"
          context="between these two, by statement"
          suggestions={suggestions}
          note={shapesNote(shapes)}
          state={state}
          truncated={truncated}
          chosen={predicate?.kind === "iri" ? predicate.iri : null}
          onPick={(iri) => edit((m) => updateStatement(m, link.id, { predicate: { kind: "iri", iri } }))}
        />
        {name === null ? (
          <Button
            size="sm"
            variant="ghost"
            onClick={() =>
              edit((m) =>
                updateStatement(m, link.id, { predicate: { kind: "variable", name: freeName(m, "predicate") } }),
              )
            }
          >
            Any predicate, as a variable
          </Button>
        ) : null}
      </Section>
    </div>
  );
}

// ── Filters ─────────────────────────────────────────────────────────────────────────────────

const OPERATORS: Record<CompareOperator, string> = {
  "=": "is",
  "!=": "is not",
  "<": "is less than",
  "<=": "is at most",
  ">": "is more than",
  ">=": "is at least",
};

const CONDITIONS = [
  ...Object.entries(OPERATORS).map(([operator, label]) => ({ id: `compare ${operator}`, label })),
  { id: "text contains", label: "contains the text" },
  { id: "text starts", label: "starts with" },
  { id: "text ends", label: "ends with" },
  { id: "language", label: "is in the language" },
  { id: "datatype", label: "has the datatype" },
  { id: "bound yes", label: "is present" },
  { id: "bound no", label: "is missing" },
];

function conditionId(c: Condition): string {
  if (c.kind === "compare") return `compare ${c.operator}`;
  if (c.kind === "text") return `text ${c.match}`;
  if (c.kind === "bound") return c.present ? "bound yes" : "bound no";
  return c.kind;
}

/** A value to start a comparison with, of the type most values here have. */
function firstValue(types: readonly ValueType[]): FilterValue {
  const [main] = types;
  if (!main) return { kind: "literal", value: "" };
  if (main.language !== undefined) return { kind: "literal", value: "", language: main.language };
  if (main.datatype === `${XSD}string`) return { kind: "literal", value: "" };
  if (main.datatype === `${XSD}boolean`) return { kind: "literal", value: "true", datatype: main.datatype };
  return { kind: "literal", value: "", datatype: main.datatype };
}

function conditionOf(id: string, previous: Condition | null, types: readonly ValueType[]): Condition {
  const [kind, detail] = id.split(" ");
  switch (kind) {
    case "compare": {
      const operator = detail as CompareOperator;
      return { kind: "compare", operator, value: previous?.kind === "compare" ? previous.value : firstValue(types) };
    }
    case "text":
      return {
        kind: "text",
        match: detail as "contains" | "starts" | "ends",
        text: previous?.kind === "text" ? previous.text : "",
        ignoreCase: previous?.kind === "text" ? previous.ignoreCase : true,
      };
    case "language":
      return { kind: "language", range: types.find((t) => t.language !== undefined)?.language ?? "" };
    case "datatype":
      return { kind: "datatype", iri: types[0]?.datatype ?? "" };
    default:
      return { kind: "bound", present: detail === "yes" };
  }
}

const MAX_VALUE_TYPES = 12;

function Filters({
  variable,
  node,
  model,
  source,
  edit,
}: Omit<EditorProps, "select"> & {
  variable: string;
  /** Null for a variable in the place of a predicate. */
  node: BuilderNode | null;
}) {
  const context = useContextOf(model, node?.id ?? "");
  // Only what a link reaches can be a literal; a node with a class is a resource.
  const reads = node !== null && context.kind === "reached";
  const { data, pending } = useRows(source, reads ? valueTypesQuery(source.scope, context, MAX_VALUE_TYPES + 1) : null);
  const { rows: types, truncated } = React.useMemo(
    () => bounded(reads ? readValueTypes(data ?? NO_ROWS) : [], MAX_VALUE_TYPES),
    [reads, data],
  );
  const filters = model.filters.filter((f) => f.variable === variable);
  const start: Condition = isOrdered(types[0]?.datatype ?? "")
    ? { kind: "compare", operator: ">=", value: firstValue(types) }
    : { kind: "text", match: "contains", text: "", ignoreCase: true };
  return (
    <Section title="Filters" data-filters>
      {types.length > 0 ? (
        <p className="text-[11px] text-muted-foreground" data-value-types>
          Values here:{" "}
          {types
            .map((t) => `${t.language === undefined ? shortIri(t.datatype) : `text @${t.language}`} (${t.count.toLocaleString()})`)
            .join(", ")}
          {truncated ? ", and more" : ""}
        </p>
      ) : null}
      {filters.map((f) => (
        <FilterEditor key={f.id} filter={f} model={model} types={types} edit={edit} />
      ))}
      <Button
        size="sm"
        variant="outline"
        disabled={reads && pending && source.reader !== null}
        onClick={() => {
          // In the part that gives the variable its value, where leaving it out is still possible.
          const part = model.statements.find((s) => s.kind === "link" && node !== null && s.to === node.id)?.group;
          edit((m) => addFilter(m, variable, start, part ?? REQUIRED));
        }}
      >
        <Plus className="size-3.5" /> Filter
      </Button>
    </Section>
  );
}

function FilterEditor({
  filter,
  model,
  types,
  edit,
}: {
  filter: BuilderFilter;
  model: BuilderModel;
  types: readonly ValueType[];
  edit: Edit;
}) {
  const { condition } = filter;
  const set = (next: Condition) => edit((m) => updateFilter(m, filter.id, { condition: next }), `filter ${filter.id}`);
  return (
    <fieldset className="space-y-1.5 rounded-md border p-1.5" data-filter>
      <legend className="sr-only">Filter on ?{filter.variable}</legend>
      <div className="flex items-center gap-1.5">
        <select
          className={`${FIELD} flex-1`}
          aria-label={`Condition on ?${filter.variable}`}
          value={conditionId(condition)}
          onChange={(e) => set(conditionOf(e.currentTarget.value, condition, types))}
          data-filter-condition
        >
          {CONDITIONS.map((c) => (
            <option key={c.id} value={c.id}>
              {c.label}
            </option>
          ))}
        </select>
        <button
          type="button"
          className="rounded p-1 text-muted-foreground hover:bg-accent/40"
          aria-label={`Remove the filter on ?${filter.variable}`}
          onClick={() => edit((m) => removeFilter(m, filter.id))}
        >
          <X className="size-3" aria-hidden />
        </button>
      </div>
      {condition.kind === "compare" ? (
        <ValueField label="Value" value={condition.value} onChange={(value) => set({ ...condition, value })} />
      ) : null}
      {condition.kind === "text" ? (
        <>
          <CheckedField
            label="Text"
            value={condition.text}
            commit={(text) => {
              set({ ...condition, text });
              return { value: text };
            }}
            data-value
          />
          <label className="flex items-center gap-1.5 text-[11px]">
            <input
              type="checkbox"
              checked={condition.ignoreCase}
              onChange={(e) => set({ ...condition, ignoreCase: e.currentTarget.checked })}
            />
            Upper and lower case are the same
          </label>
        </>
      ) : null}
      {condition.kind === "language" ? (
        <CheckedField
          label="Language, for example en (* for any)"
          value={condition.range}
          commit={(text) => {
            set({ ...condition, range: text.trim() });
            return { value: text.trim() };
          }}
          data-value
        />
      ) : null}
      {condition.kind === "datatype" ? (
        <IriField label="Datatype" value={condition.iri} commit={(iri) => set({ ...condition, iri })} data-value />
      ) : null}
      <PartSelect
        model={model}
        value={filter.group}
        onChange={(group) => edit((m) => updateFilter(m, filter.id, { group }))}
      />
    </fieldset>
  );
}
