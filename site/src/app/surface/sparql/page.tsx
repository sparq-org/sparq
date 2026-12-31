import type { Metadata } from "next";
import { FileCode2 } from "lucide-react";

import { SurfaceContent } from "@/components/surface-content";
import { withBasePath } from "@/lib/base-path";

export const metadata: Metadata = {
  title: "SPARQL 1.1 / 1.2",
  description:
    "SELECT / ASK / CONSTRUCT / UPDATE, property paths, RDF 1.2 triple terms, aggregates, subqueries — the sparq SPARQL engine, live in your tab.",
};

// [OPUS-4.8] sq-vw3ax.8 — condensed to the scan-first template: one-line lead, ≤5
// capabilities, single-sentence runs note + reproduce, caveats behind <details>, and the
// universal README + SKILL.md links. The long-form algebra walk-through lives in the SKILL.
export default function SparqlSurfacePage() {
  return (
    <SurfaceContent
      icon={FileCode2}
      title="SPARQL 1.1 / 1.2"
      statement="SELECT, ASK, CONSTRUCT, DESCRIBE and SPARQL Update over the sparq engine."
      tier="live"
      intro={
        <p>
          sparq supports SPARQL 1.1 and selected 1.2 features over an in-memory graph.
          The engine can use worst-case-optimal joins for cyclic patterns. Its wasm build ships as{" "}
          <code className="font-mono text-foreground">@sparq-org/sparq</code>, so you can
          run real queries in your tab with no server round-trip.
        </p>
      }
      capabilities={[
        {
          title: "All four query forms",
          body: "SELECT / ASK / CONSTRUCT / DESCRIBE, returning bindings, a boolean, or a constructed graph.",
        },
        {
          title: "SPARQL Update",
          body: "INSERT / DELETE / DELETE…WHERE and graph management, mutating the store in place.",
        },
        {
          title: "Property paths",
          body: "Sequence, alternative, inverse, zero or more (*), one or more (+), and optional (?) steps.",
        },
        {
          title: "RDF 1.2 triple terms",
          body: "Triple terms in object position, written <<( s p o )>>, with the triple-term functions.",
        },
        {
          title: "Aggregates & subqueries",
          body: "COUNT / SUM / AVG / MIN / MAX / GROUP_CONCAT, GROUP BY / HAVING, nested SELECT, plus EXPLAIN / EXPLAIN ANALYZE.",
        },
      ]}
      runsNote="Open the workbench to run local queries in your tab. The wasm bundle includes the parser, triplestore and SPARQL engine."
      reproduce="cargo test -p sparq-engine"
      caveat={
        <p>
          The npm wasm build includes REGEX and REPLACE. The lean build omits them.
          Wall-clock query deadlines are native-only. The wasm binding offers an
          optional row cap for ASK via <code className="font-mono">askWithMaxRows</code>.
          For SELECT and ASK, <code className="font-mono">EXPLAIN ANALYZE</code>{" "}
          reports row counts with zero wall times on wasm32.
        </p>
      }
      readmeHref="https://github.com/sparq-org/sparq/tree/main/crates/sparq-engine"
      skillHref="https://github.com/sparq-org/sparq/blob/main/skills/sparql-query/SKILL.md"
      links={[{ href: withBasePath("/app/"), label: "Open the SPARQL workbench", external: true }]}
    />
  );
}
