// The SPARQL editor's completion popup on the desktop persona: the same in-tab index serves it.
// The popup's behaviour is covered in sparql-completion.web.spec.ts.
//
// Determinism rules: NO waitForTimeout; web-first assertions only.

import { test, expect } from "../support/index.ts";

test("completes a dataset term in the desktop shell", async ({ page }) => {
  const editor = page.locator("#repl-query");
  await editor.fill("SELECT * { ?s ex:city ?c . FILTER(?s = ");
  await editor.pressSequentially("ex:ca");
  const options = page.getByRole("listbox", { name: "Completions" }).getByRole("option");
  await expect(options).toHaveText([/^ex:carol\s*Carol$/], { useInnerText: true });
  await editor.press("ArrowDown");
  await editor.press("Enter");
  await expect(editor).toHaveValue("SELECT * { ?s ex:city ?c . FILTER(?s = ex:carol");
});
