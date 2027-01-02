/** Research grade and not externally audited. */
export interface ProductionIssuer { secretKeyHex: string; publicKey: string }
export interface TestIssuer { seedHex: string; publicKey: string }
/** Exactly the type, cryptosuite, purpose, method and optional creation time of one blank node. */
export interface ProofConfiguration { proofConfigNQuads: string }
export interface Credential {
  graphNQuads: string; proofConfigNQuads: string; saltHex: string; rootHex: string;
  count: number; issuer: string; signatureHex: string;
}
export interface Bounds { credentials: number; quadsPerCredential: number; rowsPerTable: number }
export interface TrustMember { issuer: string; verificationMethod: string; publicKey: string }
export type SignatureMode = 'hidden' | 'revealed';
export interface Policy {
  bounds: Bounds; trustedIssuers: string[]; trustMembers: TrustMember[]; audience: string;
  /** Defaults to hidden. Revealed mode discloses linkable issuer signature evidence. */
  signatureMode?: SignatureMode;
  /** Unix seconds. Defaults to request creation and one hour after creation. */
  notBefore?: number; notAfter?: number; credentialQuadBounds?: number[];
  inputCommitment?: string; maxPresentationBytes?: number; maxResultSize?: number;
  /** Holder binding: omit `issuers` to bind every credential; a present list is nonempty. */
  holderBinding?: { issuers?: string[] };
  /** Snapshot digests from `statusSnapshot`; every credential status entry must open in one. */
  acceptedSnapshots?: { digests: string[]; allowMissing?: boolean };
  /** Unix epoch milliseconds: credentials must be valid at this instant. */
  validityTime?: number;
  /** Unix epoch milliseconds: credential proofs must be created at or after this instant. */
  earliestCreated?: number;
  /** Row limits, one per plan node in plan order, committed in the plan hash. */
  tableRowBounds?: number[];
  /**
   * Lexical opening limits, default `solid`; holder keys need `long-objects`.
   * The two indexed profiles select the indexed credential suite and refuse
   * `holderBinding`; `indexed-presence` refuses any plan it cannot open.
   */
  openingProfile?: 'solid' | 'long-objects' | 'extended' | 'wide' | 'indexed' | 'indexed-presence';
  /** Required with indexed openings, per credential and scan; 1 to 64. */
  openedRun?: number;
}
export interface HolderKey { secretKeyHex: string; publicKey: string; multikey: string }
/** One published status list: one character per entry, "0" valid and "1" set. */
export interface StatusList { list: string; purpose: string; bits: string }
export interface Request {
  query: string; policy: Policy; nonce: string; planHash: string;
  verificationKey: string; digest: string; requestRdf: string;
}
export type QueryResult = { boolean: boolean } | { variables: string[]; rows: (string | null)[][] };
export interface RevealedSignature {
  /** Securing mechanism IRI of the credential. */
  securingMechanism: string;
  cryptosuite: string;
  /** Selects the `trustMembers` entry that supplies the issuer. */
  verificationMethod: string;
  /** Present only under an open issuer policy. */
  issuer?: string;
  /** Signed credential digest as a 32-byte big-endian field word in hex. */
  message: string;
  /** The signer's compressed public key in hex. */
  publicKey: string;
  /** The issuer Schnorr signature in hex. */
  signatureHex: string;
}
export interface Presentation {
  requestDigest: string; inputCommitment: string; signatureMode: 0 | 1;
  /** Ordered by credential slot. Omitted in hidden mode and when there are no credentials. */
  revealedSignatures?: RevealedSignature[];
  result: QueryResult; proof: string;
}
export interface VerificationReport {
  rule: { query: string; planHash: string };
  /** The whole trusted public-key set relied on for membership authorization, not the
   *  keys that signed the presented credentials (unlike `@sparq-org/zk-result`, whose
   *  `issuers` lists the slots the proof used). */
  issuers: string[];
  /** Issuers whose credentials had to be bound to the presenting holder. */
  subject: string[];
  fresh: string;
  /** Complete relative to the presented signed roots only (closed world). */
  complete: true;
  issuerRoot: string; trustMembers: TrustMember[];
  /** Present only when enforced. */
  status?: { acceptedSnapshots: string[]; allowMissing: boolean };
  validityTime?: number; earliestCreated?: number; tableRowBounds?: number[];
}
export type Verification =
  | { verified: true; released: QueryResult; report: VerificationReport }
  | { verified: false; released: []; reason: string; report?: never };
/** Consume a nonce synchronously and atomically. Throw on storage failure. */
export interface ChallengeStore { consume(nonce: string): 'fresh' | 'alreadyConsumed' }
/** Defaults to native. Only catalogue entries marked `wasmProving` accept wasm. */
export type Backend = 'native' | 'wasm' | { type: 'native'; nargoPath?: string; bbPath?: string; presentationSaltHex?: string } | { type: 'wasm'; presentationSaltHex?: string };
export function issuerKeygen(): ProductionIssuer;
export function testIssuerKeygen(seedHex: string): TestIssuer;
export function holderKeygen(): HolderKey;
export function testHolderKeygen(seedHex: string): HolderKey;
export function statusSnapshot(list: StatusList): { digest: string; root: string; depth: number; bitLength: number };
export function issue(input: { issuer: ProductionIssuer | TestIssuer; graphNQuads: string; status: ProofConfiguration }): Credential;
export function testIssue(input: { issuer: TestIssuer; graphNQuads: string; status: ProofConfiguration; seedHex: string }): Credential;
/** Build a catalogued request with a 32-byte hex nonce. Keep this copy for verification. */
export function request(input: { query: string; policy: Policy; nonce: string }): Request;
export function prove(input: {
  request: Request;
  credentials: Credential[];
  holder?: { secretKeyHex: string };
  statusLists?: StatusList[];
  backend?: Backend;
  /**
   * Receives holder-local interpreter capacity details. Async callbacks may finish
   * after `prove` rejects. Callback exceptions and promise rejections are discarded.
   */
  onCapacityDiagnostic?: (reason: string) => void;
}): Promise<{ presentation: Presentation; result: QueryResult }>;
/** Resolves with the released result and report on success, or an empty array and reason on refusal. */
export function verify(input: { request: Request; presentation: Presentation; seenNonces: ChallengeStore | Set<string> }): Promise<Verification>;
