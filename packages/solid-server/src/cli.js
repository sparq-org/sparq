// [GPT-5.6] sq-6xasp.9: deterministic argv/env parsing shared by the npx entry and tests.
export const DEFAULT_OPTIONS = {
  // An empty variable counts as not set.
  port: Number(process.env.SPARQ_SOLID_PORT || process.env.PORT || '3000'),
  baseUrl: process.env.SPARQ_SOLID_BASE_URL || undefined,
  ownerWebid: process.env.SPARQ_SOLID_OWNER_WEBID || undefined,
};

const VALUE_OPTIONS = new Set(['--port', '--base-url', '--owner-webid', '--protocol']);

export function usage() {
  return `Usage: solid-server [options]

Options:
  --port <number>       Loopback listener port (env: SPARQ_SOLID_PORT or PORT)
  --base-url <origin>   Public pod origin (env: SPARQ_SOLID_BASE_URL)
  --owner-webid <url>   Fixed local owner WebID (env: SPARQ_SOLID_OWNER_WEBID)
  --protocol <mode>     solid (default) or lws (native server)
  --native              Run Solid mode with the native server and notifications
  -h, --help            Show this help
`;
}

export function parseArgs(argv, defaults = DEFAULT_OPTIONS) {
  const options = { ...defaults };
  for (let index = 0; index < argv.length; index += 1) {
    const argument = argv[index];
    if (argument === '-h' || argument === '--help') {
      return { help: true };
    }
    if (argument === '--native') {
      options.native = true;
      continue;
    }
    if (!VALUE_OPTIONS.has(argument)) {
      throw new Error(`unknown option ${argument}`);
    }
    const value = argv[index + 1];
    if (value === undefined || value.startsWith('--')) {
      throw new Error(`${argument} requires a value`);
    }
    if (argument === '--port') {
      // `Number('')` is 0, a random port.
      options.port = value.trim() === '' ? Number.NaN : Number(value);
    } else if (argument === '--base-url') {
      options.baseUrl = value;
    } else if (argument === '--owner-webid') {
      options.ownerWebid = value;
    } else {
      options.protocol = value;
    }
    index += 1;
  }
  return { help: false, options };
}
