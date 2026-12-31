import { test, expect } from "../support/index.ts";

// Every tool of the workbench opens from the rail and says where it runs. The list comes from
// the page, so a new tool is covered without a change here.
test("every tool in the rail has a tier dot and opens a panel", async ({ page }) => {
  const rail = page.locator("nav [data-tool]");
  const ids = await rail.evaluateAll((all) => all.map((one) => one.getAttribute("data-tool")!));
  expect(ids).toEqual(expect.arrayContaining(["query", "shacl", "zk", "mpc", "server"]));
  for (const id of ids) {
    const tool = page.locator(`nav [data-tool="${id}"]`);
    await expect(tool.locator("span[aria-hidden]")).toBeAttached();
    await expect(tool).toHaveAttribute("title", /Live|Research track, not audited/);
    await tool.click();
    await expect(tool).toHaveClass(/sq-active-spine/);
    await expect(page.getByRole("tabpanel").filter({ visible: true })).not.toHaveText(/^$|Unknown tool/);
  }
  await expect(page.getByText("Coming soon")).toHaveCount(0);
});
