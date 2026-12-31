const path = require('node:path');

const work = process.env.COMUNICA_WORK;
const here = (file) => path.join(__dirname, file);

const project = (engine, module) => ({
  displayName: engine,
  rootDir: path.join(work, 'engines', engine),
  testMatch: ['<rootDir>/test/*-test.ts'],
  testPathIgnorePatterns: Object.keys(require('./expected-failures.json').skippedFiles).map((file) => `/${file.replaceAll('.', '\\.')}$`),
  testEnvironment: here('environment.cjs'),
  modulePaths: [here('node_modules')],
  transform: {
    '\\.ts$': [require.resolve('ts-jest'), {
      diagnostics: false,
      isolatedModules: true,
      tsconfig: { module: 'commonjs', target: 'es2022', esModuleInterop: true },
    }],
  },
  moduleNameMapper: {
    '^\\.\\./lib/QueryEngine(Factory)?$': here(module),
    '^\\./util$': here('cached-fetch.cjs'),
  },
});

module.exports = {
  rootDir: work,
  projects: [project('query-sparql', 'engine.cjs'), project('query-sparql-file', 'engine-file.cjs')],
};
