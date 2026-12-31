// What browsers have themselves, in the place of @xmldom/xmldom and cross-fetch.
export const { DOMParser, Headers, XMLSerializer } = globalThis
export default (...args) => globalThis.fetch(...args)
