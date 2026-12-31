// The Import drawer's Pod tab in both builds of the app, with a real HTTP server that is the
// identity provider and the pod.

import { expect, type Page } from "@playwright/test";

import { identityProvider } from "../../app/test-support/identity-provider.ts";

export type PodServer = Awaited<ReturnType<typeof identityProvider>>;

const P = "https://v.example/p";

/** Alice's pod: the profile and the pod's folder are public, her notes are not. */
export async function startPod(): Promise<PodServer> {
  const server = await identityProvider({
    resources: {
      "/alice/card": { public: true },
      "/alice/": { public: true, types: { "photo.jpg": "image/jpeg" } },
      "/alice/photo.jpg": { type: "image/jpeg", public: true },
      "/alice/notes/": {},
      "/alice/notes/one": { body: `<#a> <${P}> _:x . _:x <${P}> "one" .` },
      "/alice/notes/two": { body: `<#a> <${P}> _:x . _:x <${P}> "two" .` },
      "/alice/notes/old/": {},
      "/alice/notes/old/three": { body: `<one#a> <${P}> "three" .` },
    },
    claims: { webid: undefined, sub: "" },
  });
  const me = webId(server);
  server.claims.sub = me;
  server.resources["/alice/card"].body = `<#me> <http://www.w3.org/ns/solid/terms#oidcIssuer> <${server.origin}/> ;
    <http://www.w3.org/ns/pim/space#storage> <${server.origin}/alice/> .`;
  return server;
}

export const webId = (server: PodServer) => `${server.origin}/alice/card#me`;

export async function openPodTab(page: Page) {
  await page.locator('[data-import-trigger="rail"]').click();
  const drawer = page.locator("[data-import-drawer]");
  await drawer.locator('[data-import-tab="pod"]').click();
  return drawer;
}

/**
 * Open Alice's pod, find that her notes are private and sign in there. `agree` is the user on the
 * provider's page.
 */
export async function openPrivateFolder(page: Page, server: PodServer, agree: () => Promise<void>) {
  const drawer = await openPodTab(page);
  await drawer.getByLabel("WebID or address of a pod").fill(webId(server));
  await drawer.getByRole("button", { name: "Open", exact: true }).click();
  await expect(drawer.locator("[data-pod-folder]")).toHaveAttribute("data-pod-folder", `${server.origin}/alice/`);
  await expect(drawer.getByLabel("Choose photo.jpg")).toBeDisabled();

  await drawer.getByRole("button", { name: "notes" }).click();
  await expect(drawer.getByText("This is private. Sign in to open it.")).toBeVisible();
  await expect(drawer.getByLabel("Identity provider")).toHaveValue(`${server.origin}/`);
  await drawer.getByRole("button", { name: "Sign in" }).click();
  await agree();
  await expect(drawer.locator("[data-signed-in]")).toHaveAttribute("data-signed-in", webId(server));
  await expect(drawer.locator("[data-pod-folder]")).toHaveAttribute("data-pod-folder", `${server.origin}/alice/notes/`);
  expect(server.problems).toEqual([]);
  return drawer;
}
