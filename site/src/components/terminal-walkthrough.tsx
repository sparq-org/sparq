// The CLI and Python walkthroughs on /capabilities. The static site has no backend, so both
// replay recorded sessions. Tests in crates/sparq-cli and crates/sparq-py run every command
// in terminal-walkthroughs.json and compare its output.

import walkthroughs from "@/data/terminal-walkthroughs.json";
import { cn } from "@/lib/utils";

interface Step {
  id: string;
  summary: string;
  transcript: string[];
}

const PROMPT = /^(?:\$|>>>|>|\.\.\.) /;

const PRE_CLASS =
  "min-w-0 overflow-x-auto rounded-lg border bg-muted/40 p-3 font-mono text-[12.5px] leading-relaxed focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring/50";

function Transcript({ label, lines }: { label: string; lines: string[] }) {
  return (
    <pre tabIndex={0} role="group" aria-label={label} className={PRE_CLASS}>
      {lines.map((line, i) => {
        const prompt = PROMPT.exec(line)?.[0] ?? "";
        return (
          <span key={i} className={cn("block", !prompt && "text-muted-foreground")}>
            {/* Not selectable, so a copied command can be pasted straight into a shell. */}
            {prompt && <span className="select-none text-muted-foreground">{prompt}</span>}
            {line.slice(prompt.length) || " "}
          </span>
        );
      })}
    </pre>
  );
}

function TerminalWalkthrough({ intro, steps }: { intro: string; steps: Step[] }) {
  return (
    <div className="space-y-5">
      <p className="measure text-sm text-muted-foreground">{intro}</p>
      <ol className="space-y-5">
        <li className="grid gap-2 lg:grid-cols-[14rem_minmax(0,1fr)] lg:gap-5">
          <div className="text-sm">
            <strong className="font-mono text-[13px]">{walkthroughs.file}</strong>
            <p className="mt-1 text-muted-foreground">The data used below.</p>
          </div>
          <pre
            tabIndex={0}
            role="group"
            aria-label={`Contents of ${walkthroughs.file}`}
            className={PRE_CLASS}
          >
            {walkthroughs.data.join("\n")}
          </pre>
        </li>
        {steps.map((step) => (
          <li
            key={step.id}
            className="grid gap-2 lg:grid-cols-[14rem_minmax(0,1fr)] lg:gap-5"
          >
            <div className="text-sm">
              <strong className="font-mono text-[13px]">{step.id}</strong>
              <p className="mt-1 text-muted-foreground">{step.summary}</p>
            </div>
            <Transcript label={`${step.id} session`} lines={step.transcript} />
          </li>
        ))}
      </ol>
    </div>
  );
}

export function CliWalkthrough() {
  return (
    <TerminalWalkthrough
      intro="A recorded session. Progress messages, which the CLI writes to stderr, are left out."
      steps={walkthroughs.cli}
    />
  );
}

export function PythonWalkthrough() {
  return (
    <TerminalWalkthrough
      intro="A recorded session in the Python prompt. Each step continues from the one before."
      steps={walkthroughs.python}
    />
  );
}
