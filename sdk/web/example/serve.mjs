import { once } from "node:events";
import { readFileSync } from "node:fs";
import { createServer, request } from "node:http";
import { fileURLToPath } from "node:url";
import { startDaemon } from "./daemon.mjs";

function proxy(req, res, daemon) {
  const headers = {};
  for (const name of ["content-type", "idempotency-key", "accept"]) {
    if (req.headers[name] !== undefined) headers[name] = req.headers[name];
  }
  const upstream = request(daemon.url, { method: req.method, path: req.url, headers }, response => {
    res.writeHead(response.statusCode, { "Content-Type": response.headers["content-type"] });
    response.on("error", () => res.destroy());
    response.pipe(res); // Deliver SSE as it arrives.
  });
  upstream.on("error", () => {
    if (res.headersSent) res.destroy();
    else res.writeHead(502).end("Local hocketd unavailable");
  });
  res.on("close", () => upstream.destroy());
  req.pipe(upstream);
}

export async function startExample() {
  const read = path => readFileSync(new URL(path, import.meta.url));
  const files = new Map([
    ["/", ["text/html; charset=utf-8", read("./index.html")]],
    ["/app.js", ["text/javascript", read("./app.js")]],
    ["/index.js", ["text/javascript", read("../index.js")]],
  ]);
  const daemon = await startDaemon();
  files.set("/repo", ["application/json", JSON.stringify(daemon.repo)]);

  const server = createServer((req, res) => {
    res.setHeader("Cache-Control", "no-store");
    res.setHeader("X-Content-Type-Options", "nosniff");
    res.setHeader("Content-Security-Policy", "default-src 'self'; style-src 'unsafe-inline'; frame-ancestors 'none'");
    if (req.headers.host !== host) return res.writeHead(403).end();
    if (req.method === "GET" && files.has(req.url)) {
      const [type, body] = files.get(req.url);
      return res.writeHead(200, { "Content-Type": type }).end(body);
    }

    // Local development only. Reject foreign browser requests and preflights.
    if (req.headers["sec-fetch-site"] !== "same-origin" ||
        (req.method === "POST" && req.headers.origin !== url)) {
      return res.writeHead(403).end();
    }
    const path = req.url.split("?")[0];
    const get = req.method === "GET" &&
      /^\/v1\/tasks(?:\/[\da-f-]+(?:\/(?:events|logs\/(?:stdout|stderr|llm)))?)?$/.test(path);
    const post = req.method === "POST" && /^\/v1\/tasks(?:\/[\da-f-]+\/cancel)?$/.test(path);
    if (!get && !post) return res.writeHead(404).end();
    proxy(req, res, daemon);
  });

  let closing;
  function close() {
    if (!closing) {
      const closed = once(server, "close");
      server.close();
      server.closeAllConnections();
      closing = Promise.all([closed, daemon.close()]);
    }
    return closing;
  }

  try {
    server.listen(0, "127.0.0.1");
    await once(server, "listening");
  } catch (error) {
    await close();
    throw error;
  }
  const host = "127.0.0.1:" + server.address().port;
  const url = "http://" + host;
  return { url, close };
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  // npm can forward the same SIGINT the terminal sent to the process group.
  // Keep both handlers installed through cleanup and act only on the first signal.
  const stop = new Promise(resolve => {
    process.on("SIGINT", resolve);
    process.on("SIGTERM", resolve);
  });
  const { url, close } = await startExample();
  console.log("Open " + url + " and press Ctrl-C here to stop.");
  await stop;
  await close();
}
