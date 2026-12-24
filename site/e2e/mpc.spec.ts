// The MPC demo on /capabilities is an in-page simulation, so it needs no wasm bundle. The shares it
// shows must really be additive shares of the inputs.
import { FIELD_P } from "../src/lib/mpc-sim";
import { expect, openDemo, readRows, test } from "./support/surface-demo";

const NAMES = ["Alice", "Bob", "Carol", "Dave"];
const number = (text: string | null) => Number((text ?? "").replace(/\D/g, ""));
const sum = (shares: number[]) => shares.reduce((a, b) => (a + b) % FIELD_P, 0);

test("the shares hide the inputs until revealed, and add up to them", async ({ page }) => {
  const demo = await openDemo(page, "mpc");
  await demo.getByRole("button", { name: "Run secure threshold" }).click();
  await expect(demo.locator("[data-mpc-verdict]")).toHaveAttribute("data-mpc-verdict", "true");

  const cells = async () =>
    (await readRows(demo.locator("[data-mpc-shares]"))).map(([, ...row]) => row);
  expect((await cells()).flat().filter((cell) => /\d/.test(cell))).toEqual([]);

  await demo.getByRole("button", { name: "Reveal share values" }).click();
  await expect.poll(async () => (await cells()).flat().every((cell) => /\d/.test(cell))).toBe(true);
  const matrix = (await cells()).map((row) => row.map(number));

  // A row is one party's input, split.
  expect(matrix.map(sum)).toEqual([30_000, 28_000, 26_000, 24_000]);
  // A column is what one party holds, and all it adds up.
  for (const [j, name] of NAMES.entries()) {
    const column = matrix.map((row) => row[j]);
    const view = demo.locator(`[data-mpc-view="${name}"] li > span:last-child`);
    expect((await view.allTextContents()).map(number)).toEqual(column);
    const local = demo.locator(`[data-mpc-local-sum="${name}"] > div:last-child`);
    expect(number(await local.textContent())).toBe(sum(column));
  }
});

test("the demo links to its full showcase", async ({ page }) => {
  const demo = await openDemo(page, "mpc");
  await demo.getByRole("link", { name: "Open the full showcase" }).click();
  await expect(page).toHaveURL(/\/showcase\/mpc-100k\/$/);
});
