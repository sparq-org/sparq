// The app's recent errors, for the "Report a problem" dialog (#4137). In memory only, and
// redacted on the way IN, so the original text of an error is never kept here.
//
// REDACTION FAILS CLOSED. Engine and loader messages quote the user's data, often without any
// quotation marks ("Alice is not a valid RDF object"), so recognising sensitive text is not
// enough. Instead a word survives only when it is in the vocabulary below, and a number only
// when it is a position or a status code. Everything else becomes one [removed] marker. A new
// error message therefore reads worse until its words are added here, but it cannot leak.

/** What replaces any run of text the redactor does not recognise. */
export const REMOVED = "[removed]";

const VOCABULARY = new Set(
  `a about after all allowlist allowlisted already also an and any app argument array as at
   available base be because been before between blank body boolean budget build bundle but by
   byte bytes call can cancelled cannot capacity char character clause client closed closing
   code column columns command compiled connection construct contains count data dataset
   datatype declared decode decompress decompression default delete denied describe desktop
   detected did directive document does duplicate egress empty end endpoint engine error escape
   evaluation exceeded exist expected expecting expression fail-closed failed failure
   federation fetch file filter first forbidden format found from full function graph group
   gzip had has have header host http https i/o in index inference input insert internal
   invalid iri is it json json-ld jsonld keyword label language limit line list literal load
   loader loading malformed max-bytes max-rows memory message missing must n-quads n-triples
   name named native network no node not null object of off on one only open operator option or
   order out overflow panic parse parser parsing pattern permission predicate prefix properties
   property quad quads query rdf read reading ready reasoner reasoning refused request resource
   response result results returned row rows rule rules run running save saved second select
   sequence service set shacl shape should size sparql stack start status stopped store string
   subject supported syntax tag term terminating the then this time timed timeout to token too
   transport trig triple triples turtle type unable unavailable unbound undeclared undefined
   unexpected unknown unsupported unterminated update uri url use used valid value values
   variable version was web when where while with worker workspace xml yet zstd`
    .split(/\s+/),
);

/** A number is kept only straight after one of these: `line 3`, `at 1:21`, `HTTP 404`. */
const BEFORE_A_POSITION = new Set(["at", "line", "column", "columns", "byte", "code", "http", "status"]);

// Quoted text and <...> go whole, including an unterminated one, which runs to the end. A
// single quote opens only when it is not an apostrophe. (No lookbehind: older system webviews
// reject the whole script over it.)
const DELIMITED: [RegExp, string][] = [
  [/"(?:\\.|[^"\\])*(?:"|$)/g, ` ${REMOVED} `],
  [/`[^`]*(?:`|$)/g, ` ${REMOVED} `],
  [/“[^”]*(?:”|$)/g, ` ${REMOVED} `],
  [/(^|[^A-Za-z0-9])'(?:\\.|[^'\\])*(?:'|$)/g, `$1 ${REMOVED} `],
  [/<[^>]*(?:>|$)/g, ` ${REMOVED} `],
];

const MAX_LENGTH = 300;

/** Reduce an error message to the words that cannot be the user's. See the file header. */
export function redactMessage(message: string): string {
  let text = message.replace(/\s+/g, " ");
  for (const [pattern, replacement] of DELIMITED) text = text.replace(pattern, replacement);

  const out: string[] = [];
  let previous = "";
  const remove = () => {
    if (out[out.length - 1] !== REMOVED) out.push(REMOVED);
    previous = "";
  };
  for (const chunk of text.split(" ")) {
    if (chunk === "") continue;
    if (chunk === REMOVED) {
      remove();
      continue;
    }
    const parts = /^([([{]*)(.*?)([)\]},.;:!?]*)$/.exec(chunk);
    const core = parts?.[2] ?? chunk;
    if (/^[\x21-\x2f\x3a-\x40\x5b-\x60\x7b-\x7e]*$/.test(core)) continue; // punctuation only
    const word = core.toLowerCase();
    const position = /^\d{1,7}(:\d{1,7})?$/.test(core);
    if (VOCABULARY.has(word)) {
      // `columns 27 and 32`: the joining word keeps the position context alive.
      if (!(word === "and" && previous === "position")) previous = word;
      else previous = "columns";
      out.push(chunk);
    } else if (position && BEFORE_A_POSITION.has(previous)) {
      previous = "position";
      out.push(chunk);
    } else {
      remove();
    }
  }
  const result = out.join(" ");
  return result.length > MAX_LENGTH ? `${result.slice(0, MAX_LENGTH)}…` : result;
}

/** Which part of the app an error came from. */
export type AppErrorSource = "app" | "import" | "policy" | "query";

export interface AppError {
  source: AppErrorSource;
  /** Already redacted. */
  message: string;
}

/** How many errors are remembered. */
export const MAX_APP_ERRORS = 10;

const recent: AppError[] = [];

/** Remember an error (redacted) for a later report. The oldest one makes room. */
export function recordAppError(source: AppErrorSource, error: unknown): void {
  const message = error instanceof Error ? error.message : String(error);
  recent.push({ source, message: redactMessage(message) });
  if (recent.length > MAX_APP_ERRORS) recent.shift();
}

/** The remembered errors, oldest first. */
export function recentAppErrors(): readonly AppError[] {
  return [...recent];
}

/** Record errors nothing handled. Returns the function that stops watching. */
export function watchUnhandledErrors(target: EventTarget): () => void {
  const onError = (e: Event) => recordAppError("app", (e as ErrorEvent).message);
  const onRejection = (e: Event) => recordAppError("app", (e as PromiseRejectionEvent).reason);
  target.addEventListener("error", onError);
  target.addEventListener("unhandledrejection", onRejection);
  return () => {
    target.removeEventListener("error", onError);
    target.removeEventListener("unhandledrejection", onRejection);
  };
}
