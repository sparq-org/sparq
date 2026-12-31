"use client";

import * as React from "react";
import { Button } from "@/components/ui/button";

const PAGE_SIZE = 25;

/** Render only the current page, keeping every row reachable from the keyboard. */
export function TermTable({
  label, columns, count, row,
}: {
  label: string;
  columns: string[];
  count: number;
  row: (index: number) => string[];
}) {
  const [page, setPage] = React.useState(0);
  const offset = page * PAGE_SIZE < count ? page * PAGE_SIZE : 0;
  const end = Math.min(offset + PAGE_SIZE, count);
  if (!count) return <p className="p-2 text-xs text-muted-foreground">(0 rows)</p>;
  return (
    <div className="min-w-0 text-xs">
      {count > PAGE_SIZE && (
        <div className="flex flex-wrap items-center gap-2 p-2">
          <Button size="sm" variant="outline" aria-disabled={offset === 0}
            onClick={() => { if (offset) setPage(page - 1); }}>Previous</Button>
          <span role="status">Rows {offset + 1}–{end} of {count}</span>
          <Button size="sm" variant="outline" aria-disabled={end === count}
            onClick={() => { if (end < count) setPage(offset / PAGE_SIZE + 1); }}>Next</Button>
        </div>
      )}
      <div className="max-h-96 overflow-auto" tabIndex={0} role="region" aria-label={label}>
        <table className="w-full text-left" aria-label={label}>
          <thead className="sticky top-0 border-b bg-muted">
            <tr>{columns.map((name) => <th scope="col" className="p-2" key={name}>{name}</th>)}</tr>
          </thead>
          <tbody>
            {Array.from({ length: end - offset }, (_, i) => (
              <tr key={i} className="border-b">
                {row(i + offset).map((value, j) => (
                  <td key={j} className="p-2 font-mono [overflow-wrap:anywhere]">{value}</td>
                ))}
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </div>
  );
}
