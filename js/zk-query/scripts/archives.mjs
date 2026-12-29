// Research grade and not externally audited. The Noir WebAssembly compiler
// downloads each Git dependency again for every program. Keep one copy of a
// tagged archive for all programs of a run, and repeat a dropped download.
import { mkdirSync, readFileSync, renameSync, writeFileSync } from 'node:fs';
import { createHash, randomUUID } from 'node:crypto';
import { homedir } from 'node:os';
import { join } from 'node:path';

const ARCHIVE = /^https:\/\/github\.com\/[\w-]+\/[\w.-]+\/archive\/v[\w.-]+\.zip$/;

export function archiveFetch(fetch, directory, { attempts = 5, wait = 1000 } = {}) {
  return async (input, options) => {
    const url = String(input?.url ?? input);
    if (!ARCHIVE.test(url)) return fetch(input, options);
    const path = join(directory, `${createHash('sha256').update(url).digest('hex')}.zip`);
    try { return new Response(readFileSync(path)); } catch (error) { if (error.code !== 'ENOENT') throw error; }
    for (let attempt = 1; ; attempt++) {
      let response, failure;
      try {
        response = await fetch(url, options);
        if (response.ok) {
          const bytes = Buffer.from(await response.arrayBuffer());
          mkdirSync(directory, { recursive: true });
          const partial = `${path}.${randomUUID()}`;
          writeFileSync(partial, bytes);
          renameSync(partial, path);
          return new Response(bytes);
        }
      } catch (error) { failure = error; }
      const permanent = response && !response.ok && response.status < 500 && response.status !== 429;
      if (attempt === attempts || permanent) {
        if (failure) throw failure;
        return response;
      }
      await new Promise(done => setTimeout(done, wait * 2 ** (attempt - 1)));
    }
  };
}

export function useArchives() {
  globalThis.fetch = archiveFetch(globalThis.fetch, join(homedir(), '.cache', 'sparq-noir-archives'));
}
