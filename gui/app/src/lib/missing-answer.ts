import type { ProvModule } from "@sparq/client";

export const MISSING_QUERY = `SELECT ?s ?o
WHERE { ?s ?p ?o }`;

/** Reads one value on each line, such as `?name = "Alice"`. */
export function expectedValues(text: string): Record<string, string> {
  const values = new Map<string, string>();
  for (const [index, line] of text.split("\n").entries()) {
    if (!line.trim()) continue;
    const [, name, value] = /^\s*[?$]?([^\s=]+)\s*=\s*(.*\S)/.exec(line) ?? [];
    if (!name) throw new Error(`Write line ${index + 1} like this: ?name = "Alice"`);
    if (values.has(name)) throw new Error(`Line ${index + 1} gives ?${name} a second value.`);
    values.set(name, value);
  }
  return Object.fromEntries(values);
}

/** Says why the query lacks an answer with these values, or any answer if there are none. */
export function explainMissing(
  api: ProvModule, data: string, query: string, values: Record<string, string>,
): string {
  const reason = api.explainMissing(data, "nquads", query, JSON.stringify(values));
  if (reason !== undefined) return reason;
  return Object.keys(values).length
    ? "The query returns this answer."
    : "The query returns answers. Enter values of the one that you miss.";
}
