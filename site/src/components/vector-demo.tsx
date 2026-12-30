"use client";

import * as React from "react";
import { loadVectorDataset } from "@sparq/client";

import { DatasetDemo } from "@/components/dataset-demo";
import { basePath } from "@/lib/base-path";
import { BOLT, LABEL_TTL, UNIT_CIRCLE, VECTOR_DATA, VECTORS, VEC_QUERIES, type Neighbour } from "@/lib/vector";

async function openVectors() {
  const Dataset = await loadVectorDataset(basePath());
  const labels = new Dataset(LABEL_TTL, "turtle");
  try {
    labels.embedLabels(64);
    const neighbours = BOLT.fixture.map(({ iri }) =>
      labels.nearest(iri, 4).map(({ iri, score }) => ({ term: `<${iri}>`, cosine: score })),
    );
    const dataset = new Dataset(VECTOR_DATA, "ntriples");
    try {
      dataset.loadVectors(JSON.stringify(VECTORS));
      return {
        neighbours,
        run: (sparql: string) => dataset.query(sparql),
        free: () => dataset.free(),
      };
    } catch (e) {
      dataset.free();
      throw e;
    }
  } finally {
    labels.free();
  }
}

export function VectorDemo() {
  return (
    <DatasetDemo
      name="Vector"
      queries={VEC_QUERIES}
      load={openVectors}
      context={() => (
        <div className="min-w-0 space-y-2">
          <p className="font-medium">Two coordinates per resource</p>
          <p className="text-muted-foreground">
            An exact scan compares the query vector with every vector by cosine similarity.
            Try changing <code>&quot;1,0&quot;</code> to <code>&quot;0,1&quot;</code>.
          </p>
          <table className="w-full text-left text-xs" aria-label="Sample vectors">
            <thead className="bg-muted">
              <tr>
                <th scope="col" className="p-2">Resource</th>
                <th scope="col">Label</th>
                <th scope="col">Vector</th>
              </tr>
            </thead>
            <tbody>
              {UNIT_CIRCLE.map(({ iri, label, vec }) => (
                <tr className="border-b font-mono" key={iri}>
                  <td className="p-2">{iri}</td><td>{label}</td><td>{vec.join(", ")}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
      sample={(demo) => <LabelExample neighbours={demo?.neighbours} />}
    />
  );
}

function LabelExample({ neighbours }: { neighbours?: Neighbour[][] }) {
  const [seed, setSeed] = React.useState(0);
  const hits = neighbours ? neighbours[seed] : BOLT.neighbours;
  return (
    <>
      <p className="font-semibold">Find similar labels</p>
      <p className="text-muted-foreground">
        HashEmbedder turns each label into a vector of character fragments.
        This compares spelling, not meaning. The exact scan excludes the chosen resource.
      </p>
      <label className="flex flex-wrap items-center gap-2">
        Starting label
        <select
          className="h-9 max-w-full rounded-lg border bg-background px-2"
          disabled={!neighbours}
          value={seed}
          onChange={(e) => setSeed(Number(e.target.value))}
        >
          {BOLT.fixture.map(({ iri, label }, i) => <option value={i} key={iri}>{label}</option>)}
        </select>
      </label>
      <div data-vec-neighbours className="overflow-auto rounded-lg border">
        <table className="w-full text-left text-xs" aria-label="Nearest labels">
          <thead className="bg-muted">
            <tr><th scope="col" className="p-2">Neighbour</th><th scope="col">Cosine</th></tr>
          </thead>
          <tbody>
            {hits.map(({ term, cosine }) => (
              <tr key={term} className="border-t font-mono">
                <td className="p-2" title={term}>{term.slice(term.lastIndexOf("/") + 1, -1)}</td>
                <td>{cosine.toFixed(4)}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      <details>
        <summary className="cursor-pointer font-medium">Sample labels in Turtle</summary>
        <pre className="mt-2 whitespace-pre-wrap text-xs [overflow-wrap:anywhere]">{LABEL_TTL}</pre>
      </details>
    </>
  );
}
