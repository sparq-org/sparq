"use client";

import * as React from "react";
import { Button } from "@/components/ui/button";
import { credentialQuery, period, readCredentials, samples, STATES, type Credential } from "@/lib/credentials";
import { useStoreTask } from "@/lib/store-reader";
import { useWorkspace } from "@/lib/workspace-context";
import { staleProps, TaskError, useExplorer, useExploreNotice } from "./explore-ui";
import { useImportDrawer } from "./import-drawer";
import { focusSelectedTab } from "./tab-strip";
import { useWorkbench, type ToolHandoff } from "./workbench-context";

const action = "h-auto max-w-full whitespace-normal px-2 py-1";
const input = "w-full min-w-0 rounded-md border bg-background p-1.5 focus-visible:ring-2 focus-visible:ring-ring";

function Empty({ onImport }: { onImport: () => void }) {
  const { setOpen, importFiles } = useImportDrawer();
  const load = () => importFiles({
    files: samples.map(({ name, text }) => ({ file: new File([text], name), handle: null })),
    rejected: [],
  });
  return (
    <div data-credentials-empty className="space-y-3 py-3">
      <p>This workspace has no credentials yet.</p>
      <div className="flex flex-wrap gap-2">
        <Button size="sm" className={action} onClick={() => { onImport(); setOpen(true); }}>Import</Button>
        <Button size="sm" className={action} variant="outline" onClick={() => { onImport(); load(); }}>Load sample credentials</Button>
      </div>
    </div>
  );
}

function Actions({ iri }: { iri: string }) {
  const workbench = useWorkbench();
  const open = (handoff: ToolHandoff) => {
    workbench?.openWith(handoff);
    requestAnimationFrame(focusSelectedTab);
  };
  return (
    <div className="flex flex-wrap gap-1.5">
      <Button size="sm" className={action} variant="outline"
        onClick={() => open({ tool: "browse", scope: { kind: "all" }, filters: [], entity: iri })}>
        Open in Browse
      </Button>
      <Button size="sm" className={action} variant="outline" onClick={() => open({ tool: "forms", iri })}>
        Open in Forms
      </Button>
      <Button size="sm" className={action} variant="secondary"
        onClick={() => open({ tool: "query", query: credentialQuery(iri) })}>
        Query this credential
      </Button>
    </div>
  );
}

function Row({ item, state }: { item: Credential; state: string }) {
  const title = React.useId();
  return (
    <article aria-labelledby={title} className="min-w-0 space-y-2 rounded-md border bg-card p-2.5">
      <header className="flex flex-wrap items-baseline justify-between gap-1">
        <h3 id={title} className="text-sm font-semibold">{item.name}</h3>
        <span className="text-muted-foreground">{state}</span>
      </header>
      {item.name !== item.id && <p className="font-mono text-muted-foreground">{item.id}</p>}
      {item.detailsRead && <dl className="grid gap-x-4 gap-y-1.5 [grid-template-columns:repeat(auto-fit,minmax(min(100%,15rem),1fr))]">
        {[
          ["Types", item.types.join(", ")],
          ["Issuer", item.issuers.join(", ") || "None given"],
          ["Subject", item.subjects.join(", ") || "None given"],
          ...item.dates.map((d) => [d.field, d.text + (d.assumedUTC ? " (read as UTC)" : "")]),
        ].map(([field, value], i) => (value || field !== "Types") && (
          <div key={i}>
            <dt className="text-muted-foreground">{field}</dt>
            <dd>{value || "Empty value"}</dd>
          </div>
        ))}
      </dl>}
      {item.detailsRead && <div>
        <p>{item.proof ? "Proof attached, not checked" : "No proof attached"}
          {item.kinds.length > 0 && ` (${item.kinds.join(", ")})`}</p>
        {item.status && <p>Has a status entry, not checked</p>}
      </div>}
      {item.iri ? <Actions iri={item.iri} /> : (
        <p>This blank node has no stable id for Browse, Forms or a query.</p>
      )}
    </article>
  );
}

function List({ rows, active }: { rows: Credential[]; active: boolean }) {
  const [filter, setFilter] = React.useState("");
  const [state, setState] = React.useState("");
  const [now, setNow] = React.useState(Date.now);
  React.useEffect(() => {
    if (!active) return;
    let timer: number;
    const refresh = () => {
      clearTimeout(timer);
      const current = Date.now();
      setNow(current);
      // Wake at the next boundary and periodically catch device clock changes.
      let delay = 60000;
      for (const row of rows) {
        for (const date of row.dates) {
          if (date.instant > current) delay = Math.min(delay, date.instant - current);
        }
      }
      timer = window.setTimeout(refresh, delay);
    };
    refresh();
    document.addEventListener("visibilitychange", refresh);
    return () => {
      clearTimeout(timer);
      document.removeEventListener("visibilitychange", refresh);
    };
  }, [rows, active]);
  const needle = filter.trim().toLowerCase();
  const shown = rows.flatMap((item) => {
    const current = item.detailsRead ? period(item.dates, now) : "Details not read";
    const text = [item.name, item.id, ...item.types, ...item.issuers, ...item.subjects,
      ...item.kinds, ...item.dates.map((d) => d.text)].join(" ").toLowerCase();
    return (!state || current === state) && text.includes(needle)
      ? [<Row key={item.id} item={item} state={current} />] : [];
  });
  return (
    <div className="space-y-3">
      <div className="flex flex-wrap items-end gap-2">
        <label className="min-w-0 flex-[1_1_12rem]">Filter credentials
          <input type="search" className={input} value={filter} onChange={(e) => setFilter(e.target.value)} />
        </label>
        <label className="min-w-0 flex-[1_1_12rem]">Date state
          <select className={input} value={state} onChange={(e) => setState(e.target.value)}>
            <option value="">All states</option>
            {STATES.map((s) => <option key={s}>{s}</option>)}
          </select>
        </label>
      </div>
      <p role="status">{shown.length} of {rows.length} shown · Dates use this device’s clock.</p>
      {shown}
    </div>
  );
}

export default function CredentialsTool() {
  const { workspace } = useWorkspace();
  return <Credentials key={workspace?.id} />;
}

function Credentials() {
  const { open } = useImportDrawer();
  const focusAfterImport = React.useRef(false);
  const explorer = useExplorer();
  const { panelRef, reader, active } = explorer;
  const task = React.useMemo(() => reader && ((signal: AbortSignal) => readCredentials(reader, signal)), [reader]);
  const { data, pending, error } = useStoreTask(task, active);
  const notice = useExploreNotice(explorer, false);
  React.useEffect(() => {
    if (open || !focusAfterImport.current || pending) return;
    focusAfterImport.current = false;
    // Nothing was imported, so the button is still there and the drawer returns focus to it.
    if (panelRef.current?.querySelector("[data-credentials-empty]")) return;
    const filter = panelRef.current?.querySelector<HTMLInputElement>('input[type="search"]');
    if (filter) filter.focus();
    else focusSelectedTab();
  }, [open, pending, panelRef]);
  return (
    <div ref={panelRef} data-tool-panel="credentials" className="h-full space-y-3 overflow-y-auto p-2 text-xs [overflow-wrap:anywhere]">
      <h2 className="font-semibold">Credentials</h2>
      {!reader && notice}
      {error ? <TaskError message={error} /> : !data ? reader && (
        <p role="status">Reading credentials…</p>
      ) : !data.rows.length && !data.partial ? (
        <Empty onImport={() => { focusAfterImport.current = true; }} />
      ) : (
        <div {...staleProps(pending)}>
          {data.truncated && <p role="status">More than 200 credentials. Filters apply to the first 200.</p>}
          {data.partial && <p role="alert">Some credentials or details were cut off. Use Query to see all statements.</p>}
          <List rows={data.rows} active={active} />
        </div>
      )}
    </div>
  );
}
