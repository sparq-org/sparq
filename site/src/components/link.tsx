"use client";

import * as React from "react";
import NextLink from "next/link";

import { isProverPage, prepareProverPage, proverPageUrl } from "@/lib/prover-page";

/**
 * A link to a page of this site. Use it where the target can be the prover page, which has to load
 * as a document of its own (src/lib/prover-page.ts); every other page keeps the next/link transition.
 */
export function Link({
  href,
  ...props
}: Omit<React.ComponentProps<"a">, "href"> & { href: string }) {
  if (isProverPage(href)) {
    return (
      <a
        {...props}
        href={proverPageUrl()}
        onPointerEnter={() => void prepareProverPage()}
        onFocus={() => void prepareProverPage()}
      />
    );
  }
  return <NextLink href={href} {...props} />;
}
