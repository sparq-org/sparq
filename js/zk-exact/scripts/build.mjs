// Build the proof engine into `wasm/`. It needs `wasm-pack` and the target wasm32-unknown-unknown.
import { execFileSync } from 'node:child_process';
import { rmSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../../../', import.meta.url));
const out = fileURLToPath(new URL('../wasm', import.meta.url));
execFileSync(
  'wasm-pack',
  ['build', 'crates/sparq-zk-exact-wasm', '--release', '--target', 'web', '--no-pack', '--out-dir', out],
  { cwd: root, stdio: 'inherit' },
);
// wasm-pack writes one that ignores everything, which `npm pack` would obey.
rmSync(`${out}/.gitignore`, { force: true });
