"use client";

import * as React from "react";
import { loadVectorDataset } from "@sparq/client";

import { Button } from "@/components/ui/button";
import { DatasetHeader, DatasetQuery, message, useWorkspaceDataset } from "@/components/workbench/dataset-tool";
import { useWorkspace } from "@/lib/workspace-context";
import {
  activateVectors, inspectVectors, matches, MAX_FILE_BYTES, MAX_K, parseK,
  scoreBar, searchChoice, VECTOR_SAMPLE, vectorQuery, vectorSummary, type Input, type Resource,
} from "@/lib/vector";

type Source = Exclude<Input, { kind: "json" }> | { kind: "json"; file?: File };
type Info = ReturnType<typeof inspectVectors>;
type Active = ReturnType<typeof activateVectors>;
const field = "h-8 min-w-0 max-w-full rounded-md border bg-background px-2 focus-visible:ring-2 focus-visible:ring-ring";

function useVectors(info: Info | undefined, source: Source) {
  const [last, setLast] = React.useState<{
    info: Info;
    source: Source;
    result?: Active;
    error?: string;
  }>();
  React.useEffect(() => {
    if (!info) return;
    let closed = false;
    async function read(): Promise<Input | null> {
      if (source.kind === "predicate" && !source.iri) return null;
      if (source.kind !== "json") return source;
      if (!source.file) return null;
      if (source.file.size > MAX_FILE_BYTES) throw new Error("Choose a JSON file up to 32 MiB.");
      return { kind: "json", text: await source.file.text() };
    }
    read().then((input) => {
      // A late file read must never replace a newer selection or touch a freed dataset.
      if (closed) return;
      const result = input ? activateVectors(info, input) : undefined;
      setLast({ info, source, result });
    }).catch((e) => {
      if (!closed) setLast({ info, source, error: message(e) });
    });
    return () => { closed = true; };
  }, [info, source]);
  return last && last.info === info && last.source === source ? last : null;
}

export function VectorTool() {
  const { workspace } = useWorkspace();
  // An uploaded file belongs only to this open workspace.
  return <VectorWorkspace key={workspace?.id} />;
}

function VectorWorkspace() {
  const { data, error, retry } = useWorkspaceDataset(loadVectorDataset, inspectVectors);
  const [source, setSource] = React.useState<Source>({ kind: "labels" });
  const active = useVectors(data, source);
  const [draft, setDraft] = React.useState<string | null>(null);
  const [chosen, setChosen] = React.useState<Resource | null>(null);
  const [k, setK] = React.useState("5");
  const result = active?.result;
  function change(next: Source) {
    setChosen(null);
    setSource(next);
  }
  return (
    <div className="h-full space-y-3 overflow-auto p-4 text-xs" data-tool-panel="vector">
      <DatasetHeader
        title="Vector"
        ready={!!data}
        error={error}
        retry={retry}
        sample={data && !data.hasData && active && !result?.stats.loaded ? VECTOR_SAMPLE : undefined}
      >
        Exact cosine scan over the workspace, including named graphs. The seed is excluded.
        {data && !data.hasData && !result?.stats.loaded && " The sample adds labels and a vector predicate."}
      </DatasetHeader>
      {data && (
        <>
          <label className="flex flex-wrap items-center gap-2 font-medium">
            Vector source
            <select
              className={field}
              value={source.kind}
              onChange={(e) => {
                const kind = e.target.value;
                change(kind === "json" ? { kind } : kind === "predicate" ? { kind, iri: "" } : { kind: "labels" });
              }}
            >
              <option value="labels">Label spelling</option>
              <option value="json">JSON file</option>
              <option value="predicate">Workspace predicate</option>
            </select>
          </label>
          {source.kind === "labels" && (
            <p>HashEmbedder uses label text. This compares spelling, not meaning.</p>
          )}
          {data.labelsTruncated && <p>Only the first 5,000 labels are used for suggestions.</p>}
          {data.valuesTruncated && <p>Only the first 5,000 literal values were checked. Choose a predicate or file.</p>}
          {source.kind === "json" && (
            <div className="space-y-2">
              <label className="flex flex-wrap items-center gap-2">
                Vector JSON file
                <input
                  type="file"
                  accept=".json,application/json"
                  className="max-w-full file:mr-2 file:rounded-md file:border file:px-2 file:py-1"
                  onChange={(e) => change({ kind: "json", file: e.target.files?.[0] })}
                />
              </label>
              <p className="text-muted-foreground">
                Map IRIs to equally long arrays, for example <code>{'{"https://example.org/a":[1,0]}'}</code>.
                The file stays in this tab. Maximum 32 MiB.
              </p>
            </div>
          )}
          {source.kind === "predicate" && (
            <div className="space-y-2">
              <label className="flex flex-wrap items-center gap-2">
                Vector predicate
                <select
                  value={source.iri}
                  className={field}
                  onChange={(e) => change({ kind: "predicate", iri: e.target.value })}
                >
                  <option value="">Choose a predicate</option>
                  {data.predicates.map((iri) => <option key={iri} value={iri}>{iri}</option>)}
                  {source.iri && !data.predicates.includes(source.iri) && <option>{source.iri}</option>}
                </select>
              </label>
              {data.predicatesTruncated && (
                <label className="flex flex-wrap items-center gap-2">
                  Showing the first {data.predicates.length}. Enter another predicate IRI
                  <input type="url" className={field} onBlur={(e) => {
                    const iri = e.target.value.trim();
                    if (iri) change({ kind: "predicate", iri });
                  }} />
                </label>
              )}
              <p className="text-muted-foreground">One literal per IRI. Use comma-separated numbers or a JSON array.</p>
            </div>
          )}
          {!active && <p role="status">Reading vectors…</p>}
          {active?.error && <p role="alert" className="[overflow-wrap:anywhere]">{active.error}</p>}
          {result && (
            <>
              <p role="status" data-vector-stats>
                {vectorSummary(result.stats, source.kind === "labels")}
              </p>
              {!result.stats.loaded ? (
                <p>{source.kind === "labels"
                  ? "No eligible labels. Use rdfs:label, skos:prefLabel, foaf:name, schema:name or dcterms:title, or choose another source."
                  : "No vectors match this workspace."}</p>
              ) : (
                <Neighbours
                  active={result}
                  chosen={chosen}
                  choose={setChosen}
                  k={k}
                  setK={setK}
                  draft={draft}
                  setDraft={setDraft}
                />
              )}
            </>
          )}
        </>
      )}
    </div>
  );
}

function Neighbours({
  active, chosen, choose, k, setK, draft, setDraft,
}: {
  active: Active;
  chosen: Resource | null;
  choose: (r: Resource) => void;
  k: string;
  setK: (k: string) => void;
  draft: string | null;
  setDraft: (text: string | null) => void;
}) {
  const [search, setSearch] = React.useState("");
  const seedHeading = React.useRef<HTMLHeadingElement>(null);
  const { choices, dataset, stats } = active;
  const seed = choices.find((item) => item.iri === chosen?.iri)
    ?? (chosen && choices.length < stats.loaded ? chosen : choices[0]);
  const filtered = matches(choices, search);
  const ranking = React.useMemo(() => {
    if (!seed) return null;
    try {
      const limit = parseK(k);
      const hits = dataset.nearest(seed.iri, limit);
      return { hits, query: vectorQuery(seed.iri, limit) };
    } catch (e) {
      return { error: message(e) };
    }
  }, [dataset, seed, k]);
  function pick(resource: Resource) {
    seedHeading.current?.focus();
    setSearch("");
    choose(resource);
  }
  return (
    <div className="min-w-0 space-y-4">
      <div className="grid min-w-0 gap-4 lg:grid-cols-[minmax(0,2fr)_minmax(0,3fr)]">
        <div className="min-w-0 space-y-2">
          <label className="flex flex-col gap-1 font-medium">
            Find a resource
            <input
              className={field}
              type="search"
              placeholder="Label or IRI"
              value={search}
              onChange={(e) => setSearch(e.target.value)}
              onKeyDown={(e) => {
                if (e.key !== "Enter") return;
                const first = searchChoice(choices, search, choices.length < stats.loaded);
                if (first) pick(first);
              }}
            />
          </label>
          <div className="max-h-60 overflow-auto rounded-md border" role="group" aria-label="Seed resources">
            {filtered.rows.map((resource) => (
              <button
                key={resource.iri}
                aria-pressed={seed?.iri === resource.iri}
                className="block w-full border-b p-2 text-left [overflow-wrap:anywhere] last:border-b-0 hover:bg-accent/40 focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset aria-pressed:bg-primary/10"
                onClick={() => pick(resource)}
              >
                {resource.label && <span className="block font-medium">{resource.label}</span>}
                <span className="font-mono text-muted-foreground">{resource.iri}</span>
              </button>
            ))}
            {!filtered.rows.length && <p className="p-2">No matching resources in this list.</p>}
          </div>
          {filtered.truncated && <p>Showing the first {filtered.rows.length} matches. Refine your search.</p>}
          {choices.length < stats.loaded && (
            <p>{choices.length} resources listed. Enter a full IRI and press Enter to select another.</p>
          )}
        </div>
        <div className="min-w-0 space-y-2">
          <h3 ref={seedHeading} tabIndex={-1} className="font-medium [overflow-wrap:anywhere]" data-vector-seed>
            {seed ? <>Seed · {seed.label} <span className="font-mono">{seed.iri}</span></> : "Choose a seed IRI"}
          </h3>
          <label className="flex items-center gap-2">
            Neighbours (k)
            <input
              type="number" min={1} max={MAX_K} step={1} className={`${field} w-20`}
              value={k} onChange={(e) => setK(e.target.value)}
            />
          </label>
          {ranking?.error && <p role="alert" className="[overflow-wrap:anywhere]">{ranking.error}</p>}
          {ranking?.hits && (
            <>
              <p role="status">
                {ranking.hits.length ? "Choose a neighbour to use it as the new seed." : "No other resources have vectors."}
              </p>
              <ol className="divide-y" aria-label="Ranked neighbours">
                {ranking.hits.map((hit, i) => (
                  <li key={hit.iri}>
                    <button
                      className="flex w-full items-center gap-2 rounded-md p-2 text-left hover:bg-accent/40 focus-visible:ring-2 focus-visible:ring-ring"
                      onClick={() => pick({ iri: hit.iri, label: hit.label ?? undefined })}
                      data-vector-hit={hit.iri}
                    >
                      <span className="tabular-nums text-muted-foreground">{i + 1}</span>
                      <span className="min-w-0 flex-1 [overflow-wrap:anywhere]">
                        {hit.label && <span className="block font-medium">{hit.label}</span>}
                        <span className="font-mono text-muted-foreground">{hit.iri}</span>
                      </span>
                      <span className="w-20 shrink-0 text-right tabular-nums">
                        <span className="sr-only">Cosine </span>{hit.score.toFixed(4)}
                        <span aria-hidden className="relative mt-1 block h-2 rounded bg-muted">
                          <span className="absolute left-1/2 h-full border-l border-foreground/60" />
                          <span className="absolute h-full rounded bg-primary" style={scoreBar(hit.score)} />
                        </span>
                      </span>
                    </button>
                  </li>
                ))}
              </ol>
            </>
          )}
        </div>
      </div>
      {ranking?.query && (
        <details className="space-y-2 border-t pt-3">
          <summary className="cursor-pointer font-medium">Advanced SPARQL</summary>
          <p>Use vec:nearest for IRIs or vec:search for IRIs and scores.</p>
          <Button size="sm" variant="outline" onClick={() => setDraft(null)}>Reset to current seed</Button>
          <DatasetQuery
            title="Vector"
            text={draft ?? ranking.query}
            setText={setDraft}
            source={ranking}
            run={() => dataset.query(draft ?? ranking.query)}
          />
        </details>
      )}
    </div>
  );
}
