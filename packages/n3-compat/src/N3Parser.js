// **N3Parser** parses N3 documents.
import N3Lexer, { checkDirectives, listen, readTokens, syntaxError, ROW } from './N3Lexer';
import N3DataFactory, { Literal } from './N3DataFactory';
import {
  borrowReader, returnReader, tokenTypes, Input, Results,
  QUADS, EVENTS, EVENT_TEXT, TERM_TEXT, KINDS, ENDS, TRIPLES, TOKENS,
} from './wasm';

let blankNodePrefix = 0;

// Flags of the module
const LINE_MODE = 1, N3 = 2, IS_IMPLIED_BY = 4, COMMENTS = 8, NAMED_GRAPHS = 16, IN_QUADS = 32,
    IMPLICIT_EMPTY_PREFIX = 64, EMPTY_FORMULA_AS_TRUE = 128, EXPLICIT_QUANTIFIERS = 256,
    FORMULA_SCOPED_BLANK_NODES = 512, ANY_VERSION = 1024, KEEP_CASE = 2048;
// Kinds of terms
const DEFAULT_GRAPH = 0, IRI = 1, BLANK = 2, LITERAL = 3, VARIABLE = 4, TRIPLE = 5, FRESH = 6,
    FRESH_VARIABLE = 7, SCOPED = 8, START = 9, JOINED = 10;
// Events
const PREFIX = 1, VERSION = 2, DIRECTIVE = 3, COMMENT = 4, END = 5, ERROR = 6, UNEXPECTED = 7,
    LAST_PREFIX = 8, LAST_IRI = 9;
const WAIT = 0, MORE = 1;
// How many quads the module reads before they become objects
const BATCH = 4096;
// With more terms than this, the table of terms starts again
const MAX_TERMS = 1 << 13;

// ## Constructor
export default class N3Parser {
  constructor(options) {
    options = options || {};
    this._base = options.baseIRI || '';
    if (options.factory)
      this._factory = options.factory;

    // Set supported features depending on the format
    const format = (typeof options.format === 'string') ?
                 options.format.match(/(?:^|\W)(\w*)$/)[1].toLowerCase() : '',
        isTurtle = /turtle/.test(format), isTriG = /trig/.test(format),
        isNTriples = /triple/.test(format), isNQuads = /quad/.test(format), isN3 = /n3/.test(format),
        isLineMode = isNTriples || isNQuads;
    this._flags =
      (isLineMode ? LINE_MODE : 0) |
      (isN3 ? N3 : 0) |
      (options.isImpliedBy ? IS_IMPLIED_BY : 0) |
      (isTurtle || isN3 ? 0 : NAMED_GRAPHS) |
      (isTurtle || isTriG || isNTriples || isN3 ? 0 : IN_QUADS) |
      (options.implicitEmptyPrefix ? IMPLICIT_EMPTY_PREFIX : 0) |
      (options.emptyFormulaAsTrue ? EMPTY_FORMULA_AS_TRUE : 0) |
      (options.explicitQuantifiers ? EXPLICIT_QUANTIFIERS : 0) |
      (options.formulaScopedBlankNodes ? FORMULA_SCOPED_BLANK_NODES : 0) |
      (options.parseUnsupportedVersions ? ANY_VERSION : 0);
    this._blankNodePrefix = typeof options.blankNodePrefix !== 'string' ? '' :
                              options.blankNodePrefix.replace(/^(?!_:)/, '_:');
    this._directives = checkDirectives(options.directives);
    this._version = options.version;
    // Maximum nesting depth of triple terms (default 1024; Infinity disables the limit)
    const depth = options.maxTripleTermDepth;
    this._maxTripleTermDepth =
      depth === Infinity || Number.isInteger(depth) && depth >= 0 ? Math.min(depth, 0xFFFFFFFF) : 1024;
    this._lexer = options.lexer || new N3Lexer({
      lineMode: isLineMode, n3: isN3, isImpliedBy: options.isImpliedBy, directives: options.directives,
    });
  }

  // ## Static class methods

  // ### `_resetBlankNodePrefix` restarts blank node prefix identification
  static _resetBlankNodePrefix() {
    blankNodePrefix = 0;
  }

  // ## Public methods

  // ### `parse` parses the N3 input and emits each parsed quad through the onQuad callback.
  parse(input, quadCallback, prefixCallback, versionCallback) {
    // The second parameter also accepts an object of named callbacks.
    let callbacks;
    if (quadCallback && (quadCallback.onQuad || quadCallback.onPrefix || quadCallback.onComment || quadCallback.onVersion ||
                         quadCallback.onDirective || quadCallback.onToken || quadCallback.onTokenEnd)) {
      const { onQuad, onPrefix, onComment, onVersion, onDirective, onToken, onTokenEnd } = quadCallback;
      callbacks = { onQuad, onPrefix, onComment, onVersion, onDirective, onToken, onTokenEnd };
    }
    else
      callbacks = { onQuad: quadCallback, onPrefix: prefixCallback, onVersion: versionCallback };
    const { onQuad } = callbacks, quads = [];
    let error;
    if (!onQuad)
      callbacks.onQuad = (e, quad) => { e ? (error = e) : quad && quads.push(quad); };

    // The module reads the tokens by itself, unless another lexer finds them
    const lexer = this._lexer;
    if (lexer.tokenize !== N3Lexer.prototype.tokenize || typeof lexer._tokenizeString !== 'function')
      this._parseTokens(input, callbacks, onQuad);
    else if (onQuad)
      this._parseChunks(input, callbacks);
    else {
      const { onPrefix, onVersion, onDirective, onComment, onToken, onTokenEnd } = callbacks;
      // Without quad callback, the other callbacks are only for documents without lexical errors
      if (onPrefix || onVersion || onDirective || onComment || onToken || onTokenEnd)
        lexer.tokenize(input);
      const document = new Document(this, callbacks);
      document.read(input, true);
      // The parser keeps the base IRI that a document declares, unless it had a lexical error
      if (document.unexpected)
        this._base = document.base;
    }
    if (!onQuad) {
      if (error) throw error;
      return quads;
    }
  }

  // ## Private methods

  // ### `_parseChunks` parses the input when it arrives
  _parseChunks(input, callbacks) {
    const document = this._document = new Document(this, callbacks);
    if (typeof input === 'string') {
      queueMicrotask(() => {
        if (this._document === document)
          document.read(input, true);
      });
    }
    else {
      const read = (chunk, finished) => {
        if (this._document === document)
          document.read(chunk, finished);
      };
      listen(input, chunk => { read(chunk, false); }, rest => { read(rest, true); }, error => {
        if (this._document === document)
          document.fail(error);
      });
    }
  }

  // ### `_parseTokens` parses the tokens that the lexer emits
  _parseTokens(input, callbacks, asynchronous) {
    const lexer = this._lexer, { onComment, onToken, onTokenEnd } = callbacks,
        document = new Document(this, callbacks);
    if (onComment)
      lexer.comments = true;
    const read = token => {
      try {
        if (onToken) onToken(token);
        if (token.type !== 'comment')
          document.readToken(token);
        else if (onComment)
          onComment(token.value);
      }
      catch (error) {
        // An exception of a callback ends the document
        document.close();
        throw error;
      }
      finally {
        if (onTokenEnd) onTokenEnd(token);
      }
      return document.open;
    };
    if (!asynchronous) {
      lexer.tokenize(input).every(read);
      document.close();
    }
    else {
      lexer.tokenize(input, (error, token) => {
        if (error)
          document.fail(error);
        else if (document.open)
          read(token);
      });
    }
  }
}
N3Parser.SUPPORTED_VERSIONS = [
  '1.2',
  '1.2-basic',
  '1.1',
];
N3Parser.prototype._factory = N3DataFactory;

// ## A document that is being parsed
class Document {
  constructor(parser, callbacks) {
    this.parser = parser;
    this.factory = parser._factory;
    this.callbacks = callbacks;
    this.open = true;
    this.unexpected = false;
    this.reader = borrowReader();
    this.input = new Input(this.reader);
    this.flags = parser._flags | (callbacks.onComment || parser._lexer.comments ? COMMENTS : 0) |
      (this.factory === N3DataFactory ? 0 : KEEP_CASE);
    this.base = parser._base;
    this.reader.start(
      this.flags, parser._maxTripleTermDepth, this.base,
      parser._blankNodePrefix ? parser._blankNodePrefix.substr(2) : `b${blankNodePrefix++}_`,
      parser._version || '', parser._directives.join(' '),
    );
    // The terms by their numbers in the module, and how much of their text was read
    this.terms = [this.factory.defaultGraph()];
    this.bytes = this.units = this.triples = 0;
    // The names of formulas, and the starts of long IRIs
    this.names = Object.create(null);
    this.prefixes = Object.create(null);
    this.observed = !!(callbacks.onToken || callbacks.onTokenEnd);
  }

  // ### `read` parses the next chunk of text
  read(chunk, finished) {
    if (!this.open)
      return;
    let position = 0;
    try {
      do {
        position = this.input.write(chunk, position, finished);
        let status;
        do {
          status = this.reader.run(BATCH, this.observed);
          this.results(this.observed);
        } while (this.open && status === MORE);
        if (status !== WAIT)
          this.close();
      } while (this.open && position < chunk.length);
    }
    catch (error) {
      // An exception of a callback ends the document
      this.close();
      throw error;
    }
  }

  // ### `readToken` parses a token of a lexer
  readToken(token) {
    this.token = token;
    const type = tokenTypes().indexOf(token.type), name = type <= 0 || token.type === '';
    let kind = type;
    if (name)
      kind = tokenTypes().indexOf('', token.type[0] === '@' ? 1 : tokenTypes().indexOf('', 1) + 1);
    const open = this.reader.read(kind, name ? token.type : token.value || '', token.prefix || '', !!token.tripleQuoted);
    this.results(false);
    if (!open)
      this.close();
  }

  // ### `close` ends the document
  close() {
    if (this.open) {
      this.open = false;
      this.parser._base = this.reader.base();
      returnReader(this.reader);
      this.reader = this.terms = null;
    }
  }

  // ### `fail` ends the document with an error
  fail(error) {
    if (this.open) {
      this.close();
      this.callbacks.onQuad(error);
    }
  }

  // ### `results` passes what the module has read to the callbacks
  results(observed) {
    const results = new Results(this.reader);
    this.readTerms(results);
    // Copy the rest, because a callback can use the module again
    this.quads = results.numbers(QUADS).slice();
    this.events = null;
    if (results.length(EVENTS) !== 0)
      this.events = results.numbers(EVENTS).slice(), this.text = results.bytes(EVENT_TEXT).slice();
    const rows = observed ? results.numbers(TOKENS).slice() : null,
        tokens = observed ? readTokens(this.reader).tokens : null;
    this.reader.take();

    this.nextQuad = this.nextEvent = 0;
    if (observed) {
      const { onToken, onTokenEnd } = this.callbacks;
      for (let i = 0; i < tokens.length; i++) {
        try {
          if (onToken) onToken(tokens[i]);
          this.emit(rows[i * ROW + 8], rows[i * ROW + 9]);
        }
        finally {
          if (onTokenEnd) onTokenEnd(tokens[i]);
        }
      }
    }
    this.emit(this.quads.length, this.events === null ? 0 : this.events.length);

    if (this.open && this.terms.length > MAX_TERMS)
      this.recycle();
  }

  // ### `emit` passes the quads and events up to the given places to the callbacks
  emit(quadsEnd, eventsEnd) {
    const { quads, events, terms, factory, callbacks: { onQuad } } = this;
    let i = this.nextQuad;
    while (true) {
      const next = this.nextEvent < eventsEnd ? events[this.nextEvent] * 4 : quadsEnd;
      for (; i < next; i += 4)
        onQuad(null, factory.quad(terms[quads[i]], terms[quads[i + 1]], terms[quads[i + 2]], terms[quads[i + 3]]));
      this.nextQuad = i;
      if (this.nextEvent >= eventsEnd)
        return;
      const event = this.nextEvent;
      this.nextEvent += 5;
      this.event(event);
    }
  }

  // ### `readTerms` creates objects for the terms that are new
  readTerms(results) {
    const { terms, factory } = this, kinds = results.bytes(KINDS), ends = results.numbers(ENDS);
    if (terms.length === kinds.length)
      return;
    const text = results.text(TERM_TEXT, this.bytes), offset = this.units, own = factory === N3DataFactory;
    let triples = null, start = offset;
    for (let i = terms.length; i < kinds.length; i++) {
      const end = ends[i], value = text.slice(start - offset, end - offset);
      start = end;
      switch (kinds[i]) {
      case IRI:
        terms.push(factory.namedNode(value));
        break;
      case BLANK:
        terms.push(factory.blankNode(value));
        break;
      case LITERAL:
        terms.push(own ? new Literal(value) : createLiteral(factory, value));
        break;
      case VARIABLE:
        terms.push(factory.variable(value));
        break;
      case FRESH: {
        const node = factory.blankNode();
        this.names[value] = node.value;
        terms.push(node);
        break;
      }
      case FRESH_VARIABLE:
        terms.push(factory.variable(factory.blankNode().value));
        break;
      case SCOPED: {
        const dot = value.indexOf('.');
        terms.push(factory.blankNode(this.names[value.slice(0, dot)] + value.slice(dot)));
        break;
      }
      case START: {
        const dot = value.indexOf('.');
        this.names[value.slice(0, dot)] = value.slice(dot + 1);
        terms.push(null);
        break;
      }
      case JOINED: {
        const dot = value.indexOf('.');
        terms.push(factory.namedNode(this.names[value.slice(0, dot)] + value.slice(dot + 1)));
        break;
      }
      case TRIPLE: {
        triples = triples || results.numbers(TRIPLES);
        const at = this.triples;
        this.triples += 5;
        terms.push(factory.quad(terms[triples[at]], terms[triples[at + 1]], terms[triples[at + 2]], terms[triples[at + 3]]));
        break;
      }
      }
    }
    this.bytes = results.length(TERM_TEXT);
    this.units = start;
  }

  // ### `recycle` starts a new table with only the terms that the module still needs
  recycle() {
    const { terms } = this;
    this.terms = Array.from(this.reader.recycle(), id => terms[id]);
    const results = new Results(this.reader);
    this.bytes = results.length(TERM_TEXT);
    this.units = results.numbers(ENDS)[this.terms.length - 1];
    this.triples = results.length(TRIPLES);
  }

  // ### `event` passes an event to its callback
  event(i) {
    const { events, parser, callbacks } = this, term = this.terms[events[i + 2]],
        text = decoder.decode(this.text.subarray(events[i + 3], events[i + 4]));
    switch (events[i + 1]) {
    case PREFIX:
      callbacks.onPrefix && callbacks.onPrefix(text, term);
      break;
    case VERSION:
      callbacks.onVersion && callbacks.onVersion(text);
      break;
    case DIRECTIVE:
      callbacks.onDirective && callbacks.onDirective(parser._directives[events[i + 2]]);
      break;
    case COMMENT:
      callbacks.onComment && callbacks.onComment(text);
      break;
    case LAST_PREFIX:
      this.prefix = text;
      break;
    case LAST_IRI:
      this.prefixes[this.prefix] = text;
      break;
    case END:
      callbacks.onQuad(null, null, this.prefixes);
      break;
    case ERROR:
      callbacks.onQuad(this.error(events[i + 2] === 0 ? text : `${text}"${term.id}"`));
      break;
    case UNEXPECTED: {
      this.unexpected = true;
      this.reader.context();
      callbacks.onQuad(syntaxError(text, this.reader.line(), readTokens(this.reader).tokens[1]));
      break;
    }
    }
  }

  // ### `error` creates an error for the current token
  error(message) {
    let { token } = this, { previousToken } = this.parser._lexer;
    if (!token) {
      this.reader.context();
      [token, previousToken] = readTokens(this.reader).tokens;
    }
    // Bound input-derived content while preserving the line suffix and full token context.
    const suffix = ` on line ${token.line}.`;
    if (message.length + suffix.length > 200)
      message = `${message.slice(0, 199 - suffix.length)}…`;
    const error = new Error(`${message}${suffix}`);
    error.context = { token, line: token.line, previousToken };
    return error;
  }
}

const decoder = new TextDecoder('utf-8', { ignoreBOM: true });

// ### `createLiteral` creates a literal of another library from its string in the module
function createLiteral(factory, id) {
  const end = id.lastIndexOf('"'), value = id.slice(1, end);
  switch (id[end + 1]) {
  case '^':
    return factory.literal(value, factory.namedNode(id.slice(end + 3)));
  case '@': {
    const language = id.slice(end + 2), dashes = language.indexOf('--');
    return factory.literal(value, dashes < 0 ? language :
      { language: language.slice(0, dashes), direction: language.slice(dashes + 2) });
  }
  default:
    return factory.literal(value);
  }
}
