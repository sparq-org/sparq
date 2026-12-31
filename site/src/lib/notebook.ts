// Notebook files (nbformat 4), as far as the page /surface/python shows and writes them.

export interface StreamOutput {
  output_type: "stream";
  name: "stdout" | "stderr";
  text: string;
}
export interface ResultOutput {
  output_type: "execute_result";
  execution_count: number;
  data: { "text/plain": string; "text/html"?: string };
  metadata: Record<string, never>;
}
export interface ErrorOutput {
  output_type: "error";
  ename: string;
  evalue: string;
  traceback: string[];
}
export type Output = StreamOutput | ResultOutput | ErrorOutput;

export interface Cell {
  id: string;
  kind: "markdown" | "code";
  source: string;
  /** Which run this cell was, or null if it has not run. */
  count: number | null;
  outputs: Output[];
}

type Text = string | string[];
interface CellInFile {
  id: string;
  cell_type: "markdown" | "code";
  source: Text;
  execution_count?: number | null;
  outputs?: ({ text?: Text; data?: Record<string, Text> } & Record<string, unknown>)[];
}

const join = (text: Text) => (Array.isArray(text) ? text.join("") : text);
const lines = (text: string) => text.match(/[^\n]*\n|[^\n]+$/g) ?? [];

/** The cells of a notebook file. */
export function readNotebook(file: string): Cell[] {
  const { cells } = JSON.parse(file) as { cells: CellInFile[] };
  return cells.map(({ id, cell_type, source, execution_count, outputs }) => ({
    id,
    kind: cell_type,
    source: join(source),
    count: execution_count ?? null,
    outputs: (outputs ?? []).map(({ text, data, ...rest }) => ({
      ...rest,
      ...(text !== undefined && { text: join(text) }),
      ...(data && { data: Object.fromEntries(Object.entries(data).map(([type, value]) => [type, join(value)])) }),
    })) as unknown as Output[],
  }));
}

/** The cells as a notebook file, which Jupyter opens. */
export function writeNotebook(cells: Cell[]): string {
  const file = {
    cells: cells.map(({ id, kind, source, count, outputs }) => ({
      cell_type: kind,
      ...(kind === "code" && { execution_count: count, outputs }),
      id,
      metadata: {},
      source: lines(source),
    })),
    metadata: {
      kernelspec: { display_name: "Python 3", language: "python", name: "python3" },
      language_info: { name: "python" },
    },
    nbformat: 4,
    nbformat_minor: 5,
  };
  return `${JSON.stringify(file, null, 1)}\n`;
}

export interface ResultTable {
  caption: string;
  head: string[];
  /** The text of a value and the tag behind it, such as its language. */
  rows: { value: string; tag: string }[][];
}

const ENTITIES: Record<string, string> = { amp: "&", lt: "<", gt: ">", quot: '"', "#x27": "'" };
const plain = (html: string) => html.replace(/&(amp|lt|gt|quot|#x27);/g, (_, name) => ENTITIES[name]);
const parts = (html: string, tag: string) =>
  [...html.matchAll(new RegExp(`<${tag}(?: [^>]*)?>(.*?)</${tag}>`, "gs"))].map((match) => match[1]);

/**
 * The table that sparq's notebook magic writes (`_to_html` in crates/sparq-py), or null for any
 * other HTML. The page shows the text of its cells and never HTML from a notebook, which could
 * hold a script.
 */
export function readTable(html: string): ResultTable | null {
  if (!/^<table class='tex2jax_ignore mathjax_ignore'><caption>/.test(html)) return null;
  const [head, body] = html.split("</thead>");
  return {
    caption: plain(parts(head, "caption")[0]),
    head: parts(head, "th").map(plain),
    rows: parts(body, "tr").map((row) =>
      parts(row, "td").map((cell) => {
        const [value, tag = ""] = cell.replace("</small>", "").split("<small>");
        return { value: plain(value), tag: plain(tag) };
      }),
    ),
  };
}
