# Hocket Web SDK

`@hocket/web` is a JavaScript ES module with TypeScript declarations and no
runtime dependencies. It uses native Fetch, readable streams, `TextDecoder`
and `AbortSignal`. It keeps the v1 JSON field names and state values.

For a protected daemon, use `new HocketClient(baseUrl, { bearerToken })`
in a trusted client. This also authenticates event streams. Keep the token
out of published bundles and browser storage. For a shared application,
keep it on the server and authorize requests there.

## Run the browser example

From a Hocket checkout on Linux or macOS, with Rust stable, Git, Node.js 22+
and npm on `PATH`, run the following commands.

```sh
cargo build --locked -p hocketd
cd sdk/web
npm run example
```

Open the printed loopback URL in a modern browser. Choose **Run task** to
watch a command print a greeting, wait for the mock provider, and display
stdout. Run it again and choose **Cancel** during the wait. Press Ctrl-C in
the terminal to stop the example and remove its temporary directory.

The example starts its own `hocketd` with a fresh Git repository, worktrees
and outputs. It locates `target/debug/hocketd` in the checkout by default.
Set `HOCKETD_BIN` to use another build. Both listeners bind to random
`127.0.0.1` ports. The example serves the page and proxies task requests
on one origin, including unbuffered SSE. It checks the host and browser
fetch metadata and requires a matching origin for POST.

**Local use only.** The daemon runs commands with your privileges. Use a
trusted machine and keep both ports private. The example provides no
authentication or sandbox. Browser apps need a same-origin route to the
daemon. Opening the HTML from disk or serving it on another port will
not work with the daemon's default access policy.

## Install from a checkout

The package is private. Build a local archive in `sdk/web`, then install
that file in your application.

```sh
npm pack
# In your application directory
npm install /path/to/hocket/sdk/web/hocket-web-0.1.0.tgz
```

The archive includes the example. To run it after installation, use
`HOCKETD_BIN=/path/to/hocketd node node_modules/@hocket/web/example/serve.mjs`.

## Use the client

Use the package import below with an ESM bundler or import the single
`index.js` file directly from a browser module. TypeScript projects need the
DOM and ES async iterable types. Supply the path of a Git repository on
the daemon host, with a commit at `HEAD`.

```js
import { HocketClient, HocketError } from "@hocket/web";

const client = new HocketClient(); // Same origin in a browser
const spec = {
  repo: "/path/to/repo",
  base_ref: "HEAD",
  commands: ["echo hello"],
  llm_provider: "mock",
  llm_wait_ms: 0,
  keep_worktree: false,
};
const idempotencyKey = crypto.randomUUID();

try {
  const { id } = await client.submitTask(spec, { idempotencyKey });
  for await (const task of client.streamTaskEvents(id)) {
    console.log(task.id, task.status.state, task.status.error);
  }
  const task = await client.getTask(id);
  if (task.status.state === "completed") {
    console.log(await client.getTaskLog(id, "stdout"));
  }
} catch (error) {
  if (error instanceof HocketError) {
    console.error(error.status, error.problem?.code, error.problem?.detail ?? error.body);
  }
  throw error;
}
```

Pass a base URL without `/v1` to use a proxy prefix such as
`new HocketClient("/hocket")`. Outside the browser use an absolute URL
such as `new HocketClient("http://127.0.0.1:8787")`.

`listTasks` returns one page in creation order. `state` is optional and
`limit` ranges from 1 to 200, defaulting to 50. Reuse the opaque cursor
with the same filter until the server returns `null`.

```js
let page = await client.listTasks({ state: "completed", limit: 10 });
while (true) {
  for (const task of page.items) console.log(task.id);
  if (page.next_cursor === null) break;
  page = await client.listTasks({ state: "completed", limit: 10, cursor: page.next_cursor });
}
```

- All methods accept a `signal` in their options. For example,
  `client.streamTaskEvents(id, { signal: controller.signal })` stops on
  abort. Breaking a `for await` loop releases its reader. To stop the task
  itself, call `await client.cancelTask(id)` with a fresh or omitted signal.
  Aborting a submission can leave its acceptance unknown.
- The client never retries or follows redirects. To retry explicitly, keep
  the original spec and `idempotencyKey` (nonempty ASCII, up to 255 bytes).
  A matching retry returns the original ID and current state. A changed spec
  returns HTTP 409 with `problem.code` equal to `idempotency_conflict`.
  By default, restart loses tasks and keys. A daemon started with
  `--database PATH` retains both across restarts using the same database.
  Inspect interrupted tasks for external effects before choosing a new key.
- `streamTaskEvents` yields the current snapshot and subsequent `task`
  events through `completed`, `failed` or `cancelled`. Lease changes can
  repeat a state. An early EOF raises an error. There is no automatic
  reconnect or replay of missed events.
- `getTaskLog` reads the full `stdout`, `stderr` or `llm` log as UTF-8 text.
  A missing log returns HTTP 404. HTTP failures throw `HocketError` with
  `status`, raw `body` and the daemon's problem document in `problem`
  (null for plain text or JSON that does not match `ProblemDetails`).
  Network and abort errors propagate from Fetch.

## Test

After building the daemon as above, run these commands in `sdk/web`.
The browser test uses Playwright Core with installed Google Chrome.
Set `CHROME_BIN` to select another local Chromium executable.

```sh
npm ci
npm test                   # Stream and request tests, strict TypeScript check
npm run test:integration   # Real daemon, temporary repo and data, both key paths
npm run test:browser       # Pack, offline install, JS and TS consumer, headless Chrome
```

The tests use loopback and temporary directories. They need no existing
daemon, provider credentials or remote repository.
