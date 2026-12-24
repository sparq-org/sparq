// The ODRL usage-control playground on /capabilities: edits are evaluated in the tab, by keyboard
// alone, and without the engine the presets still show their captured decisions.
//
// The light e2e lane builds no wasm, so most tests serve a small stand-in for the bundle's glue
// that records the calls. The last one runs the real bundle when public/wasm/policy/ has it.
import { existsSync } from "node:fs";
import { fileURLToPath } from "node:url";
import type { Page } from "@playwright/test";
import { test, expect, gotoAppReady } from "./support";

const GLUE = "**/wasm/policy/sparq_policy_wasm.js";
const bundleBuilt = existsSync(
  fileURLToPath(new URL("../public/wasm/policy/sparq_policy_wasm_bg.wasm", import.meta.url)),
);

/** Permits a stated purpose of research; refuses a policy that says "broken". */
const STAND_IN = `
  export default async () => {};
  export class Policy {
    constructor(rdf) { if (rdf.includes("broken")) throw new Error("stand-in: bad policy"); }
    evaluate(request) {
      const allow = request.calls.some((c) => c[0] === "with" && c[3] === "urn:purpose/research");
      return { allow, matchedRules: [], unmetConstraints: [JSON.stringify(request.calls)], free() {} };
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
    await demo.getByLabel("Evidence 1: value").fill("urn:purpose/marketing");
    await expect(decision.getByText("DENY")).toBeVisible();
    await expect(decision).toContainText('["on","urn:asset/x"],["by","https://alice.ex/me"]');
    await expect(demo.getByRole("button", { name: "For research" })).toHaveAttribute(
      "aria-pressed",
      "false",
    );

    // An unstated field is not sent.
    await demo.getByLabel("Party").fill("");
    await expect(decision).not.toContainText('["by"');

    // A policy the evaluator refuses says why, and gives no verdict.
    await demo.getByLabel("ODRL policy (Turtle)").fill("broken");
    await expect(decision).toContainText("stand-in: bad policy");
    await expect(decision.getByText(/^(PERMIT|DENY)$/)).toHaveCount(0);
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
    let broken = true;
    let failedLoads = 0;
    await page.route(GLUE, (route) => {
      if (!broken) return route.fulfill({ contentType: "text/javascript", body: STAND_IN });
      failedLoads += 1;
      return route.fulfill({ status: 404 });
    });
    const { demo, decision } = await open(page);
    await expect(demo.getByText("Engine not loaded")).toBeVisible();
    await expect(decision.getByText("PERMIT")).toBeVisible();
    await expect(decision).toContainText("Captured output, pinned by odrl_eval.rs");

    await demo.getByLabel("Asset").fill("urn:asset/y");
    await expect(decision).toContainText("needs the engine");
    await expect(decision.getByText(/^(PERMIT|DENY)$/)).toHaveCount(0);

    // The edit tried to load it too: let that fail, so that only the button can succeed.
    await expect.poll(() => failedLoads).toBe(2);
    broken = false;
    await decision.getByRole("button", { name: "Load the engine again" }).click();
    await expect(demo.getByText("Runs in your tab")).toBeVisible();
    await expect(decision.getByText("DENY")).toBeVisible();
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

  test("the real bundle decides an edited policy", async ({ page }) => {
    test.skip(!bundleBuilt, "requires the policy bundle in public/wasm/policy");
    const { demo, decision } = await open(page);
    await expect(demo.getByText("Runs in your tab")).toBeVisible();
    await expect(decision.getByText("PERMIT")).toBeVisible();
    await expect(decision).not.toContainText("Captured output");

    const policy = demo.getByLabel("ODRL policy (Turtle)");
    await policy.fill((await policy.inputValue()).replace("2026-12-31", "2026-01-31"));
    await expect(decision.getByText("DENY")).toBeVisible();
    await expect(decision).toContainText('Lteq "2026-01-31T23:59:59Z") unsatisfied');

    await policy.fill("not turtle");
    await expect(decision).toContainText("the evaluator refused this input");
  });
});
