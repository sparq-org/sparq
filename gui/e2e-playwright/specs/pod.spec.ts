// The Import drawer's Pod tab in the desktop app: the user signs in in the system browser and
// comes back to an address on this computer.

import { test, expect, readIpcLog } from "../support/index.ts";
import { openPrivateFolder, startPod } from "../support/pod.ts";

test("signs in through the system browser and imports a document (desktop)", async ({ page }) => {
  const server = await startPod();
  try {
    await page.exposeFunction(
      "__TAURI_HTTP_RELAY__",
      async (request: { url: string; method: string; headers: [string, string][]; body?: string; follow: boolean }) => {
        const { url, method, headers, body, follow } = request;
        const answer = await fetch(url, { method, headers, body, redirect: follow ? "follow" : "manual" });
        return {
          status: answer.status,
          headers: Object.fromEntries(answer.headers),
          body: await answer.text(),
          url: answer.url,
        };
      },
    );
    const calls = async (command: string) => (await readIpcLog(page)).filter(({ cmd }) => cmd === command);
    const drawer = await openPrivateFolder(page, server, async () => {
      await expect.poll(async () => (await calls("open_link")).length).toBe(1);
      const { url } = (await calls("open_link"))[0].args as { url: string };
      expect(new URL(url).searchParams.get("redirect_uri")).toBe("http://127.0.0.1:45678/");
      await page.evaluate((query) => {
        (window as unknown as { __TAURI_COME_BACK__: (query: string) => void }).__TAURI_COME_BACK__(query);
      }, String(server.agree(url)));
    });
    expect(server.registered[0].application_type).toBe("native");
    await expect.poll(async () => (await calls("end_sign_in")).length).toBe(1);

    await drawer.getByLabel("Choose two").check();
    await drawer.getByRole("button", { name: "Import 1 item" }).click();
    await expect(drawer.locator('[data-import-feedback="ok"]')).toBeVisible();
    const { text } = (await calls("load_text")).at(-1)!.args as { text: string };
    expect(text).toContain(`"two" <${server.origin}/alice/notes/two> .`);
    expect(server.problems).toEqual([]);
  } finally {
    await server.close();
  }
});
