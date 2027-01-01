/** An error with a stable code. */
export class ZkExactError extends Error {
  /**
   * - `Refused`: the holder's only code for a request, whatever the reason.
   * - `Engine`: the proof engine stopped, for example without memory. The next call starts a new one.
   * - `Busy`: the verifier reached maxPending or the cache is downloading another list.
   * - `Closed`: `close()` was called.
   * - Every other code comes from the engine and is a local diagnosis, such as `Proof`, `Replay`,
   *   `Window` and `Store` of `Verifier.verify`. `message` can say more. Tell the holder only that
   *   the answer was refused.
   */
  readonly code: 'Refused' | 'Engine' | 'Busy' | 'Closed' | (string & {});
}

/** One key of an issuer with its current signed list of credentials, as `issue` returns it. */
export interface Issuer {
  schema: string;
  issuer: string;
  method: string;
  key: string;
  registry: { epoch: number; size: number; root: string; signature: string };
}

/** Issuers in one short reference. Both parties need its exact content. */
export interface TrustList {
  url: string;
  content: string;
}

/** One in-memory public issuer list, with a decoded byte budget up to 131072. */
export function openTrustListCache(options: { maxBytes: number }): {
  /** Supply a trusted HTTPS URL and multibase u SHA-256 digest of the raw list bytes. */
  load(url: string, digest: string, signal?: AbortSignal): Promise<TrustList>;
};

/** The issuers that a request accepts: listed in full or as a pinned list. */
export type Issuers =
  | { issuers: Issuer[]; trustList?: undefined }
  | { trustList: TrustList; issuers?: undefined };

/** A credential and its place in the issuer's list. Both texts are private to the holder. */
export interface Credential {
  credential: string;
  registration: string;
}

/** A decoded status list. */
export interface StatusList {
  url: string;
  purposes: ('revocation' | 'suspension')[];
  list: Uint8Array;
  bits: number;
}

export type Condition = 'few-rows' | 'no-blank-key' | 'short-iri' | 'short-text' | 'total-range';

export interface Checks {
  /** The instant at which every credential must be valid, in milliseconds. */
  validityTime?: number;
  /** The earliest signing time, in milliseconds. */
  earliestCreated?: number;
  /** Issuers whose credentials the holder must prove to own. An empty list means all. */
  holderBinding?: string[];
  /** `accepted` lists digests from `Verifier.statusDigest`. */
  status?: { accepted: string[]; allowMissing: boolean };
  /** `issuer` is a position in `issuers`, and `summary` the exact text that this issuer signed. */
  signedStatus?: { maxAgeSeconds: number; lists: { issuer: number; summary: string }[] };
  /** Ask for a stable value per holder, domain and label. A holder has `uses` of them. */
  pseudonym?: { label: string; uses: number };
  /** Exactly the conditions that `Verifier.explain` names for the query. */
  conditions?: Condition[];
}

export type RequestTemplate = Issuers & {
  /** The exact SPARQL query. */
  query: string;
  /** The verifier's origin. Holders answer only the origin that sent the request. */
  domain: string;
  /** Last UTC second in which an answer is accepted. */
  until: number;
  /** First such second. The current one by default. */
  from?: number;
  /** The most rows of an answer. A holder with more refuses. */
  maxResults: number;
  /** 1 by default. */
  minCredentials?: number;
  /** 1 by default. */
  maxCredentials?: number;
  /** The most bytes of an answer. 1 MiB by default. */
  maxBytes?: number;
  /** The one supported type by default. */
  allowedTypes?: string[];
  checks?: Checks;
  /** Verification only: this package cannot answer a request that has one. */
  inputCommitment?: string;
};

/** A created request, as JSON. Send `carrier` to the holder and keep the whole value. */
export type VerifierRequest = Issuers & { carrier: string; domain: string };

/** A term in the SPARQL 1.1 JSON results format. */
export interface Term {
  type: 'uri' | 'bnode' | 'literal';
  value: string;
  datatype?: string;
  'xml:lang'?: string;
}

export interface Answer {
  /** The result of ASK. For other queries: whether there is any result. */
  answer: boolean;
  /** The rows of a SELECT. */
  select?: { head: { vars: string[] }; results: { bindings: Record<string, Term>[] } };
  /** The triples of a CONSTRUCT, as JSON-LD. */
  graph?: { '@graph': Record<string, unknown>[] };
  /** Conditions on the holder's data that the proof shows. */
  conditions?: Condition[];
  /** The holder's value for the label. It is used up, also if `answer` is false. */
  pseudonym?: string;
}

/** What a request needs. `firstFailure` names the first limit that it exceeds. */
export interface Report {
  firstFailure: string | null;
  conditions: Condition[];
  encodedBytes: number;
  [detail: string]: unknown;
}

export interface ReplayEntry {
  challenge: Uint8Array;
  /** First and last second in which the challenge may be used. */
  from: number;
  until: number;
  pseudonym?: Uint8Array;
}

export interface ReplayStore {
  /**
   * One durable and atomic step: check that the current second is within `from` and `until`, then
   * record the challenge and the pseudonym only if neither is recorded. Any other result refuses.
   */
  accept(entry: ReplayEntry): Outcome | Promise<Outcome>;
}
export type Outcome = 'accepted' | 'replay' | 'window';

/**
 * A replay store in a SQLite file (Node) or an IndexedDB database (browser) of the given name.
 * Every process that verifies for one domain must use the same file. Challenges are forgotten after
 * their window, pseudonyms never.
 */
export function openReplayStore(
  name: string,
  options?: {
    /** The current UTC second. The system clock by default. */
    clock?: () => number;
  },
): Promise<ReplayStore & { close(): void }>;

/** A query that a holder's record has admitted. */
export interface RecordedQuery {
  /** Names the credentials by their claims. */
  credentials: string[];
  /** Names the query together with everything else in the request that can change its outcome. */
  id: string;
  query: string;
  /** The most queries that each of the credentials may have. */
  maxQueries: number;
}

export interface QueryRecord {
  /**
   * One durable and atomic step: if every credential has the query already or has room for it,
   * record it where it is new and return `true`. Any other result refuses.
   */
  admit(entry: RecordedQuery): boolean | Promise<boolean>;
}

/**
 * The holder's record of queries in a SQLite file (Node) or an IndexedDB database (browser) of the
 * given name. It holds the query texts, so keep it as private as the credentials.
 */
export function openQueryRecord(name: string): Promise<
  QueryRecord & {
    /** The queries about one credential, oldest first, with the UTC second of the first request. */
    queries(credential: Credential): Promise<{ query: string; second: number }[]>;
    close(): void;
  }
>;

export interface Verifier {
  /** What the request would need, without creating it. */
  explain(template: RequestTemplate): Promise<Report>;
  /**
   * Create a request with a fresh challenge. Keep the result in the session of the person who gets
   * it. An answer to it counts for that session only.
   */
  request(template: RequestTemplate): Promise<VerifierRequest>;
  /**
   * Check an answer to a kept request and use up its challenge. Throws unless the answer is
   * accepted. Never pass a request that the holder sent back.
   */
  verify(request: VerifierRequest, presentation: string | Uint8Array): Promise<Answer>;
  /** The value for `trustList` in a template. The holder needs the same one. */
  pinIssuers(url: string, issuers: Issuer[]): Promise<TrustList>;
  /** The value for `checks.status.accepted`. */
  statusDigest(list: StatusList): Promise<string>;
  /** Stop the worker. */
  close(): void;
}

/** A request whose form, issuers and limits were checked. */
export interface ReceivedRequest {
  query: string;
  domain: string;
  from: number;
  until: number;
  conditions: Condition[];
  pseudonym?: { label: string; uses: number };
  /** The complete request. */
  document: Record<string, unknown>;
}

export type PresentOptions = Issuers & {
  /** The origin that the request came from, as the transport authenticated it. */
  origin: string;
  /** Exactly the credentials to use, in dataset order. */
  credentials: Credential[];
  /** The least number of credentials that each accepted issuer's list must name. */
  minRegistry: number;
  /**
   * The UTC second in which the promise settles, whatever happens. Choose it before you look at the
   * wallet, with time to prove and to ask the person.
   */
  releaseAt: number;
  /** Ask the person. Only `true` before `releaseAt` sends the answer. */
  consent(shown: { request: ReceivedRequest; answer: Answer }): boolean | Promise<boolean>;
  /**
   * Needed by a holder with a `record`: the most different queries that each credential answers,
   * whoever asks. A query counts from before the proof, also if the person or the engine then
   * refuses. The same query again is free. Ask the person before you raise the number.
   */
  maxQueries?: number;
  /** 32-byte seeds of the holder's own keys. */
  holderSecrets?: Uint8Array[];
  statusLists?: StatusList[];
  /** Prove the conditions that the request names. Not allowed by default. */
  allowConditions?: boolean;
  /** Give a pseudonym, and which one: a number below its `uses`. Not allowed by default. */
  pseudonymUse?: number;
};

export interface Holder {
  /**
   * Check a request and show what it asks. `issuers` or `trustList` is the holder's own knowledge,
   * not the verifier's. Throws `Refused` at once, so do not let the verifier see this result.
   */
  read(carrier: string | Uint8Array, issuers: Issuers): Promise<ReceivedRequest>;
  /**
   * Prove the answer, ask the person and return the presentation for the verifier. The promise
   * settles in the second `releaseAt` for an answer and for every refusal, so its time shows
   * nothing. It rejects at once only for a `releaseAt` that is not in the future and for a
   * `TypeError` in the options.
   */
  present(carrier: string | Uint8Array, options: PresentOptions): Promise<string>;
  /** The public value of a seed that an issuer puts into a credential to bind it to the holder. */
  commitment(seed: Uint8Array): Promise<string>;
  /** Stop the worker. */
  close(): void;
}

export function openVerifier(options: {
  store: ReplayStore;
  /** Positive safe integer. Omit for unlimited concurrent calls on this verifier. */
  maxPending?: number;
}): Promise<Verifier>;
export function openHolder(options?: { record?: QueryRecord }): Promise<Holder>;

/**
 * Sign N-Triples documents of one issuer and list them in a new registry. `seed` is the issuer's
 * secret of 32 bytes. The same input gives the same credentials.
 */
export function issue(input: {
  /** The table format, such as `LICENCE3`. */
  schema: string;
  /** The IRI of the verification method. */
  method: string;
  seed: Uint8Array;
  documents: string[];
}): Promise<{ issuers: Issuer[]; credentials: Credential[] }>;

/**
 * Sign a summary of a status list for `checks.signedStatus`. `issuers` and `seed` are those of
 * `issue`. The list has one purpose and at least 131072 entries. `asOf` is the second for which it
 * holds, and `expires` the first second in which it no longer counts.
 */
export function signStatusList(
  input: StatusList & { issuers: Issuer[]; seed: Uint8Array; asOf: number; expires: number },
): Promise<string>;
