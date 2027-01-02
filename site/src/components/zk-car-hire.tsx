"use client";

// [OPUS-4.8] sq-13rg / sq-4r4b — the ZK car-hire flagship demo. Real in-browser
// UltraHonk proving of the age-gate sub-proof (see src/lib/zk-prover.ts); honest
// about what is live, what is composed-but-not-yet-wired, and what is research-grade
// and NOT externally audited.

import * as React from "react";
import {
  ShieldCheck,
  Loader2,
  Play,
  Eye,
  EyeOff,
  FileLock2,
  ArrowRight,
  CircleCheck,
  CircleAlert,
  Cpu,
  KeyRound,
  CircleDot,
  PackageCheck,
} from "lucide-react";
import { toast } from "sonner";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  Card,
  CardContent,
  CardHeader,
  CardTitle,
} from "@/components/ui/card";
import { cn } from "@/lib/utils";
import {
  proveAgeEligibility,
  prewarmProver,
  loadVerifier,
  PROVABLE_AGES,
  type ProofResult,
} from "@/lib/zk-prover";
import {
  verifyCapturedProofs,
  type CapturedManifest,
  type VerificationKeys,
} from "@/lib/zk-captured";
import { withBasePath } from "@/lib/base-path";
import { AGE_THRESHOLD, isFalseClaim } from "@/lib/age-claim";
import {
  CREDENTIAL_TURTLE,
  ELIGIBILITY_QUERY,
  DISCLOSURE,
  CIRCUIT_FAMILY,
  CIRCUIT_FAMILY_EXPLAINER,
  COMPOSITION_MEMBERS,
  PUBLIC_INPUT_LABELS,
  type FamilyStatus,
} from "@/data/zk-car-hire";
import { ZK_MEMBERS } from "@/data/zk-circuit-costs";

type Phase =
  | { kind: "idle" }
  | { kind: "loading" } // fetching circuit + bb.js/noir wasm
  | { kind: "proving" }
  | { kind: "verifying" }
  | { kind: "done"; result: ProofResult }
  | { kind: "rejected"; message: string } // under-age → unsatisfiable
  | { kind: "error"; message: string };

/** What the check of the captured presentation found. */
interface VerifyResult {
  /** One entry for each proof, in the order of COMPOSITION_MEMBERS. */
  proofs: boolean[];
  byteLength: number;
  capturedAt: string;
  verifyMs: number;
  threads: number;
}

// The phases of checking the captured presentation, apart from the live-prove Phase so
// that each path's status text stays exact.
type VerifyPhase =
  | { kind: "idle" }
  | { kind: "loading" }
  | { kind: "verifying"; proofs: boolean[] } // the results so far
  | { kind: "done"; result: VerifyResult }
  | { kind: "error"; message: string };

// Which engine the page runs. `prove` makes and checks one fresh proof in the tab, the
// age-gate. `verify` checks a whole presentation that the native prover made ahead of time.
type RunMode = "prove" | "verify";

// The status of one row. Only a check that ran in the tab makes a row `verified` or
// `failed`. `composed` marks, in `prove` mode, the proofs that only the native prover makes.
// `rejected` marks the age-gate when the claim is false, so that no proof exists.
type StepStatus = "queued" | "active" | "verified" | "failed" | "rejected" | "composed";

// [OPUS-4.8] Prover warm-up lifecycle, surfaced as a subtle indicator — mirrors the
// SPARQL REPL's Engine pill. The dynamic-import + circuit fetch + Barretenberg WASM
// instantiate is kicked off on mount (prewarmProver) so the first "Generate ZK proof"
// pays no cold start. The proving path awaits the same shared promise as a safety net.
type ProverState = "cold" | "warming" | "ready" | "error";

export function ZkCarHire() {
  const [age, setAge] = React.useState(30);
  const [phase, setPhase] = React.useState<Phase>({ kind: "idle" });
  const [verifyPhase, setVerifyPhase] = React.useState<VerifyPhase>({ kind: "idle" });
  const [mode, setMode] = React.useState<RunMode>("prove");
  const [prover, setProver] = React.useState<ProverState>("warming");

  // Pre-warm the in-browser ZK prover in the background on mount, off the render path.
  // A failure resets the indicator; proveAgeEligibility still awaits the shared init,
  // so the button never silently no-ops or throws on a cold prover. Route-scoped (this
  // component only renders on the ZK pages) so the ~MB bb.js WASM is never fetched on
  // other routes — the prover assets stay off /try, /papers, /benchmarks, etc.
  React.useEffect(() => {
    let cancelled = false;
    prewarmProver()
      .then(() => {
        if (!cancelled) setProver("ready");
      })
      .catch(() => {
        // Transient load failure (fetch/instantiate) — the cache self-resets, so the
        // next "Generate ZK proof" retries the cold start. Surface it on the pill only.
        if (!cancelled) setProver("error");
      });
    return () => {
      cancelled = true;
    };
  }, []);

  const run = React.useCallback(async () => {
    try {
      setPhase({ kind: "loading" });
      // small yield so the "loading" status paints before the heavy wasm fetch.
      await new Promise((r) => setTimeout(r, 0));
      setPhase({ kind: "proving" });
      const result = await proveAgeEligibility(age);
      // The shared prover init resolved (proveAgeEligibility awaits it): reflect ready.
      setProver("ready");
      setPhase({ kind: "verifying" });
      // verifyProof already ran inside proveAgeEligibility; reflect it.
      setPhase({ kind: "done", result });
      if (!result.verified) {
        toast.error("Proof did not verify", {
          description: "The in-tab verifier rejected the generated proof.",
        });
      }
    } catch (e) {
      const message = e instanceof Error ? e.message : String(e);
      if (isFalseClaim(message)) {
        setPhase({
          kind: "rejected",
          message:
            "The circuit is unsatisfiable for this age — you cannot produce a proof of eligibility you do not have. (This is the soundness of the age-gate, live.)",
        });
      } else {
        setPhase({ kind: "error", message });
        toast.error("Proving failed", { description: message });
      }
    }
  }, [age]);

  // Checks every proof of the captured presentation in the tab. The native prover made them
  // ahead of time, so this also works where proving is too heavy.
  const runVerify = React.useCallback(async () => {
    try {
      setVerifyPhase({ kind: "loading" });
      const [manifest, keys, { verifier, threads }] = await Promise.all([
        fetchJson<CapturedManifest>(CAPTURED_PRESENTATION),
        fetchJson<VerificationKeys>("/zk/car-hire-keys.json"),
        loadVerifier(),
      ]);
      setProver("ready");
      setVerifyPhase({ kind: "verifying", proofs: [] });
      const start = performance.now();
      const proofs = await verifyCapturedProofs(manifest, keys, verifier, (soFar) =>
        setVerifyPhase({ kind: "verifying", proofs: soFar }),
      );
      setVerifyPhase({
        kind: "done",
        result: {
          proofs,
          byteLength: manifest.subProofs.reduce((sum, p) => sum + p.proof.length, 0),
          capturedAt: manifest.capturedAt,
          verifyMs: performance.now() - start,
          threads,
        },
      });
      if (!proofs.every(Boolean)) {
        toast.error("A captured proof did not verify", {
          description: "The in-tab verifier rejected at least one of the proofs.",
        });
      }
    } catch (e) {
      const message = e instanceof Error ? e.message : String(e);
      setVerifyPhase({ kind: "error", message });
      toast.error("Verify failed", { description: message });
    }
  }, []);

  const busy =
    phase.kind === "loading" ||
    phase.kind === "proving" ||
    phase.kind === "verifying";

  const verifyBusy =
    verifyPhase.kind === "loading" || verifyPhase.kind === "verifying";

  const statusText =
    phase.kind === "loading"
      ? "Loading the Noir + Barretenberg prover (WASM)…"
      : phase.kind === "proving"
        ? "Proving age ≥ 25 in your tab (UltraHonk)…"
        : phase.kind === "verifying"
          ? "Verifying the proof…"
          : phase.kind === "done"
            ? phase.result.verified
              ? "Proof generated and verified — in your tab."
              : "Proof generated but did NOT verify."
            : phase.kind === "rejected"
              ? "No proof produced — claim is unsatisfiable."
              : phase.kind === "error"
                ? "Proving failed."
                : "Idle — choose an age and generate a proof.";

  const verifyStatusText =
    verifyPhase.kind === "loading"
      ? "Loading the Barretenberg verifier (WASM)…"
      : verifyPhase.kind === "verifying"
        ? `Verified ${verifyPhase.proofs.length} of ${COMPOSITION_MEMBERS.length} captured proofs…`
        : verifyPhase.kind === "done"
          ? verifyPhase.result.proofs.every(Boolean)
            ? "All captured proofs verified — in your tab."
            : "Not all captured proofs verified."
          : verifyPhase.kind === "error"
            ? "Verify failed."
            : "Idle — verify the captured proofs.";

  const underAge = age < AGE_THRESHOLD;

  const ageGateStatus: StepStatus =
    phase.kind === "loading" || phase.kind === "proving" || phase.kind === "verifying"
      ? "active"
      : phase.kind === "done"
        ? phase.result.verified
          ? "verified"
          : "failed"
        : phase.kind === "rejected"
          ? "rejected"
          : "queued";

  // The results of the captured proofs, as far as they are checked.
  const checked =
    verifyPhase.kind === "verifying"
      ? verifyPhase.proofs
      : verifyPhase.kind === "done"
        ? verifyPhase.result.proofs
        : [];
  const capturedStatus = (index: number): StepStatus =>
    index < checked.length
      ? checked[index]
        ? "verified"
        : "failed"
      : verifyPhase.kind === "verifying" && index === checked.length
        ? "active"
        : "queued";

  const steps = COMPOSITION_MEMBERS.map((member, index) => ({
    member,
    status: mode === "verify" ? capturedStatus(index) : member.live ? ageGateStatus : "composed",
    gates: ZK_MEMBERS.find((x) => x.member === member.snapshot)?.gate_count ?? null,
  }));

  // The verdict says no more than what the tab checked: the age-gate alone, or each captured
  // proof by itself. The panel says so next to it.
  const eligible =
    mode === "prove"
      ? phase.kind === "done" && phase.result.verified
      : verifyPhase.kind === "done" && verifyPhase.result.proofs.every(Boolean);

  return (
    <div className="space-y-8">
      {/* ── The flow: private credentials → query → proof → verdict ── */}
      <FlowStrip />

      <div className="grid grid-cols-1 gap-6 lg:grid-cols-2">
        {/* Private inputs */}
        <Card>
          <CardHeader className="flex-row flex-wrap items-center justify-between gap-2 space-y-0">
            <CardTitle className="flex items-center gap-2 text-base">
              <FileLock2 className="size-4 text-primary" />
              Your credentials (private)
            </CardTitle>
            <Badge variant="muted">
              <EyeOff className="size-3" /> never leaves your device
            </Badge>
          </CardHeader>
          <CardContent className="space-y-3">
            {/* [FABLE-5] tabIndex=0: keyboard-focusable scrollable region (scrollable-region-focusable, sq-0rbfn) */}
            <pre tabIndex={0} className="max-h-64 overflow-auto rounded-lg border bg-muted/40 p-3 font-mono text-[11.5px] leading-relaxed">
              {CREDENTIAL_TURTLE}
            </pre>
            <p className="text-xs text-muted-foreground">
              Two W3C Verifiable Credentials — a gov-ID and a DVLA driving
              licence. The car-hire desk never sees this Turtle; only commitments
              to it and the eligibility verdict.
            </p>
          </CardContent>
        </Card>

        {/* The query + the prove control */}
        <Card>
          <CardHeader className="flex-row flex-wrap items-center justify-between gap-2 space-y-0">
            <CardTitle className="flex items-center gap-2 text-base">
              <ShieldCheck className="size-4 text-primary" />
              The desk’s eligibility query (public)
            </CardTitle>
            <div className="flex flex-wrap items-center justify-end gap-2">
              <ProverIndicator prover={prover} />
              <Badge variant="success">
                <Cpu className="size-3" /> Live via bb.js
              </Badge>
            </div>
          </CardHeader>
          <CardContent className="space-y-4">
            {/* [FABLE-5] tabIndex=0: keyboard-focusable scrollable region (scrollable-region-focusable, sq-0rbfn) */}
            <pre tabIndex={0} className="overflow-auto rounded-lg border bg-muted/40 p-3 font-mono text-[11.5px] leading-relaxed">
              {ELIGIBILITY_QUERY}
            </pre>

            <div className="space-y-2">
              <label
                htmlFor="zk-age"
                className="flex items-center justify-between text-sm font-medium"
              >
                <span>Your real age (the witness)</span>
                <span className="tabular text-muted-foreground">{age}</span>
              </label>
              <div className="flex flex-wrap gap-1.5" role="group" aria-label="Choose age">
                {PROVABLE_AGES.map((a) => (
                  <Button
                    key={a}
                    id={a === age ? "zk-age" : undefined}
                    variant={a === age ? "default" : "outline"}
                    size="sm"
                    aria-pressed={a === age}
                    onClick={() => {
                      setAge(a);
                      setPhase({ kind: "idle" });
                    }}
                  >
                    {a}
                  </Button>
                ))}
              </div>
              <p className="text-xs text-muted-foreground">
                {underAge ? (
                  <>
                    {age} &lt; {AGE_THRESHOLD} — the circuit will be{" "}
                    <strong>unsatisfiable</strong>: you cannot prove eligibility
                    you do not have.
                  </>
                ) : (
                  <>
                    {age} ≥ {AGE_THRESHOLD} — provable. This demo path is not designed
                    to keep the age confidential.
                  </>
                )}
              </p>
            </div>

            {/* [OPUS-4.8] sq-8dx2 — engine toggle: live-prove (default) vs the
                captured-manifest + live-verify fallback for heavier browsers. */}
            <ModeToggle mode={mode} setMode={setMode} disabled={busy || verifyBusy} />

            {mode === "prove" ? (
              <div className="flex items-center gap-3">
                <Button onClick={run} disabled={busy}>
                  {busy ? (
                    <Loader2 className="size-4 animate-spin" />
                  ) : (
                    <Play className="size-4" />
                  )}
                  Generate ZK proof
                </Button>
                <p
                  aria-live="polite"
                  role="status"
                  className="text-xs text-muted-foreground"
                >
                  {statusText}
                </p>
              </div>
            ) : (
              <div className="flex items-center gap-3">
                <Button onClick={runVerify} disabled={verifyBusy}>
                  {verifyBusy ? (
                    <Loader2 className="size-4 animate-spin" />
                  ) : (
                    <PackageCheck className="size-4" />
                  )}
                  Verify captured proofs
                </Button>
                <p
                  aria-live="polite"
                  role="status"
                  className="text-xs text-muted-foreground"
                >
                  {verifyStatusText}
                </p>
              </div>
            )}
          </CardContent>
        </Card>
      </div>

      {/* ── Per-circuit composition progress + the aria-live status pill ── */}
      <CompositionPanel
        steps={steps}
        mode={mode}
        eligible={eligible}
        running={mode === "prove" ? busy : verifyBusy}
      />

      {/* ── Verdict ── */}
      {mode === "prove" ? (
        <VerdictPanel phase={phase} age={age} />
      ) : (
        <VerifyVerdictPanel phase={verifyPhase} />
      )}

      {/* ── Reveal vs hide ── */}
      <DisclosurePanel />

      {/* ── What each circuit-family member proves (public vs hidden + live-vs-designed) ── */}
      <WhatThisProvesPanel />

      {/* ── The composed circuit family ── */}
      <CircuitFamilyPanel />

      {/* ── Honesty ── */}
      <HonestyPanel />
    </div>
  );
}

// Switches between proving the age-gate in the tab and checking the captured presentation.
function ModeToggle({
  mode,
  setMode,
  disabled,
}: {
  mode: RunMode;
  setMode: (m: RunMode) => void;
  disabled: boolean;
}) {
  const opts: { key: RunMode; label: string; hint: string }[] = [
    { key: "prove", label: "Live prove", hint: "fresh proof in your tab (default)" },
    { key: "verify", label: "Captured + verify", hint: "checks a whole presentation that was proved earlier" },
  ];
  return (
    <div
      className="flex flex-col gap-1.5"
      role="group"
      aria-label="Proving mode"
      data-zk-mode={mode}
    >
      <div className="inline-flex w-fit rounded-lg bg-muted p-0.5 ring-1 ring-foreground/10">
        {opts.map((o) => (
          <button
            key={o.key}
            type="button"
            aria-pressed={mode === o.key}
            disabled={disabled}
            onClick={() => setMode(o.key)}
            className={cn(
              "rounded-md px-3 py-1 text-xs font-medium transition-colors disabled:opacity-50",
              mode === o.key
                ? "bg-card text-foreground ring-1 ring-foreground/10"
                : "text-muted-foreground hover:text-foreground",
            )}
          >
            {o.label}
          </button>
        ))}
      </div>
      <p className="text-[11px] text-muted-foreground">
        {opts.find((o) => o.key === mode)?.hint}
      </p>
    </div>
  );
}

// The progress list, with one row for each proof, and the verdict. A green tick always means
// that a check ran in the tab.
function StepIcon({ status }: { status: StepStatus }) {
  if (status === "active") return <Loader2 className="size-4 animate-spin text-primary" />;
  if (status === "verified") return <CircleCheck className="size-4 text-[var(--success)]" />;
  if (status === "failed") return <CircleAlert className="size-4 text-destructive" />;
  if (status === "rejected") return <CircleAlert className="size-4 text-[var(--warning)]" />;
  if (status === "composed")
    return <CircleDot className="size-4 text-muted-foreground/60" aria-hidden />;
  return <CircleDot className="size-4 text-muted-foreground/40" aria-hidden />;
}

function stepStatusLabel(status: StepStatus): string {
  switch (status) {
    case "active":
      return "checking…";
    case "verified":
      return "verified";
    case "failed":
      return "did not verify";
    case "rejected":
      return "unsatisfiable — no proof";
    case "composed":
      return "native prover only";
    default:
      return "queued";
  }
}

function CompositionPanel({
  steps,
  mode,
  eligible,
  running,
}: {
  steps: { member: (typeof COMPOSITION_MEMBERS)[number]; status: StepStatus; gates: number | null }[];
  mode: RunMode;
  eligible: boolean;
  running: boolean;
}) {
  const total = steps.length;
  // The aria-live pill summarises the run for assistive tech without scraping rows.
  const pill = running
    ? mode === "prove"
      ? "Proving the age-gate in your tab…"
      : "Verifying the captured proofs in your tab…"
    : eligible
      ? mode === "prove"
        ? "ELIGIBLE — the live age-gate proof verified"
        : `ELIGIBLE — all ${total} captured proofs verified`
      : "Idle — run the composition to check eligibility";
  return (
    <Card data-zk-composition>
      <CardHeader className="flex-row flex-wrap items-center justify-between gap-2 space-y-0">
        <CardTitle className="flex items-center gap-2 text-base">
          <Cpu className="size-4 text-primary" />
          The composed presentation — per-circuit progress
        </CardTitle>
        <Badge
          variant={eligible ? "success" : running ? "muted" : "outline"}
          aria-live="polite"
          role="status"
          data-zk-pill
          className="max-w-[18rem] truncate"
        >
          {running && <Loader2 className="size-3 animate-spin" />}
          {!running && eligible && <CircleCheck className="size-3" />}
          {pill}
        </Badge>
      </CardHeader>
      <CardContent className="space-y-4">
        <p className="measure text-sm text-muted-foreground">
          A full car-hire presentation has {total} proofs.{" "}
          {mode === "prove" ? (
            <>
              Your browser makes and checks <strong>one</strong> of them, the age-gate{" "}
              <code className="font-mono">filter_int</code>. The others need the native
              prover: choose <strong>Captured + verify</strong> to check proofs that it
              made earlier.
            </>
          ) : (
            <>
              The native prover made them earlier, and your browser checks{" "}
              <strong>each one by itself</strong> with the key of its circuit. It does{" "}
              <strong>not</strong> check that they belong together. The native verifier did
              that before they were stored, with the holder proof in a second presentation.
            </>
          )}{" "}
          A green tick means a real in-tab cryptographic check happened.
        </p>
        <ol className="space-y-1.5">
          {steps.map((s, i) => (
            <li
              key={s.member.key}
              data-zk-step={s.member.key}
              data-zk-step-status={s.status}
              className={cn(
                "flex items-start gap-3 rounded-lg border bg-card p-3",
                s.status === "active" && "ring-1 ring-primary/40",
                s.status === "verified" && "ring-1 ring-[var(--success)]/30",
              )}
            >
              <span className="flex size-6 shrink-0 items-center justify-center">
                <StepIcon status={s.status} />
              </span>
              <span className="min-w-0 flex-1">
                <span className="flex flex-wrap items-center gap-x-2 gap-y-0.5">
                  <span className="text-sm font-medium">
                    {i + 1}. {s.member.label}
                  </span>
                  <code className="font-mono text-[11px] text-muted-foreground">
                    {s.member.snapshot}
                  </code>
                  {s.gates != null && (
                    <span className="tabular text-[11px] text-muted-foreground">
                      · {s.gates.toLocaleString()} gates
                    </span>
                  )}
                </span>
                <span className="mt-0.5 block text-xs text-muted-foreground">
                  {s.member.proves}
                </span>
              </span>
              <span className="shrink-0">
                <Badge variant={s.status === "verified" ? "success" : "muted"}>
                  {stepStatusLabel(s.status)}
                </Badge>
              </span>
            </li>
          ))}
        </ol>
        <div
          className={cn(
            "rounded-lg p-4 text-center",
            eligible
              ? "bg-[color-mix(in_oklch,var(--success)_14%,transparent)] text-[var(--success)]"
              : "bg-muted text-muted-foreground",
          )}
          data-zk-verdict={eligible ? "eligible" : "pending"}
        >
          {/* [FABLE-5] opacity-100 (was 80): the label on the muted verdict card was 4.26:1, below WCAG AA 4.5:1 (color-contrast, sq-0rbfn) */}
          <p className="text-xs uppercase tracking-wide">
            Composed verdict
          </p>
          <p className="text-2xl font-semibold">
            {eligible ? "ELIGIBLE" : "—"}
          </p>
          <p className="mt-1 text-xs opacity-90">
            {eligible
              ? mode === "prove"
                ? "as far as the live age-gate proves — the other proofs were not checked here (research-grade, not externally audited)"
                : "as far as each proof shows by itself — your tab did not check that they belong together (research-grade, not externally audited)"
              : mode === "prove"
                ? "run the age-gate to reach a verdict"
                : "verify the captured proofs to reach a verdict"}
          </p>
        </div>
      </CardContent>
    </Card>
  );
}

// What the check of the captured presentation found.
function VerifyVerdictPanel({ phase }: { phase: VerifyPhase }) {
  if (phase.kind === "error") {
    return (
      <pre className="overflow-x-auto rounded-xl border border-destructive/30 bg-destructive/5 p-4 text-xs text-destructive">
        {phase.message}
      </pre>
    );
  }
  if (phase.kind !== "done") return null;
  const r = phase.result;
  const valid = r.proofs.filter(Boolean).length;
  const ok = valid === r.proofs.length;
  return (
    <Card data-verify-result data-verify-ok={ok ? "true" : "false"}>
      <CardHeader className="flex-row flex-wrap items-center justify-between gap-2 space-y-0">
        <CardTitle className="flex items-center gap-2 text-base">
          {ok ? (
            <CircleCheck className="size-5 text-[var(--success)]" />
          ) : (
            <CircleAlert className="size-5 text-destructive" />
          )}
          Captured presentation — checked in your tab
        </CardTitle>
        <Badge variant={ok ? "success" : "muted"} className="tabular">
          {r.threads === 1 ? "single-thread" : `${r.threads} threads`}
        </Badge>
      </CardHeader>
      <CardContent className="space-y-4">
        <p className="text-sm text-muted-foreground">
          The proofs are <strong>real</strong> UltraHonk transcripts, and your browser just
          checked each one with <code className="font-mono">bb.js</code>. Changing a single
          byte of a proof makes its check fail.
        </p>
        <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
          <Stat label="Verified in your tab" value={`${valid} of ${r.proofs.length}`} />
          <Stat label="Size of all proofs" value={`${(r.byteLength / 1024).toFixed(0)} KB`} />
          <Stat label="Verify time" value={`${r.verifyMs.toFixed(0)} ms`} sub="non-canonical" />
          <Stat label="Captured" value={r.capturedAt} />
        </div>
        <a
          className="inline-flex items-center gap-1.5 text-xs text-primary underline-offset-4 hover:underline"
          href={withBasePath(CAPTURED_PRESENTATION)}
          download
        >
          <PackageCheck className="size-3.5" />
          Download the captured proofs (JSON)
        </a>
      </CardContent>
    </Card>
  );
}

const CAPTURED_PRESENTATION = "/zk/car-hire-manifest.json";

async function fetchJson<T>(path: string): Promise<T> {
  const response = await fetch(withBasePath(path));
  if (!response.ok) throw new Error(`could not load ${path}: ${response.status}`);
  return response.json();
}

// [OPUS-4.8] Subtle prover-readiness pill. Reuses the badge tokens; never blocks the
// UI and never alters any security claim — it only reports cold-start progress.
function ProverIndicator({ prover }: { prover: ProverState }) {
  // [OPUS-4.8] sq-5q63 — `data-prover` mirrors the lifecycle state for the headless
  // smoke test to await deterministically (regardless of label text/locale/styling).
  if (prover === "ready") {
    return (
      <Badge variant="muted" aria-live="polite" data-prover="ready">
        <CircleCheck className="size-3 text-[var(--success)]" /> Prover ready
      </Badge>
    );
  }
  if (prover === "error") {
    return (
      <Badge variant="warning" aria-live="polite" data-prover="error">
        <CircleAlert className="size-3" /> Prover load failed — retries on proof
      </Badge>
    );
  }
  return (
    <Badge variant="muted" aria-live="polite" data-prover="warming">
      <Loader2 className="size-3 animate-spin" /> Initializing ZK prover…
    </Badge>
  );
}

function FlowStrip() {
  const steps = [
    { icon: FileLock2, label: "RDF credentials", note: "private, on-device" },
    { icon: ShieldCheck, label: "SPARQL eligibility query", note: "the public relation" },
    { icon: KeyRound, label: "ZK proof (UltraHonk)", note: "generated in your tab" },
    { icon: CircleCheck, label: "Desk sees “Eligible”", note: "+ the proof, nothing else" },
  ];
  return (
    <ol className="grid grid-cols-1 gap-3 rounded-xl bg-muted/30 p-4 ring-1 ring-foreground/10 sm:grid-cols-7 sm:items-center">
      {steps.map((s, i) => (
        <React.Fragment key={s.label}>
          <li className="flex items-center gap-3 sm:col-span-1 sm:flex-col sm:gap-1.5 sm:text-center">
            <span className="flex size-9 shrink-0 items-center justify-center rounded-lg bg-primary/10 text-primary">
              <s.icon className="size-4" />
            </span>
            <span className="min-w-0">
              <span className="block text-xs font-medium leading-tight">{s.label}</span>
              <span className="block text-[11px] text-muted-foreground">{s.note}</span>
            </span>
          </li>
          {i < steps.length - 1 && (
            <li aria-hidden className="hidden justify-center text-muted-foreground/50 sm:flex">
              <ArrowRight className="size-4" />
            </li>
          )}
        </React.Fragment>
      ))}
    </ol>
  );
}

function VerdictPanel({ phase, age }: { phase: Phase; age: number }) {
  if (phase.kind === "rejected") {
    return (
      <Card>
        <CardContent className="flex flex-col gap-2 pt-5 sm:flex-row sm:items-center">
          <span className="flex size-10 shrink-0 items-center justify-center rounded-lg bg-[color-mix(in_oklch,var(--warning)_18%,transparent)] text-[var(--warning)]">
            <CircleAlert className="size-5" />
          </span>
          <div>
            <p className="font-semibold">Not eligible — and no proof exists</p>
            <p className="text-sm text-muted-foreground">{phase.message}</p>
          </div>
        </CardContent>
      </Card>
    );
  }
  if (phase.kind === "error") {
    return (
      <pre className="overflow-x-auto rounded-xl border border-destructive/30 bg-destructive/5 p-4 text-xs text-destructive">
        {phase.message}
      </pre>
    );
  }
  if (phase.kind !== "done") return null;
  const r = phase.result;
  return (
    // [OPUS-4.8] sq-5q63 — `data-proof-verified` lets the smoke test await the first
    // completed proof and assert it verified, without scraping copy.
    <Card data-proof-result data-proof-verified={r.verified ? "true" : "false"}>
      <CardHeader className="flex-row flex-wrap items-center justify-between gap-2 space-y-0">
        <CardTitle className="flex items-center gap-2 text-base">
          {r.verified ? (
            <CircleCheck className="size-5 text-[var(--success)]" />
          ) : (
            <CircleAlert className="size-5 text-destructive" />
          )}
          What the car-hire desk receives
        </CardTitle>
        <Badge variant={r.verified ? "success" : "muted"} className="tabular">
          {r.threads === 1 ? "single-thread" : `${r.threads} threads`}
        </Badge>
      </CardHeader>
      <CardContent className="space-y-4">
        <div
          className={cn(
            "rounded-lg p-4 text-center",
            r.verified
              ? "bg-[color-mix(in_oklch,var(--success)_14%,transparent)] text-[var(--success)]"
              : "bg-muted text-muted-foreground",
          )}
        >
          {/* [FABLE-5] opacity-100 (was 80): same low-contrast muted-verdict-card label as above (color-contrast, sq-0rbfn) */}
          <p className="text-xs uppercase tracking-wide">
            Eligibility verdict
          </p>
          <p className="text-2xl font-semibold">
            ELIGIBLE: {r.verified ? "true" : "false"}
          </p>
        </div>

        <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
          <Stat label="Proof verified in your tab" value={r.verified ? "yes" : "no"} />
          {/* [OPUS-4.8] proofByteLength is BYTES (= fields × 32). Surface KB honestly
              and derive the field count, instead of mislabelling raw bytes as "fields". */}
          <Stat
            label="Proof size"
            value={`${(r.proofByteLength / 1024).toFixed(1)} KB`}
            sub={`${Math.round(r.proofByteLength / 32)} fields`}
          />
          <Stat label="Prove time" value={`${r.proveMs.toFixed(0)} ms`} sub="non-canonical" />
          <Stat label="Verify time" value={`${r.verifyMs.toFixed(0)} ms`} sub="non-canonical" />
        </div>

        <div className="rounded-lg border bg-muted/30 p-3">
          <p className="mb-1.5 flex items-center gap-1.5 text-xs font-medium">
            <Eye className="size-3.5" /> Public inputs the desk verifies against
          </p>
          <ul className="space-y-0.5 text-xs text-muted-foreground">
            {PUBLIC_INPUT_LABELS.map((l) => (
              <li key={l} className="font-mono">
                · {l}
              </li>
            ))}
          </ul>
          <p className="mt-2 text-xs text-muted-foreground">
            The age {age} is a witness input. This demo path is not designed to
            keep it confidential.
          </p>
        </div>
      </CardContent>
    </Card>
  );
}

function Stat({ label, value, sub }: { label: string; value: string; sub?: string }) {
  return (
    <div className="rounded-lg border bg-card p-3">
      <p className="text-xs text-muted-foreground">{label}</p>
      <p className="tabular text-lg font-semibold">
        {value}
        {sub && <span className="ml-1 text-[10px] font-normal text-muted-foreground">{sub}</span>}
      </p>
    </div>
  );
}

function DisclosurePanel() {
  return (
    <Card>
      <CardHeader>
        <CardTitle className="text-base">What is revealed vs hidden</CardTitle>
      </CardHeader>
      <CardContent>
        <div tabIndex={0} className="overflow-x-auto rounded-lg ring-1 ring-foreground/10">
          <table className="w-full text-left text-sm">
            <thead className="bg-muted/50">
              <tr>
                <th className="px-4 py-2.5 font-medium text-[var(--success)]">
                  <span className="inline-flex items-center gap-1.5">
                    <Eye className="size-3.5" /> The desk sees (public)
                  </span>
                </th>
                <th className="px-4 py-2.5 font-medium">
                  <span className="inline-flex items-center gap-1.5">
                    <EyeOff className="size-3.5" /> Stays private
                  </span>
                </th>
              </tr>
            </thead>
            <tbody>
              {DISCLOSURE.map((row) => (
                <tr key={row.reveals} className="border-t align-top">
                  <td className="px-4 py-2.5">{row.reveals}</td>
                  <td className="px-4 py-2.5 text-muted-foreground">{row.hides}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      </CardContent>
    </Card>
  );
}

// What each circuit family proves, with what is public and what is hidden, and whether the
// browser makes the proof or only checks a captured one. The gate counts come from
// src/data/zk-circuit-costs.json.
function StatusBadge({ status }: { status: FamilyStatus }) {
  if (status === "live") {
    return (
      <Badge variant="success">
        <CircleCheck className="size-3" /> live in your tab
      </Badge>
    );
  }
  return <Badge variant="muted">captured, checked in your tab</Badge>;
}

function WhatThisProvesPanel() {
  return (
    <Card>
      <CardHeader>
        <CardTitle className="text-base">
          What each circuit proves — public vs hidden
        </CardTitle>
      </CardHeader>
      <CardContent className="space-y-4">
        <p className="measure text-sm text-muted-foreground">
          A full car-hire presentation composes one sub-proof per relation. Each member
          binds its statement to a public commitment and proves one SPARQL-shaped
          primitive over <strong>committed</strong> credential graphs. Below: what each
          verifies, what the desk sees (public) versus what stays the holder’s secret
          (hidden), and whether your browser makes the proof itself or only checks one that
          the native prover made earlier.
        </p>

        {/* The live-vs-captured distinction, stated up-front. */}
        <div className="rounded-lg bg-[color-mix(in_oklch,var(--warning)_10%,transparent)] p-3 text-sm ring-1 ring-[var(--warning)]/25">
          <p className="flex items-start gap-2 text-foreground">
            <CircleAlert className="mt-0.5 size-4 shrink-0 text-[var(--warning)]" />
            <span>
              <strong>Live vs captured.</strong> Your browser proves exactly one statement
              itself: the age-gate <code className="font-mono">FILTER</code>{" "}
              (<code className="font-mono">filter_int_d2</code>). The other proofs are{" "}
              <strong>captured</strong>: the native prover made them, and your browser checks
              each one by itself. The native verifier accepted the captured answer to the
              query as one unit, and the holder proof in a second presentation. That verifier
              is <strong>not externally audited</strong>, and your browser does{" "}
              <strong>not</strong> repeat its check that the proofs belong together.
            </span>
          </p>
        </div>

        <div className="space-y-3">
          {CIRCUIT_FAMILY_EXPLAINER.map((f) => {
            const m = ZK_MEMBERS.find((x) => x.member === f.representative);
            return (
              <div key={f.family} className="rounded-lg border bg-card p-4">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <div className="flex items-center gap-2">
                    <span className="text-sm font-semibold capitalize">{f.family}</span>
                    <code className="font-mono text-[11.5px] text-muted-foreground">
                      {f.representative}
                    </code>
                    {m && (
                      <span className="tabular text-[11px] text-muted-foreground">
                        · {m.gate_count.toLocaleString()} gates
                      </span>
                    )}
                  </div>
                  <StatusBadge status={f.status} />
                </div>
                <p className="mt-1.5 text-sm">{f.proves}</p>
                <div className="mt-2 grid grid-cols-1 gap-2 sm:grid-cols-2">
                  <p className="flex items-start gap-1.5 text-xs text-muted-foreground">
                    <Eye className="mt-0.5 size-3.5 shrink-0 text-[var(--success)]" />
                    <span>
                      <span className="font-medium text-foreground">Public:</span>{" "}
                      {f.publicInputs}
                    </span>
                  </p>
                  <p className="flex items-start gap-1.5 text-xs text-muted-foreground">
                    <EyeOff className="mt-0.5 size-3.5 shrink-0" />
                    <span>
                      <span className="font-medium text-foreground">Hidden:</span>{" "}
                      {f.hidden}
                    </span>
                  </p>
                </div>
                <p className="mt-2 text-[11.5px] text-muted-foreground">
                  <span className="font-medium">Primitive:</span> {f.primitive}
                </p>
                <p className="mt-1 text-[11.5px] text-muted-foreground">
                  <span className="font-medium">Status:</span> {f.statusNote}
                </p>
              </div>
            );
          })}
        </div>

        <p className="text-xs text-muted-foreground">
          “Proves” statements are <em>as designed / as landed</em>, not an audited
          guarantee. The composition verifier is{" "}
          <strong className="text-foreground">not yet sound</strong>{" "}
          (<code className="font-mono">sq-qhy4</code>) and the estate is research-grade and{" "}
          <strong className="text-foreground">not externally audited</strong> — see the
          honest-limits note below.
        </p>
      </CardContent>
    </Card>
  );
}

function CircuitFamilyPanel() {
  return (
    <Card>
      <CardHeader>
        <CardTitle className="text-base">The composed circuit family</CardTitle>
      </CardHeader>
      <CardContent className="space-y-3">
        <p className="measure text-sm text-muted-foreground">
          The circuits behind a car-hire presentation. Your browser proves the{" "}
          <strong>age-gate</strong> live. The native crate proves the others over{" "}
          <code className="font-mono">bb</code>, and your browser can check its captured
          proofs.
        </p>
        <div tabIndex={0} className="overflow-x-auto rounded-lg ring-1 ring-foreground/10">
          <table className="w-full text-left text-sm">
            <thead className="bg-muted/50">
              <tr>
                <th className="px-4 py-2.5 font-medium">Circuit</th>
                <th className="px-4 py-2.5 font-medium">Proves</th>
                <th className="px-4 py-2.5 font-medium">Gates</th>
                <th className="px-4 py-2.5 font-medium">In-tab</th>
              </tr>
            </thead>
            <tbody>
              {CIRCUIT_FAMILY.map((c) => {
                const gates = ZK_MEMBERS.find((m) => m.member === c.name)?.gate_count;
                return (
                  <tr key={c.name} className="border-t align-top">
                    <td className="px-4 py-2.5 font-mono text-[12.5px]">{c.name}</td>
                    <td className="px-4 py-2.5 text-muted-foreground">{c.role}</td>
                    <td className="tabular px-4 py-2.5">{gates?.toLocaleString() ?? "—"}</td>
                    <td className="px-4 py-2.5">
                      {c.live ? (
                        <Badge variant="success">live</Badge>
                      ) : (
                        <Badge variant="muted">captured</Badge>
                      )}
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
        <p className="text-xs text-muted-foreground">
          Gate counts are the measured <code className="font-mono">bb gates</code>{" "}
          snapshot (non-canonical, for scale). All members sit roughly 15× under the
          bb.js single-thread browser ceiling.
        </p>
      </CardContent>
    </Card>
  );
}

function HonestyPanel() {
  return (
    <Card className="ring-[var(--warning)]/30">
      <CardHeader className="flex-row items-center gap-2 space-y-0">
        <CircleAlert className="size-5 text-[var(--warning)]" />
        <CardTitle className="text-base">
          Honest limits — read before you trust this
        </CardTitle>
      </CardHeader>
      <CardContent className="space-y-3 text-sm text-muted-foreground">
        <p>
          The age-gate proof on this page is <strong>real</strong>: a genuine
          UltraHonk proof of the sparq{" "}
          <code className="font-mono">filter_int</code> circuit, generated and
          verified by <code className="font-mono">@aztec/bb.js</code> in your
          browser. This demo path is not designed to keep the compared age confidential.
        </p>
        <p>
          <strong className="text-foreground">On proof size and speed.</strong>{" "}
          The proof is <strong>inherently KB-scale</strong>: UltraHonk is a
          transparent, no-trusted-setup proof system whose proofs are kilobytes of
          field elements — not the ~200&nbsp;byte single proof of a Groth16 SNARK, and
          there is no compact mode (a sub-KB single proof would need recursive
          aggregation, which is out of scope here). The live proof uses the keccak-oracle
          flavour (<code className="font-mono">verifierTarget:&nbsp;&apos;evm&apos;</code>),
          which is ~43% smaller than the default while keeping its ZK masking. As a hard guardrail, the demo never
          uses any <code className="font-mono">*-no-zk</code> flavour
          (<code className="font-mono">disableZk:&nbsp;true</code>): those strip the
          ZK masking. On plain
          GitHub Pages a service-worker shim is the only lever that unlocks
          multithreaded proving (timings are non-canonical and host-dependent).
        </p>
        <p>
          <strong className="text-foreground">
            But the sparq ZK estate is research-grade and has NOT been externally
            audited.
          </strong>{" "}
          No external accredited cryptographer has reviewed any part of sparq’s
          bespoke cryptography. The verifier-soundness claim rests entirely on
          sparq’s own internal, single-model self-audits. An external-cryptographer
          audit is <strong>required</strong> before any ZK security, privacy or
          attestation claim may be relied upon in production (tracked as bead{" "}
          <code className="font-mono">sq-qhy4</code>, and as gap{" "}
          <code className="font-mono">CR-G1</code> in{" "}
          <code className="font-mono">compliance/cryptoreview/</code>).
        </p>
        <p>
          The published security posture (<code className="font-mono">SECURITY.md</code>)
          treats the v1 verifier as <strong>NOT sound</strong> for a relying party.
          An internal re-audit finds it &ldquo;sound as landed&rdquo; under a stated
          threat model — but that is remediation progress, <em>not</em> a production
          guarantee, and it is single-model (pending re-review). Known privacy
          deferrals remain: holder possession is not yet bound to the specific
          credential, and the status-list IRI/version are disclosed (linkability).
        </p>
        <p className="rounded-lg bg-muted/50 p-3 text-foreground">
          <strong>Bottom line:</strong> this page demonstrates the{" "}
          <em>flow and the mechanics</em> of a sparq ZK query-proof, with a real
          proof in your tab. It does <strong>not</strong> assert that the proof is
          cryptographically trustworthy for production use. Treat any
          &ldquo;verified&rdquo; result here as a research demonstration.
        </p>
        <p className="flex flex-wrap gap-3 pt-1">
          <a
            className="text-primary underline-offset-4 hover:underline"
            href="https://github.com/sparq-org/sparq/blob/main/SECURITY.md"
            target="_blank"
            rel="noopener noreferrer"
          >
            SECURITY.md
          </a>
          <a
            className="text-primary underline-offset-4 hover:underline"
            href="https://github.com/sparq-org/sparq/tree/main/compliance/cryptoreview"
            target="_blank"
            rel="noopener noreferrer"
          >
            Cryptographic review readiness
          </a>
          <a
            className="text-primary underline-offset-4 hover:underline"
            href="https://github.com/sparq-org/sparq/tree/main/zk/compose"
            target="_blank"
            rel="noopener noreferrer"
          >
            The Noir circuits
          </a>
        </p>
      </CardContent>
    </Card>
  );
}
