export {
  SparqStore,
  type ByteChunks,
  type FrameOptions,
  type RdfFormat,
  type SparqStoreOptions,
  type SerializeFormat,
  type SerializeOptions,
  type ValidationReport,
  type ValidationResult,
} from './store.js';
// [OPUS-4.8] sq-lii76 (#981) — the RDF/JS `DatasetCore` entry the ESM `<script type=module>`
// snippet imports by name (`import { Dataset } from "..."`), lazily instantiating the wasm.
// [OPUS-4.8] sq-iwhl8 (#1116) — `datasetFactory` is the RDF/JS `DatasetCoreFactory` +
// `DatasetFactory` (a synchronous `dataset(quads?)` builder; the engine must already be up).
export { Dataset, datasetFactory } from './dataset.js';
// [OPUS-4.8] sq-iwhl8 (#1116) — the RDF/JS Stream-spec surface: a quad `Stream` + a
// `Source`/`Sink`/`Store` adapter over a `SparqStore` (also reachable via `store.asSource()`).
export { SparqSource, QuadStream, type SparqSourceOptions } from './source.js';
export { Bindings } from './bindings.js';
export type { SparqResultStream } from './result-stream.js';
export { DataFactory, NamedNode, BlankNode, Literal, Variable, DefaultGraph, Quad } from './terms.js';
export {
  termFromSparqlJson,
  termToNT,
  quadsToNQuads,
  parseNTriples,
  detectQueryForm,
  SparqlJsonRowsParser,
  type SparqlJsonTerm,
  type SparqlJsonResults,
  type QueryForm,
} from './sparql.js';
export { init } from './wasm.js';
// #7031 — OWL 2 DL reasoning; its wasm bundle (wasm-dl/) loads lazily on the first call.
export {
  checkOwlDl,
  openOwlDlSession,
  type OwlDlSession,
  type OwlDlSessionResult,
  type OwlDlReuse,
  type OwlDlResult,
  type OwlDlJustification,
  type OwlDlJustifications,
  type OwlDlOptions,
  type OwlDlBudget,
  type OwlDlFormat,
  type OwlDlReason,
  type OwlDlProfile,
  type OwlDlViolation,
  type OwlDlViolationKind,
  type OwlDlUnchecked,
  type OwlDlUnknownKind,
  type OwlDlRefusalKind,
  type OwlDlTriple,
} from './owl-dl.js';
// #1974 — ODRL usage control; its wasm bundle (wasm-policy/) loads lazily on the first call.
export {
  openOdrlPolicy,
  type OdrlPolicy,
  type OdrlRequest,
  type OdrlDecision,
  type OdrlAudit,
  type OdrlRuleAudit,
  type OdrlConstraintState,
  type OdrlRule,
  type OdrlConflict,
  type OdrlConflicts,
  type OdrlFormat,
  type OdrlMembership,
  type OdrlValue,
} from './odrl-policy.js';
export { decompress, decompressToString, sniffCodec, type CompressionCodec } from './decompress.js';
export {
  SparqDictionaryClient,
  dictIdOf,
  verifyDictId,
  parseZstdDictId,
  SPARQ_DICTIONARY_HEADER,
  SPARQ_DICTIONARY_CURRENT_HEADER,
  type DictionaryDecoder,
  type DictionaryFetchResult,
  type SparqDictionaryClientOptions,
} from './dictionary.js';
