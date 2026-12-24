// Which quads of a workspace came from which local file.
//
// The store is a set of quads and remembers no origin. So for every file that can be read again,
// lib/local-files.ts keeps the quads that this file *added*: those the store did not hold before.
// They are the only quads a later re-read may take away. A quad that another import supplies too
// stops belonging to the file, from then on it stays. This errs on the side of keeping data.
//
// Quads are compared as the N-Quads lines the engine writes, which spell equal terms equally.

/** Any token that may contain `_:`, and the labels the engine's parsers make up for `[]` nodes. */
const TOKEN = /"(?:[^"\\]|\\.)*"|<[^<>\s]*>|_:(?:__ttl_anon_\d+_\d+|[0-9a-f]{32})(?![\w-])/g;
const MAYBE_GENERATED = /_:(?:__ttl_anon_|[0-9a-f]{32})/;

/**
 * Rename the blank nodes a parser generated to `scope_0`, `scope_1`, … in order of appearance.
 *
 * The Turtle parser numbers them from a counter that starts again on every page load, so two
 * imports can produce the same label for different nodes, which the store would take for one.
 * Labels written in the document are left alone.
 */
export function scopeGeneratedNodes(quads: string, scope: string): string {
  if (!MAYBE_GENERATED.test(quads)) return quads;
  const names = new Map<string, string>();
  return quads.replace(TOKEN, (token) => {
    if (token[0] !== "_") return token;
    const known = names.get(token);
    if (known) return known;
    const name = `_:${scope}_${names.size}`;
    names.set(token, name);
    return name;
  });
}

/** A blank node scope that no other import has. */
export function newScope(): string {
  return `b${Array.from(crypto.getRandomValues(new Uint32Array(2)), (n) => n.toString(36)).join("")}`;
}

export function quadSet(quads: string): Set<string> {
  const set = new Set(quads.split("\n"));
  set.delete("");
  return set;
}

export const quadText = (quads: Iterable<string>): string => Array.from(quads).join("\n");

/** `quads` without those another import supplies: the file no longer decides about them alone. */
export function withoutShared(quads: Iterable<string>, supplied: ReadonlySet<string>): Set<string> {
  return new Set(Array.from(quads).filter((quad) => !supplied.has(quad)));
}

/** What importing or re-reading a file does to the store. */
export interface FileUpdate {
  /** The whole store afterwards, as N-Quads. */
  store: string;
  /** The quads the file supplied, as they went into the store. */
  supplied: Set<string>;
  /** The quads that belong to the file afterwards. */
  owned: Set<string>;
  /** The blank node scope used, to pass in as `previous.scope` next time. */
  scope: string;
  added: number;
  removed: number;
}

/**
 * Bring a file's `incoming` quads into the `current` store.
 *
 * With `reread`, the quads that belong to the file and are no longer in it go away. Without (an
 * ordinary import of a file that was imported before), they stay, and still belong to it.
 */
export function updateFromFile(
  current: string,
  incoming: string,
  previous: { owned: string; scope: string } | null,
  reread: boolean,
): FileUpdate {
  const store = quadSet(current);
  const owned = quadSet(previous?.owned ?? "");

  // An unchanged file gets the labels it had, and changes nothing. In a changed file the count
  // may have shifted, and an old label could now name another node: use fresh ones.
  let scope = previous?.scope ?? newScope();
  let supplied = quadSet(scopeGeneratedNodes(incoming, scope));
  if (previous && !Array.from(supplied).every((quad) => store.has(quad))) {
    scope = newScope();
    supplied = quadSet(scopeGeneratedNodes(incoming, scope));
  }

  const next = new Set(store);
  if (reread) for (const quad of withoutShared(owned, supplied)) next.delete(quad);
  const removed = store.size - next.size;
  for (const quad of supplied) next.add(quad);
  return {
    store: quadText(next),
    supplied,
    owned: new Set([
      ...(reread ? [] : owned),
      ...Array.from(supplied).filter((quad) => owned.has(quad) || !store.has(quad)),
    ]),
    scope,
    added: next.size - (store.size - removed),
    removed,
  };
}
