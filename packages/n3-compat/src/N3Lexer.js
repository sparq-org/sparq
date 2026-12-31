// **N3Lexer** tokenizes N3 documents.
import { borrowReader, returnReader, tokenTypes, Input, Results, TOKENS, TOKEN_TEXT } from './wasm';

// Words with a fixed meaning in the grammar, which cannot name an additional directive
const reservedWords = /^(?:prefix|base|version|graph|forsome|forall|iri|a|true|false|has|is|of|id)$/i;

const WAIT = 0, MORE = 1, FAIL = 3;
// How many tokens the module finds before they become objects
const BATCH = 1024;

// How many numbers a token has in the module
export const ROW = 10;

// ### `checkDirectives` checks the names of additional directives
export function checkDirectives(directives) {
  for (const name of directives || []) {
    if (!/^[a-z]+$/i.test(name) || reservedWords.test(name))
      throw new Error(`Invalid directive name: "${name}"`);
  }
  return directives ? [...directives] : [];
}

// ### `readTokens` makes objects of the tokens that the reader has found
export function readTokens(reader) {
  const results = new Results(reader), rows = results.numbers(TOKENS), text = results.text(TOKEN_TEXT),
      types = tokenTypes(), tokens = [];
  let from = 0;
  for (let i = 0; i < rows.length; i += ROW) {
    const value = text.slice(from, rows[i + 6]), prefix = text.slice(rows[i + 6], rows[i + 7]),
        token = {
          type: types[rows[i]] || value, value, prefix,
          line: rows[i + 1], start: rows[i + 2], end: rows[i + 3],
        };
    // The type of @-words and directives is their name
    if (types[rows[i]] === '')
      token.value = '';
    if (rows[i + 4] !== 0)
      token.endLine = rows[i + 4];
    if (rows[i + 4] !== 0 || rows[i + 5] !== 0)
      token.tripleQuoted = rows[i + 5] !== 0;
    tokens.push(token);
    from = rows[i + 7];
  }
  return { tokens, rest: text.slice(from) };
}

// ### `syntaxError` creates the error for text in which no token starts
export function syntaxError(issue, line, previousToken) {
  const error = new Error(`Unexpected "${issue}" on line ${line}.`);
  error.context = { token: undefined, line, previousToken };
  return error;
}

// ### `listen` passes the chunks of a stream to the callbacks
export function listen(input, onChunk, onEnd, onError) {
  let decoder, empty = true;
  if (typeof input.setEncoding === 'function')
    input.setEncoding('utf8');
  input.on('data', data => {
    // Decode bytes, keeping an incomplete trailing character for the next chunk
    if (typeof data !== 'string') {
      decoder = decoder || new TextDecoder('utf-8', { ignoreBOM: true });
      data = decoder.decode(data, { stream: true });
    }
    if (data.length !== 0)
      empty = false, onChunk(data);
  });
  input.on('end', () => {
    // Decode any incomplete character left at the end
    const rest = decoder ? decoder.decode() : '';
    // A stream without data has no tokens, not even that of its end
    if (!empty || rest !== '')
      onEnd(rest);
  });
  input.on('error', onError);
}

// ## Constructor
export default class N3Lexer {
  constructor(options) {
    options = options || {};
    const lineMode = !!options.lineMode;
    this._directives = checkDirectives(options.directives);
    this._flags = lineMode ? 1 : (options.n3 !== false ? 2 : 0) | (options.isImpliedBy ? 4 : 0);
    // Don't output comment tokens by default
    this.comments = !!options.comments;
    this.previousToken = undefined;
    this._tokenization = null;
  }

  // ## Private methods

  // ### `_start` returns a function that emits the tokens of the next chunk through the callback.
  // The function returns whether it can take more chunks.
  _start(callback) {
    const tokenization = this._tokenization = {};
    this.previousToken = undefined;
    const reader = borrowReader(), input = new Input(reader);
    reader.start(this._flags | (this.comments ? 8 : 0), 0, '', '', '', this._directives.join(' '));
    let open = true;

    const emit = (chunk, position, finished) => {
      do {
        position = input.write(chunk, position, finished);
        let status;
        do {
          status = reader.lex(BATCH);
          const { tokens, rest } = readTokens(reader);
          for (const token of tokens) {
            callback(null, token);
            // The callback can have started another tokenization, which now owns this lexer
            if (this._tokenization !== tokenization)
              return false;
            if (token.type !== 'comment' && token.type !== 'eof')
              this.previousToken = token;
          }
          if (status === FAIL)
            callback(syntaxError(rest, reader.line(), this.previousToken));
        } while (status === MORE);
        if (status !== WAIT)
          return false;
      } while (position < chunk.length);
      return true;
    };
    return (chunk, finished) => {
      if (!open || this._tokenization !== tokenization)
        return false;
      // An error of the callback ends the tokenization too
      open = false;
      try {
        return open = emit(chunk, 0, finished);
      }
      finally {
        if (!open)
          returnReader(reader);
      }
    };
  }

  // ### `_tokenizeString` synchronously emits the tokens of a complete string through the callback
  _tokenizeString(input, callback) {
    this._start(callback)(input, true);
  }

  // ## Public methods

  // ### `tokenize` starts the transformation of an N3 document into an array of tokens.
  // The input can be a string or a stream.
  // Token ranges use one-based lines and zero-based, end-exclusive UTF-16 columns.
  // Separator whitespace counts towards the next token's start, outside either range.
  // Multiline tokens also have endLine; their end column is relative to that line.
  tokenize(input, callback) {
    if (typeof input === 'string') {
      // If a callback was passed, asynchronously call it
      if (typeof callback === 'function') {
        const read = this._start(callback);
        queueMicrotask(() => { read(input, true); });
        return;
      }
      // If no callback was passed, tokenize synchronously and return
      const tokens = [];
      let error;
      this._start((e, t) => { e ? (error = e) : tokens.push(t); })(input, true);
      if (error) throw error;
      return tokens;
    }
    // Otherwise, the input must be a stream
    const read = this._start(callback), tokenization = this._tokenization;
    listen(input, chunk => { read(chunk, false); }, rest => { read(rest, true); }, error => {
      if (this._tokenization === tokenization)
        callback(error);
    });
  }
}
