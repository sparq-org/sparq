// A driving licence to sign, and what both parties agree on. Shared with the browser test.
export const ORIGIN = 'https://shop.example';
export const STATUS_URL = 'https://list.example/licence';

const RDF = 'http://www.w3.org/1999/02/22-rdf-syntax-ns#';
const XSD = 'http://www.w3.org/2001/XMLSchema#';
const VC = 'https://www.w3.org/2018/credentials#';
const STATUS = 'https://www.w3.org/ns/credentials/status#';
const SEC = 'https://w3id.org/security#';

/** `owner` binds it to a holder's key, `statusIndex` names its place in the status list. */
export function licence(name, birthDate, { owner, statusIndex, amount } = {}) {
  const lines = [
    `<urn:vc:${name}> <${RDF}type> <${VC}VerifiableCredential>`,
    `<urn:vc:${name}> <${RDF}type> <https://licensing.example/vocab#DrivingLicence>`,
    `<urn:vc:${name}> <${VC}issuer> <urn:authority:1>`,
    `<urn:vc:${name}> <${VC}credentialSubject> <urn:driver:${name}>`,
    `<urn:driver:${name}> <https://schema.org/birthDate> "${birthDate}"^^<${XSD}date>`,
  ];
  if (amount !== undefined) {
    lines.push(`<urn:driver:${name}> <urn:payments:amount> "${amount}"^^<${XSD}integer>`);
  }
  if (statusIndex !== undefined) {
    lines.push(
      `<urn:vc:${name}> <${VC}credentialStatus> _:s`,
      `_:s <${RDF}type> <${STATUS}BitstringStatusListEntry>`,
      `_:s <${STATUS}statusListCredential> <${STATUS_URL}>`,
      `_:s <${STATUS}statusListIndex> "${statusIndex}"`,
      `_:s <${STATUS}statusPurpose> "revocation"`,
      `_:s <${STATUS}statusSize> "1"^^<${XSD}integer>`,
    );
  }
  if (owner) {
    lines.push(
      `<urn:driver:${name}> <${VC}confidenceMethod> _:m`,
      `_:m <${RDF}type> <${SEC}Multikey>`,
      `_:m <${SEC}publicKeyMultibase> "${owner}"^^<${SEC}multibase>`,
    );
  }
  return lines.map((line) => `${line} .\n`).join('');
}

const PREFIXES = `PREFIX schema: <https://schema.org/> PREFIX xsd: <${XSD}>\n`;
export const IS_ADULT = `${PREFIXES}ASK { ?driver schema:birthDate ?dob . FILTER(?dob <= "2008-12-30"^^xsd:date) }`;
export const BIRTH_DATE = `${PREFIXES}SELECT ?dob { ?driver schema:birthDate ?dob }`;

export const now = () => Math.floor(Date.now() / 1000);
export const seed = () => crypto.getRandomValues(new Uint8Array(32));
