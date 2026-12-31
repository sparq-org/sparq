// Requests to other servers in the desktop app: the page hands them to the native side, which
// asks the user. The page's own connections are blocked here, as the real app's CSP does.

import { test, expect, readIpcLog } from "../support/index.ts";
import { answerNatively, nativeRequests } from "../support/other-servers.ts";

test.describe("other servers (desktop)", () => {
  let direct: string[];

  test.beforeEach(({ page }) => {
    direct = [];
    const app = new URL(page.url()).origin;
    page.on("request", (request) => {
      const url = request.url();
      if (url.startsWith("http") && !url.startsWith(app)) direct.push(url);
    });
  });

  test.afterEach(() => {
    expect(direct, "the page itself connects to no other server").toEqual([]);
  });

  test("a document opens from a server that knows nothing of web pages", async ({ page }) => {
    const address = "https://data.example.org/people";
    await answerNatively(page, {
      [address]: {
        headers: { "content-type": "text/turtle" },
        body: '<http://example.org/zoe> <http://xmlns.com/foaf/0.1/name> "Zoë" .',
      },
    });
    await page.getByRole("button", { name: /Import/ }).first().click();
    await page.locator('[data-import-tab="url"]').click();
    const drawer = page.locator("[data-import-drawer]");
    await drawer.locator('input[type="url"]').fill(address);
    await drawer.getByRole("button", { name: /^(Fetch|Import)/ }).last().click();
    await expect(page.locator(`[data-refetch-source="${address}"]`)).toBeAttached();
    const loaded = (await readIpcLog(page)).find((e) => e.cmd === "load_text");
    expect(loaded?.args).toMatchObject({ format: "turtle", text: expect.stringContaining("Zoë") });
  });

  test("a refusal is shown in the user's terms", async ({ page }) => {
    await page.getByRole("button", { name: /Import/ }).first().click();
    await page.locator('[data-import-tab="url"]').click();
    const drawer = page.locator("[data-import-drawer]");
    await drawer.locator('input[type="url"]').fill("https://other.example.org/a.ttl");
    await drawer.getByRole("button", { name: /^(Fetch|Import)/ }).last().click();
    await expect(drawer.locator('[data-import-feedback="error"]')).toContainText(
      "You did not allow a connection to https://other.example.org.",
    );
  });

  test("an endpoint is queried without the advice for browsers", async ({ page }) => {
    const server = "http://sparql.example.org";
    await answerNatively(page, {
      [`${server}/health`]: { body: "ok" },
      [`${server}/metrics`]: { status: 404 },
      [`${server}/.well-known/void`]: { status: 404 },
      [`${server}/sparql`]: {
        body: JSON.stringify({
          head: { vars: ["name"] },
          results: { bindings: [{ name: { type: "literal", value: "Yusuf" } }] },
        }),
      },
    });
    await page.locator('[data-tool="server"]').click();
    await page.locator("[data-server-url]").fill(`${server}/sparql`);
    await expect(page.getByText(/plaintext/i).first()).toBeVisible();
    await expect(page.getByText(/CORS/)).toHaveCount(0);
    await page.locator("[data-server-connect]").click();
    await expect(page.locator("[data-server-health-status]")).toContainText("Live");
    await page.locator("[data-server-run-query]").click();
    await expect(page.locator("[data-server-result-table]")).toContainText("Yusuf");

    const query = (await nativeRequests(page)).find((r) => r.method === "POST");
    expect(query?.url).toBe(`${server}/sparql`);
    expect(Object.fromEntries(query!.headers)["accept"]).toContain("sparql-results+json");
    expect(query?.body).toMatch(/SELECT/);

    // The native side says what went wrong. Nothing is guessed on top of it.
    const reason = `${server} could not be reached: Connection refused`;
    await answerNatively(page, { [`${server}/sparql`]: { error: reason } });
    await page.locator("[data-server-run-query]").click();
    await expect(page.locator("[data-server-result-error]")).toContainText(reason);
    await expect(page.locator("[data-server-result-error]")).not.toContainText("CORS");
  });

  test("the allowed connections can be looked at from the palette", async ({ page }) => {
    await page.keyboard.press("ControlOrMeta+k");
    await page.getByPlaceholder(/Run a tool/).fill("allowed connections");
    await page.keyboard.press("Enter");
    const asked = async () =>
      (await readIpcLog(page)).filter((e) => e.cmd === "review_allowed_servers").length;
    await expect.poll(asked).toBe(1);
  });
});
