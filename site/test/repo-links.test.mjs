// Links from the site into this repository, checked against the working tree. The offline link
// checker skips github.com, so a renamed skill or crate would otherwise leave a dead link.
import { test } from "node:test";
import assert from "node:assert/strict";
import { existsSync, globSync, readFileSync } from "node:fs";
import { join } from "node:path";

import { PACKAGE_GROUPS } from "../src/data/package-assurance.ts";

const SITE = join(import.meta.dirname, "..");
const REPO = join(SITE, "..");

test("every link to a file on main points at an existing path", () => {
  const links = globSync("src/**/*.{ts,tsx}", { cwd: SITE }).flatMap((file) =>
    [...readFileSync(join(SITE, file), "utf8").matchAll(/\/(?:blob|tree)\/main\/([\w./-]+)/g)].map(
      (match) => ({ file, path: match[1].replace(/\.$/, "") }),
    ),
  );
  assert.ok(links.length > 0);
  assert.deepEqual(
    links.filter(({ path }) => !existsSync(join(REPO, path))),
    [],
  );
});

// /assurance/packages builds its links from this list, so the search above does not see them.
test("the evidence for every package points at an existing path", () => {
  const paths = PACKAGE_GROUPS.flatMap((group) =>
    group.packages.flatMap(({ name, evidence }) => evidence.map(({ at }) => ({ name, at }))),
  );
  assert.ok(paths.length > 0);
  assert.deepEqual(
    paths.filter(({ at }) => !existsSync(join(REPO, at))),
    [],
  );
});
