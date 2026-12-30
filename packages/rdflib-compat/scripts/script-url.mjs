// Where the classic script came from, which is only known while it runs for the first time.
export const scriptUrl = globalThis.document?.currentScript?.src || globalThis.location?.href
