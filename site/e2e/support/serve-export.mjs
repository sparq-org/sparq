// Serve a static export under the default base path, as GitHub Pages does: directory indexes,
// 404.html for a miss, and no COOP/COEP headers (the coi-serviceworker supplies those).
// Usage: node e2e/support/serve-export.mjs <export dir> <port>
import { createReadStream, statSync } from "node:fs";
import { createServer } from "node:http";
import { extname, join, normalize } from "node:path";

const BASE = "/sparq/";
const TYPES = {
  ".css": "text/css",
  ".html": "text/html; charset=utf-8",
  ".js": "text/javascript",
  ".json": "application/json",
  ".mjs": "text/javascript",
  ".png": "image/png",
  ".svg": "image/svg+xml",
  ".txt": "text/plain",
  ".wasm": "application/wasm",
  ".woff2": "font/woff2",
};

const [root, port] = process.argv.slice(2);
statSync(join(root, "index.html")); // an absent export fails here, not as a page of 404s

function resolve(path) {
  try {
    return statSync(path).isDirectory() ? resolve(join(path, "index.html")) : path;
  } catch {
    return null;
  }
}

createServer((request, response) => {
  const path = decodeURIComponent(new URL(request.url, "http://localhost").pathname);
  if (!path.startsWith(BASE)) {
    response.writeHead(404).end();
    return;
  }
  const found = resolve(join(root, normalize(path.slice(BASE.length - 1))));
  const file = found ?? join(root, "404.html");
  response.writeHead(found ? 200 : 404, {
    "content-type": TYPES[extname(file)] ?? "application/octet-stream",
  });
  createReadStream(file).pipe(response);
}).listen(Number(port), "127.0.0.1");
