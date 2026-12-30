// Research grade and not externally audited. Synthetic credential fixtures only.
import { testIssue } from '../index.js';
export { trustMembers } from './catalogue-example.mjs';
export const canonicalGraph = graph => '<urn:vc> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .\n<urn:vc> <https://www.w3.org/2018/credentials#credentialSubject> <urn:subject> .\n<urn:vc> <https://www.w3.org/2018/credentials#issuer> <urn:issuer> .\n' + graph;
/** The complete proof configuration that the suite signs. */
export const proofConfiguration = (method, created, suite = 'schnorr-poseidon2-merkle-2026') => ({ proofConfigNQuads:
`_:proof <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://w3id.org/security#DataIntegrityProof> .
_:proof <https://w3id.org/security#cryptosuite> "${suite}"^^<https://w3id.org/security#cryptosuiteString> .
_:proof <https://w3id.org/security#proofPurpose> <https://w3id.org/security#assertionMethod> .
_:proof <https://w3id.org/security#verificationMethod> <${method}> .
${created ? `_:proof <http://purl.org/dc/terms/created> "${created}"^^<http://www.w3.org/2001/XMLSchema#dateTime> .\n` : ''}` });
export const issueFixture = (issuer, graphNQuads, seedHex) => testIssue({ issuer, graphNQuads, seedHex, status: proofConfiguration('urn:method') });
