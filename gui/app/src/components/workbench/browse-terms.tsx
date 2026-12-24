"use client";

// (#2701) How the Browse tool shows an RDF value. An IRI is a button that opens its page inside
// the tool; it is never a web link, because stored IRIs are data and may use any scheme. A blank
// node has no name to open, so its statements are shown in place.

import * as React from "react";
import { formatTerm, type SparqlBinding, type SparqlTerm } from "@sparq/client";

import { abbreviateIri } from "@/lib/iri-label";

export type OpenEntity = (iri: string) => void;

const XSD_STRING = "http://www.w3.org/2001/XMLSchema#string";
const LONG_TEXT = 300;

/** Statements by blank-node label. Labels hold only within one store epoch. */
export type BlankStatements = ReadonlyMap<string, { p: string; o: SparqlTerm }[]>;

/** Groups `?s ?p ?o` rows with a blank `?s`. */
export function groupBlankStatements(rows: readonly SparqlBinding[]): BlankStatements {
  const byLabel = new Map<string, { p: string; o: SparqlTerm }[]>();
  for (const { s, p, o } of rows) {
    if (s?.type !== "bnode" || p?.type !== "uri" || !o) continue;
    const statements = byLabel.get(s.value);
    if (statements) statements.push({ p: p.value, o });
    else byLabel.set(s.value, [{ p: p.value, o }]);
  }
  return byLabel;
}

export function TermView({
  term,
  labels,
  onOpen,
  blanks,
  path = [],
}: {
  term: SparqlTerm;
  labels: ReadonlyMap<string, string>;
  onOpen: OpenEntity;
  blanks?: BlankStatements;
  /** Blank nodes this value is nested in, so a cycle ends. */
  path?: readonly string[];
}) {
  switch (term.type) {
    case "uri":
      return (
        <button
          type="button"
          className="max-w-full rounded text-left break-words text-primary hover:underline focus-visible:ring-2 focus-visible:ring-ring"
          title={term.value}
          onClick={() => onOpen(term.value)}
          data-entity-link={term.value}
        >
          {labels.get(term.value) ?? abbreviateIri(term.value)}
        </button>
      );
    case "literal":
      return <LiteralView value={term.value} note={literalNote(term)} />;
    case "triple":
      return <code className="break-all">{formatTerm(term)}</code>;
    case "bnode": {
      const statements = blanks?.get(term.value);
      if (!statements || path.includes(term.value)) {
        return (
          <span className="text-muted-foreground" title={`_:${term.value}`}>
            {path.includes(term.value) ? "blank node (shown above)" : "blank node"}
          </span>
        );
      }
      return (
        <dl className="space-y-0.5 border-l-2 pl-2" aria-label="Blank node" data-blank-node>
          {statements.map(({ p, o }, i) => (
            <div key={i} className="flex flex-wrap gap-x-2">
              <dt className="text-muted-foreground" title={p}>
                {abbreviateIri(p)}
              </dt>
              <dd className="min-w-0">
                <TermView
                  term={o}
                  labels={labels}
                  onOpen={onOpen}
                  blanks={blanks}
                  path={[...path, term.value]}
                />
              </dd>
            </div>
          ))}
        </dl>
      );
    }
  }
}

function literalNote(term: Extract<SparqlTerm, { type: "literal" | "uri" | "bnode" }>): string | null {
  const language = term["xml:lang"];
  if (language) return `@${language}${term["its:dir"] ? `--${term["its:dir"]}` : ""}`;
  return term.datatype && term.datatype !== XSD_STRING ? abbreviateIri(term.datatype) : null;
}

/** One line of plain text for a value, for button names and filter chips. */
export function termText(term: SparqlTerm, labels?: ReadonlyMap<string, string>): string {
  if (term.type === "uri") return labels?.get(term.value) ?? abbreviateIri(term.value);
  if (term.type !== "literal") return term.type === "bnode" ? "blank node" : formatTerm(term);
  const text = term.value.length > 80 ? `${term.value.slice(0, 80)}…` : term.value;
  const note = literalNote(term);
  return note === null ? `"${text}"` : `"${text}" ${note}`;
}

function LiteralView({ value, note }: { value: string; note: string | null }) {
  const [expanded, setExpanded] = React.useState(false);
  const isLong = value.length > LONG_TEXT;
  return (
    <span className="break-words whitespace-pre-wrap">
      {isLong && !expanded ? `${value.slice(0, LONG_TEXT)}…` : value}
      {value === "" ? <span className="text-muted-foreground">(empty text)</span> : null}
      {note !== null ? <span className="ml-1.5 text-[10px] text-muted-foreground">{note}</span> : null}
      {isLong ? (
        <button
          type="button"
          className="ml-1.5 rounded text-[11px] text-primary hover:underline focus-visible:ring-2 focus-visible:ring-ring"
          onClick={() => setExpanded((v) => !v)}
        >
          {expanded ? "Show less" : `Show all ${value.length.toLocaleString()} characters`}
        </button>
      ) : null}
    </span>
  );
}
