// Research grade and not externally audited. The Noir WebAssembly compiler
// downloads each Git dependency again for every program. Keep one copy of a
// tagged archive for all programs of a run, and repeat a dropped download.
import { mkdirSync, readFileSync, renameSync, rmSync, writeFileSync } from 'node:fs';
import { randomUUID } from 'node:crypto';
import { homedir } from 'node:os';
import { join } from 'node:path';

const ARCHIVE = /^(https:\/\/github\.com\/[\w-]+\/([\w.-]+))\/archive\/(v[\w.-]+)\.zip$/;
const LOCK = new URL('../../../zk/noir-query/dependencies.lock.json', import.meta.url);

// GitHub ends the archive of a tag with a comment, the commit of the tag. The
// compressed bytes themselves can change between two downloads.
function isArchiveOf(bytes, commit) {
  const comment = Buffer.concat([Buffer.from([commit.length, 0]), Buffer.from(commit)]);
  return bytes.subarray(0, 4).equals(Buffer.from('PK\x03\x04')) && bytes.subarray(-comment.length).equals(comment);
}

export function archiveFetch(fetch, directory, { attempts = 5, wait = 1000, locked = JSON.parse(readFileSync(LOCK, 'utf8')) } = {}) {
  return async (input, options) => {
    const url = String(input?.url ?? input);
    const [, repository, name, tag] = ARCHIVE.exec(url) ?? [];
    if (!repository) return fetch(input, options);
    if (locked[repository]?.tag !== tag) throw new Error(`Noir dependency is not in the lock: ${url}`);
    const { commit } = locked[repository];
    const path = join(directory, `${name}-${commit}.zip`);
    try {
      const bytes = readFileSync(path);
      if (isArchiveOf(bytes, commit)) return new Response(bytes);
      rmSync(path);
    } catch (error) { if (error.code !== 'ENOENT') throw error; }
    for (let attempt = 1; ; attempt++) {
      let response, failure;
      try {
        response = await fetch(url, options);
        if (response.ok) {
          const bytes = Buffer.from(await response.arrayBuffer());
          if (!isArchiveOf(bytes, commit)) throw new Error(`Noir archive differs from its lock: ${url}`);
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
