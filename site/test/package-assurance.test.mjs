import { test } from "node:test";
import assert from "node:assert/strict";

import { PACKAGE_GROUPS } from "../src/data/package-assurance.ts";
import { measurements, repoPackages, scoreboard } from "../src/lib/package-evidence.ts";

const packages = repoPackages();
const names = packages.map((pkg) => pkg.name);
const args = PACKAGE_GROUPS.flatMap((group) => group.packages);

test("the list of packages comes from the repository", () => {
  for (const name of ["sparq-core", "sparq-py", "@sparq-org/sparq", "@sparq-org/zk-query", "sparq-site"]) {
    assert.ok(names.includes(name), name);
  }
  assert.ok(!packages.some((pkg) => pkg.dir.startsWith("gui/e2e")), "test harnesses are not packages");
  assert.equal(new Set(names).size, names.length);
});

// A new package without an argument is fine: the page lists it as not explained yet.
test("every argument is about a package that exists, and no package has two", () => {
  const covered = args.flatMap((arg) => [arg.name, ...(arg.also ?? [])]);
  assert.deepEqual(covered.filter((name) => !names.includes(name)), []);
  assert.equal(new Set(covered).size, covered.length);
});

test("every argument says what it does not show and has evidence", () => {
  for (const { name, does, why, gap, evidence } of args) {
    for (const text of [does, why, gap]) assert.match(text, /\S\.$/, name);
    assert.ok(evidence.length > 0, name);
    assert.equal(new Set(evidence.map((item) => item.text)).size, evidence.length, name);
  }
});

test("every named suite is on the conformance scoreboard", () => {
  const suites = scoreboard();
  const named = args.flatMap((arg) => arg.suites ?? []);
  assert.ok(named.length > 0);
  assert.deepEqual(named.filter((label) => !suites.has(label)), []);
});

test("the numbers are read from the files that CI enforces", () => {
  const measure = measurements();
  const of = (name) => measure(packages.find((pkg) => pkg.name === name));
  assert.ok(of("sparq-substrate").proofs > 1);
  assert.ok(of("sparq-core").lines > 0);
  assert.ok(of("sparq-canon").planted > 0);
  assert.equal(of("sparq-server").noUnsafe, true);
  assert.equal(of("sparq-core").noUnsafe, false);
  assert.deepEqual(of("sparq-site"), {
    proofs: undefined,
    lines: undefined,
    planted: undefined,
    noUnsafe: false,
  });
});

test("research packages carry the caveat that nobody outside has audited them", () => {
  const { note, packages: group } = PACKAGE_GROUPS.find((entry) => entry.id === "credentials");
  assert.match(note, /not been audited by outside experts and give no security guarantee/);
  for (const { name, gap } of group.filter((arg) => /^sparq-(zk|mpc|whir|merkle|fedplan-mpc)/.test(arg.name))) {
    assert.match(gap, /Nobody outside the project has audited it, and it gives no security guarantee\./, name);
  }
});
