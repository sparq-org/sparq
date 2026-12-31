// What the repository itself says about its packages, read when the site is built (#2477).
// The list of packages and all numbers of /assurance/packages come from here, so neither can
// go stale by hand: a new package shows up with the next build, and the numbers are the ones
// that CI enforces.
import { existsSync, readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";

/** `next build` and `npm run test:unit` both run in site/. */
const REPO = join(process.cwd(), "..");

const read = (path: string) => readFileSync(join(REPO, path), "utf8");
const json = (path: string) => JSON.parse(read(path));

/** Harnesses for browser tests, which npm lists as workspaces. */
const NOT_PACKAGES = new Set(["gui/e2e", "gui/e2e-playwright"]);

export interface RepoPackage {
  name: string;
  /** Its folder, from the root of the repository. */
  dir: string;
  language: "rust" | "javascript";
}

const folders = (dir: string, manifest: string) =>
  readdirSync(join(REPO, dir))
    .map((name) => `${dir}/${name}`)
    .filter((path) => existsSync(join(REPO, path, manifest)));

/** Every crate of the workspace (`crates/*`) and every npm package next to it. */
export function repoPackages(): RepoPackage[] {
  const crates = folders("crates", "Cargo.toml").map((dir): RepoPackage => {
    const name = /^name = "([^"]+)"/m.exec(read(`${dir}/Cargo.toml`));
    if (!name) throw new Error(`${dir}/Cargo.toml has no name`);
    return { name: name[1], dir, language: "rust" };
  });
  const workspaces = (json("package.json").workspaces as string[]).flatMap((entry) =>
    entry.endsWith("/*") ? folders(entry.slice(0, -2), "package.json") : [entry],
  );
  const npm = [...workspaces, ...folders("js", "package.json")]
    .filter((dir) => !NOT_PACKAGES.has(dir))
    .map((dir): RepoPackage => ({
      name: json(`${dir}/package.json`).name,
      dir,
      language: "javascript",
    }));
  return [...crates, ...npm];
}

export interface Suite {
  label: string;
  floor: number;
}

/** The test suites on the conformance scoreboard, by label. */
export function scoreboard(): Map<string, Suite> {
  const { suites } = json("bench/conformance-scoreboard.generated.json") as {
    suites: { label: string; ratchet_floor: number }[];
  };
  return new Map(suites.map((s) => [s.label, { label: s.label, floor: s.ratchet_floor }]));
}

export interface Measured {
  /** Machine-checked proofs of this crate's code (Kani). */
  proofs?: number;
  /** Percentage of lines that the tests must reach. */
  lines?: number;
  /** Percentage of planted mistakes that the tests noticed. */
  planted?: number;
  /** The compiler refuses `unsafe` code. */
  noUnsafe: boolean;
}

/** The numbers that CI enforces or records for a crate. */
export function measurements(): (pkg: RepoPackage) => Measured {
  const lines = json("bench/coverage-floor.json").crates as Record<string, { floor: number }>;
  const planted = json("bench/mutants-baseline.json").crates as Record<
    string,
    { caught_pct: number }
  >;
  const proofs = new Map<string, number>();
  for (const suite of read("ci/formal-verification.toml").split(/^\[\[suite\]\]/m).slice(1)) {
    const crate = /^crate = "([^"]+)"/m.exec(suite)?.[1];
    const harnesses = /^harnesses = \[([^\]]*)\]/m.exec(suite)?.[1].match(/"[^"]+"/g);
    if (!crate || !harnesses) throw new Error("ci/formal-verification.toml: unreadable suite");
    proofs.set(crate, (proofs.get(crate) ?? 0) + harnesses.length);
  }
  return ({ name, dir, language }) => ({
    proofs: proofs.get(name),
    lines: lines[name]?.floor,
    planted: planted[name] && Math.floor(planted[name].caught_pct),
    noUnsafe:
      language === "rust" &&
      ["lib.rs", "main.rs"]
        .map((file) => `${dir}/src/${file}`)
        .filter((path) => existsSync(join(REPO, path)))
        .slice(0, 1)
        .some((path) => /^#!\[forbid\(unsafe_code\)\]/m.test(read(path))),
  });
}
