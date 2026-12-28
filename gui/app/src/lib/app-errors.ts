// The app's recent errors, for the "Report a problem" dialog (#4137). In memory only, and
// redacted on the way IN, so the original text of an error is never kept here.
//
// REDACTION KEEPS A SHORT LIST, NOT THE REST. Engine and loader messages quote the user's data,
// often without any quotation marks ("Alice is not a valid RDF object"), so recognising sensitive
// text is not enough. Instead a word survives only when it is in the vocabulary below, and a
// number only inside a position phrase the engine writes. Everything else becomes one [removed]
// marker, so a new error message reads worse until its words are added here. Ordinary words of
// the user's can be in the vocabulary too, which is why the dialog asks for the text to be read
// before it is shared.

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

/**
 * What must stand straight before a kept line, column or byte number, with `N` for a number kept
 * already: `at line 3 column 7`, `at line 3 between columns 7 and 9`, `at byte 30`.
 */
const POSITION_PHRASE =
  /(?:^| )(?:at line|at byte|between line|line N,? column|between columns|between columns N and|column N and line)$/;

// Quoted text and <...> go whole, including an unterminated one, which runs to the end. A
// single quote opens only when it is not an apostrophe. (No lookbehind: older system webviews
// reject the whole script over it.)
const DELIMITED: [RegExp, string][] = [
  [/"(?:\\.|[^"\\])*(?:"|\\?$)/g, ` ${REMOVED} `],
  [/`[^`]*(?:`|$)/g, ` ${REMOVED} `],
  [/“[^”]*(?:”|$)/g, ` ${REMOVED} `],
  [/(^|[^A-Za-z0-9])'(?:\\.|[^'\\])*(?:'|\\?$)/g, `$1 ${REMOVED} `],
  [/<[^>]*(?:>|$)/g, ` ${REMOVED} `],
];

/** Read at most this much of a message, and keep at most this much of the result. */
const MAX_INPUT_LENGTH = 4000;
const MAX_LENGTH = 300;

const OPENING = "([{";
const CLOSING = ")]},.;:!?";

/** Reduce an error message to the words and positions listed above. See the file header. */
export function redactMessage(message: string): string {
  let text = message;
  const cut = text.length > MAX_INPUT_LENGTH;
  // The word the cut falls into goes: its first half could read as a different, known word.
  if (cut) text = text.slice(0, MAX_INPUT_LENGTH).replace(/\S*$/, REMOVED);
  text = text.replace(/\s/g, " ");
  for (const [pattern, replacement] of DELIMITED) text = text.replace(pattern, replacement);

  const out: string[] = [];
  /** The kept text since the last marker, lower case, with each kept number as `N`. */
  let context = "";
  let removedAny = false;
  const keep = (chunk: string, as: string) => {
    out.push(chunk);
    context = `${context} ${as}`.slice(-40);
  };
  for (const chunk of text.split(" ")) {
    if (chunk === "") continue;
    let start = 0;
    let end = chunk.length;
    while (start < end && OPENING.includes(chunk[start])) start++;
    while (end > start && CLOSING.includes(chunk[end - 1])) end--;
    const core = chunk.slice(start, end);
    if (chunk !== REMOVED && /^[\x21-\x2f\x3a-\x40\x5b-\x60\x7b-\x7e]*$/.test(core)) {
      context = ""; // punctuation only
      continue;
    }
    if (chunk !== REMOVED && VOCABULARY.has(core.toLowerCase())) {
      keep(chunk, chunk.toLowerCase());
    } else if (
      // After a removed run, a position could be the user's own text.
      (!removedAny &&
        ((/^\d{1,7}$/.test(core) && POSITION_PHRASE.test(context)) ||
          (/^\d{1,7}:\d{1,7}$/.test(core) && / at$/.test(context)))) ||
      (/^\d{3}$/.test(core) && / returned http$/.test(context))
    ) {
      keep(chunk, `N${chunk.slice(end)}`);
    } else {
      if (out[out.length - 1] !== REMOVED) out.push(REMOVED);
      context = "";
      removedAny = true;
    }
  }
  const result = out.join(" ");
  if (result.length > MAX_LENGTH) return `${result.slice(0, MAX_LENGTH)}…`;
  return cut ? `${result}…` : result;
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

/**
 * Remember an error (redacted) for a later report. The oldest one makes room. Never throws:
 * callers are handling another error, and that one must not be lost.
 */
export function recordAppError(source: AppErrorSource, error: unknown): void {
  let message = REMOVED;
  try {
    message = redactMessage(String(error instanceof Error ? error.message : error));
  } catch {
    // A thrown value need not convert to a string.
  }
  recent.push({ source, message });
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
