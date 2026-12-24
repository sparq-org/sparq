"use client";
// The triples an edit adds and removes, as the host resolved them.
import { termLabel, type ChangeSet, type TermRef, type TripleRef } from "@/lib/form-description";

function shown(term: TermRef): string {
  if (term.kind === "literal") return `“${term.value}”${term.language ? `@${term.language}` : ""}`;
  return term.kind === "bnode" ? `_:${term.value}` : termLabel(term);
}

function Row({ triple, removed }: { triple: TripleRef; removed: boolean }) {
  const full = [triple.subject.value, triple.predicate, triple.object.value].join(" ");
  return (
    <li
      className={removed ? "text-destructive" : "text-success-on-tint"}
      title={full}
      data-form-change={removed ? "removed" : "added"}
    >
      <span aria-hidden>{removed ? "− " : "+ "}</span>
      <span className="sr-only">{removed ? "Removed: " : "Added: "}</span>
      {shown(triple.subject)} {termLabel({ kind: "iri", value: triple.predicate })}{" "}
      {shown(triple.object)}
    </li>
  );
}

const MAX_ROWS = 100;

export function FormChanges({ changes }: { changes: ChangeSet }) {
  const rows = [
    ...changes.removed.map((triple) => ({ triple, removed: true })),
    ...changes.added.map((triple) => ({ triple, removed: false })),
  ];
  return (
    <ul className="space-y-0.5 break-all font-mono text-[11px]" data-form-changes>
      {rows.slice(0, MAX_ROWS).map((row, index) => <Row key={index} {...row} />)}
      {rows.length > MAX_ROWS ? (
        <li className="text-muted-foreground">and {rows.length - MAX_ROWS} more</li>
      ) : null}
    </ul>
  );
}
