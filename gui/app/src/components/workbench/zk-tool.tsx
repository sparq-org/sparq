"use client";

import * as React from "react";
import { resolveWasmAsset } from "@sparq/client";
import { Download, Play, Square } from "lucide-react";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { message } from "@/components/workbench/dataset-tool";
import { WorkbenchSparqlEditor } from "@/components/workbench/sparql-editor";
import { TermTable } from "@/components/workbench/term-table";
import { TIER_META } from "@/data/tools";
import { basePath } from "@/lib/base-path";
import { downloadText } from "@/lib/download";
import { useEngine } from "@/lib/engine-context";
import { classifyQuery } from "@/lib/query-form";
import { useWorkspace } from "@/lib/workspace-context";
import type { ZkReply, ZkRequest } from "@/lib/zk.worker";
import {
  FACT_LIMIT, FACTS_QUERY, QUESTIONS, WRAPPER, type ExchangeResult, type Step,
} from "@/lib/zk-exchange";

const STEPS: Record<Step, string> = {
  sign: "The issuer signs the facts…",
  ask: "The verifier prepares the question…",
  prove: "The holder proves the answer…",
  check: "The verifier checks the proof…",
};

const seconds = (ms: number) => `${(ms / 1000).toFixed(1)} s`;

export function ZkTool() {
  const { workspace } = useWorkspace();
  return <ZkExchange key={workspace?.id} />;
}

function Editor({ label, value, onChange, onRun }: {
  label: string; value: string; onChange: (text: string) => void; onRun: () => void;
}) {
  const id = React.useId();
  return (
    <div className="min-w-0 space-y-1">
      <label htmlFor={id} className="font-medium">{label}</label>
      <div className="flex h-40 min-h-28 resize-y flex-col overflow-hidden rounded-md border focus-within:ring-2 focus-within:ring-ring">
        <WorkbenchSparqlEditor
          id={id} value={value} ariaLabel={label} tabIndents={false} onChange={onChange}
          onKeyDown={(e) => {
            if ((e.ctrlKey || e.metaKey) && e.key === "Enter") { e.preventDefault(); onRun(); }
          }}
        />
      </div>
    </div>
  );
}

type Run = { input: object; epoch: number; error?: string; result?: ExchangeResult };

function ZkExchange() {
  const { status, storeEpoch, run: query } = useEngine();
  const [factsQuery, setFactsQuery] = React.useState(FACTS_QUERY);
  const [question, setQuestion] = React.useState(QUESTIONS[0].sparql);
  const [last, setLast] = React.useState<Run>();
  const [busy, setBusy] = React.useState<"run" | "cheat">();
  const [progress, setProgress] = React.useState("");
  const [refusal, setRefusal] = React.useState("");
  const worker = React.useRef<Worker | null>(null);
  const ready = status.kind === "ready";
  const input = React.useMemo(() => ({ factsQuery, question }), [factsQuery, question]);
  const current = last?.input === input ? last : undefined;

  function begin(kind: "run" | "cheat", text: string) {
    setRefusal("");
    setBusy(kind);
    setProgress(text);
  }
  function end() {
    setBusy(undefined);
    setProgress("");
  }
  const stop = React.useCallback(() => {
    worker.current?.terminate();
    worker.current = null;
  }, []);
  React.useEffect(() => stop, [stop]);

  /** One request at a time. The buttons are off until its last reply. */
  function send(target: Worker, request: ZkRequest) {
    return new Promise<ZkReply>((resolve, reject) => {
      target.onmessage = ({ data }: MessageEvent<ZkReply>) => {
        if (data.kind === "step") setProgress(STEPS[data.step]);
        else if (data.kind === "error") reject(new Error(data.message));
        else resolve(data);
      };
      target.onerror = (e) => reject(new Error(e.message || "The proof stopped unexpectedly."));
      target.postMessage(request);
    });
  }

  async function facts(): Promise<string[]> {
    const form = classifyQuery(factsQuery);
    if (form !== "construct" && form !== "describe") {
      throw new Error("Choose the facts with a CONSTRUCT or DESCRIBE query.");
    }
    const { outcome } = await query(factsQuery, { quiet: true });
    if (outcome.kind === "error") throw new Error(outcome.message);
    if (outcome.kind !== "graph") throw new Error("The query for the facts did not finish.");
    return outcome.ntriples.split("\n").filter((line) => line.trim());
  }

  async function run() {
    if (!ready || busy) return;
    const epoch = storeEpoch;
    setLast(undefined);
    begin("run", "Reading the facts…");
    // The same worker keeps the loaded method for the next question.
    const next = worker.current ?? new Worker(new URL("../../lib/zk.worker.ts", import.meta.url));
    worker.current = next;
    try {
      const lines = await facts();
      // The proof method names no syntax error, but the workspace engine does.
      const { outcome } = await query(question, { mode: "explain", quiet: true });
      if (outcome.kind === "error") throw new Error(outcome.message);
      setProgress("Loading the proof method…");
      const asset = async (end: string) => new URL(
        await resolveWasmAsset(`zk-exact/sparq_zk_exact_wasm${end}`, basePath()), window.location.href,
      ).href;
      const [glue, wasm] = await Promise.all([asset(".js"), asset("_bg.wasm")]);
      if (worker.current !== next) return;
      const reply = await send(next, {
        kind: "run", glue, wasm, input: { facts: lines, question },
      });
      if (reply.kind === "result") setLast({ input, epoch, result: reply.result });
    } catch (e) {
      if (worker.current !== next) return;
      stop();
      setLast({ input, epoch, error: message(e) });
    } finally {
      if (worker.current === next || worker.current === null) end();
    }
  }

  async function cheat(kind: "resend" | "alter") {
    if (!worker.current || busy) return;
    begin("cheat", STEPS.check);
    try {
      const reply = await send(worker.current, { kind });
      if (reply.kind === "refused") {
        setRefusal(kind === "alter"
          ? `Refused (${reply.reason}): the proof does not fit the answer.`
          : `Refused (${reply.reason}): this answer was already used once.`);
      }
    } catch (e) {
      setRefusal(message(e));
    } finally {
      end();
    }
  }

  const result = current?.result;
  return (
    <div data-tool-panel="zk" className="h-full space-y-3 overflow-auto p-3 text-xs">
      <div className="flex flex-wrap items-center gap-2">
        <h2 className="text-sm font-semibold">ZK proofs</h2>
        <Badge variant="outline">{TIER_META.research.label}</Badge>
      </div>
      <p>Prove the answer to a question without handing over the facts behind it. This tab plays three parts.
        An issuer signs facts from the workspace with a throwaway key, a holder proves the answer, and a
        verifier checks the proof.</p>
      <p className="rounded-md border border-[var(--warning)]/30 bg-[var(--warning)]/5 p-2">
        This is research. Do not protect real data with it or rely on its answers yet. Nobody outside the
        project has audited it, and there is no published proof that the method hides everything it should.</p>
      <div className="grid items-start gap-3 lg:grid-cols-2">
        <div className="min-w-0 space-y-2">
          <Editor label="Facts to sign (CONSTRUCT or DESCRIBE)" value={factsQuery} onChange={setFactsQuery} onRun={run} />
          <p className="text-muted-foreground">
            One credential holds {FACT_LIMIT} facts: IRIs, blank nodes, whole and decimal numbers, booleans, dates,
            times, and text of up to 128 bytes.</p>
        </div>
        <div className="min-w-0 space-y-2">
          <Editor label="Question (ASK, SELECT or CONSTRUCT)" value={question} onChange={setQuestion} onRun={run} />
          <div className="flex flex-wrap items-center gap-1" role="group" aria-label="Example questions">
            {QUESTIONS.map(({ label, sparql }) => (
              <Button key={label} size="sm" variant={sparql === question ? "secondary" : "outline"}
                aria-pressed={sparql === question} onClick={() => setQuestion(sparql)}>{label}</Button>
            ))}
          </div>
        </div>
      </div>
      <div className="flex flex-wrap items-center gap-2">
        {busy === "run" ? (
          <Button size="sm" variant="outline" onClick={() => { stop(); end(); }}>
            <Square aria-hidden /> Stop
          </Button>
        ) : (
          <Button size="sm" aria-disabled={!ready || !!busy} onClick={run}><Play aria-hidden /> Prove and check</Button>
        )}
        <span role="status" data-zk-status="">{ready ? progress : "Waiting for the workspace…"}</span>
      </div>
      {current?.error && <p className="break-words text-destructive" role="alert">{current.error}</p>}
      {result && (
        <Result result={result} stale={current.epoch !== storeEpoch} busy={!!busy} refusal={refusal} cheat={cheat} />
      )}
    </div>
  );
}

function Result({ result, stale, busy, refusal, cheat }: {
  result: ExchangeResult;
  stale: boolean;
  busy: boolean;
  refusal: string;
  cheat: (kind: "resend" | "alter") => void;
}) {
  const { answer, signed, left, presentation, took } = result;
  const size = Math.round(presentation.length / 1000);
  const count = (n: number) => `${n} ${n === 1 ? "fact" : "facts"}`;
  // Everything that was sent, with the long proof cut short.
  const sent = React.useMemo(() => JSON.stringify(
    JSON.parse(presentation),
    (_, value: unknown) => typeof value === "string" && value.length > 200 ? `${value.slice(0, 60)}…` : value, 2,
  ), [presentation]);
  return (
    <>
      <section aria-label="What the verifier gets" className="space-y-2">
        <h3 className="text-sm font-medium">What the verifier gets</h3>
        <p role="status" data-zk-answer="" className="font-medium">
          {answer.kind === "ask" ? `Proved: the answer is ${answer.value ? "yes" : "no"}.`
            : `Proved: the answer has ${answer.rows.length} ${answer.rows.length === 1 ? "row" : "rows"}.`}
        </p>
        {answer.kind === "table" && (
          <TermTable label="Proved answer" columns={answer.columns} count={answer.rows.length} row={(i) => answer.rows[i]} />
        )}
        <p>The verifier learns this answer, that it is the complete answer over the signed facts, and that they
          carry the issuer’s signature. It does not receive the facts. An answer can still give facts away, so
          ask for no more than you need.</p>
        <p className="text-muted-foreground">
          {size} kB. Proved in {seconds(took.ask + took.prove)} and checked in {seconds(took.check)} on this device.
          {stale && " The workspace has changed since."}
        </p>
        <details>
          <summary className="cursor-pointer">Everything that was sent</summary>
          <div className="mt-2 space-y-2">
            <Button size="sm" variant="outline"
              onClick={() => downloadText("zk-answer.json", presentation, "application/json")}>
              <Download aria-hidden /> Download in full
            </Button>
            <pre tabIndex={0} role="region" aria-label="Sent to the verifier" data-zk-sent=""
              className="max-h-72 overflow-auto whitespace-pre-wrap rounded-md border bg-muted/30 p-2 [overflow-wrap:anywhere]">{sent}</pre>
          </div>
        </details>
        <div className="flex flex-wrap items-center gap-2">
          <span>Try to cheat:</span>
          <Button size="sm" variant="outline" aria-disabled={busy} onClick={() => cheat("alter")}>Alter the proof</Button>
          <Button size="sm" variant="outline" aria-disabled={busy} onClick={() => cheat("resend")}>Send it again</Button>
          <span role="status" data-zk-refusal="">{refusal}</span>
        </div>
      </section>
      <section aria-label="What stays with the holder" className="space-y-2">
        <h3 className="text-sm font-medium">What stays with the holder</h3>
        <p>{count(signed.length)} from the workspace, and {WRAPPER.length} that make them a credential. A question
          can see all of them.</p>
        <TermTable label="Signed facts" columns={["Fact"]} count={signed.length + WRAPPER.length}
          row={(i) => [i < signed.length ? signed[i] : WRAPPER[i - signed.length]]} />
        {left.length > 0 && (
          <>
            <p role="note">{count(left.length)} could not be signed, so the answer does not cover {left.length === 1 ? "it" : "them"}.</p>
            <TermTable label="Facts left out" columns={["Fact"]} count={left.length} row={(i) => [left[i]]} />
          </>
        )}
      </section>
    </>
  );
}
