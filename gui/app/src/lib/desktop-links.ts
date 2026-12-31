// Links in the desktop app. Its webview opens no new windows, so a link with `target="_blank"` does
// nothing there. The native side hands it to the system browser instead, after it has asked the
// user about the site (gui/src-tauri/src/links.rs).

import { isTauriRuntime, nativeOpenLink } from "@/lib/tauri-ipc";

/**
 * Open every new-tab link of the desktop page in the system browser. Returns the way to stop.
 * Does nothing in a browser.
 */
export function openLinksInBrowser(onProblem: (text: string) => void): () => void {
  if (!isTauriRuntime()) return () => {};
  const onClick = (event: MouseEvent) => {
    const link =
      event.target instanceof Element &&
      event.target.closest<HTMLAnchorElement>('a[target="_blank"]');
    // The dialog for problem reports opens its links itself, to tell more about them.
    if (!link || event.defaultPrevented) return;
    event.preventDefault();
    const { href } = link;
    nativeOpenLink(href).catch((reason) => onProblem(`${reason} The address is ${href}`));
  };
  // After React, whose handlers run on the document.
  window.addEventListener("click", onClick);
  return () => window.removeEventListener("click", onClick);
}
