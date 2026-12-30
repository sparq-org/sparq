import type { Metadata } from "next";
import { Check, LockKeyhole, Minus, TriangleAlert } from "lucide-react";

import { SurfaceContent } from "@/components/surface-content";
import {
  HISTORY_POLICIES,
  PARTIES,
  QUERY_SERVER_WARNING,
  REPLICA_PSEUDONYMS,
} from "@/data/e2ee-disclosure";

export const metadata: Metadata = {
  title: "Encrypted sync",
  description:
    "Several people edit one RDF graph and query it on their own devices, while the server that passes on their edits gets only encrypted data. With a server that answers queries as an option, and what each party learns.",
};

const REPO = "https://github.com/sparq-org/sparq";

const WHO_SEES_WHAT = [
  { who: "Members", data: true, queries: false, activity: "Who wrote what" },
  { who: "The broker that passes on the edits", data: false, queries: false, activity: "Who, when, how much" },
  { who: "Or a Solid pod in its place", data: false, queries: false, activity: "The same, with WebIDs" },
  { who: "A query server, only if you invite one", data: true, queries: true, activity: "Who wrote what, who asks and when" },
];

const BROWSER = `import { BranchKeys, Replica, init } from "@sparq-org/e2ee-sync";
await init();

// Whoever starts the branch invites the others.
const keys = new BranchKeys(["bob"], new Date("2030-01-01"));
const invitation = keys.writer("bob");

// Bob, in another browser. The replica stays in IndexedDB, also offline.
const replica = await Replica.open({ store: "notes", invitations: [invitation] });
replica.follow("wss://broker.example");

await replica.update('INSERT DATA { <urn:a> <urn:name> "Alice" }');
replica.query("SELECT ?n { ?s <urn:name> ?n }"); // answered here`;

const QUERY_SERVER = `sparq-e2ee-queryd --invitations ./invitations --store ./replica \\
  --token-file ./token --broker 127.0.0.1:9425 --listen 127.0.0.1:9427

curl http://127.0.0.1:9427/sparql -H "Authorization: Bearer $(cat token)" \\
  --data-urlencode 'query=SELECT * { ?s ?p ?o } LIMIT 10'`;

const LINK = "text-primary underline underline-offset-4";

function Sees({ yes }: { yes: boolean }) {
  const Icon = yes ? Check : Minus;
  return (
    <span className="inline-flex items-center gap-1.5">
      <Icon className={yes ? "size-4 text-foreground" : "size-4 text-muted-foreground"} aria-hidden="true" />
      {yes ? "Yes" : "No"}
    </span>
  );
}

function Code({ children }: { children: string }) {
  return (
    <pre
      tabIndex={0}
      className="overflow-x-auto rounded-lg border bg-muted/40 p-3 font-mono text-[12.5px] leading-relaxed"
    >
      {children}
    </pre>
  );
}

export default function EncryptedSyncPage() {
  return (
    <div className="space-y-12">
      <SurfaceContent
        icon={LockKeyhole}
        title="Encrypted sync"
        statement="Several people edit one RDF graph and query it on their own devices. The server between them gets only encrypted data."
        tier="native"
        extraBadge="Research-grade, not externally reviewed"
        capabilities={[
          {
            title: "Works offline",
            body: "every member has a replica that answers SPARQL and takes edits without a connection.",
          },
          {
            title: "Merges edits",
            body: "members who have the same edits have the same graph, in whatever order the edits arrived.",
          },
          {
            title: "Adds and removes people",
            body: "an invitation is a small file. When the members change, new keys begin a new epoch.",
          },
          {
            title: "Uses a broker or a Solid pod",
            body: "either one stores the encrypted edits and passes them on. Neither gets a key to them.",
          },
        ]}
        runsNote="Nothing runs on this page. Build the crates and the browser package from the repository; they are not on crates.io or npm."
        links={[
          { href: "/specs/e2ee-sparql", label: "Read the draft" },
          {
            href: `${REPO}/blob/main/packages/e2ee-sync/README.md`,
            label: "Browser package",
            external: true,
          },
        ]}
        readmeHref={`${REPO}/blob/main/crates/sparq-e2ee-sync/README.md`}
        skillHref={`${REPO}/blob/main/skills/e2ee-ng/SKILL.md`}
      >
        <section aria-labelledby="who-sees-what" className="space-y-3">
          <h2 id="who-sees-what" className="text-lg font-semibold">
            Who sees what
          </h2>
          <div className="overflow-x-auto rounded-xl border">
            <table className="w-full text-left text-sm">
              <thead className="bg-muted/40 text-muted-foreground">
                <tr>
                  <th scope="col" className="px-4 py-2 font-medium">
                    <span className="sr-only">Party</span>
                  </th>
                  <th scope="col" className="px-4 py-2 font-medium">The data</th>
                  <th scope="col" className="px-4 py-2 font-medium">Your queries</th>
                  <th scope="col" className="px-4 py-2 font-medium">Activity</th>
                </tr>
              </thead>
              <tbody className="divide-y">
                {WHO_SEES_WHAT.map((row) => (
                  <tr key={row.who}>
                    <th scope="row" className="px-4 py-2 font-medium">{row.who}</th>
                    <td className="px-4 py-2"><Sees yes={row.data} /></td>
                    <td className="px-4 py-2"><Sees yes={row.queries} /></td>
                    <td className="px-4 py-2 text-muted-foreground">{row.activity}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
          <p className="text-sm text-muted-foreground">
            The <a className={LINK} href="#disclosure">disclosure statement</a> has the details, also for
            people who join, leave or work together.
          </p>
        </section>

        <section aria-labelledby="in-a-browser" className="space-y-3">
          <h2 id="in-a-browser" className="text-lg font-semibold">In a browser</h2>
          <Code>{BROWSER}</Code>
        </section>

        <section aria-labelledby="query-server" className="space-y-3">
          <h2 id="query-server" className="text-lg font-semibold">
            If a server has to answer the queries
          </h2>
          <p className="measure text-sm text-muted-foreground">
            No practical way is known to answer general SPARQL on a server that can neither read the data nor
            learn much about it (
            <a
              className={LINK}
              href={`${REPO}/blob/main/research/e2ee-queryable-options.md`}
              target="_blank"
              rel="noopener noreferrer"
            >
              comparison
            </a>
            ). For programs that need an endpoint, invite a query server to the branch, as in{" "}
            <a
              className={LINK}
              href="https://docs.nextgraph.org/en/verifier"
              target="_blank"
              rel="noopener noreferrer"
            >
              NextGraph
            </a>
            . It can read but not write, and the broker still sees only encrypted data.
          </p>
          <p className="flex gap-2.5 rounded-lg border border-[var(--warning)]/30 bg-[var(--warning)]/5 p-3 text-sm">
            <TriangleAlert className="mt-0.5 size-4 shrink-0 text-[var(--warning)]" aria-hidden="true" />
            {QUERY_SERVER_WARNING}
          </p>
          <Code>{QUERY_SERVER}</Code>
          <p className="text-sm text-muted-foreground">
            <a
              className={LINK}
              href={`${REPO}/blob/main/skills/e2ee-ng/references/query-server.md`}
              target="_blank"
              rel="noopener noreferrer"
            >
              How to run it
            </a>{" "}
            and how to limit what it can read.
          </p>
        </section>
      </SurfaceContent>

      <section id="disclosure" aria-labelledby="disclosure-title" className="scroll-mt-24 space-y-6 border-t pt-8 text-sm">
        <div className="measure space-y-2">
          <h2 id="disclosure-title" className="text-lg font-semibold">Disclosure statement</h2>
          <p>
            No external cryptographic review of the design or of the code exists, and nothing about it is
            proven. It has neither forward secrecy nor recovery after a device or key was compromised. Do not
            use it for data that must stay secret.
          </p>
          <p className="text-muted-foreground">
            This is about Profile BR of the draft, the only one that sparq implements. The algorithms are fixed:
            X25519, XChaCha20-Poly1305, HKDF-SHA-256 and Ed25519. Members fetch the whole branch, so the
            server cannot tell what they query. Every update becomes a commit of its own and is not held back,
            so the server sees when you write.
          </p>
        </div>

        <div className="space-y-3">
          <h3 className="font-semibold">What each party learns</h3>
          <dl className="divide-y rounded-xl border">
            {PARTIES.map((party) => (
              <div key={party.who} className="grid gap-1 px-4 py-3 sm:grid-cols-[14rem_1fr] sm:gap-4">
                <dt className="font-medium">{party.who}</dt>
                <dd className="text-muted-foreground">{party.learns}</dd>
              </div>
            ))}
          </dl>
        </div>

        <div className="measure space-y-2">
          <h3 className="font-semibold">Pseudonyms of devices</h3>
          <p className="text-muted-foreground">{REPLICA_PSEUDONYMS}</p>
        </div>

        <div className="measure space-y-2">
          <h3 className="font-semibold">Removing a member</h3>
          <p className="text-muted-foreground">
            A removed member keeps the plaintext, the encrypted data and the keys that they have. A new epoch
            protects only what is written by members who know of it. A read secret that leaks later opens all
            recorded data of its epoch. For the data from before, the administrator chooses:
          </p>
          <ul className="space-y-1 text-muted-foreground">
            {HISTORY_POLICIES.map((policy) => (
              <li key={policy.id}>
                <code className="font-mono text-foreground">{policy.id}</code>: {policy.means}
              </li>
            ))}
          </ul>
        </div>
      </section>
    </div>
  );
}
