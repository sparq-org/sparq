// [FABLE-5] sq-ymr2e.9 — BEHAVIORAL accessibility: the checks axe CANNOT see.
//
// Design of record: research/web-gui-test-program.md §3.2 (the behavioral half of the WCAG
// gate) + §1 (the determinism doctrine, inherited verbatim from the shared `test` — frozen
// clock, seeded random, hermetic network, web-first waiters, no timing assertions). The axe
// half lives in a11y.spec.ts; this file is deliberately FILE-DISJOINT from it.
//
// [OPUS-4.8] sq-4hiqe — the /try SPARQL playground was REMOVED, so its keyboard contracts (the
// complete keyboard-only run journey, the execution-target switch, and the connect-drawer
// disclosure) are gone with it. What remains are the /try-INDEPENDENT APG contracts:
//   (b) The WAI-ARIA TABS pattern on the home hero Query/Data tab/panel widget:
//       tablist/tab/tabpanel roles, exactly one aria-selected tab, ROVING TABINDEX (only the
//       selected tab in the page Tab-order), and ArrowRight/ArrowLeft focus movement with
//       selection-follows-focus (automatic activation). This is the regression class of the real
//       ARIA tab/panel bug found by hand.
//   (c) The ⌘K/Ctrl-K COMMAND PALETTE (a GLOBAL app-shell affordance, driven here from the home
//       page): focus lands in the combobox input on open with exactly one active option, which
//       aria-activedescendant names at once, after typing and after an arrow key, while DOM focus
//       never leaves the input (the APG combobox/listbox mechanism); Tab cannot escape the dialog
//       while open; ESC closes it AND RESTORES focus to the invoker.
//
// NON-VACUITY. a11y suites rot silently: assertions that keep passing on broken markup are
// worse than none. The last test strips the load-bearing ARIA attributes (aria-selected, the
// roving tabindex) off a live tablist via DOM mutation and asserts the tabs-contract helper
// REJECTS — a green run therefore proves the assertions are live, mirroring the injected
// unlabelled-button probe in a11y.spec.ts.
//
// Every test here but the SHACL one is wasm-FREE. Locally:
//   npx playwright install chromium \
//     && npx playwright test a11y-keyboard.spec.ts --repeat-each=5 --retries=0
import { type FileChooser, type Locator, type Page } from "@playwright/test";
import { existsSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { test, expect, BasePage, gotoAppReady } from "./support";

const WASM_BUNDLE = fileURLToPath(new URL("../public/wasm/sparq_wasm_bg.wasm", import.meta.url));
const SPEC_FRAGMENT = fileURLToPath(
  new URL("../src/generated/specs/zksparql-answers.html", import.meta.url),
);

// ── Shared contract helpers ──────────────────────────────────────────────────────────────────

/**
 * The STATIC half of the APG tabs contract on a `role="tablist"` container:
 *   * at least two `role="tab"` children;
 *   * EXACTLY ONE tab with aria-selected="true";
 *   * a roving tabindex — the selected tab (and only it) is in the page Tab-order.
 * `timeout` is threaded so the non-vacuity probe can assert a FAST rejection instead of
 * burning the suite-default expect timeout on markup it deliberately broke.
 */
async function expectApgTablistStatic(
  tablist: Locator,
  opts: { timeout?: number } = {},
): Promise<void> {
  const { timeout } = opts;
  await expect(tablist).toBeVisible({ timeout });
  const tabs = tablist.locator('[role="tab"]');
  expect(
    await tabs.count(),
    "an APG tablist has at least two tabs — fewer means the widget is mis-roled",
  ).toBeGreaterThanOrEqual(2);
  await expect(
    tablist.locator('[role="tab"][aria-selected="true"]'),
    "exactly ONE tab must carry aria-selected='true' (APG tabs: single selection)",
  ).toHaveCount(1, { timeout });
  await expect(
    tablist.locator('[role="tab"][aria-selected="true"]'),
    "the selected tab must be IN the page Tab-order (tabindex 0 — roving tabindex)",
  ).toHaveAttribute("tabindex", "0", { timeout });
  const unselected = tablist.locator('[role="tab"]:not([aria-selected="true"])');
  const n = await unselected.count();
  for (let i = 0; i < n; i++) {
    await expect(
      unselected.nth(i),
      "every unselected tab must be OUT of the page Tab-order (tabindex -1 — roving tabindex)",
    ).toHaveAttribute("tabindex", "-1", { timeout });
  }
}

/**
 * The KEYBOARD half of the APG tabs contract: with focus on the selected tab, ArrowRight
 * moves focus to the next enabled tab and selection FOLLOWS focus (automatic activation —
 * every panel here is cheap local state); ArrowLeft returns. The roving tabindex is
 * re-checked after each move so the Tab-stop travels with the selection.
 */
async function expectApgTablistArrows(page: Page, tablist: Locator): Promise<void> {
  const selected = () =>
    tablist.locator('[role="tab"][aria-selected="true"]');
  const initialLabel = ((await selected().textContent()) ?? "").trim();

  // Programmatic focus is not a pointer event; it parks focus exactly where a keyboard user
  // Tab-arrives (the roving tabindex guarantees the selected tab is that Tab-stop).
  await selected().focus();
  await expect(selected()).toBeFocused();

  await page.keyboard.press("ArrowRight");
  // Focus moved AND selection followed it — the selected tab is a *different* one and holds focus.
  await expect(
    selected(),
    "ArrowRight must move focus to the next enabled tab with selection following focus",
  ).toBeFocused();
  await expect(selected()).not.toHaveText(initialLabel);
  await expectApgTablistStatic(tablist); // the Tab-stop (tabindex 0) travelled with the selection

  await page.keyboard.press("ArrowLeft");
  await expect(
    selected(),
    "ArrowLeft must return focus + selection to the previous tab",
  ).toBeFocused();
  await expect(selected()).toHaveText(initialLabel);
  await expectApgTablistStatic(tablist);
}

// ── (b) The WAI-ARIA tabs contract on the tab/panel widget family. ──────────────────────────────
test.describe("WAI-ARIA tabs contract", () => {
  test("home hero Query/Data: full tabs pattern — roles, panels, roving focus", async ({
    page,
  }) => {
    const home = new BasePage(page);
    await home.goto("");
    await home.expectRunnerState("home", "idle-preview");

    const tablist = page.getByRole("tablist", { name: "Runner editor" });
    await expectApgTablistStatic(tablist);
    await expectApgTablistArrows(page, tablist);

    // The hero is a FULL tabs widget (it has real panels), so the panel half of the pattern
    // is asserted too: each tab controls a role=tabpanel labelled by it, and exactly the
    // selected tab's panel is visible.
    const queryTab = tablist.getByRole("tab", { name: "Query" });
    const dataTab = tablist.getByRole("tab", { name: "Data" });
    await expect(queryTab).toHaveAttribute("aria-controls", "hero-panel-query");
    await expect(dataTab).toHaveAttribute("aria-controls", "hero-panel-data");
    const queryPanel = page.locator("#hero-panel-query");
    const dataPanel = page.locator("#hero-panel-data");
    await expect(queryPanel).toHaveAttribute("role", "tabpanel");
    await expect(dataPanel).toHaveAttribute("role", "tabpanel");
    await expect(queryPanel).toHaveAttribute("aria-labelledby", "hero-tab-query");
    await expect(dataPanel).toHaveAttribute("aria-labelledby", "hero-tab-data");

    // Switch to Data BY KEYBOARD and assert the panels actually swap…
    await queryTab.focus();
    await page.keyboard.press("ArrowRight");
    await expect(dataTab).toHaveAttribute("aria-selected", "true");
    await expect(dataPanel).toBeVisible();
    await expect(queryPanel).toBeHidden();

    // …and the roving-tabindex payoff: Tab from the tablist lands INSIDE the visible panel
    // (the Data editor), never on another tab (APG: the tablist is one Tab-stop).
    await page.keyboard.press("Tab");
    await expect(page.getByRole("textbox", { name: "Sample data (Turtle)" })).toBeFocused();
  });

  for (const { route, name } of [
    { route: "surface/data-formats/", name: "RDF text format" },
    { route: "surface/inference/", name: "Reasoning mode" },
    { route: "showcase/verifiable-credentials/", name: "Import method" },
  ]) {
    test(`${name}: roving focus on /${route}`, async ({ page }) => {
      await gotoAppReady(page, route);
      const tablist = page.getByRole("tablist", { name, exact: true });
      await expectApgTablistStatic(tablist);
      await expectApgTablistArrows(page, tablist);

      // End and Home reach the edges, and the arrows wrap around them.
      const tabs = tablist.getByRole("tab");
      await page.keyboard.press("End");
      await expect(tabs.last()).toBeFocused();
      await page.keyboard.press("ArrowRight");
      await expect(tabs.first()).toBeFocused();
      await page.keyboard.press("ArrowLeft");
      await expect(tabs.last()).toHaveAttribute("aria-selected", "true");
      await page.keyboard.press("Home");
      await expect(tabs.first()).toHaveAttribute("aria-selected", "true");
      // A modified arrow belongs to the browser.
      await page.keyboard.press("Control+ArrowRight");
      await expect(tabs.first()).toBeFocused();
      await expectApgTablistStatic(tablist);
    });
  }
});

// The options are buttons, so the arrow keys, which a native radio button has, are ours to add.
for (const { route, name } of [
  { route: "surface/inference/", name: "Reasoning profile" },
  { route: "surface/shacl/", name: "Shapes input syntax" },
]) {
  test(`${name}: an option group with one Tab stop and arrow keys`, async ({ page }) => {
    await gotoAppReady(page, route);
    const group = page.getByRole("radiogroup", { name, exact: true });
    const options = group.getByRole("radio");
    const only = async (option: Locator) => {
      await expect(option).toBeFocused();
      await expect(option).toHaveAttribute("aria-checked", "true");
      await expect(group.locator('[aria-checked="true"]')).toHaveCount(1);
      await expect(group.locator('[tabindex="0"]')).toHaveCount(1);
      await expect(option).toHaveAttribute("tabindex", "0");
    };
    await options.first().focus();
    await only(options.first());
    for (const [key, option] of [
      ["ArrowRight", options.nth(1)], ["ArrowLeft", options.first()], ["ArrowDown", options.nth(1)],
      ["ArrowUp", options.first()], ["ArrowUp", options.last()], ["ArrowDown", options.first()],
      ["End", options.last()], ["Home", options.first()],
    ] as const) {
      await page.keyboard.press(key);
      await only(option);
    }
    await page.keyboard.press("Tab");
    await expect(group.locator(":focus")).toHaveCount(0);
  });
}

test("SHACL report view: roving focus, and a Tab stop when no tab matches the view", async ({
  page,
}) => {
  test.skip(!existsSync(WASM_BUNDLE), "the validator needs the wasm bundle (npm run sync-wasm)");
  await gotoAppReady(page, "surface/shacl/");
  await expect(page.getByText("Engine ready")).toBeVisible();
  await page.getByRole("button", { name: "Validate" }).click();
  const tablist = page.getByRole("tablist", { name: "Report view" });
  await expectApgTablistStatic(tablist);
  await expectApgTablistArrows(page, tablist);

  // A failed compact rendering shows its error, which has no tab. The others stay reachable.
  await page.getByRole("textbox", { name: /shapes/i }).fill("not a shapes graph");
  await page.getByRole("button", { name: "Compact syntax" }).click();
  await expect(tablist.locator('[aria-selected="true"]')).toHaveCount(0);
  await expect(tablist.getByRole("tab").first()).toHaveAttribute("tabindex", "0");
});

// ── (c) The ⌘K/Ctrl-K command palette: combobox focus contract + trap + restore. ────────────────
test.describe("command palette focus contract", () => {
  test("aria-activedescendant drives the active option; Tab is trapped; ESC restores the invoker", async ({
    page,
  }) => {
    // [OPUS-4.8] sq-4hiqe — the command palette is a GLOBAL app-shell affordance; with /try gone
    // we drive it from the home page (which also exposes a "SPARQL query" textbox — the home hero
    // Query editor — as the identifiable focus invoker for the restore assertion).
    const p = new BasePage(page);
    await p.goto("");
    await p.expectRunnerState("home", "idle-preview");

    // Park focus on a real, identifiable invoker (the home hero query editor) so the restore
    // assertion is meaningful — the palette's document-level shortcut works from any focus target.
    const editor = page.getByRole("textbox", { name: "SPARQL query" });
    await editor.focus();
    await expect(editor).toBeFocused();

    const dialog = await p.openCommandPalette();

    // FOCUS lands in the search input, which cmdk exposes as an APG combobox, and exactly
    // ONE option is marked active (aria-selected="true") on open.
    const input = dialog.getByRole("combobox");
    await expect(input).toBeFocused();
    const active = dialog.locator('[role="option"][aria-selected="true"]');
    await expect(active).toHaveCount(1);
    const openId = (await active.getAttribute("id")) ?? "";
    expect(openId).not.toBe("");
    await expect(input).toHaveAttribute("aria-activedescendant", openId);

    // Typing highlights the best match, and that option is the one announced.
    await input.fill("benchmarks");
    await expect(active).toContainText("Benchmarks");
    const typedId = (await active.getAttribute("id")) ?? "";
    expect(typedId).not.toBe(openId);
    await expect(input).toHaveAttribute("aria-activedescendant", typedId);
    // Without a match there is no active option to name.
    await input.fill("no such destination");
    await expect(active).toHaveCount(0);
    await expect(input).not.toHaveAttribute("aria-activedescendant");
    await input.fill("");
    await expect(active).toHaveCount(1);
    await expect(input).toHaveAttribute(
      "aria-activedescendant",
      (await active.getAttribute("id")) ?? "",
    );
    const beforeArrow = (await active.getAttribute("id")) ?? "";

    // ArrowDown: the active option is communicated via aria-activedescendant — it must
    // reference a REAL element that is the selected option (a dangling id would pass any
    // attribute-presence check but be silent to AT) — while DOM focus STAYS on the input
    // (the APG combobox/listbox mechanism cmdk implements).
    await page.keyboard.press("ArrowDown");
    await expect(input).not.toHaveAttribute("aria-activedescendant", beforeArrow);
    await expect(input).toHaveAttribute("aria-activedescendant", /.+/);
    const firstActive = await input.getAttribute("aria-activedescendant");
    await expect(page.locator(`[id="${firstActive}"][role="option"]`)).toHaveAttribute(
      "aria-selected",
      "true",
    );
    await expect(input).toBeFocused();

    // A second ArrowDown MOVES the active option: aria-activedescendant changes to another
    // real selected option and DOM focus still never leaves the input.
    await page.keyboard.press("ArrowDown");
    await expect(input).not.toHaveAttribute("aria-activedescendant", firstActive ?? "");
    const nextActive = await input.getAttribute("aria-activedescendant");
    await expect(page.locator(`[id="${nextActive}"][role="option"]`)).toHaveAttribute(
      "aria-selected",
      "true",
    );
    await expect(input).toBeFocused();

    // FOCUS TRAP: Tab cycles inside the dialog; focus may never escape to the page below.
    for (let i = 0; i < 5; i++) {
      await page.keyboard.press("Tab");
      expect(
        await dialog.evaluate((d) => d.contains(document.activeElement)),
        `Tab press ${i + 1} let focus ESCAPE the open dialog`,
      ).toBe(true);
    }

    // ESC closes the palette AND RESTORES focus to the invoker.
    await p.closeCommandPalette();
    await expect(editor).toBeFocused();
  });
});

// ── Controls whose visible area is larger than their text. ──────────────────────────────────────
test.describe("whole-area controls", () => {
  test("the credential drop zone opens the file picker by keyboard and by a click on its edge", async ({
    page,
  }) => {
    // One listener for the whole test: the browser reports the picker only once interception is on,
    // and a `waitForEvent` next to the key press turns it on too late in some runs.
    const choosers: FileChooser[] = [];
    page.on("filechooser", (chooser) => choosers.push(chooser));
    await gotoAppReady(page, "showcase/verifiable-credentials/");
    const button = page.getByRole("button", { name: "Drop a VC file here, or click to choose", exact: true });
    await expect(button).toHaveAccessibleDescription(/JSON-LD VC, Turtle.*@context/);

    await button.focus();
    await page.keyboard.press("Enter");
    await expect.poll(() => choosers.length).toBe(1);
    await page.keyboard.press("Space");
    await expect.poll(() => choosers.length).toBe(2);
    await page.locator("[data-vc-dropzone]").click({ position: { x: 8, y: 8 } });
    await expect.poll(() => choosers.length).toBe(3);
    expect(choosers.every((chooser) => chooser.isMultiple())).toBe(true);
  });

  test("an example card is one link, named by its title and described by its outcome", async ({
    page,
  }) => {
    await gotoAppReady(page, "examples/");
    const link = page.getByRole("link", { name: "Live SPARQL workbench", exact: true });
    await expect(link).toHaveAccessibleDescription(/^Run real SPARQL/);
  });
});

// ── Scrolling code in the generated specifications. ─────────────────────────────────────────────
test("a code block in a specification takes the focus, shows it and scrolls by keyboard", async ({
  page,
}) => {
  test.skip(!existsSync(SPEC_FRAGMENT), "the specifications are not built (npm run build-specs)");
  await page.setViewportSize({ width: 390, height: 844 });
  await gotoAppReady(page, "specs/zksparql-answers/");
  const block = page.locator(".spec-prose pre[data-wide]");
  await page.locator(".spec-prose").evaluate((prose) => {
    const wide = [...prose.querySelectorAll("pre")].find((p) => p.scrollWidth > p.clientWidth + 40);
    wide?.setAttribute("data-wide", "");
  });
  await expect(block).toHaveRole("group");
  await expect(block).toHaveAccessibleName(/^Code in /);
  await block.focus();
  await page.keyboard.press("ArrowRight");
  await expect(block).toBeFocused();
  await expect(block).toHaveCSS("outline-style", "solid");
  await expect.poll(() => block.evaluate((el) => el.scrollLeft)).toBeGreaterThan(0);
});

test("only the code blocks and tables that scroll are Tab stops", async ({ page }) => {
  test.skip(!existsSync(SPEC_FRAGMENT), "the specifications are not built (npm run build-specs)");
  await gotoAppReady(page, "specs/zksparql-answers/");
  // The boxes whose Tab stop does not match their need to scroll, and the number that scroll.
  const boxes = () =>
    page.locator(".spec-prose :is(pre, .table-scroll)").evaluateAll((els) => {
      const scrolls = (el: Element) => el.scrollWidth > el.clientWidth;
      return {
        wrong: els.filter((el) => scrolls(el) !== el.matches('[tabindex="0"]')).length,
        scrolling: els.filter(scrolls).length,
        fitting: els.filter((el) => !scrolls(el)).length,
      };
    });
  await expect.poll(async () => (await boxes()).wrong).toBe(0);
  const wide = await boxes();
  expect(wide.fitting).toBeGreaterThan(0);

  // A box that no longer fits becomes a Tab stop.
  await page.setViewportSize({ width: 390, height: 844 });
  await expect.poll(async () => (await boxes()).scrolling).toBeGreaterThan(wide.scrolling);
  await expect.poll(async () => (await boxes()).wrong).toBe(0);
});

// ── Non-vacuity: stripping the ARIA contract off live markup must FAIL the helper. ──────────────
// If the tabs-contract helper silently matched nothing (a renamed widget, a lazy locator), every
// green above would be vacuous. Strip the two load-bearing attributes off the REAL home tablist
// and assert the helper REJECTS each time — proving the assertions bite on broken markup.
test.describe("harness non-vacuity", () => {
  test("stripping aria-selected or the roving tabindex makes the tabs contract FAIL", async ({
    page,
  }) => {
    const home = new BasePage(page);
    await home.goto("");
    await home.expectRunnerState("home", "idle-preview");
    const tablist = page.getByRole("tablist", { name: "Runner editor" });

    // Sanity: the intact widget passes (so the rejections below are caused by the strip).
    await expectApgTablistStatic(tablist, { timeout: 5_000 });

    // Strip 1 — remove aria-selected from the selected tab (no tab selected): must FAIL fast.
    await tablist.evaluate((el) => {
      el.querySelector('[role="tab"][aria-selected="true"]')?.removeAttribute("aria-selected");
    });
    await expect(
      expectApgTablistStatic(tablist, { timeout: 1_500 }),
      "the contract helper PASSED on a tablist with no selected tab — the a11y assertions are vacuous",
    ).rejects.toThrow();

    // Restore, then Strip 2 — flatten the roving tabindex (every tab tabbable): must FAIL fast.
    await tablist.evaluate((el) => {
      const tabs = el.querySelectorAll<HTMLElement>('[role="tab"]');
      tabs.forEach((t, i) => t.setAttribute("aria-selected", i === 0 ? "true" : "false"));
    });
    await expectApgTablistStatic(tablist, { timeout: 5_000 });
    await tablist.evaluate((el) => {
      el.querySelectorAll<HTMLElement>('[role="tab"]').forEach((t) =>
        t.setAttribute("tabindex", "0"),
      );
    });
    await expect(
      expectApgTablistStatic(tablist, { timeout: 1_500 }),
      "the contract helper PASSED on a flattened tabindex — the roving assertion is vacuous",
    ).rejects.toThrow();
  });
});
