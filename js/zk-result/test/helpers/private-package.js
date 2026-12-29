import { cpSync, mkdtempSync, rmSync, symlinkSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

// This package's API over its own copy of the assets, for a test that changes them: every test
// file reads the originals, and the files run at the same time.
export async function privatePackage() {
  const root = fileURLToPath(new URL('../../', import.meta.url));
  const directory = mkdtempSync(join(tmpdir(), 'sparq-result-package-test-'));
  process.on('exit', () => rmSync(directory, { recursive: true, force: true }));
  const crs = resolve(root, 'assets/crs');
  for (const name of ['index.js', 'package.json', 'internal', 'assets']) {
    cpSync(join(root, name), join(directory, name), { recursive: true, filter: path => resolve(path) !== crs });
  }
  for (const name of ['node_modules', 'wasm', 'assets/crs']) symlinkSync(join(root, name), join(directory, name));
  const api = await import(pathToFileURL(join(directory, 'index.js')));
  return { ...api, assets: pathToFileURL(join(directory, 'assets/')) };
}
