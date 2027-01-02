// [GPT-5.6] sq-6xasp.9: byte-faithful Node HTTP adaptation for the wasm request boundary.
import { Buffer } from 'node:buffer';

export const MAX_BODY_BYTES = 2 * 1024 * 1024;

export class RequestBodyTooLargeError extends Error {
  constructor() {
    super(`request body exceeds ${MAX_BODY_BYTES} bytes`);
    this.name = 'RequestBodyTooLargeError';
  }
}

/** Clone Node's raw name/value sequence without coalescing repeated fields. */
export function flattenRequestHeaders(rawHeaders) {
  if (!Array.isArray(rawHeaders) || rawHeaders.length % 2 !== 0) {
    throw new TypeError('rawHeaders must contain name/value pairs');
  }
  return rawHeaders.map((value) => String(value));
}

/**
 * Buffer a request up to the same explicit ceiling enforced by the wasm router.
 *
 * Past the ceiling the rest of the body is still read, and thrown away: a socket closed while
 * the client is sending resets the connection, and the client never sees the 413.
 */
export function readRequestBody(request) {
  return new Promise((resolve, reject) => {
    let chunks = [];
    let length = 0;
    request.on('data', (chunk) => {
      if (chunks === undefined) return;
      const bytes = Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk);
      length += bytes.length;
      if (length > MAX_BODY_BYTES) {
        chunks = undefined;
        reject(new RequestBodyTooLargeError());
        return;
      }
      chunks.push(bytes);
    });
    request.on('end', () => {
      if (chunks !== undefined) resolve(new Uint8Array(Buffer.concat(chunks, length)));
    });
    request.on('error', reject);
    request.on('close', () => reject(new Error('the client closed the connection')));
  });
}

/**
 * Build an answer that the host makes without the pod.
 *
 * The pod lets every origin read its answers. Without the same CORS fields here, a page would
 * see a network error instead of the status.
 */
export function hostResponse(status, text, rawHeaders = []) {
  const headers = ['content-type', 'text/plain; charset=utf-8'];
  for (let index = 0; index < rawHeaders.length; index += 2) {
    if (String(rawHeaders[index]).toLowerCase() === 'origin') {
      headers.push(
        'access-control-allow-origin', String(rawHeaders[index + 1]),
        'access-control-allow-credentials', 'true',
        'vary', 'Origin',
      );
      break;
    }
  }
  return { status, headers, body: Buffer.from(text) };
}

/** The answer to a body above {@link MAX_BODY_BYTES}. */
export function bodyTooLargeResponse(rawHeaders) {
  return hostResponse(413, 'request body too large\n', rawHeaders);
}

/** Statuses that never have a body. Their `content-length: 0` would describe one. */
function hasNoBody(status) {
  return status < 200 || status === 204 || status === 304;
}

/** Copy a wasm response before freeing it, preserving repeated response fields. */
export function copyWasmResponse(response) {
  try {
    let headers = Array.from(response.headers, String);
    if (headers.length % 2 !== 0) {
      throw new TypeError('wasm response headers must contain name/value pairs');
    }
    const status = Number(response.status);
    if (hasNoBody(status)) {
      headers = headers.filter((_, index) => headers[index - (index % 2)].toLowerCase() !== 'content-length');
    }
    return {
      status,
      headers,
      body: Buffer.from(response.body),
    };
  } finally {
    response.free?.();
  }
}

/** Reconstruct a Node response without collapsing duplicate header names. */
export function writeNodeResponse(response, result) {
  if (!Number.isInteger(result.status) || result.status < 100 || result.status > 999) {
    throw new TypeError(`invalid response status ${result.status}`);
  }
  if (result.headers.length % 2 !== 0) {
    throw new TypeError('response headers must contain name/value pairs');
  }
  response.statusCode = result.status;
  for (let index = 0; index < result.headers.length; index += 2) {
    response.appendHeader(result.headers[index], result.headers[index + 1]);
  }
  response.end(result.body);
}
