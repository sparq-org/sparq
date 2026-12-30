"use client";

import * as React from "react";
import { resolveWasmAsset } from "@sparq/client";
import { Play, Square } from "lucide-react";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { DatasetHeader, message } from "@/components/workbench/dataset-tool";
import { ExampleQuestions, QueryField } from "@/components/workbench/query-field";
import { TermTable } from "@/components/workbench/term-table";
import { TIER_META } from "@/data/tools";
import { basePath } from "@/lib/base-path";
import { useEngine } from "@/lib/engine-context";
import type { MpcReply, MpcRequest } from "@/lib/mpc.worker";
import {
  graphQuery, inGraph, MAX_HOLDERS, MPC_QUESTIONS, MPC_SAMPLE, SAMPLE_GRAPHS, type JointResult,
} from "@/lib/mpc";
import { useWorkspace } from "@/lib/workspace-context";

export function MpcTool() {
  const { workspace } = useWorkspace();
  return <JointAnswers key={workspace?.id} />;
}

type Run = { input: string; epoch: number; error?: string; result?: JointResult };

function JointAnswers() {
  const { status, storeEpoch, graphs, run: query } = useEngine();
  const [question, setQuestion] = React.useState(MPC_QUESTIONS[0].sparql);
  /** The graphs that the person switched on or off. */
  const [chosen, setChosen] = React.useState<Record<string, boolean>>({});
  const [last, setLast] = React.useState<Run>();
  const [progress, setProgress] = React.useState("");
  const worker = React.useRef<Worker | null>(null);
  const ready = status.kind === "ready";

  const named = React.useMemo(
    () => graphs.flatMap(({ graph, count }) => graph && !graph.startsWith("_:") ? [{ graph, count }] : []), [graphs],
  );
  // All graphs take part at first, as far as there are places.
  const holders = React.useMemo(
    () => named.map(({ graph }) => graph).filter((graph, i) => chosen[graph] ?? i < MAX_HOLDERS), [named, chosen],
  );
  const input = `${question}\n${holders.join("\n")}`;
  const current = last?.input === input ? last : undefined;
  const sample = SAMPLE_GRAPHS.some((graph) => named.some((one) => one.graph === graph)) ? undefined : MPC_SAMPLE;

  const stop = React.useCallback(() => {
    worker.current?.terminate();
    worker.current = null;
  }, []);
  React.useEffect(() => stop, [stop]);

  async function run() {
    if (!ready || progress) return;
    const epoch = storeEpoch;
    setLast(undefined);
    setProgress("Reading the graphs…");
    const next = new Worker(new URL("../../lib/mpc.worker.ts", import.meta.url));
    worker.current = next;
    try {
      if (!holders.length) throw new Error("Choose at least one graph.");
      if (holders.length > MAX_HOLDERS) throw new Error(`Choose at most ${MAX_HOLDERS} graphs.`);
      const data: [string, string][] = [];
      for (const graph of holders) {
        const { outcome } = await query(graphQuery(graph), { quiet: true });
        if (outcome.kind === "error") throw new Error(outcome.message);
        if (outcome.kind !== "graph") throw new Error("The query for a graph did not finish.");
        data.push([graph, inGraph(outcome.ntriples, graph)]);
      }
      if (worker.current !== next) return;
      setProgress("Working out the answer…");
      const asset = async (end: string) => new URL(
        await resolveWasmAsset(`mpc/sparq_mpc_wasm${end}`, basePath()), window.location.href,
      ).href;
      const [glue, wasm] = await Promise.all([asset(".js"), asset("_bg.wasm")]);
      if (worker.current !== next) return;
      const result = await new Promise<JointResult>((resolve, reject) => {
        next.onmessage = ({ data: reply }: MessageEvent<MpcReply>) =>
          "error" in reply ? reject(new Error(reply.error)) : resolve(reply.result);
        next.onerror = (e) => reject(new Error(e.message || "The run stopped unexpectedly."));
        next.postMessage({ glue, wasm, query: question, graphs: data } satisfies MpcRequest);
      });
      setLast({ input, epoch, result });
    } catch (e) {
      if (worker.current === next) setLast({ input, epoch, error: message(e) });
    } finally {
      if (worker.current === next) {
        stop();
        setProgress("");
      }
    }
  }

  return (
    <div data-tool-panel="mpc" className="h-full space-y-3 overflow-auto p-3 text-xs">
      <DatasetHeader title="MPC" ready={ready} retry={() => {}} sample={sample} sampleFormat="trig">
        <p>Several organisations add up numbers together, and none of them shows its data to another. MPC stands for
          multi-party computation. Here each named graph of the workspace is one organisation.</p>
      </DatasetHeader>
      <p className="rounded-md border border-[var(--warning)]/30 bg-[var(--warning)]/5 p-2">
        <Badge variant="outline">{TIER_META.research.label}</Badge>{" "}
        This shows how the method works. It protects nothing here, because every program runs in this one tab. It
        assumes that every program follows the protocol, and that no two of the three computing parties work together.</p>
      <div className="grid items-start gap-3 lg:grid-cols-2">
        <div className="min-w-0 space-y-2">
          <QueryField label="Question (a sum or count)" value={question} onChange={setQuestion} onRun={run} />
          <ExampleQuestions examples={MPC_QUESTIONS} current={question} pick={setQuestion} />
          <p className="text-muted-foreground">
            Ask for one SUM or COUNT over a join: one GRAPH block with the rows to add up, and one for each list to
            match them with. Compare the sum with a number to learn only yes or no.</p>
        </div>
        <fieldset className="min-w-0 space-y-1">
          <legend className="font-medium">Who takes part</legend>
          {ready && !named.length && <p>This workspace has no named graphs yet.{sample && " The sample adds three."}</p>}
          <ul className="max-h-40 overflow-auto">
            {named.map(({ graph, count }) => (
              <li key={graph}>
                <label className="flex items-center gap-2 py-0.5">
                  <input type="checkbox" checked={holders.includes(graph)}
                    onChange={(e) => setChosen({ ...chosen, [graph]: e.target.checked })} />
                  <span className="min-w-0 break-all">{graph}</span>
                  <span className="shrink-0 text-muted-foreground">{count} {count === 1 ? "fact" : "facts"}</span>
                </label>
              </li>
            ))}
          </ul>
        </fieldset>
      </div>
      <div className="flex flex-wrap items-center gap-2">
        {progress ? (
          <Button size="sm" variant="outline" onClick={() => { stop(); setProgress(""); }}>
            <Square aria-hidden /> Stop
          </Button>
        ) : (
          <Button size="sm" aria-disabled={!ready} onClick={run}><Play aria-hidden /> Work it out together</Button>
        )}
        <span role="status" data-mpc-status="">{progress}</span>
      </div>
      {current?.error && <p className="break-words text-destructive" role="alert">{current.error}</p>}
      {current?.result && <Result result={current.result} stale={current.epoch !== storeEpoch} />}
    </div>
  );
}

const PARTIES = ["A", "B", "C"];
const kilobytes = (bytes: number) => `${(bytes / 1000).toFixed(1)} kB`;

function Result({ result, stale }: { result: JointResult; stale: boolean }) {
  const { columns, rows, sameAsPlain, holders, maxValue, groups, parties } = result;
  const yesOrNo = rows.length === 1 && rows[0].length === 1 && /^"(true|false)"/.exec(rows[0][0]);
  return (
    <>
      <section aria-label="What everybody learns" className="space-y-2">
        <h3 className="text-sm font-medium">What everybody learns</h3>
        <p role="status" data-mpc-answer="" className="font-medium">
          {yesOrNo ? `The answer is ${yesOrNo[1] === "true" ? "yes" : "no"}.`
            : `The answer has ${rows.length} ${rows.length === 1 ? "row" : "rows"}.`}
        </p>
        {!yesOrNo && <TermTable label="Joint answer" columns={columns} count={rows.length} row={(i) => rows[i]} />}
        <p data-mpc-check="">
          {sameAsPlain ? "An ordinary query over all these graphs in one place gives the same answer."
            : "An ordinary query over all these graphs in one place gives another answer. Please report this as a bug."}
          {stale && " The workspace has changed since."}
        </p>
        <p>Before the run, everybody also knows the question and these limits
          {maxValue !== null && `, that no number is larger than ${maxValue.toLocaleString("en")}`}
          {groups.length > 0 && `, and the ${groups.length} possible groups (${groups.slice(0, 5).join(", ")}${groups.length > 5 ? ", …" : ""})`}. In a real run the organisations agree
          on them before anybody looks at the data. Here they are read from the data and rounded up.</p>
        <TermTable label="Public limits" columns={["Organisation", "Rows to add up, at most", "Rows to match, at most"]}
          count={holders.length}
          row={(i) => [holders[i].graph, `${holders[i].limits.facts}`, `${holders[i].limits.matches}`]} />
      </section>
      <section aria-label="What each computing party gets" className="space-y-2">
        <h3 className="text-sm font-medium">What each computing party gets</h3>
        <p>Each organisation splits its rows into random-looking parts and sends some to each of three computing
          parties. One party can’t read a row from its parts. Two parties together could, because every part goes
          to two of them. These are the first numbers that each party received. They are different in every run.</p>
        <TermTable label="Received by the computing parties" columns={["Party", "From", "First numbers"]}
          count={parties.length * holders.length}
          row={(i) => {
            const [party, holder] = [Math.floor(i / holders.length), i % holders.length];
            return [PARTIES[party], holders[holder].graph, parties[party].seen[holder].join(" ")];
          }} />
        <TermTable label="Work of the computing parties"
          columns={["Party", "Got from the organisations", "Sent to the other parties", "Rounds", "Computing time"]}
          count={parties.length}
          row={(i) => [
            PARTIES[i], kilobytes(parties[i].inputBytes), kilobytes(parties[i].sentBytes), `${parties[i].rounds}`,
            `${parties[i].milliseconds.toFixed(1)} ms`,
          ]} />
      </section>
      <section aria-label="What stays with each organisation" className="space-y-2">
        <h3 className="text-sm font-medium">What stays with each organisation</h3>
        <p>Its graph, and how many of its rows the question uses.</p>
        <TermTable label="Rows of each organisation" columns={["Organisation", "Rows to add up", "Rows to match"]}
          count={holders.length}
          row={(i) => [holders[i].graph, `${holders[i].rows.facts}`, `${holders[i].rows.matches}`]} />
      </section>
    </>
  );
}
