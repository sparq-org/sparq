// The specifications and papers are far longer than a screen. On a first visit the browser lays out
// what is near the screen first and the rest when it is idle (components/scrolling-html.tsx). These
// tests hold on to what a reader must not notice: a link lands on its heading, and a reload and the
// way back keep the place.
//
// They use Playwright's own `test`: the frozen clock of the shared one also replaces
// `performance`, which tells the page that this is a first visit.
import { existsSync } from "node:fs";
import { fileURLToPath } from "node:url";

import { expect, test, type Page } from "@playwright/test";

import { gotoAppReady } from "./support";

const SPEC = "specs/zksparql-answers/";
const SPEC_FRAGMENT = fileURLToPath(
  new URL("../src/generated/specs/zksparql-answers.html", import.meta.url),
);

test.skip(!existsSync(SPEC_FRAGMENT), "the specifications are not built (npm run build-specs)");

/** The distance of a heading from the top of the window. */
const top = (page: Page, id: string) =>
  page.evaluate((i) => Math.round(document.getElementById(i)!.getBoundingClientRect().top), id);

/** The id of the section that the table of contents lists as number `n` from the end. */
const sectionFromEnd = (page: Page, n: number) =>
  page
    .locator(".spec-toc a[href^='#']")
    .nth(-n)
    .evaluate((a: HTMLAnchorElement) => a.hash.slice(1));

/** How many blocks the browser has not laid out. (Playwright's own `:has()` takes seconds here.) */
const waiting = (page: Page) =>
  page.evaluate(
    () =>
      [...document.querySelectorAll(".spec-prose > :has(> *)")].filter(
        (b) => !b.firstElementChild!.checkVisibility({ contentVisibilityAuto: true }),
      ).length,
  );

/** Makes the browser look busy, so that the rest of the document waits. */
const neverIdle = (page: Page) =>
  page.addInitScript(() => {
    window.requestIdleCallback = () => 0;
  });

const skipWithoutAnchoring = async (page: Page) =>
  test.skip(
    !(await page.evaluate(() => CSS.supports("overflow-anchor: auto"))),
    "without scroll anchoring the browser lays out everything at once",
  );

test("a first visit lays out the screen first, and the rest when the browser is idle", async ({
  page,
  context,
}) => {
  await gotoAppReady(page, SPEC);
  await skipWithoutAnchoring(page);
  await expect.poll(() => waiting(page)).toBe(0);

  const busy = await context.newPage();
  await neverIdle(busy);
  await gotoAppReady(busy, SPEC);
  expect(await waiting(busy)).toBeGreaterThan(100);
  // The reader gets there first.
  const last = busy.locator(".spec-prose > dl").last();
  await last.evaluate((dl) => dl.scrollIntoView());
  await expect
    .poll(() =>
      last.evaluate((dl) => dl.firstElementChild!.checkVisibility({ contentVisibilityAuto: true })),
    )
    .toBe(true);
});

test("the boxes that scroll are Tab stops, and only those, once they are laid out", async ({
  page,
}) => {
  await neverIdle(page);
  await gotoAppReady(page, SPEC);
  await skipWithoutAnchoring(page);
  const boxes = () =>
    page.locator(".spec-prose > :is(pre, .table-scroll)").evaluateAll((all) => {
      const known = all.filter((b) =>
        b.firstElementChild!.checkVisibility({ contentVisibilityAuto: true }),
      );
      const stop = (b: Element) => b.matches('[tabindex="0"]');
      return {
        // A box that waits stays a Tab stop, so that the keyboard misses none.
        waitingWithoutStop: all.filter((b) => !known.includes(b) && !stop(b)).length,
        wrong: known.filter((b) => b.scrollWidth > b.clientWidth !== stop(b)).length,
        known: known.length,
        all: all.length,
      };
    });
  const before = await boxes();
  expect(before.known).toBeLessThan(before.all);
  expect(before.waitingWithoutStop).toBe(0);

  await page
    .locator("article")
    .evaluate((a) =>
      [...a.children].forEach((b) => ((b as HTMLElement).style.contentVisibility = "visible")),
    );
  await expect
    .poll(boxes)
    .toEqual({ waitingWithoutStop: 0, wrong: 0, known: before.all, all: before.all });
});

for (const width of [1280, 390]) {
  test(`at ${width} px a link to a section lands on its heading before the rest is laid out`, async ({
    page,
  }) => {
    await neverIdle(page);
    await page.setViewportSize({ width, height: 844 });
    await gotoAppReady(page, SPEC);
    const id = await sectionFromEnd(page, 12);
    const margin = await page
      .locator(`[id="${id}"]`)
      .evaluate((h) => Math.round(parseFloat(getComputedStyle(h).scrollMarginTop)));
    const offBy = async () => Math.abs((await top(page, id)) - margin);

    await page.locator(`.spec-toc a[href="#${id}"]`).click();
    await expect(page).toHaveURL(new RegExp(`#${id}$`));
    await expect.poll(offBy).toBeLessThanOrEqual(2);

    // The same address, opened anew.
    await page.goto("about:blank");
    await gotoAppReady(page, `${SPEC}#${id}`);
    await expect.poll(offBy).toBeLessThanOrEqual(2);
  });
}

test("a reload and the way back keep the reader's place", async ({ page }) => {
  await gotoAppReady(page, SPEC);
  await expect.poll(() => waiting(page)).toBe(0);
  const id = await sectionFromEnd(page, 12);
  await page.locator(`[id="${id}"]`).evaluate((h) => h.scrollIntoView({ block: "center" }));
  const before = await top(page, id);
  const moved = async () => Math.abs((await top(page, id)) - before);

  await page.reload();
  await expect.poll(moved).toBeLessThanOrEqual(2);

  await gotoAppReady(page, "specs/");
  await page.goBack();
  await expect.poll(moved).toBeLessThanOrEqual(2);
});
