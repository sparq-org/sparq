/**
 * Runs Comunica's tests, which are CommonJS, against this package, which is an ES module. Node
 * loads the built package itself, outside of the module system of Jest, and the tests find it as
 * a global.
 */
require('./optional-packages.cjs');
const { TestEnvironment } = require('jest-environment-node');

module.exports = class extends TestEnvironment {
  async setup() {
    await super.setup();
    const [web, file] = await Promise.all([import('../dist/index.js'), import('../dist/file.js')]);
    this.global.sparqComunicaCompat = { web, file };
    // Many tests replace fetch(), and never should a request leave the machine.
    this.fetch = globalThis.fetch;
    globalThis.fetch = (...args) => this.global.fetch(...args);
  }

  async teardown() {
    globalThis.fetch = this.fetch;
    await super.teardown();
  }
};
