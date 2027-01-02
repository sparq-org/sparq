import { copyFileSync } from 'node:fs';
import { basename, join } from 'node:path';

// The installer chooses both names and verifies the staged copies before use.
export function localCrsSource(directory) {
  if (directory === undefined) return undefined;
  if (!directory.trim()) throw new Error('SPARQ_QUERY_CRS_DIR needs a directory');
  return (_pin, path) => copyFileSync(join(directory, basename(path)), path);
}
