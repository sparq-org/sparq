/** Lets the built package find its optional packages, which are installed here and not next to it. */
const { registerHooks } = require('node:module');
const { pathToFileURL } = require('node:url');

const OPTIONAL = new Set(['rdf-parse', 'shaclc-write']);

registerHooks({
  resolve: (specifier, context, next) => next(specifier, OPTIONAL.has(specifier)
    ? { ...context, parentURL: pathToFileURL(__filename).href }
    : context),
});
