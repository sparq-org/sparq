// Splits highlighted text into chunks for the editors' highlight layer (highlight-layer.tsx).

import type { SparqlToken } from "@sparq/client";

/** Text longer than this is shown without colours: every token is an element of its own. */
export const MAX_HIGHLIGHT_LENGTH = 100_000;

const TOKENS_PER_CHUNK = 200;

/**
 * The tokens of `text` in chunks, or `null` when it is too long to colour. React places each new
 * element by looking past the new siblings after it, so one long flat list costs quadratic time
 * on a paste. A chunk is placed once, however many tokens it holds.
 */
export function highlightChunks(
  text: string,
  tokenize: (text: string) => SparqlToken[],
): SparqlToken[][] | null {
  if (text.length > MAX_HIGHLIGHT_LENGTH) return null;
  const tokens = tokenize(text);
  const chunks: SparqlToken[][] = [];
  for (let i = 0; i < tokens.length; i += TOKENS_PER_CHUNK) {
    chunks.push(tokens.slice(i, i + TOKENS_PER_CHUNK));
  }
  return chunks;
}
