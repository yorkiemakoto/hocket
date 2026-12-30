import { apply } from "../src/index.js";

// Controllable DSH service boundaries. The profile test also exercises the
// real registries, storage and approval service in an isolated DSH home.
export async function mount(repo, records = new Map()) {
  const tools = new Map();
  const handlers = new Map();
  const signal = new AbortController().signal;
  const host = {
    session: "first", repo, mode: "workspace-write", decision: "rejected", questions: [],
    model: { provider: "fixture", model: "local" },
    async command(rawInput, options) {
      return handlers.get("hocket")({ signal, agent: { session: { id: this.session } }, rawInput, ...options });
    },
    async tool(name, args, options) {
      const agent = { session: { id: this.session }, model: { current: () => this.model } };
      return tools.get(name).execute(args, { signal, agent, ...options });
    },
    run(args, options) { return this.tool("hocket_run", args, options); },
    parallel(args, options) { return this.tool("hocket_parallel", args, options); },
    list() { return this.tool("hocket_list", {}); },
    diff(trial) { return this.tool("hocket_diff", { trial }); },
  };
  await apply({
    commands: { register: cmd => handlers.set(cmd.name, cmd.handler) },
    tools: { register: tool => tools.set(tool.name, tool) },
    workingDirectory: { ensure: async () => host.repo, get: () => host.repo },
    sandboxPolicy: { resolve: () => ({ mode: host.mode }) },
    llm: { stream: options => host.stream(options) },
    approval: {
      request: async req => {
        host.questions.push(req);
        return typeof host.decision === "function" ? host.decision(req) : host.decision;
      },
    },
    storageDomain: {
      async open({ tables }) {
        const parse = record => tables.sessions.valueSchema.parse(record);
        return {
          table: () => ({
            get: key => records.get(key),
            put: async (key, value) => records.set(key, parse(value)),
            delete: async key => records.delete(key),
            update: async (key, update) => records.set(key, parse(update(records.get(key)))),
          }),
          close: async () => {},
        };
      },
    },
    effect(setup) { host.dispose = setup(); },
  });
  return host;
}
