// How the identity provider hands the user back to the app after they signed in.
//
// In a browser: the provider's page opens in a window of its own and comes back to a small page of
// this app (public/signed-in.htm), which passes the answer on. In the desktop app: the page opens
// in the user's own browser and comes back to an address on this computer, where the app listens
// for as long as the sign-in takes (RFC 8252; gui/src-tauri/src/sign_in.rs).

import { isTauriRuntime } from "@sparq/client";

import { withBasePath } from "../base-path.js";
import { nativeAwaitSignIn, nativeBeginSignIn, nativeEndSignIn, nativeOpenLink } from "../tauri-ipc.js";
import type { Redirect } from "./sign-in.js";

/** In step with public/signed-in.htm (not .html, which some servers redirect, losing the answer). */
const CHANNEL = "sparq-signed-in";

export type OpenRedirect = (state: string) => Promise<Redirect>;

/**
 * Prepare for the way back. Call it right in the click: browsers open a window only then.
 * `blocked` gets the address of the provider's page if no window opened, to show as a link.
 */
export function prepareRedirect(blocked: (page: string) => void): OpenRedirect {
  return isTauriRuntime() ? desktopRedirect(blocked) : browserRedirect(blocked);
}

function browserRedirect(blocked: (page: string) => void): OpenRedirect {
  const popup = window.open("", "", "popup,width=520,height=720");
  return async (state) => {
    const channel = new BroadcastChannel(CHANNEL);
    const answer = new Promise<URLSearchParams>((resolve) => {
      channel.onmessage = ({ data }: MessageEvent<unknown>) => {
        const parameters = new URLSearchParams(typeof data === "string" ? data : "");
        // Another tab may be signing in at the same time.
        if (parameters.get("state") === state) resolve(parameters);
      };
    });
    return {
      uri: new URL(withBasePath("/signed-in.htm"), window.location.href).href,
      native: false,
      visit(page) {
        if (popup && !popup.closed) popup.location.href = page;
        else blocked(page);
      },
      answer,
      close() {
        channel.close();
        // Without effect if the browser separated the window from this page.
        popup?.close();
      },
    };
  };
}

function desktopRedirect(failed: (page: string) => void): OpenRedirect {
  return async (state) => {
    const port = await nativeBeginSignIn(state);
    const answer = nativeAwaitSignIn(state).then((query) => new URLSearchParams(query));
    // Reported to whoever waits for it, which may be nobody after a failure before that.
    answer.catch(() => {});
    return {
      uri: `http://127.0.0.1:${port}/`,
      native: true,
      visit(page) {
        nativeOpenLink(page).catch((error: unknown) => {
          console.warn("could not open the browser", error);
          failed(page);
        });
      },
      answer,
      close: () => void nativeEndSignIn(state).catch(() => {}),
    };
  };
}
