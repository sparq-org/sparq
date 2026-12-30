// Multibase `u`: base64url without padding.
export const encode = (value) =>
  'u' +
  btoa(Array.from(value, (byte) => String.fromCharCode(byte)).join(''))
    .replaceAll('+', '-')
    .replaceAll('/', '_')
    .replaceAll('=', '');

export const decode = (value) =>
  Uint8Array.from(atob(value.slice(1).replaceAll('-', '+').replaceAll('_', '/')), (c) =>
    c.charCodeAt(0),
  );

/** Requests and presentations are JSON texts. Bytes from the network are taken as they are. */
export const bytes = (value) => (typeof value === 'string' ? new TextEncoder().encode(value) : value);
