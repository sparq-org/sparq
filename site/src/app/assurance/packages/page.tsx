// /assurance/packages — why each package is correct (#2477). The arguments are written by hand
// in src/data/package-assurance.ts; the list of packages and every number come from the
// repository when the site is built (src/lib/package-evidence.ts). No client JavaScript.
//
// The page is for people who decide whether to trust a package and will not read its tests.
// So: short sentences, everyday words, and what is NOT shown next to every argument. The
// proof and private-computation packages keep the "not audited, no security guarantee" caveat
// (scripts/check-privacy-claims.sh scans this file).

import type { Metadata } from "next";
import Link from "next/link";
import { ArrowUpRight, ChevronRight, CircleHelp, ListChecks, Package, Scale, Terminal } from "lucide-react";

import { Badge } from "@/components/ui/badge";
import {
  PACKAGE_GROUPS,
  type EvidenceKind,
  type PackageArgument,
} from "@/data/package-assurance";
import { measurements, repoPackages, scoreboard, type RepoPackage } from "@/lib/package-evidence";

export const metadata: Metadata = {
  title: "Why each package is correct",
  description:
    "One short argument for every sparq package: what checks it, what that doesn't show, and where to look.",
};

const FILE = "https://github.com/sparq-org/sparq/blob/main";

/** Strongest first. */
const KINDS: Record<EvidenceKind, { name: string; shows: string; misses: string }> = {
  official: {
    name: "Official tests",
    shows: "It is measured with tests that other people wrote for the standard, often its authors, such as W3C.",
    misses: "Cases those people didn’t think of.",
  },
  compare: {
    name: "Other programs",
    shows: "Programs or libraries by other people give the same answer.",
    misses: "A mistake that both make.",
  },
  proof: {
    name: "Proofs",
    shows: "A machine checked every case within a stated limit, not just examples.",
    misses: "Everything outside the limit. Some proofs are about a model, not the code.",
  },
  simple: {
    name: "Simple twins",
    shows: "Fast code gives the same answer as a slow, simple way to do it.",
    misses: "A misreading of the standard that both ways share.",
  },
  hostile: {
    name: "Attacks",
    shows: "Damaged, forged or hostile input and simulated crashes do no harm.",
    misses: "Attacks nobody thought of.",
  },
  examples: {
    name: "Worked examples",
    shows: "Answers match a published source, or were worked out by hand.",
    misses: "Other input.",
  },
};
const KIND_ORDER = Object.keys(KINDS) as EvidenceKind[];

const packages = repoPackages();
const measured = measurements();
const suites = scoreboard();
const byName = new Map(packages.map((p) => [p.name, p]));
const args = PACKAGE_GROUPS.flatMap((group) => group.packages);
const explained = new Set(args.flatMap((a) => [a.name, ...(a.also ?? [])]));
const missing = packages.filter((p) => !explained.has(p.name));
const uses = (a: PackageArgument, ...kinds: EvidenceKind[]) =>
  a.evidence.some((item) => kinds.includes(item.kind));
const withOutsideCheck = args.filter((a) => uses(a, "official", "compare")).length;

function FileLink({ at, children }: { at: string; children: React.ReactNode }) {
  return (
    <a
      href={`${FILE}/${at}`}
      target="_blank"
      rel="noopener noreferrer"
      className="text-primary underline underline-offset-2"
    >
      {children}
    </a>
  );
}

function Heading({ icon, children }: { icon: React.ReactNode; children: React.ReactNode }) {
  return (
    <div className="flex items-center gap-2">
      {icon}
      <h2 className="text-lg font-semibold">{children}</h2>
    </div>
  );
}

/** The numbers of one package, straight from the files that CI enforces. */
function Numbers({ pkg, suiteLabels }: { pkg: RepoPackage; suiteLabels: string[] }) {
  const { proofs, lines, planted, noUnsafe } = measured(pkg);
  const official = suiteLabels.map((label) => {
    const suite = suites.get(label);
    if (!suite) throw new Error(`${pkg.name}: no test suite called ${label} on the scoreboard`);
    return suite;
  });
  const facts = [
    proofs && `${proofs} machine-checked ${proofs === 1 ? "proof" : "proofs"}`,
    lines && `tests must reach ${lines}% of the lines`,
    planted && `tests noticed ${planted}% of planted mistakes`,
    noUnsafe && "no unsafe code",
  ].filter(Boolean);
  if (facts.length + official.length === 0) return null;
  return (
    <div className="space-y-1 text-xs text-muted-foreground">
      {facts.length > 0 && <p>{facts.join(" · ")}</p>}
      {official.length > 0 && (
        <details>
          <summary className="cursor-pointer">
            Minimum counts for {official.length} {official.length === 1 ? "suite" : "suites"}
            {" "}(some include assertions or documented differences)
          </summary>
          <ul className="mt-1 space-y-0.5 pl-4">
            {official.map(({ label, floor }) => (
              <li key={label}>
                {label}: <span className="tabular-nums text-foreground">{floor}</span>
              </li>
            ))}
          </ul>
        </details>
      )}
    </div>
  );
}

function Argument({ arg }: { arg: PackageArgument }) {
  const pkg = byName.get(arg.name);
  if (!pkg) throw new Error(`src/data/package-assurance.ts: there is no package ${arg.name}`);
  const kinds = KIND_ORDER.filter((kind) => uses(arg, kind));
  return (
    <details className="group/pkg border-b last:border-0">
      <summary className="flex cursor-pointer list-none items-start gap-2 px-3 py-2.5 hover:bg-muted/30 [&::-webkit-details-marker]:hidden">
        <ChevronRight
          className="mt-0.5 size-4 shrink-0 text-muted-foreground transition-transform group-open/pkg:rotate-90 motion-reduce:transition-none"
          aria-hidden
        />
        <span className="min-w-0 flex-1">
          <code className="font-mono text-sm font-medium break-words">{arg.name}</code>
          <span className="block text-sm text-muted-foreground">{arg.does}</span>
        </span>
        <span className="hidden flex-wrap justify-end gap-1 sm:flex sm:max-w-[45%]">
          {kinds.map((kind) => (
            <Badge key={kind} variant={kind === "official" || kind === "compare" ? "default" : "muted"}>
              {KINDS[kind].name}
            </Badge>
          ))}
        </span>
      </summary>
      <div
        id={arg.name.replace(/^@/, "").replace("/", "-")}
        className="scroll-mt-40 space-y-3 px-3 pb-4 pl-9 text-sm"
      >
        <p>{arg.why}</p>
        <p className="text-muted-foreground">
          <strong className="text-foreground">Not shown:</strong> {arg.gap}
        </p>
        <ul className="space-y-1">
          {arg.evidence.map((item) => (
            <li key={item.text}>
              <span className="text-muted-foreground">{KINDS[item.kind].name}:</span>{" "}
              <FileLink at={item.at}>{item.text}</FileLink>
            </li>
          ))}
        </ul>
        <Numbers pkg={pkg} suiteLabels={arg.suites ?? []} />
        <p className="text-xs text-muted-foreground">
          {arg.also && (
            <>
              Also covers <span className="font-mono">{arg.also.join(", ")}</span>.{" "}
            </>
          )}
          <a
            href={`https://github.com/sparq-org/sparq/tree/main/${pkg.dir}`}
            target="_blank"
            rel="noopener noreferrer"
            className="text-primary underline underline-offset-2"
          >
            Source
          </a>
        </p>
      </div>
    </details>
  );
}

const COMPLETE: { claim: string; how: React.ReactNode }[] = [
  {
    claim: "Every package is on this page.",
    how: "The list below is read from the repository when this page is built. A new package shows up by itself, marked as not explained. Benchmarks and separate research programs (the folders bench, proof-methods and zk) are not on it.",
  },
  {
    claim: "We measure what the tests reach.",
    how: (
      <>
        For most Rust packages, CI measures which lines the tests reach, and that share{" "}
        <FileLink at="bench/coverage-floor.json">may only go up</FileLink>. The JavaScript and Python
        packages are not measured.
      </>
    ),
  },
  {
    claim: "We test whether the tests notice mistakes.",
    how: (
      <>
        A tool plants small mistakes in the code and counts how many the tests find.{" "}
        <FileLink at="bench/mutants-baseline.json">The counts</FileLink> cover part of the packages
        so far, and some are still low.
      </>
    ),
  },
  {
    claim: "We look for tests that stopped running.",
    how: (
      <>
        Scripts look for{" "}
        <FileLink at="scripts/check-feature-test-execution.py">tests that nothing runs</FileLink>,{" "}
        <FileLink at="scripts/coverage-presence.py">packages that lose tests</FileLink> and{" "}
        <FileLink at="scripts/check-fv-manifest.py">proofs that nobody checks</FileLink>.
        They don’t notice every case, such as a test marked to be skipped.
      </>
    ),
  },
];

const TRY: { what: string; cmd: string }[] = [
  {
    what: "Break something. Change a < to <= in crates/sparq-text/src, then run its tests. Most such changes make one fail.",
    cmd: "cargo test -p sparq-text",
  },
  {
    what: "Run the W3C tests for SPARQL.",
    cmd: "scripts/fetch-conformance.sh && cargo run --release -p sparq-conformance",
  },
  {
    what: "Ask sparq and Oxigraph the same random questions. Change the first number for new ones.",
    cmd: "cargo run --release -p sparq-bench -- fuzz 0 500",
  },
];

const DOUBTS: { q: string; a: React.ReactNode }[] = [
  {
    q: "The same people wrote the code and the tests.",
    a: (
      <>
        That is why the first two kinds of evidence matter most: other people wrote the tests or the
        program to compare with. {withOutsideCheck} of the {args.length} arguments have at least one
        of them. The rest say what they rely on instead.
      </>
    ),
  },
  {
    q: "Do all these tests run before a change goes in?",
    a: (
      <>
        No. A short set blocks each change. The rest runs on the main branch afterwards: some of it
        every few hours, the longest tests at most once a day. A failure there is repaired later. Planted mistakes are counted every few weeks.{" "}
        <Link href="/assurance" className="text-primary underline underline-offset-2">
          Assurance
        </Link>{" "}
        has the details.
      </>
    ),
  },
  {
    q: "Who checked the arguments on this page?",
    a: "AI agents wrote them, and other AI agents attacked them: they compared each sentence with the code and looked for claims that go too far. Most were changed after that. No person has reviewed all of them, so follow a link before you rely on one.",
  },
  {
    q: "Can I rely on the packages for proofs and private computation?",
    a: "Not for security. They are research software that nobody outside the project has audited. Tests can show that the answers are right, but not that an attacker can’t cheat.",
  },
];

export default function PackageAssurancePage() {
  return (
    <div className="space-y-10">
      <header className="space-y-3">
        <div className="flex items-center gap-3">
          <span className="flex size-11 shrink-0 items-center justify-center rounded-xl bg-primary/10 text-primary">
            <Package className="size-5" aria-hidden />
          </span>
          <div>
            <h1 className="text-2xl font-semibold">Why each package is correct</h1>
            <p className="text-sm text-muted-foreground">
              One short argument for each, what it doesn’t show, and where to look.
            </p>
          </div>
        </div>
        <p className="measure text-sm text-muted-foreground">
          No test can show that software has no mistakes. This page shows who or what would have
          noticed one.{" "}
          <strong className="text-foreground">
            {packages.length - missing.length} of {packages.length} packages
          </strong>{" "}
          have an argument.
        </p>
        <nav aria-label="Groups of packages" className="flex flex-wrap gap-2">
          {PACKAGE_GROUPS.map((group) => (
            <Badge key={group.id} asChild variant="outline">
              <a href={`#${group.id}`}>{group.title}</a>
            </Badge>
          ))}
        </nav>
      </header>

      <section className="space-y-4">
        <Heading icon={<Scale className="size-4 text-primary" aria-hidden />}>
          Six kinds of evidence
        </Heading>
        <dl className="rounded-xl border text-sm">
          {KIND_ORDER.map((kind) => (
            <div
              key={kind}
              className="grid gap-x-4 gap-y-1 border-b px-3 py-2.5 last:border-0 md:grid-cols-[10rem_1fr_1fr]"
            >
              <dt className="font-medium">
                {KINDS[kind].name}{" "}
                <span className="block text-xs font-normal text-muted-foreground max-md:inline">
                  in {args.filter((a) => uses(a, kind)).length} arguments
                </span>
              </dt>
              <dd>{KINDS[kind].shows}</dd>
              <dd className="text-muted-foreground">
                <span className="font-medium text-foreground">Can miss:</span> {KINDS[kind].misses}
              </dd>
            </div>
          ))}
        </dl>
      </section>

      <section className="space-y-4">
        <Heading icon={<ListChecks className="size-4 text-primary" aria-hidden />}>
          How to know that nothing is left out
        </Heading>
        <dl className="grid gap-3 sm:grid-cols-2">
          {COMPLETE.map(({ claim, how }) => (
            <div key={claim} className="rounded-lg border bg-card px-3 py-2.5 text-sm">
              <dt className="font-medium">{claim}</dt>
              <dd className="mt-1 text-muted-foreground">{how}</dd>
            </div>
          ))}
        </dl>
      </section>

      <section className="space-y-4">
        <Heading icon={<Terminal className="size-4 text-primary" aria-hidden />}>
          Check it yourself
        </Heading>
        <ol className="space-y-3 text-sm">
          {TRY.map(({ what, cmd }) => (
            <li key={cmd} className="space-y-1.5">
              <p className="text-muted-foreground">{what}</p>
              <pre tabIndex={0} className="overflow-x-auto rounded-lg border bg-muted/40 px-3 py-2 font-mono text-xs">
                {cmd}
              </pre>
            </li>
          ))}
        </ol>
      </section>

      <section className="space-y-4">
        <Heading icon={<CircleHelp className="size-4 text-primary" aria-hidden />}>
          Good reasons to doubt
        </Heading>
        <div className="rounded-xl border">
          {DOUBTS.map(({ q, a }) => (
            <details key={q} className="border-b px-3 py-2.5 text-sm last:border-0">
              <summary className="cursor-pointer font-medium">{q}</summary>
              <p className="measure mt-2 text-muted-foreground">{a}</p>
            </details>
          ))}
        </div>
      </section>

      {PACKAGE_GROUPS.map((group) => (
        <section key={group.id} id={group.id} className="scroll-mt-24 space-y-3">
          <h2 className="text-lg font-semibold">{group.title}</h2>
          {group.note && <p className="measure text-sm text-muted-foreground">{group.note}</p>}
          <div className="rounded-xl border">
            {group.packages.map((arg) => (
              <Argument key={arg.name} arg={arg} />
            ))}
          </div>
        </section>
      ))}

      {missing.length > 0 && (
        <section id="not-explained" className="scroll-mt-24 space-y-3">
          <h2 className="text-lg font-semibold">Not explained yet</h2>
          <ul className="space-y-1 text-sm">
            {missing.map((pkg) => (
              <li key={pkg.name}>
                <a
                  href={`https://github.com/sparq-org/sparq/tree/main/${pkg.dir}`}
                  target="_blank"
                  rel="noopener noreferrer"
                  className="font-mono text-primary underline underline-offset-2"
                >
                  {pkg.name}
                </a>
              </li>
            ))}
          </ul>
        </section>
      )}

      <p className="border-t pt-6 text-sm text-muted-foreground">
        More on the tests behind all packages:{" "}
        <Link href="/assurance" className="text-primary underline underline-offset-2">
          Assurance
        </Link>
        . Something here is wrong or claims too much?{" "}
        <a
          href="https://github.com/sparq-org/sparq/issues/new/choose"
          target="_blank"
          rel="noopener noreferrer"
          className="inline-flex items-center gap-0.5 text-primary underline underline-offset-2"
        >
          Open an issue
          <ArrowUpRight className="size-3.5" aria-hidden />
        </a>
      </p>
    </div>
  );
}
