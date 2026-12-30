"use client";

import * as React from "react";
import { loadGeoDataset, resultRows, termToNTriples, type GeoDataset } from "@sparq/client";

import { DatasetDemo } from "@/components/dataset-demo";
import { Button } from "@/components/ui/button";
import { basePath } from "@/lib/base-path";
import {
  CITIES, CITIES_TTL, FEATURES, FEATURES_TTL, GEO_QUERIES, INDEX_RUNS,
  type IndexHit, type MapFeature, fixtureProject, highlightedFeatures, indexQuery, shortIri,
} from "@/lib/geosparql";
import { cn } from "@/lib/utils";

async function openGeo() {
  const Dataset = await loadGeoDataset(basePath());
  const cities = new Dataset(CITIES_TTL, "turtle");
  let features: GeoDataset | undefined;
  try {
    const areas = features = new Dataset(FEATURES_TTL, "turtle");
    const examples = INDEX_RUNS.map(({ id }) =>
      resultRows(JSON.parse(areas.query(indexQuery(id), false))).map((row): IndexHit => ({
        term: termToNTriples(row.feature),
        metres: row.metres ? Number(row.metres.value) : null,
      })),
    );
    return {
      examples,
      run: (query: string, rewrite: boolean) => (rewrite ? areas : cities).query(query, rewrite),
      free() { cities.free(); areas.free(); },
    };
  } catch (e) {
    cities.free();
    features?.free();
    throw e;
  }
}

export function GeosparqlDemo() {
  return (
    <DatasetDemo
      name="GeoSPARQL"
      load={openGeo}
      queries={GEO_QUERIES}
      context={(query, answer, original) => (
        <div className="min-w-0 space-y-2">
          <FixtureMap
            features={query.rewrite ? FEATURES : CITIES}
            highlight={answer ? highlightedFeatures(query, answer.rows, original) : new Set()}
          />
          <p className="text-xs text-muted-foreground">
            {query.rewrite
              ? "Topology properties are computed from the features’ geometries."
              : "The grid shows the cities and regions at their sample coordinates."}
          </p>
          <details>
            <summary className="cursor-pointer font-medium">Sample Turtle</summary>
            <pre className="mt-2 whitespace-pre-wrap text-xs [overflow-wrap:anywhere]">
              {query.rewrite ? FEATURES_TTL : CITIES_TTL}
            </pre>
          </details>
        </div>
      )}
      sample={(demo) => <LocationExamples examples={demo?.examples} />}
    />
  );
}

function LocationExamples({ examples }: { examples?: IndexHit[][] }) {
  const [selected, setSelected] = React.useState(0);
  const example = INDEX_RUNS[selected];
  const hits = examples ? examples[selected] : example.hits;
  return (
    <>
      <p className="font-semibold">Find nearby features</p>
      <p className="text-muted-foreground">
        {examples
          ? "Live SPARQL over the same four features as the native R-tree example."
          : "Captured results from the native GeoIndex."}
      </p>
      <div className="flex flex-wrap gap-2">
        {INDEX_RUNS.map(({ caption, id }, i) => (
          <Button
            key={id}
            aria-pressed={selected === i}
            variant="outline"
            className="h-auto min-h-8 max-w-full whitespace-normal py-1 text-left aria-pressed:border-primary aria-pressed:bg-primary/15"
            size="sm"
            onClick={() => setSelected(i)}
          >
            {examples && id === "nearest" ? "Four nearest to central London" : caption}
          </Button>
        ))}
      </div>
      <div className="overflow-auto rounded-lg border" data-geo-index>
        <table className="w-full text-left text-xs" aria-label="Features near London">
          <thead className="bg-muted">
            <tr><th scope="col" className="p-2">Feature</th><th scope="col">Distance (m)</th></tr>
          </thead>
          <tbody>
            {hits.map(({ term, metres }) => (
              <tr className="border-t font-mono" key={term}>
                <td className="p-2">{shortIri(term)}</td>
                <td>{metres === null ? "—" : metres.toLocaleString("en-US", { maximumFractionDigits: 1 })}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      <details>
        <summary className="cursor-pointer font-medium">{examples ? "SPARQL" : "GeoIndex call"}</summary>
        <pre className="mt-2 whitespace-pre-wrap text-xs [overflow-wrap:anywhere]">
          {examples ? indexQuery(example.id) : example.call}
        </pre>
      </details>
    </>
  );
}

const MAP_W = 360;
const MAP_H = 220;
const PAD = 22;

function FixtureMap({
  features,
  highlight,
}: {
  features: MapFeature[];
  highlight: Set<string>;
}) {
  const project = React.useMemo(() => fixtureProject(features, MAP_W, MAP_H, PAD), [features]);
  return (
    <svg
      viewBox={`0 0 ${MAP_W} ${MAP_H}`}
      className="w-full rounded-lg border bg-muted/30"
      role="img"
      aria-label="Map of the fixture geometry on a longitude and latitude grid"
    >
      {/* subtle grid background (illustrative chrome, not data) */}
      {[0.25, 0.5, 0.75].map((t) => (
        <React.Fragment key={t}>
          <line
            x1={PAD + t * (MAP_W - 2 * PAD)}
            y1={PAD}
            x2={PAD + t * (MAP_W - 2 * PAD)}
            y2={MAP_H - PAD}
            className="stroke-foreground/5"
            strokeWidth={1}
          />
          <line
            x1={PAD}
            y1={PAD + t * (MAP_H - 2 * PAD)}
            x2={MAP_W - PAD}
            y2={PAD + t * (MAP_H - 2 * PAD)}
            className="stroke-foreground/5"
            strokeWidth={1}
          />
        </React.Fragment>
      ))}
      {/* polygons first (under the points) */}
      {features
        .filter((f) => f.kind === "polygon")
        .map((f) => {
          const on = highlight.has(f.id);
          const pts = f.coords.map(([lon, lat]) => project(lon, lat).join(",")).join(" ");
          return (
            <polygon
              key={f.id}
              data-geo-feature={f.id}
              data-highlighted={on}
              points={pts}
              className={cn(
                on ? "fill-primary/15 stroke-primary/70" : "fill-foreground/5 stroke-foreground/25",
              )}
              strokeWidth={1.5}
            >
              <title>{f.label}</title>
            </polygon>
          );
        })}
      {/* points */}
      {features
        .filter((f) => f.kind === "point")
        .map((f) => {
          const [x, y] = project(f.coords[0][0], f.coords[0][1]);
          const on = highlight.has(f.id);
          const [dx, dy] = f.labelOffset ?? [8, 0];
          return (
            <g key={f.id} data-geo-feature={f.id} data-highlighted={on}>
              {f.labelOffset && (
                <line x1={x} y1={y} x2={x + dx - 3} y2={y + dy} className="stroke-foreground/60" />
              )}
              <circle
                cx={x}
                cy={y}
                r={on ? 6 : 4.5}
                className={cn(on ? "fill-primary stroke-background" : "fill-foreground/40 stroke-background")}
                strokeWidth={1.5}
              />
              <text
                x={x + dx}
                y={y + dy + 4}
                className={cn(
                  "text-[10px]",
                  on ? "fill-primary font-semibold" : "fill-muted-foreground",
                )}
              >
                {f.label}
              </text>
            </g>
          );
        })}
    </svg>
  );
}

