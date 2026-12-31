import type { Metadata } from "next";
import Link from "next/link";
import { ArrowLeft, ExternalLink, Info } from "lucide-react";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { MpcDemo } from "@/components/mpc-demo";
import { TIER_LABEL, TIER_VARIANT } from "@/data/surfaces";

// [OPUS-4.8] sq-13rg / sq-4r4b — the MPC £100k secure-threshold flagship.
// [OPUS-4.8] sq-vw3ax.6 — rebuilt DEMO-FIRST (research/website-redesign.md §4): minimal header
// → the demo immediately → one-line caption → the protocol explanation + the FULL security
// caveat behind a closed <details>. The privacy qualifiers (faithful SIMULATION, not the
// hardened crate, NOT a proof of correctness — the correctness layer is a stub, NOT externally
// audited, semi-honest / honest-majority only) are PRESERVED verbatim inside the disclosure and
// summarised in the visible header badge (privacy-claims gate).
export const metadata: Metadata = {
  title: "MPC £100k secure threshold",
  description:
    "Simulate four flatmates testing whether their combined income reaches £100k. The browser shows the example amounts and the verdict. This illustration provides no privacy or proof of correctness.",
};

const REPO_URL = "https://github.com/sparq-org/sparq";

export default function MpcFlagshipPage() {
  return (
    <div className="space-y-6">
      <Button variant="ghost" size="sm" asChild className="-ml-2">
        <Link href="/examples">
          <ArrowLeft className="size-4" aria-hidden="true" />
          Back to examples
        </Link>
      </Button>

      {/* Minimal header: title + tier + the "faithful illustration" qualifier badge. */}
      <header className="space-y-2">
        <h1 className="flex items-center gap-2 text-2xl font-semibold tracking-tight">
          <span className="text-[var(--warning)]" aria-hidden="true">
            ★
          </span>
          MPC £100k secure threshold
        </h1>
        <div className="flex flex-wrap gap-2">
          <Badge variant={TIER_VARIANT["live-sim"]}>{TIER_LABEL["live-sim"]}</Badge>
          <Badge variant="warning">
            Faithful illustration · not live MPC · not externally audited
          </Badge>
        </div>
      </header>

      {/* The demo, immediately. */}
      <MpcDemo />

      {/* One-line caption. */}
      <p className="measure text-sm text-muted-foreground">
        Use example incomes only. The simulation shows the shares and the yes/no verdict.
        It also displays each income and the total crossed out.
      </p>

      {/* The protocol explanation + the FULL security caveat — behind a closed disclosure. */}
      <details className="rounded-xl border bg-card px-4 py-3 text-sm">
        <summary className="cursor-pointer select-none font-medium">
          How it works &amp; full security caveat
        </summary>
        <div className="mt-3 space-y-3 text-muted-foreground">
          <p>
            Four flatmates apply for a mortgage together. The lender asks one question.{" "}
            <strong className="text-foreground">
              Does their combined income reach £100,000?
            </strong>{" "}
            The simulation splits each income into{" "}
            <strong className="text-foreground">random shares</strong>, adds the shares
            locally and reconstructs the total to test total ≥ £100k. The native{" "}
            <code className="font-mono">sparq-mpc</code> comparison uses strict greater-than,
            so exactly £100k passes only in the demo. Both give the same answer for
            30k + 28k + 26k + 24k = 108k →{" "}
            <strong className="text-foreground">true</strong>.
          </p>
          <p>
            <strong className="text-foreground">What this demo is, and is not.</strong> This
            page is a{" "}
            <strong className="text-foreground">
              client-side illustration of the protocol shape
            </strong>. The in-tab code uses additive (n-of-n) sharing with{" "}
            <code className="font-mono">Math.random</code>. All parties run in one tab.
            The native comparison uses{" "}
            <strong className="text-foreground">Shamir sharing</strong> with a reconstruction
            threshold of t + 1 and compares secret-shared bits to produce a verdict.
          </p>
          <p>
            Even the native crate makes{" "}
            <strong className="text-foreground">no production security claim</strong>. It is
            designed for an honest majority and <strong className="text-foreground">semi-honest</strong>{" "}
            parties who follow the protocol but try to learn more. The comparison assumes
            at most t colluding parties and offers no guarantee against active cheating.
            The collaborative
            zero-knowledge <em>proof of correctness and source-attestation</em> layer is
            unimplemented. The <strong className="text-foreground">test stubs</strong> return{" "}
            <code className="font-mono">NotYetImplemented</code> (beads{" "}
            <code className="font-mono">sq-9hrn</code> / <code className="font-mono">sq-qhy4</code>),
            so this demo does <strong className="text-foreground">not</strong> prove the result
            is correct. Treat this unaudited research demo as an illustration only.
          </p>
          <p className="flex flex-wrap gap-4">
            <Link
              className="inline-flex items-center gap-1 text-primary underline-offset-4 hover:underline"
              href="/capabilities/#privacy"
            >
              <Info className="size-3.5" aria-hidden="true" />
              Privacy capabilities
            </Link>
            <a
              className="inline-flex items-center gap-1 text-primary underline-offset-4 hover:underline"
              href={`${REPO_URL}/tree/main/crates/sparq-mpc`}
              target="_blank"
              rel="noopener noreferrer"
            >
              sparq-mpc on GitHub <ExternalLink className="size-3.5" />
            </a>
          </p>
        </div>
      </details>
    </div>
  );
}
