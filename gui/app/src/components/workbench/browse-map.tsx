"use client";

// (#2701) The Browse map. A plain longitude/latitude grid with points on it: no tiles and no base
// map, so nothing about the data leaves this device and it works offline.

import * as React from "react";

import { activateOnKey, useMarks } from "@/components/workbench/explore-ui";
import { TermView, type OpenEntity } from "@/components/workbench/browse-terms";
import {
  fitView,
  formatDegrees,
  gridLines,
  project,
  WORLD_VIEW,
  type PlaceSet,
} from "@/lib/geo-points";
import { abbreviateIri } from "@/lib/iri-label";
import { cn } from "@/lib/utils";

const WIDTH = 512;
const HEIGHT = 256;
const PLACE_RESOURCES = 20;

const placeName = (place: PlaceSet["places"][number]) =>
  `${formatDegrees(place.lat, "lat")} ${formatDegrees(place.long, "long")}`;

export function BrowseMap({
  placeSet,
  truncated,
  limit,
  labels,
  onOpen,
}: {
  placeSet: PlaceSet;
  truncated: boolean;
  limit: number;
  labels: ReadonlyMap<string, string>;
  onOpen: OpenEntity;
}) {
  const { places, skipped } = placeSet;
  const [world, setWorld] = React.useState(false);
  const [selectedKey, setSelected] = React.useState<string | null>(null);
  const mark = useMarks(places.length);
  const view = React.useMemo(
    () => (world ? WORLD_VIEW : fitView(places, WIDTH / HEIGHT)),
    [places, world],
  );
  const selected = places.find((p) => p.key === selectedKey) ?? null;
  const notDrawn = [
    [skipped.shape, "not a point"],
    [skipped.crs, "in a coordinate system this map does not know"],
    [skipped.invalid, "with invalid coordinates"],
    [skipped.ambiguous, "with more than one latitude or longitude"],
  ].filter(([n]) => (n as number) > 0);

  return (
    <details open className="border-b" data-browse-map>
      <summary className="cursor-pointer px-3 py-1.5 text-xs font-medium focus-visible:ring-2 focus-visible:ring-ring">
        Map: {places.length.toLocaleString()} {places.length === 1 ? "place" : "places"}
        {truncated ? `, from the first ${limit.toLocaleString()} positions` : ""}
      </summary>
      <div className="px-3 pb-2">
        <div className="flex flex-wrap items-center gap-2 text-[11px] text-muted-foreground">
          <p>Longitude and latitude grid (WGS 84), without a base map. Nothing is fetched.</p>
          <span className="ml-auto flex gap-1" role="group" aria-label="Map extent">
            {[
              { label: "Fit points", value: false },
              { label: "World", value: true },
            ].map(({ label, value }) => (
              <button
                key={label}
                type="button"
                aria-pressed={world === value}
                onClick={() => setWorld(value)}
                className={cn(
                  "rounded px-1.5 py-0.5 focus-visible:ring-2 focus-visible:ring-ring",
                  world === value ? "bg-primary/10 font-medium text-primary" : "hover:bg-accent/40",
                )}
              >
                {label}
              </button>
            ))}
          </span>
        </div>
        <svg
          viewBox={`0 0 ${WIDTH} ${HEIGHT}`}
          className="mt-1 h-auto w-full max-w-lg rounded-md border bg-background"
          role="group"
          aria-label="Places of the current results on a longitude and latitude grid. Use the arrow keys to move between them."
        >
          <g aria-hidden>
            {gridLines(view.west, view.east).map((long) => {
              const { x } = project({ lat: 0, long }, view, WIDTH, HEIGHT);
              return (
                <g key={long}>
                  <line x1={x} x2={x} y1={0} y2={HEIGHT} stroke="var(--border)" />
                  <text x={x + 3} y={HEIGHT - 4} fontSize={10} className="fill-muted-foreground">
                    {formatDegrees(long, "long")}
                  </text>
                </g>
              );
            })}
            {gridLines(view.south, view.north).map((lat) => {
              const { y } = project({ lat, long: 0 }, view, WIDTH, HEIGHT);
              return (
                <g key={lat}>
                  <line x1={0} x2={WIDTH} y1={y} y2={y} stroke="var(--border)" />
                  <text x={3} y={y - 3} fontSize={10} className="fill-muted-foreground">
                    {formatDegrees(lat, "lat")}
                  </text>
                </g>
              );
            })}
          </g>
          {places.map((place, i) => {
            const { x, y } = project(place, view, WIDTH, HEIGHT);
            const isSelected = place.key === selectedKey;
            const { onKeyDown, ref, ...focus } = mark(i);
            const n = place.resources.length;
            const only = place.resources[0];
            const what =
              n === 1 && only.type === "uri"
                ? (labels.get(only.value) ?? abbreviateIri(only.value))
                : `${n.toLocaleString()} ${n === 1 ? "resource" : "resources"}`;
            return (
              <g
                key={place.key}
                ref={ref}
                {...focus}
                role="button"
                aria-pressed={isSelected}
                aria-label={`${what} at ${placeName(place)}`}
                className="group cursor-pointer outline-none"
                onClick={() => setSelected(place.key)}
                onKeyDown={(e) => {
                  onKeyDown(e);
                  activateOnKey(e, () => setSelected(place.key));
                }}
                data-place={place.key}
              >
                <title>{`${what}, ${placeName(place)}`}</title>
                <circle cx={x} cy={y} r={12} fill="transparent" />
                <circle
                  cx={x}
                  cy={y}
                  r={isSelected ? 7 : 5}
                  fill="var(--primary)"
                  stroke={isSelected ? "var(--foreground)" : "var(--background)"}
                  strokeWidth={2}
                  className="group-hover:stroke-foreground group-focus-visible:stroke-foreground group-focus-visible:stroke-[3]"
                />
              </g>
            );
          })}
        </svg>
        {selected ? (
          <div className="mt-1.5 text-xs" data-place-detail>
            <p className="text-muted-foreground">{placeName(selected)}</p>
            <ul className="flex flex-wrap gap-x-3">
              {selected.resources.slice(0, PLACE_RESOURCES).map((resource, i) => (
                <li key={i} className="min-w-0">
                  <TermView value={{ term: resource }} labels={labels} onOpen={onOpen} />
                </li>
              ))}
              {selected.resources.length > PLACE_RESOURCES ? (
                <li className="text-muted-foreground">
                  and {(selected.resources.length - PLACE_RESOURCES).toLocaleString()} more
                </li>
              ) : null}
            </ul>
          </div>
        ) : (
          <p className="mt-1.5 text-[11px] text-muted-foreground">Select a place to list its resources.</p>
        )}
        {notDrawn.length > 0 ? (
          <p className="mt-1 text-[11px] text-muted-foreground" data-map-skipped>
            Not drawn: {notDrawn.map(([n, why]) => `${n.toLocaleString()} ${why}`).join(", ")}.
          </p>
        ) : null}
      </div>
    </details>
  );
}
