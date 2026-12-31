#!/usr/bin/env node
// Build lib/, esm/ and dist/ from the sources of rdflib (a pinned development dependency) and the
// modules in src/ that take the place of its own.
//
// Where src/ has a module that rdflib has too, the module of rdflib is built as `<name>-rdflib`,
// and the one in src/ is built on it. Everything else is rdflib's as it is. So each module is
// where code that imports `rdflib/lib/…` expects it.
//
//     node scripts/build.mjs           build
//     node scripts/build.mjs --check   check the types of src/ and build nothing
import { cpSync, existsSync, mkdirSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { createRequire } from 'node:module'
import { dirname, join } from 'node:path'
import { spawnSync } from 'node:child_process'
import { fileURLToPath } from 'node:url'
import { build, transform } from 'esbuild'

const here = path => fileURLToPath(new URL(`../${path}`, import.meta.url))
const require = createRequire(import.meta.url)
const pkg = JSON.parse(readFileSync(here('package.json'), 'utf8'))

const rdflib = dirname(require.resolve('rdflib/package.json'))
const version = JSON.parse(readFileSync(join(rdflib, 'package.json'), 'utf8')).version
if (version !== pkg.devDependencies.rdflib) {
  throw new Error(`found rdflib ${version}, but the package is built from ${pkg.devDependencies.rdflib}`)
}

const target = 'es2020'
// As in rdflib's own build: a field is set like any other property.
const tsconfigRaw = { compilerOptions: { useDefineForClassFields: false } }

const isModule = file => /\.(ts|js)$/.test(file)
const name = file => file.replace(/\.(ts|js)$/, '')
const list = root => readdirSync(root, { recursive: true }).map(file => file.replaceAll('\\', '/')).filter(isModule)
const ours = list(here('src'))
const replaced = new Set(ours.map(name))

// All sources together, as one tree.
const tree = here('build/src')
rmSync(here('build'), { recursive: true, force: true })
for (const file of list(join(rdflib, 'src'))) {
  const to = replaced.has(name(file)) ? file.replace(/(\.[tj]s)$/, '-rdflib$1') : file
  mkdirSync(dirname(join(tree, to)), { recursive: true })
  cpSync(join(rdflib, 'src', file), join(tree, to))
}
for (const file of ours) cpSync(here(`src/${file}`), join(tree, file))
// N3.js, which reads N-Quads, is loaded when there are some.
change('parse.ts', "from 'n3'", "from './n3-later'")
// This converted Turtle to JSON-LD, which src/serializer.js writes itself.
change('serializer-rdflib.js', "import * as ttl2jsonld from '@frogcat/ttl2jsonld'", 'const ttl2jsonld = undefined')
// src/serializer.js has these, and never calls those of rdflib.
for (const method of ['rootSubjects', 'statementsToN3', 'statementsToNTriples', 'statementsToJsonld']) leaveOut('serializer-rdflib.js', method)
// Inside `parseType="Resource"` are properties. Around a node this makes it another graph.
change('serializer-rdflib.js', `['<' + t + ' rdf:parseType="Resource">',
                subjectXMLTree(st.object, stats),`, `['<' + t + (stats.subjects[this.toStr(st.object)] ? '' : ' rdf:parseType="Resource"') + '>',
                subjectXMLTree(st.object, stats),`)
// The statements of a named graph are read, and then `@graph` was taken for a property, which failed.
change('jsonldparser.js', `        kb = processResource(kb, graphId, nestedFlatResources[i])
      }
`, `        kb = processResource(kb, graphId, nestedFlatResources[i])
      }
      continue
`)
// A class can be a blank node.
change('jsonldparser.js', 'object = kb.rdfFactory.namedNode(value)', "object = nodeType(kb, { '@id': value })")
// White space in a node without properties was read as its `rdf:value`, and in a list as an element.
change('rdfxmlparser.js', 'dom.childNodes.length !== 1)) {', '(dom.childNodes.length !== 1 || (pframe.nodeType === pframe.NODE && !/\\S/.test(candidate.nodeValue))))) {')
// Right after such a property, the next one was read as a node inside it.
change('rdfxmlparser.js', 'this.buildFrame(pframe, dom.childNodes[frame.lastChild - 1])', 'this.buildFrame(pframe.nodeType === pframe.ARC ? frame : pframe, dom.childNodes[frame.lastChild - 1])')
// Where the modules look for the glue of the engine.
cpSync(here('wasm'), here('build/wasm'), { recursive: true })

if (process.argv.includes('--check')) {
  checkTypes()
} else {
  for (const out of ['lib', 'esm', 'dist']) rmSync(here(out), { recursive: true, force: true })
  await Promise.all([modulesForBundlers(), modulesForNode()])
  types()
  await bundle()
}

/** Change one place in a module of rdflib. */
function change (file, from, to) {
  const path = join(tree, file)
  const text = readFileSync(path, 'utf8')
  if (text.split(from).length !== 2) throw new Error(`${file} doesn't have this once: ${from}`)
  writeFileSync(path, text.replace(from, () => to))
}

/** Leave out a method of a class: all lines up to the first bracket that is as far left as its name. */
function leaveOut (file, method) {
  const text = readFileSync(join(tree, file), 'utf8')
  const found = text.match(new RegExp(`^  ${method} ?\\(\\w*\\) \\{\\n[^]*?\\n  \\}\\n`, 'm'))
  if (!found) throw new Error(`${file} doesn't have the method ${method}`)
  change(file, found[0], '')
}

/** One file for each module. A bundler takes what it needs. */
async function modulesForBundlers () {
  await Promise.all(list(tree).map(async file => {
    const { code } = await transform(readFileSync(join(tree, file), 'utf8'), {
      loader: file.endsWith('.ts') ? 'ts' : 'js', format: 'esm', target, sourcefile: file, tsconfigRaw
    })
    const to = here(`esm/${name(file)}.js`)
    mkdirSync(dirname(to), { recursive: true })
    writeFileSync(to, code)
  }))
}

/**
 * All modules in one file, because calls from one CommonJS file to another are slower, and a
 * small file for each module that hands on its exports.
 */
async function modulesForNode () {
  const modules = list(tree).map(name).filter(module => module !== 'engine-web').sort()
  const all = here('lib/all.js')
  await build({
    stdin: {
      contents: modules.map((module, i) => `export * as m${i} from ${JSON.stringify(`./${module}`)}`).join('\n'),
      resolveDir: tree
    },
    outfile: all,
    bundle: true,
    format: 'cjs',
    platform: 'node',
    target,
    packages: 'external',
    alias: { '#engine': join(tree, 'engine-node.ts') },
    // Jest and others run CommonJS without `import()`.
    supported: { 'dynamic-import': false },
    // The glue of the engine only looks at this if it isn't told where its file is.
    define: { 'import.meta.url': '""' },
    tsconfigRaw,
    logLevel: 'warning'
  })
  const exported = require(all)
  modules.forEach((module, i) => {
    const to = here(`lib/${module}.js`)
    mkdirSync(dirname(to), { recursive: true })
    // One line for each name, which is how Node.js finds the names for an `import` of this file.
    const lines = Object.keys(exported[`m${i}`]).map(key => `exports.${key} = m.${key}\n`).join('')
    const up = '../'.repeat(module.split('/').length - 1) || './'
    writeFileSync(to, `"use strict"\nObject.defineProperty(exports, "__esModule", { value: true })\nconst m = require("${up}all.js").m${i}\n${lines}`)
  })
}

/** The declarations of rdflib, which hold for the modules that take their place. */
function types () {
  for (const file of readdirSync(join(rdflib, 'lib'), { recursive: true }).map(f => f.replaceAll('\\', '/'))) {
    if (!file.endsWith('.d.ts')) continue
    mkdirSync(dirname(here(`lib/${file}`)), { recursive: true })
    cpSync(join(rdflib, 'lib', file), here(`lib/${file}`))
  }
  cpSync(here('lib/index.d.ts'), here('lib/index-rdflib.d.ts'))
  writeFileSync(here('lib/index.d.ts'), `export * from './index-rdflib'
/**
 * Load the engine, and tell whether it is there. There is no need to wait for it: until it is
 * there, and where it can't be loaded, the parser of rdflib.js does the work.
 */
export declare function ready(): Promise<boolean>
`)
}

/**
 * For a page without a bundler: an ES module, and a classic script with the global `$rdf`.
 * Both load jsonld.js and N3.js as files of their own when they need them.
 */
async function bundle () {
  const options = {
    bundle: true,
    minify: true,
    platform: 'browser',
    target,
    outdir: here('dist'),
    logLevel: 'warning',
    metafile: true
  }
  const later = {
    name: 'later',
    setup (build) {
      build.onResolve({ filter: /^(jsonld|n3)$/ }, ({ path }) => ({ path: `./${path}.mjs`, external: true }))
      build.onResolve({ filter: /^(@xmldom\/xmldom|cross-fetch)$/ }, () => ({ path: here('scripts/browser.mjs') }))
    }
  }
  const main = { ...options, plugins: [later] }
  const outputs = await Promise.all([
    build({ ...main, entryPoints: { rdflib: here('esm/index.js') }, format: 'esm', outExtension: { '.js': '.mjs' } }),
    build({
      ...main,
      entryPoints: { 'rdflib.min': here('esm/index.js') },
      format: 'iife',
      globalName: '$rdf',
      // A classic script has no `import.meta`.
      inject: [here('scripts/script-url.mjs')],
      define: { 'import.meta.url': 'scriptUrl' }
    }),
    build({
      ...options,
      entryPoints: { jsonld: require.resolve('jsonld'), n3: here('scripts/n3-parser.mjs') },
      format: 'esm',
      outExtension: { '.js': '.mjs' }
    })
  ])
  writeFileSync(here('dist/meta.json'), JSON.stringify(outputs.map(({ metafile }) => metafile)))
  cpSync(here('wasm/sparq_syntax_wasm_bg.wasm'), here('dist/sparq_syntax_wasm_bg.wasm'))
}

/** The compiler goes over the whole tree, and only what it says about src/ counts. */
function checkTypes () {
  const config = here('build/tsconfig.json')
  writeFileSync(config, JSON.stringify({
    compilerOptions: {
      target: 'es2022',
      module: 'esnext',
      moduleResolution: 'bundler',
      customConditions: ['node'],
      strict: true,
      noImplicitAny: false,
      noEmit: true,
      skipLibCheck: true,
      allowJs: true,
      lib: ['es2022', 'dom'],
      types: ['node'],
      paths: { '#engine': [`${tree}/engine-node.ts`] }
    },
    include: ['src/**/*']
  }))
  const tsc = require.resolve('typescript/bin/tsc')
  const { stdout, stderr, status } = spawnSync(process.execPath, [tsc, '-p', config, '--pretty', 'false'], { encoding: 'utf8' })
  const lines = (stdout + stderr).split('\n')
  const wrong = lines.filter(line => ours.some(file => line.includes(`src/${file}(`)))
  if (wrong.length || (status !== 0 && !existsSync(config))) {
    console.error(wrong.join('\n'))
    process.exit(1)
  }
  console.log(`types: ${ours.length} modules in src/ are fine`)
}
