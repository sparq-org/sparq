// What the SPARQL and Turtle highlighters read in the same way: IRIs, strings, numbers, names
// and blank-node labels. Forgiving, like the highlighters: every scan returns an index, also for
// text that no grammar accepts.

// Character classes. ASCII is exact; above it, every character counts as a letter.
export const isWs = (c: string): boolean =>
  c === " " || c === "\t" || c === "\n" || c === "\r" || c === "\f" || c === "\v";
export const isDigit = (c: string): boolean => c >= "0" && c <= "9";
export const isNameStart = (c: string): boolean =>
  (c >= "a" && c <= "z") || (c >= "A" && c <= "Z") || c === "_" || c.charCodeAt(0) > 127;
export const isNameChar = (c: string): boolean =>
  isNameStart(c) || isDigit(c) || c === "-" || c === ".";

/**
 * The index past the `>` of an IRI that starts with the `<` at `start`, or `start` when there is
 * none. An IRI holds no space, quote, brace or second `<`, so in `?a < 3 && ?b > 4` and
 * `<<( :s :p :o )>>` the `<` is punctuation.
 */
export function scanIri(input: string, start: number): number {
  let j = start + 1;
  while (j < input.length && input[j] > " " && !'<>"{}|^`'.includes(input[j])) j++;
  return input[j] === ">" ? j + 1 : start;
}

/** Scan a quoted string starting at `start` (quote char `q`), returning the index PAST the
 * closing quote (or end of input for an unterminated literal). Handles `'''`/`"""` long
 * forms and `\`-escapes. */
export function scanString(input: string, start: number, q: string): number {
  const n = input.length;
  const isLong = input[start + 1] === q && input[start + 2] === q;
  if (isLong) {
    let j = start + 3;
    while (j < n) {
      if (input[j] === "\\") {
        j += 2;
        continue;
      }
      if (input[j] === q && input[j + 1] === q && input[j + 2] === q) return j + 3;
      j++;
    }
    return n;
  }
  let j = start + 1;
  while (j < n) {
    if (input[j] === "\\") {
      j += 2;
      continue;
    }
    if (input[j] === q) return j + 1;
    if (input[j] === "\n") return j; // single-line string ends at a newline (forgiving)
    j++;
  }
  return n;
}

/** Scan a numeric literal at `start`; returns the index past it, or `start` if no digit was
 * actually consumed (so a bare `.`/`+`/`-` operator is NOT misread as a number). */
export function scanNumber(input: string, start: number): number {
  const n = input.length;
  let j = start;
  if (input[j] === "+" || input[j] === "-") j++;
  let sawDigit = false;
  while (j < n && isDigit(input[j])) {
    j++;
    sawDigit = true;
  }
  if (j < n && input[j] === ".") {
    j++;
    while (j < n && isDigit(input[j])) {
      j++;
      sawDigit = true;
    }
  }
  // Exponent.
  if (sawDigit && j < n && (input[j] === "e" || input[j] === "E")) {
    let k = j + 1;
    if (k < n && (input[k] === "+" || input[k] === "-")) k++;
    if (k < n && isDigit(input[k])) {
      k++;
      while (k < n && isDigit(input[k])) k++;
      j = k;
    }
  }
  return sawDigit ? j : start;
}

/**
 * Scan a name-like run: a keyword, a prefixed name (`foaf:name`, `:local`, `ex:a\/b`), a bare
 * prefix (`foaf:`), a blank-node label (`_:b0`), `a` or a boolean. Returns the index past it. A
 * dot at the end is not part of the name: it ends the statement.
 */
export function scanNameLike(input: string, start: number): number {
  const n = input.length;
  let j = start;
  while (j < n && isNameChar(input[j])) j++;
  if (input[j] === ":") {
    j++;
    while (j < n) {
      if (isNameChar(input[j]) || input[j] === ":" || input[j] === "%") j++;
      else if (input[j] === "\\" && j + 1 < n && "_~.-!$&'()*+,;=/?#@%".includes(input[j + 1])) j += 2;
      else break;
    }
  }
  while (j > start + 1 && input[j - 1] === "." && input[j - 2] !== "\\") j--;
  return Math.max(j, start + 1);
}
