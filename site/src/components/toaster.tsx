"use client";

import * as React from "react";

// Most pages never show a message, so the root layout must not import the library for it. The first
// component on a page that can show one imports `toast` from @/lib/toast, and that hands the library's
// Toaster over to the one below.
let provided: React.ReactNode = null;
const listeners = new Set<() => void>();

export function provideToaster(toaster: React.ReactNode): void {
  provided = toaster;
  for (const listener of listeners) listener();
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

/** Where messages appear, on every page. Mounted once, in the root layout. */
export function Toaster(): React.ReactNode {
  return React.useSyncExternalStore(
    subscribe,
    () => provided,
    () => null,
  );
}
