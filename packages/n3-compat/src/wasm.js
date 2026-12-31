// The WebAssembly module behind the lexer, the parser and the store.
import * as glue from '../wasm/sparq_n3js_wasm_bg.js';
import { text, frequent } from '../wasm/binary.js';

let memory = null;

// The place of a character among those of the text, which leave out `"`, `<` and `\`
const place = code => code - 0x20 - (code > 0x22) - (code > 0x3C) - (code > 0x5C);

// Returns the bytes that `encode` in scripts/encode.mjs wrote as text: one character for each of
// the frequent ones, two for the others
function decode() {
  const values = frequent.match(/../g).map(digits => parseInt(digits, 16)), single = values.length;
  for (let byte = 0; byte < 256; byte++) {
    if (!values.includes(byte))
      values.push(byte);
  }
  const bytes = new Uint8Array(text.length);
  let length = 0;
  for (let i = 0; i < text.length; i++) {
    let value = place(text.charCodeAt(i));
    if (value >= single)
      value = single + (value - single) * 92 + place(text.charCodeAt(++i));
    bytes[length++] = values[value];
  }
  return bytes.subarray(0, length);
}

// Compiles the module at its first use, which is synchronous like the API of N3.js
function load() {
  const bytes = decode();
  const { exports } = new WebAssembly.Instance(new WebAssembly.Module(bytes), {
    './sparq_n3js_wasm_bg.js': glue,
  });
  glue.__wbg_set_wasm(exports);
  exports.__wbindgen_start();
  memory = exports.memory;
}

// Readers that are free for the next document, since a new one has to grow its memory again
const readers = [];

export function borrowReader() {
  if (memory === null)
    load();
  return readers.pop() || new glue.Reader();
}

export function returnReader(reader) {
  try {
    reader.line();
  }
  catch {
    // A reader that ran out of memory stays locked
    return;
  }
  if (readers.length < 4)
    readers.push(reader);
  else
    reader.free();
}

// The lists of results in the order of `places`
export const QUADS = 0, EVENTS = 1, EVENT_TEXT = 2, TERM_TEXT = 3, KINDS = 4, ENDS = 5, TRIPLES = 6,
    TOKENS = 7, TOKEN_TEXT = 8;

const decoder = new TextDecoder('utf-8', { ignoreBOM: true }), encoder = new TextEncoder();

// A view of the results of the reader, which is valid until the next call of the module
export class Results {
  constructor(reader) {
    this.places = new Uint32Array(memory.buffer, reader.places(), 18);
  }

  length(list) {
    return this.places[2 * list + 1];
  }

  numbers(list) {
    return new Uint32Array(memory.buffer, this.places[2 * list], this.places[2 * list + 1]);
  }

  bytes(list, start = 0) {
    return new Uint8Array(memory.buffer, this.places[2 * list] + start, this.places[2 * list + 1] - start);
  }

  text(list, start = 0) {
    return decoder.decode(this.bytes(list, start));
  }
}

// How much of a string goes to the module at once
const CHUNK = 1 << 16;

// Writes strings and bytes into a reader
export class Input {
  constructor(reader) {
    this.reader = reader;
    // The first half of a character of which the second half comes with the next chunk
    this.half = '';
  }

  // Writes the text from the position on, up to a good place to stop, and returns that place
  write(text, start, finished) {
    let end = text.length;
    if (end - start > 2 * CHUNK) {
      // Unfinished tokens are read again, so stop after a line if possible
      end = text.lastIndexOf('\n', start + CHUNK) + 1;
      if (end <= start)
        end = start + CHUNK;
      finished = false;
    }
    let piece = start === 0 && end === text.length ? text : text.slice(start, end);
    if (this.half !== '')
      piece = this.half + piece, this.half = '';
    const last = piece.charCodeAt(piece.length - 1);
    if (!finished && last >= 0xD800 && last <= 0xDBFF)
      this.half = piece[piece.length - 1], piece = piece.slice(0, -1);
    // A UTF-16 code unit takes at most three bytes
    let { read, written } = this.encode(piece, piece.length + (piece.length >> 3) + 64);
    while (read < piece.length) {
      this.reader.feed(written, false);
      piece = piece.slice(read);
      ({ read, written } = this.encode(piece, piece.length * 3));
    }
    this.reader.feed(written, finished);
    return end;
  }

  encode(text, length) {
    // Making room can move the memory
    const room = this.reader.room(length);
    return encoder.encodeInto(text, new Uint8Array(memory.buffer, room, length));
  }
}

let types = null;

// The types of tokens by their numbers in the module
export function tokenTypes() {
  return types || (types = glue.token_types().split(' '));
}
