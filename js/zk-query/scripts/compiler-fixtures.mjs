// Run from a source checkout with the same pinned Rust workspace as coverage.rs.
import { execFileSync } from 'node:child_process';

export function compilerCases(root) {
  const args = ['run', '--locked', '--quiet', '-p', 'sparq-zk-query', '--example', 'compiler_fixtures'];
  return JSON.parse(execFileSync('cargo', args, { cwd: root, encoding: 'utf8', maxBuffer: 16 * 1024 * 1024 }));
}
