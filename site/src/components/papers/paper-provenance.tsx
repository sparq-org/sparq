// The registry covers all papers in this build. A frozen measurement can
// still have a binding that checks the published value against its source.
import { ShieldCheck } from "lucide-react";

import { Badge } from "@/components/ui/badge";

export interface Provenance {
  live: number;
  frozen: number;
  canonical: number;
  indicative: number;
}

export function PaperProvenance({ prov }: { prov: Provenance }) {
  return (
    <footer className="mt-10 space-y-2 rounded-lg border bg-muted/40 p-4 text-xs text-muted-foreground">
      <div className="flex flex-wrap items-center gap-2">
        <Badge variant="muted" className="gap-1">
          <ShieldCheck aria-hidden />
          evidence checked at build time
        </Badge>
        <Badge variant="muted">{prov.live} live values</Badge>
        <Badge variant="muted">{prov.frozen} frozen measurements</Badge>
      </div>
      <p>
        The evidence registry for all papers contains {prov.canonical + prov.indicative} records.
        Of these, <strong className="text-foreground">{prov.canonical}</strong> are{" "}
        <strong className="text-foreground">canonical</strong> and {prov.indicative} are indicative.
        Only canonical records can support headline results. Each record names its source in{" "}
        <code>site/src/data/paper-evidence.json</code>. Live values follow that source on each
        build. Frozen measurements retain the result of a dated run.
      </p>
    </footer>
  );
}
