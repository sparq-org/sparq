// The ODRL usage-control playground on /capabilities: edits are evaluated in the tab, by keyboard
// alone, and without the engine the presets still show their captured decisions.
//
// A stand-in records the calls and lets us control failures. CI also runs every preset against
// the real policy bundle. Local development without a built bundle skips just that test.
import { existsSync } from "node:fs";
import { fileURLToPath } from "node:url";
import type { Page } from "@playwright/test";
import { SCENARIOS } from "../src/lib/policy";
import { test, expect, gotoAppReady } from "./support";

const GLUE = "**/wasm/policy/sparq_policy_wasm.js*";
const bundleBuilt = existsSync(
  fileURLToPath(new URL("../public/wasm/policy/sparq_policy_wasm_bg.wasm", import.meta.url)),
);

/** Permits a stated purpose of research; refuses a policy that says "broken". */
const STAND_IN = `
  export default async () => {};
  window.policyEvaluations = 0;
  export class Policy {
    constructor(rdf) { if (rdf.includes("broken")) throw new Error("stand-in: bad policy"); }
    evaluate(request) {
      window.policyEvaluations++;
      const allow = request.calls.some((c) => c[0] === "with" && c[3] === "urn:purpose/research");
      return { allow, matchedRules: ["urn:rule/stand-in"], unmetConstraints: [JSON.stringify(request.calls)], free() {} };
    }
    free() {}
  }
  export class Request {
    constructor(action) { this.calls = [["action", action]]; }
    on(v) { this.calls.push(["on", v]); }
    by(v) { this.calls.push(["by", v]); }
    with(...v) { this.calls.push(["with", ...v]); }
    discharge(v) { this.calls.push(["discharge", v]); }
    free() {}
  }`;

async function open(page: Page) {
  await gotoAppReady(page, "capabilities/");
  await page.getByRole("button", { name: /ODRL usage control/i }).click();
  const demo = page.locator('[data-demo-body="policy"]');
  await expect(demo.getByLabel("ODRL policy (Turtle)")).toBeVisible();
  return { demo, decision: demo.getByTestId("policy-decision") };
}

test.describe("policy playground", () => {
  // Keep loading the bundle under the test's control.
  test.use({ serviceWorkers: "block" });

  test("loads the bundle only when opened, and evaluates each edit", async ({ page }) => {
    let loads = 0;
    await page.route(GLUE, (route) => {
      loads += 1;
      return route.fulfill({ contentType: "text/javascript", body: STAND_IN });
    });
    await gotoAppReady(page, "capabilities/");
    expect(loads).toBe(0);
    const { demo, decision } = await open(page);
    await expect(demo.getByText("Runs in your tab")).toBeVisible();
    expect(loads).toBe(1);

    await demo.getByRole("button", { name: "Purpose-gated use" }).click();
    await expect(decision.getByText("PERMIT")).toBeVisible();
    await expect(decision.getByText("urn:rule/stand-in", { exact: true })).toBeVisible();
    await expect(decision).toContainText(
      '["with","http://www.w3.org/ns/odrl/2/purpose","iri","urn:purpose/research"]',
    );
    await demo.getByLabel("Evidence 1: value").fill("urn:purpose/marketing");
    await expect(decision.getByText("DENY")).toBeVisible();
    await expect(decision).toContainText('["on","urn:asset/x"],["by","https://alice.ex/me"]');
    await expect(demo.getByRole("button", { name: "For research" })).toHaveAttribute(
      "aria-pressed",
      "false",
    );

    // An unstated field is not sent.
    await demo.getByLabel("Party").fill("");
    await expect(decision.getByText("DENY")).toBeVisible();
    await expect(decision).not.toContainText('["by"');

    await demo.getByRole("button", { name: "Read with a duty" }).click();
    await demo.getByRole("button", { name: "Duty discharged", exact: true }).click();
    await expect(decision).toContainText('["discharge","http://www.w3.org/ns/odrl/2/anonymize"]');

    // A policy the evaluator refuses says why, and gives no verdict.
    await demo.getByLabel("ODRL policy (Turtle)").fill("broken");
    await expect(decision).toContainText("stand-in: bad policy");
    await expect(decision.getByText(/^(PERMIT|DENY)$/)).toHaveCount(0);
  });

  test("clears stale decisions and never evaluates ambiguous evidence", async ({ page }) => {
    await page.route(GLUE, (route) =>
      route.fulfill({ contentType: "text/javascript", body: STAND_IN }),
    );
    const { demo, decision } = await open(page);
    await demo.getByRole("button", { name: "Purpose-gated use" }).click();
    await expect(demo.getByText("Runs in your tab")).toBeVisible();
    await expect(decision.getByText("PERMIT")).toBeVisible();

    // Stop the debounce clock so even a fast evaluator cannot hide a stale verdict.
    await page.clock.install({ time: new Date("2025-01-01T00:00:00Z") });
    await page.clock.pauseAt(new Date("2025-01-01T00:01:00Z"));
    await demo.getByRole("button", { name: "For marketing" }).click();
    const verdict = decision.getByText(/^(PERMIT|DENY)$/);
    await expect(verdict).toHaveCount(0);
    await expect(decision).toContainText("Evaluating");
    await page.clock.runFor(1000);
    await expect(verdict).toHaveText("DENY");

    const calls = () => page.evaluate<number>("window.policyEvaluations");
    // A row without a value says nothing yet, whatever dimension it starts with.
    await demo.getByRole("button", { name: "Add evidence" }).click();
    await page.clock.runFor(1000);
    await expect(verdict).toHaveText("DENY");
    const before = await calls();
    const dimension = demo.getByLabel("Evidence 2: dimension");
    await dimension.fill("odrl:purpose");
    await demo.getByLabel("Evidence 2: value").fill("urn:purpose/research");
    await expect(demo.getByLabel("Evidence 1: dimension")).not.toHaveAttribute("aria-invalid", "true");
    await expect(dimension).toHaveAttribute("aria-invalid", "true");
    await expect(dimension).toHaveAccessibleDescription(/already used/);
    await page.clock.runFor(1000);
    await expect(verdict).toHaveCount(0);
    await expect(decision.locator("details")).toHaveCount(0);
    expect(await calls()).toBe(before);

    await dimension.fill("");
    await expect(dimension).toHaveAttribute("aria-invalid", "true");
    await expect(dimension).toHaveAccessibleDescription(/Enter a dimension/);
    await page.clock.runFor(1000);
    await expect(verdict).toHaveCount(0);
    expect(await calls()).toBe(before);

    await dimension.fill("spatial");
    await expect(dimension).not.toHaveAttribute("aria-invalid", "true");
    await expect(dimension).toHaveAccessibleDescription("");
    await page.clock.runFor(1000);
    await expect(decision).toContainText('["with","http://www.w3.org/ns/odrl/2/spatial"');
    expect(await calls()).toBe(before + 1);
  });

  test("works by keyboard alone", async ({ page }) => {
    await page.route(GLUE, (route) =>
      route.fulfill({ contentType: "text/javascript", body: STAND_IN }),
    );
    const { demo, decision } = await open(page);
    await demo.getByRole("button", { name: "Read with a duty" }).focus();
    await page.keyboard.press("Enter");
    await page.keyboard.press("Tab");
    await expect(demo.getByLabel("ODRL policy (Turtle)")).toBeFocused();
    await page.keyboard.press("Tab");
    await expect(demo.getByRole("button", { name: "Duty not discharged" })).toBeFocused();

    const add = demo.getByRole("button", { name: "Add evidence" });
    await add.focus();
    await page.keyboard.press("Space");
    await page.keyboard.press("Shift+Tab"); // remove
    await page.keyboard.press("Shift+Tab"); // value
    await page.keyboard.type("urn:purpose/research");
    await expect(decision.getByText("PERMIT")).toBeVisible();
    await page.keyboard.press("Tab");
    await page.keyboard.press("Enter");
    await expect(add).toBeFocused();
    await expect(decision.getByText("DENY")).toBeVisible();
  });

  test("without the engine it shows captured decisions, says so, and can retry", async ({ page }) => {
    let loads = 0;
    const urls = new Set<string>();
    let release!: () => void;
    const pending = new Promise<void>((resolve) => { release = resolve; });
    await page.route(GLUE, async (route) => {
      loads += 1;
      urls.add(route.request().url());
      if (loads === 3) await pending;
      if (loads <= 3) return route.fulfill({ status: 404 });
      return route.fulfill({ contentType: "text/javascript", body: STAND_IN });
    });
    const { demo, decision } = await open(page);
    await expect(demo.getByText("Engine not loaded")).toBeVisible();
    await expect(decision.getByText("PERMIT")).toBeVisible();
    await expect(decision).toContainText("Captured output, pinned by odrl_eval.rs");

    await demo.getByLabel("Asset").fill("urn:asset/y");
    await expect(decision).toContainText("needs the engine");
    await expect(decision.getByText(/^(PERMIT|DENY)$/)).toHaveCount(0);

    // The edit tried to load it too: let that fail, so that only the button can succeed.
    await expect.poll(() => loads).toBe(2);
    const retry = decision.getByRole("button", { name: "Load the engine again" });
    await retry.focus();
    await page.keyboard.press("Enter");
    await expect.poll(() => loads).toBe(3);
    await expect(retry).toHaveAttribute("aria-disabled", "true");
    await expect(retry).toBeFocused();
    await page.keyboard.press("Space");
    release();
    await expect(retry).toBeEnabled();
    await expect(retry).toBeFocused();
    expect(loads).toBe(3);

    await page.keyboard.press("Enter");
    await expect(demo.getByText("Runs in your tab")).toBeVisible();
    expect(urls.size, "a browser may answer the same URL from its failed import").toBe(loads);
    await expect(decision.getByRole("button", { name: "Engine loaded" })).toBeFocused();
    await expect(decision.getByText("DENY")).toBeVisible();
  });

  test("says the engine is loaded although the evidence became invalid meanwhile", async ({ page }) => {
    let release!: () => void;
    const pending = new Promise<void>((resolve) => { release = resolve; });
    let requested = false;
    await page.route(GLUE, async (route) => {
      requested = true;
      await pending;
      return route.fulfill({ contentType: "text/javascript", body: STAND_IN });
    });
    const { demo, decision } = await open(page);
    await expect.poll(() => requested).toBe(true);
    await demo.getByRole("button", { name: "Add evidence" }).click();
    await demo.getByLabel("Evidence 1: dimension").fill("");
    await demo.getByLabel("Evidence 1: value").fill("urn:purpose/research");
    await expect(demo.getByLabel("Evidence 1: dimension")).toHaveAttribute("aria-invalid", "true");
    await expect(demo.getByText("Engine loading")).toBeVisible();
    release();
    await expect(demo.getByText("Runs in your tab")).toBeVisible();
    await expect(decision.getByText(/^(PERMIT|DENY)$/)).toHaveCount(0);
  });

  test("the lane heading stays off the open demo", async ({ page }) => {
    await page.route(GLUE, (route) =>
      route.fulfill({ contentType: "text/javascript", body: STAND_IN }),
    );
    const { demo } = await open(page);
    await demo.evaluate((e) => window.scrollBy(0, e.getBoundingClientRect().top));
    const heading = await page.getByRole("heading", { name: "Reason & validate" }).boundingBox();
    const body = await demo.boundingBox();
    expect(heading!.y + heading!.height).toBeLessThanOrEqual(body!.y);
  });

  test("the real bundle decides every preset and an edited policy", async ({ page }) => {
    test.skip(!process.env.CI && !bundleBuilt, "requires the policy bundle in public/wasm/policy");
    expect(bundleBuilt, "CI must build and sync the policy bundle").toBe(true);
    const { demo, decision } = await open(page);
    await expect(demo.getByText("Runs in your tab")).toBeVisible();
    for (const { title, variants } of SCENARIOS) {
      await demo.getByRole("button", { name: title, exact: true }).click();
      for (const { label, decision: expected } of variants) {
        await test.step(`${title} — ${label}`, async () => {
          await demo.getByRole("button", { name: label, exact: true }).click();
          const verdict = expected.allow ? "PERMIT" : "DENY";
          await expect(decision.getByText(verdict, { exact: true })).toBeVisible();
          await expect(decision).not.toContainText("Captured output");
          await expect(decision.getByRole("listitem")).toHaveText([
            ...expected.matched,
            ...expected.unmet,
          ]);
        });
      }
    }

    await demo.getByRole("button", { name: "Time-boxed read" }).click();
    await expect(decision.getByText("PERMIT")).toBeVisible();
    const policy = demo.getByLabel("ODRL policy (Turtle)");
    await policy.fill((await policy.inputValue()).replace("2026-12-31", "2026-01-31"));
    await expect(decision.getByText("DENY")).toBeVisible();
    await expect(decision).toContainText('Lteq "2026-01-31T23:59:59Z") unsatisfied');

    await policy.fill("not turtle");
    await expect(decision).toContainText("the evaluator refused this input");
  });
});
