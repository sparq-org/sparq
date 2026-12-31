// Answers of other servers, for both builds of the app: a browser's requests are answered on the
// network, the desktop app's at the native side (`http_request` of support/tauri-mock.ts).

import type { Page } from "@playwright/test";

import { readIpcLog } from "./index.ts";

export interface Answer {
  status?: number;
  headers?: Record<string, string>;
  body?: string;
  /** Why the desktop app got no answer. */
  error?: string;
}

/** A request that the desktop app handed to the native side. */
export interface NativeRequest {
  url: string;
  method: string;
  headers: [string, string][];
  body: string | null;
}

/** What the user's agreement to a server lets the desktop app ask for. All others are refused. */
export async function answerNatively(page: Page, answers: Record<string, Answer>): Promise<void> {
  await page.evaluate((answers) => {
    Object.assign((window as unknown as { __TAURI_HTTP__: object }).__TAURI_HTTP__, answers);
  }, answers);
}

export async function nativeRequests(page: Page): Promise<NativeRequest[]> {
  const calls = (await readIpcLog(page)).filter((e) => e.cmd === "http_request");
  return calls.map((e) => (e.args as unknown as { request: NativeRequest }).request);
}

/** Answer requests by address in either build. Returns the addresses asked for so far. */
export async function answerRequests(
  page: Page,
  answers: Record<string, Answer>,
): Promise<() => Promise<string[]>> {
  if (await page.evaluate(() => "__TAURI_HTTP__" in window)) {
    await answerNatively(page, answers);
    return async () => (await nativeRequests(page)).map((request) => request.url);
  }
  const asked: string[] = [];
  for (const [address, { status, headers, body }] of Object.entries(answers)) {
    await page.route(address, (route) => {
      asked.push(address);
      const cors = { "access-control-allow-origin": "*" };
      return route.fulfill({ status, headers: { ...cors, ...headers }, body });
    });
  }
  return async () => asked;
}
