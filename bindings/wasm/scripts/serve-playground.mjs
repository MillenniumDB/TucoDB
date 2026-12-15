import { readFile } from "node:fs/promises";
import http from "node:http";
import path from "node:path";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const wasmRoot = path.resolve(__dirname, "..");

const args = process.argv.slice(2);
let port = 4173;
let host = "127.0.0.1";
let coi = true;

for (let i = 0; i < args.length; i += 1) {
  const arg = args[i];
  if (arg === "--port" && args[i + 1]) {
    port = Number(args[++i]);
  } else if (arg === "--host" && args[i + 1]) {
    host = args[++i];
  } else if (arg === "--no-coi") {
    coi = false;
  } else if (arg === "--help" || arg === "-h") {
    console.log(
      "Usage: node scripts/serve-playground.mjs [--port 4173] [--host 127.0.0.1] [--no-coi]",
    );
    process.exit(0);
  }
}

const MIME_TYPES = {
  ".html": "text/html; charset=utf-8",
  ".js": "application/javascript; charset=utf-8",
  ".mjs": "application/javascript; charset=utf-8",
  ".css": "text/css; charset=utf-8",
  ".wasm": "application/wasm",
  ".json": "application/json; charset=utf-8",
  ".map": "application/json; charset=utf-8",
  ".svg": "image/svg+xml",
};

const server = http.createServer(async (req, res) => {
  try {
    const url = new URL(req.url ?? "/", `http://${host}:${port}`);
    let reqPath = decodeURIComponent(url.pathname);
    let sendCoi = coi;

    if (reqPath === "/" || reqPath === "/playground" || reqPath === "/playground/") {
      res.writeHead(302, { Location: "/playground/index.html" });
      res.end();
      return;
    }

    if (reqPath.startsWith("/no-coi/")) {
      sendCoi = false;
      reqPath = reqPath.slice("/no-coi".length);
    }

    const resolved = path.resolve(wasmRoot, `.${reqPath}`);
    if (!resolved.startsWith(wasmRoot)) {
      res.writeHead(403, { "Content-Type": "text/plain; charset=utf-8" });
      res.end("Forbidden");
      return;
    }

    const data = await readFile(resolved);
    const ext = path.extname(resolved);
    const headers = {
      "Content-Type": MIME_TYPES[ext] ?? "application/octet-stream",
      "Cache-Control": "no-store",
    };
    if (sendCoi) {
      headers["Cross-Origin-Opener-Policy"] = "same-origin";
      headers["Cross-Origin-Embedder-Policy"] = "require-corp";
      headers["Cross-Origin-Resource-Policy"] = "same-origin";
    }
    res.writeHead(200, headers);
    res.end(data);
  } catch {
    res.writeHead(404, { "Content-Type": "text/plain; charset=utf-8" });
    res.end("Not found");
  }
});

server.listen(port, host, () => {
  const addr = server.address();
  const actualPort = addr && typeof addr !== "string" ? addr.port : port;
  const base = `http://${host}:${actualPort}`;
  console.log(`HupaluDB WASM Playground running:`);
  console.log(`  COOP/COEP (SAB cancel + OPFS): ${base}/playground/index.html`);
  console.log(`  Standard (no COOP/COEP):       ${base}/no-coi/playground/index.html`);
  console.log(`Press Ctrl+C to stop.`);
});
