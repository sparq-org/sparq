"use client";

import * as React from "react";
import { loadGeoDataset, type GeoDataset } from "@sparq/client";

import { Button } from "@/components/ui/button";
import { CoordinateGrid } from "@/components/workbench/browse-map";
import { DatasetHeader, DatasetQuery, useWorkspaceDataset, type ResultPage } from "@/components/workbench/dataset-tool";
import { collectShapes } from "@/lib/geo-points";
import { GEO_EXAMPLES, GEO_SAMPLE, inspectGeo } from "@/lib/geosparql";

export function GeoSPARQLTool() {
  const { data, error, retry } = useWorkspaceDataset(loadGeoDataset, inspectGeo);
  const [example, setExample] = React.useState(GEO_EXAMPLES[0]);
  const [drafts, setDrafts] = React.useState<Record<string, string>>({});
  const [topology, setTopology] = React.useState(false);
  const text = drafts[example.label] ?? example.sparql;
  const edit = (query: string) => setDrafts({ ...drafts, [example.label]: query });

  return (
    <div className="h-full space-y-3 overflow-auto p-4 text-xs" data-tool-panel="geosparql">
      <DatasetHeader
        title="GeoSPARQL"
        ready={!!data}
        error={error}
        retry={retry}
        sample={data && !data.hasGeometry ? GEO_SAMPLE : undefined}
      >
        Select WKT or GML literals to draw them on a plain longitude and latitude grid.
        Use GRAPH to query named graphs.
        {data && !data.hasGeometry && " No WKT or GML literals found. The sample adds London features to the workspace."}
      </DatasetHeader>
      {data && (
        <>
          <div className="flex flex-wrap items-center gap-1" role="group" aria-label="GeoSPARQL examples">
            {GEO_EXAMPLES.map((q) => (
              <Button
                key={q.label}
                aria-pressed={q === example}
                variant={q === example ? "secondary" : "outline"}
                size="sm"
                onClick={() => { setExample(q); setTopology(!!q.topology); }}
              >{q.label}</Button>
            ))}
          </div>
          <div className="flex flex-wrap items-center justify-between gap-2">
            <label className="flex items-center gap-2">
              <input
                type="checkbox"
                role="switch"
                checked={topology}
                onChange={(e) => setTopology(e.target.checked)}
              />
              Compute topology properties
            </label>
            <Button size="sm" variant="outline" onClick={() => edit(example.sparql)}>Reset query</Button>
          </div>
          <DatasetQuery
            key={`${example.label}-${topology}`}
            title="GeoSPARQL"
            text={text}
            setText={edit}
            source={data}
            run={() => data.dataset.query(text, topology)}
            map={(page) => <GeometryMap {...page} dataset={data.dataset} />}
          />
        </>
      )}
    </div>
  );
}

function GeometryMap({ dataset, rows, selected, select, offset }: ResultPage & { dataset: GeoDataset }) {
  const { marks, skipped } = React.useMemo(
    () => collectShapes(rows, offset, (value, datatype) => dataset.shape(value, datatype)),
    [dataset, rows, offset],
  );
  const active = selected === null ? null : String(selected);
  return (
    <div className="min-w-0 space-y-2" data-geometry-map>
      {marks.length > 0 ? (
        <>
          <CoordinateGrid marks={marks} selected={active} onSelect={(key) => select(Number(key))} geometries />
          <p className="text-muted-foreground">
            This page only. Select a row or shape to highlight both. Use arrows and Enter on the map.
          </p>
        </>
      ) : !skipped.length ? <p>No geometry literals in the visible rows.</p> : null}
      <p role="status">
        {selected !== null && `Row ${offset + selected + 1} ${marks.some((m) => m.key === active) ? "selected." : "has no drawable geometry."}`}
      </p>
      {skipped.length > 0 && (
        <div className="max-h-40 overflow-auto [overflow-wrap:anywhere]" data-map-skipped>
          <p className="font-medium">Could not draw</p>
          <ul>{skipped.map((why) => <li key={why}>{why}</li>)}</ul>
        </div>
      )}
    </div>
  );
}
