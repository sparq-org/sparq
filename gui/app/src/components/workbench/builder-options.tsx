"use client";

// (#2700) What the query returns: columns or a summary, order, limit, duplicates, and which graph
// it reads.

import * as React from "react";
import { ArrowDown, ArrowUp, Plus, X } from "lucide-react";

import { CheckedField, FIELD, offWhen } from "@/components/workbench/builder-fields";
import type { Edit } from "@/components/workbench/builder-inspector";
import { Button } from "@/components/ui/button";
import { cn } from "@/lib/utils";
import {
  addAggregate,
  addBranch,
  AGGREGATE_FUNCTIONS,
  groupLabel,
  isSummary,
  nameProblem,
  patternVariables,
  removeGroup,
  renameAlias,
  setOptions,
  sortableNames,
  type Aggregate,
  type AggregateFunction,
  type BuilderModel,
} from "@/lib/builder-model";

const FUNCTION_LABEL: Record<AggregateFunction, string> = {
  COUNT: "Count",
  SUM: "Sum",
  AVG: "Average",
  MIN: "Smallest",
  MAX: "Largest",
  SAMPLE: "Any one",
};

export function BuilderOptions({ model, edit }: { model: BuilderModel; edit: Edit }) {
  const variables = patternVariables(model);
  const summary = isSummary(model);
  return (
    <div className="space-y-3 text-xs" data-builder-options>
      {summary ? (
        <Summary model={model} edit={edit} variables={variables} />
      ) : (
        <Columns model={model} edit={edit} variables={variables} />
      )}
      <Sorting model={model} edit={edit} />
      <div className="flex flex-wrap items-end gap-3">
        <CheckedField
          label="At most this many rows (empty: all)"
          value={model.limit === null ? "" : String(model.limit)}
          inputMode="numeric"
          commit={(text) => {
            const wanted = text.trim();
            if (wanted !== "" && (!/^[0-9]+$/.test(wanted) || !Number.isSafeInteger(Number(wanted)))) {
              return { problem: "Enter a whole number." };
            }
            const limit = wanted === "" ? null : Number(wanted);
            edit((m) => setOptions(m, { limit }), "limit");
            return { value: limit === null ? "" : String(limit) };
          }}
          data-limit
        />
        <label className="flex h-7 items-center gap-1.5">
          <input
            type="checkbox"
            checked={model.distinct}
            onChange={(e) => {
              const distinct = e.currentTarget.checked;
              edit((m) => setOptions(m, { distinct }));
            }}
            data-distinct
          />
          No repeated rows
        </label>
      </div>
      {model.groups.length === 0 ? null : <Parts model={model} edit={edit} />}
    </div>
  );
}

function SmallButton({ label, children, className, ...props }: { label: string } & React.ComponentProps<"button">) {
  return (
    <button
      type="button"
      className={cn(
        "rounded p-1 text-muted-foreground hover:bg-accent/40 focus-visible:outline-2 focus-visible:outline-ring",
        className,
      )}
      aria-label={label}
      title={label}
      {...props}
    >
      {children}
    </button>
  );
}

const swap = (items: readonly string[], i: number, j: number) => {
  const next = [...items];
  [next[i], next[j]] = [next[j], next[i]];
  return next;
};

/**
 * One button per variable. Not a select: with the keyboard a select changes at every arrow
 * press, so it would add the first variable on the way to any other.
 */
function AddButtons({ label, names, onAdd }: { label: string; names: readonly string[]; onAdd: (name: string) => void }) {
  if (names.length === 0) return null;
  return (
    <div role="group" aria-label={label} className="flex flex-wrap items-center gap-1 text-muted-foreground">
      <span aria-hidden>{label}</span>
      {names.map((name) => (
        <button
          key={name}
          type="button"
          className="rounded border px-1.5 py-0.5 font-mono text-[11px] text-foreground hover:bg-accent/40 focus-visible:outline-2 focus-visible:outline-ring"
          onClick={() => onAdd(name)}
        >
          ?{name}
        </button>
      ))}
    </div>
  );
}

function Columns({ model, edit, variables }: { model: BuilderModel; edit: Edit; variables: readonly string[] }) {
  const { columns } = model;
  const hidden = variables.filter((v) => !columns.includes(v));
  const set = (next: string[]) => edit((m) => setOptions(m, { columns: next }));
  return (
    <fieldset className="space-y-1">
      <legend className="pb-1 text-[11px] font-medium text-muted-foreground">Columns</legend>
      {variables.length === 0 ? <p className="text-muted-foreground">Add a variable to the pattern first.</p> : null}
      <ul>
        {[...columns, ...hidden].map((name, i) => {
          const shown = i < columns.length;
          return (
            <li key={name} className="flex items-center gap-1" data-column={name}>
              <label className="flex min-w-0 flex-1 items-center gap-1.5">
                <input
                  type="checkbox"
                  checked={shown}
                  // A query always returns something; the last column cannot be hidden.
                  disabled={shown && columns.length === 1}
                  onChange={() => set(shown ? columns.filter((c) => c !== name) : [...columns, name])}
                />
                <span className="truncate font-mono">?{name}</span>
              </label>
              {shown ? (
                <>
                  <SmallButton label={`Move ?${name} left`} {...offWhen(i === 0, () => set(swap(columns, i, i - 1)))}>
                    <ArrowUp className="size-3" aria-hidden />
                  </SmallButton>
                  <SmallButton label={`Move ?${name} right`} {...offWhen(i === columns.length - 1, () => set(swap(columns, i, i + 1)))}>
                    <ArrowDown className="size-3" aria-hidden />
                  </SmallButton>
                </>
              ) : null}
            </li>
          );
        })}
      </ul>
      {variables.length === 0 ? null : (
        <div className="space-y-1.5 pt-1">
          <AddButtons
            label="Summarise by"
            names={variables}
            onAdd={(name) => edit((m) => addAggregate(setOptions(m, { groupBy: [name] }), "COUNT", null))}
          />
          <Button size="sm" variant="outline" onClick={() => edit((m) => addAggregate(m, "COUNT", null))}>
            Count results
          </Button>
        </div>
      )}
    </fieldset>
  );
}

function Summary({ model, edit, variables }: { model: BuilderModel; edit: Edit; variables: readonly string[] }) {
  const { groupBy, aggregates } = model;
  const set = (change: Parameters<typeof setOptions>[1]) => edit((m) => setOptions(m, change));
  return (
    <fieldset className="space-y-1.5" data-builder-summary>
      <legend className="pb-1 text-[11px] font-medium text-muted-foreground">Summary: one row for each</legend>
      <ul className="flex flex-wrap items-center gap-1">
        {groupBy.map((name) => (
          <li key={name} className="flex items-center rounded bg-muted pl-1.5 font-mono" data-group-key={name}>
            ?{name}
            <SmallButton label={`Do not group by ?${name}`} onClick={() => set({ groupBy: groupBy.filter((g) => g !== name) })}>
              <X className="size-3" aria-hidden />
            </SmallButton>
          </li>
        ))}
        {groupBy.length === 0 ? <li className="text-muted-foreground">(all results together)</li> : null}
      </ul>
      <AddButtons
        label="Group by"
        names={variables.filter((v) => !groupBy.includes(v))}
        onAdd={(name) => set({ groupBy: [...groupBy, name] })}
      />
      <ul className="space-y-1.5">
        {aggregates.map((a) => (
          <li key={a.id}>
            <AggregateEditor aggregate={a} model={model} edit={edit} variables={variables} />
          </li>
        ))}
      </ul>
      <div className="flex flex-wrap gap-1.5">
        <Button size="sm" variant="outline" onClick={() => edit((m) => addAggregate(m, "COUNT", null))}>
          <Plus className="size-3.5" /> Calculation
        </Button>
        <Button size="sm" variant="ghost" onClick={() => set({ groupBy: [], aggregates: [] })}>
          Show plain results
        </Button>
      </div>
    </fieldset>
  );
}

const ROWS = "*";

function AggregateEditor({
  aggregate: a,
  model,
  edit,
  variables,
}: {
  aggregate: Aggregate;
  model: BuilderModel;
  edit: Edit;
  variables: readonly string[];
}) {
  const update = (change: Partial<Aggregate>) =>
    edit((m) => setOptions(m, { aggregates: m.aggregates.map((x) => (x.id === a.id ? { ...x, ...change } : x)) }));
  return (
    <div className="flex flex-wrap items-end gap-1.5 rounded-md border p-1.5" data-aggregate={a.alias}>
      <select
        className={FIELD}
        aria-label="Calculation"
        value={a.fn}
        onChange={(e) => {
          const fn = e.currentTarget.value as AggregateFunction;
          // Only a count can be over whole rows.
          update({ fn, variable: fn === "COUNT" ? a.variable : (a.variable ?? variables[0] ?? null) });
        }}
      >
        {AGGREGATE_FUNCTIONS.map((fn) => (
          <option key={fn} value={fn}>
            {FUNCTION_LABEL[fn]}
          </option>
        ))}
      </select>
      <select
        className={FIELD}
        aria-label="Of"
        value={a.variable === null ? ROWS : `?${a.variable}`}
        onChange={(e) => {
          const value = e.currentTarget.value;
          update({ variable: value === ROWS ? null : value.slice(1) });
        }}
      >
        {a.fn === "COUNT" ? <option value={ROWS}>rows</option> : null}
        {variables.map((v) => (
          <option key={v} value={`?${v}`}>
            ?{v}
          </option>
        ))}
      </select>
      <label className="flex h-7 items-center gap-1">
        <input type="checkbox" checked={a.distinct} onChange={(e) => update({ distinct: e.currentTarget.checked })} />
        different ones only
      </label>
      <SmallButton
        label={`Remove ?${a.alias}`}
        onClick={() => edit((m) => setOptions(m, { aggregates: m.aggregates.filter((x) => x.id !== a.id) }))}
      >
        <X className="size-3" aria-hidden />
      </SmallButton>
      <CheckedField
        label="Column name"
        value={a.alias}
        className="basis-full"
        commit={(text) => {
          const alias = text.trim().replace(/^[?$]/, "");
          const problem = nameProblem(model, alias, a.alias);
          if (problem !== null) return { problem };
          edit((m) => renameAlias(m, a.id, alias), `alias ${a.id}`);
          return { value: alias };
        }}
        data-aggregate-name
      />
    </div>
  );
}

function Sorting({ model, edit }: { model: BuilderModel; edit: Edit }) {
  const { orderBy } = model;
  const free = sortableNames(model).filter((name) => !orderBy.some((k) => k.variable === name));
  const set = (next: typeof orderBy) => edit((m) => setOptions(m, { orderBy: next }));
  if (orderBy.length === 0 && free.length === 0) return null;
  return (
    <fieldset className="space-y-1" data-builder-sorting>
      <legend className="pb-1 text-[11px] font-medium text-muted-foreground">Order</legend>
      <ul className="space-y-1">
        {orderBy.map((key, i) => (
          <li key={key.variable} className="flex items-center gap-1.5" data-sort-key={key.variable}>
            <span className="min-w-0 truncate font-mono">?{key.variable}</span>
            <select
              className={FIELD}
              aria-label={`Direction for ?${key.variable}`}
              value={key.descending ? "down" : "up"}
              onChange={(e) => {
                const descending = e.currentTarget.value === "down";
                set(orderBy.map((k, j) => (j === i ? { ...k, descending } : k)));
              }}
            >
              <option value="up">lowest first</option>
              <option value="down">highest first</option>
            </select>
            <SmallButton label={`Do not sort by ?${key.variable}`} onClick={() => set(orderBy.filter((_, j) => j !== i))}>
              <X className="size-3" aria-hidden />
            </SmallButton>
          </li>
        ))}
      </ul>
      <AddButtons
        label={orderBy.length === 0 ? "Sort by" : "Then by"}
        names={free}
        onAdd={(variable) => set([...orderBy, { variable, descending: false }])}
      />
    </fieldset>
  );
}

function Parts({ model, edit }: { model: BuilderModel; edit: Edit }) {
  return (
    <fieldset className="space-y-1" data-builder-parts>
      <legend className="pb-1 text-[11px] font-medium text-muted-foreground">Parts</legend>
      <p className="text-[11px] text-muted-foreground">
        A result may lack an optional part. It needs one branch of an either/or part.
      </p>
      <ul>
        {model.groups.map((g) => {
          const name = groupLabel(model, g.kind === "union" ? g.branches[0] : g.id).replace(/, A$/, "");
          return (
            <li key={g.id} className="flex items-center gap-1.5">
              <span className="flex-1">
                {name}
                {g.kind === "union" ? `: ${g.branches.length} branches` : ""}
              </span>
              {g.kind === "union" ? (
                <Button size="sm" variant="ghost" onClick={() => edit((m) => addBranch(m, g.id))}>
                  <Plus className="size-3.5" /> Branch
                </Button>
              ) : null}
              <Button size="sm" variant="ghost" onClick={() => edit((m) => removeGroup(m, g.id))} aria-label={`Make ${name} required`}>
                Make required
              </Button>
            </li>
          );
        })}
      </ul>
    </fieldset>
  );
}
