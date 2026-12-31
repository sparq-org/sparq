"use client";

// Ask in plain language: a model that the user chose turns the question into SPARQL, and the query
// goes into the editor. crates/sparq-nlq-wasm writes the prompts and checks the replies in the tab;
// lib/model-client.ts sends them. The key is kept in `session` below and nowhere else.

import * as React from "react";
import { Loader2, SendHorizontal, Settings2, Square } from "lucide-react";

import { Button } from "@/components/ui/button";
import { message } from "@/components/workbench/dataset-tool";
import { useEngine } from "@/lib/engine-context";
import { isFormDraftGraph } from "@/lib/form-draft";
import {
  complete, isPlaintext, listModels, modelHost, serviceProblem, type ModelService, type ServiceKind,
} from "@/lib/model-client";
import { loadNlq, type Answer, type Questions } from "@/lib/nlq-wasm";
import { termToNTriples } from "@sparq/client";
import { cn } from "@/lib/utils";
import { nextPaint } from "@/lib/yield";

/** Lives as long as the page: closing the Query tab keeps it, a reload drops it. */
let session: ModelService = {
  kind: "anthropic",
  address: "http://localhost:11434/v1",
  key: "",
  model: "",
};

const SERVICES: [ServiceKind, string][] = [
  ["anthropic", "Anthropic"],
  ["openai", "OpenAI"],
  ["other", "Another address (Ollama, …)"],
];

const field = "block h-7 w-full rounded-md border bg-background px-2 text-xs";

const isReady = (service: ModelService) => !serviceProblem(service) && service.model.trim() !== "";

type State =
  | { kind: "idle" }
  | { kind: "working"; text: string }
  | { kind: "failed"; text: string }
  | { kind: "answered"; answer: Answer; model: string };

type Shown = { title: string; text: string }[];

function conversation({ rounds }: Answer): Shown {
  return rounds.flatMap(({ prompt, reply, problem }, i) => [
    { title: `Sent ${i + 1}`, text: prompt },
    { title: `Reply ${i + 1}`, text: reply },
    ...(problem ? [{ title: "Refused", text: problem }] : []),
  ]);
}

export function AskBar({ open, onQuery }: {
  open: boolean;
  /** `checked` says whether the query passed all checks. */
  onQuery: (sparql: string, checked: boolean) => void;
}) {
  const { run, storeEpoch, graphs, inferenceMode, inferenceStatus, status } = useEngine();
  const [service, setService] = React.useState(session);
  const [editing, setEditing] = React.useState(!isReady(session));
  const [question, setQuestion] = React.useState("");
  const [chosenGraph, setChosenGraph] = React.useState<string | null>(null);
  const [state, setState] = React.useState<State>({ kind: "idle" });
  const [shown, setShown] = React.useState<Shown | null>(null);
  const request = React.useRef<AbortController | null>(null);
  const loaded = React.useRef<{ of: unknown[]; questions: Questions } | null>(null);
  const input = React.useRef<HTMLInputElement>(null);
  const settings = React.useRef<HTMLSelectElement>(null);

  // Inference folds the named graphs into one, so there is nothing to choose then.
  const names = inferenceMode === "off" ? graphs.filter((g) => !g.graph || !isFormDraftGraph(g.graph)) : [];
  const graph = names.some((g) => g.graph === chosenGraph) ? chosenGraph : (names[0]?.graph ?? null);
  const working = state.kind === "working";
  const canAsk = status.kind === "ready" && isReady(service) && question.trim() !== "";

  React.useEffect(() => {
    if (open) (settings.current ?? input.current)?.focus();
  }, [open, editing]);
  React.useEffect(() => () => {
    request.current?.abort();
    loaded.current?.questions.free();
    loaded.current = null;
  }, []);

  function change(patch: Partial<ModelService>) {
    session = { ...service, ...patch };
    setService(session);
  }

  /** The data as the queries see them, with what inference adds. Read again after an edit. */
  async function read(signal: AbortSignal): Promise<Questions> {
    const of = [storeEpoch, inferenceStatus, graph];
    if (loaded.current && of.every((x, i) => x === loaded.current?.of[i])) return loaded.current.questions;
    const { Questions } = await loadNlq();
    const triples = "?s ?p ?o";
    const where = graph === null ? triples : `GRAPH ${termToNTriples({ type: "uri", value: graph })} { ${triples} }`;
    const { outcome } = await run(`CONSTRUCT { ${triples} } WHERE { ${where} }`, { quiet: true, signal });
    signal.throwIfAborted();
    if (outcome.kind !== "graph") {
      throw new Error(outcome.kind === "error" ? outcome.message : "Could not read the data.");
    }
    const questions = new Questions(outcome.ntriples, "ntriples", graph ?? undefined);
    loaded.current?.questions.free();
    loaded.current = { of, questions };
    return questions;
  }

  /** Runs one task at a time and puts its failure on the status line. */
  async function start(task: (signal: AbortSignal) => Promise<State>) {
    if (request.current) return;
    const controller = new AbortController();
    request.current = controller;
    setShown(null);
    setState({ kind: "working", text: "Reading your data…" });
    let next: State;
    try {
      await nextPaint();
      next = await task(controller.signal);
    } catch (e) {
      next = { kind: "failed", text: controller.signal.aborted ? "Stopped." : message(e) };
    }
    request.current = null;
    setState(next);
  }

  const ask = () => start(async (signal) => {
    const questions = await read(signal);
    let sent = 0;
    const reply = await questions.ask(question, (prompt) => {
      signal.throwIfAborted();
      sent += 1;
      const again = sent > 1 ? ` Its query was refused, so it tries again (${sent} of 3).` : "";
      setState({ kind: "working", text: `Waiting for ${service.model}.${again}` });
      return complete(service, prompt, signal);
    });
    signal.throwIfAborted();
    const answer = JSON.parse(reply) as Answer;
    if (answer.sparql) onQuery(`# ${question.trim()}\n${answer.sparql}`, !answer.error);
    return { kind: "answered", answer, model: service.model };
  });

  const submit = () => {
    if (canAsk) void ask();
  };
  const stop = () => request.current?.abort();

  const preview = () => start(async (signal) => {
    const text = (await read(signal)).prompt(question);
    setShown([{ title: `This would go to ${modelHost(service)}`, text }]);
    return { kind: "idle" };
  });

  return (
    <div hidden={!open} id="ask-bar" className="max-h-[60%] overflow-auto border-b bg-card px-3 py-2 text-xs" data-ask-bar="">
      {editing && (
        <ModelSettings service={service} change={change} first={settings} done={() => setEditing(false)} />
      )}
      <form
        className={cn("flex-wrap items-center gap-2", editing ? "hidden" : "flex")}
        onSubmit={(e) => {
          e.preventDefault();
          submit();
        }}
      >
        <input
          ref={input}
          aria-label="Your question"
          placeholder="Ask a question about your data"
          className={cn(field, "min-w-48 flex-1")}
          value={question}
          onChange={(e) => {
            setQuestion(e.target.value);
            if (working) return;
            setShown(null);
            setState({ kind: "idle" });
          }}
        />
        {names.length > 1 && (
          <label className="flex items-center gap-1.5">
            Graph
            <select className={cn(field, "w-40")} value={graph ?? ""}
              onChange={(e) => { setChosenGraph(e.target.value || null); setShown(null); }}>
              {names.map(({ graph: name }) => (
                <option key={name ?? ""} value={name ?? ""}>{name ?? "Default graph"}</option>
              ))}
            </select>
          </label>
        )}
        {/* One button for both, so that it keeps the keyboard focus. Not a submit button: Enter
            in the question must not stop a request. */}
        <Button type="button" size="sm" variant={working ? "destructive" : "default"}
          aria-disabled={!working && !canAsk} onClick={working ? stop : submit}
          className="aria-disabled:cursor-default aria-disabled:opacity-50">
          {working
            ? <><Square className="size-3.5" aria-hidden /> Stop</>
            : <><SendHorizontal className="size-3.5" aria-hidden /> Ask</>}
        </Button>
        <Button type="button" size="sm" variant="ghost" onClick={() => setEditing(true)}
          title="Change the model or the key" className="max-w-56">
          <Settings2 className="size-3.5" aria-hidden /> <span className="truncate">{service.model}</span>
        </Button>
      </form>
      <div className={cn("mt-1.5 flex-wrap items-baseline gap-x-3 gap-y-1", editing ? "hidden" : "flex")}>
        <p role="status" data-ask-status={state.kind} className={cn(
          "min-w-0 break-words",
          state.kind === "failed" || (state.kind === "answered" && state.answer.error)
            ? "text-destructive" : "text-muted-foreground",
        )}>
          {working && <Loader2 className="mr-1 inline size-3 animate-spin" aria-hidden />}
          <StatusText state={state} service={service} />
        </p>
        {!working && question.trim() !== "" && status.kind === "ready" && (
          <button type="button" className="text-primary underline-offset-4 hover:underline"
            aria-expanded={shown !== null}
            onClick={() => {
              if (shown) setShown(null);
              else if (state.kind === "answered") setShown(conversation(state.answer));
              else void preview();
            }}>
            {shown ? "Hide" : state.kind === "answered" ? "Show the conversation" : "Show what is sent"}
          </button>
        )}
      </div>
      {!editing && shown?.map(({ title, text }, i) => (
        <section key={i} aria-label={title} className="mt-2">
          <h3 className="font-medium">{title}</h3>
          <pre tabIndex={0} aria-label={title}
            className="mt-1 max-h-48 overflow-auto whitespace-pre-wrap break-words rounded-md border bg-background p-2 font-mono text-[11px]">
            {text}
          </pre>
        </section>
      ))}
    </div>
  );
}

function StatusText({ state, service }: { state: State; service: ModelService }) {
  if (state.kind === "working" || state.kind === "failed") return state.text;
  if (state.kind === "answered") {
    const { answer, model } = state;
    if (!answer.error) {
      return `${model} wrote the query below. Read it before you trust the result: it can run and still answer another question.`;
    }
    const reason = `No query passed the checks: ${answer.error}`;
    return answer.sparql ? `${reason} The last one is in the editor and has not run.` : reason;
  }
  const open = isPlaintext(service) ? " It travels unencrypted." : "";
  return `Your question goes to ${modelHost(service)} with a summary of the data and sample values.${open}`;
}

function ModelSettings({ service, change, first, done }: {
  service: ModelService;
  change: (patch: Partial<ModelService>) => void;
  first: React.RefObject<HTMLSelectElement | null>;
  done: () => void;
}) {
  const [models, setModels] = React.useState<string[]>([]);
  const [notice, setNotice] = React.useState("");
  const listing = React.useRef<AbortController | null>(null);
  React.useEffect(() => () => listing.current?.abort(), []);
  const problem = serviceProblem(service);

  function connect(patch: Partial<ModelService>) {
    listing.current?.abort();
    setModels([]);
    setNotice("");
    change(patch);
  }
  async function list() {
    if (problem) return setNotice(problem);
    listing.current?.abort();
    const { signal } = (listing.current = new AbortController());
    setNotice("Reading the list of models…");
    try {
      const found = await listModels(service, signal);
      if (signal.aborted) return;
      setModels(found);
      setNotice(found.length ? "" : "The service lists no models. Enter the name yourself.");
    } catch (e) {
      if (!signal.aborted) setNotice(message(e));
    }
  }
  return (
    <form
      aria-label="Language model"
      className="flex flex-wrap items-end gap-2"
      onSubmit={(e) => {
        e.preventDefault();
        if (isReady(service)) done();
        else setNotice(problem ?? "Enter the name of a model.");
      }}
    >
      <p className="w-full text-muted-foreground">A language model of your choice turns questions into SPARQL.</p>
      <label className="min-w-44 flex-1">Service
        <select ref={first} className={field} value={service.kind}
          onChange={(e) => connect({ kind: e.target.value as ServiceKind, key: "", model: "" })}>
          {SERVICES.map(([kind, name]) => <option key={kind} value={kind}>{name}</option>)}
        </select>
      </label>
      {service.kind === "other" && (
        <label className="min-w-44 flex-1">Address
          <input type="url" spellCheck={false} className={field} value={service.address}
            onChange={(e) => connect({ address: e.target.value })} />
        </label>
      )}
      <label className="min-w-44 flex-1">{service.kind === "other" ? "Key, if it needs one" : "Your key"}
        <input type="password" autoComplete="off" spellCheck={false} className={field} value={service.key}
          onChange={(e) => connect({ key: e.target.value })} />
      </label>
      <div className="flex min-w-64 flex-1 items-end gap-2">
        <div className="min-w-0 flex-1">
          <label htmlFor="ask-model">Model</label>
          {models.length ? (
            <select id="ask-model" className={field} value={service.model} onChange={(e) => change({ model: e.target.value })}>
              <option value="">Choose one</option>
              {models.map((name) => <option key={name}>{name}</option>)}
            </select>
          ) : (
            <input id="ask-model" spellCheck={false} autoComplete="off" className={field} value={service.model}
              onChange={(e) => change({ model: e.target.value })} />
          )}
        </div>
        <Button type="button" size="sm" variant="outline" onClick={() => void list()}>List models</Button>
      </div>
      <Button type="submit" size="sm">Use this model</Button>
      <p className="w-full text-muted-foreground">
        The key goes only to {modelHost(service) ?? "this service"}. It is never saved: reloading the page forgets it.
      </p>
      <p role="status" className="w-full break-words empty:hidden">{notice}</p>
    </form>
  );
}
