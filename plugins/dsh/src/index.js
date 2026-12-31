import { realpath } from "node:fs/promises";
import { z } from "zod";
import { Hocket } from "./client.js";
import { applyDiff, importSnapshot, mergeSnapshot } from "./git.js";
import { registerParallel } from "./parallel.js";

export const name = "hocket";
export const inject = ["commands", "tools", "storageDomain", "workingDirectory", "sandboxPolicy", "approval", "llm"];

const label = z.string().regex(/^[a-z][a-z0-9_-]{0,31}$/);
const oid = z.string().regex(/^(?:[a-f0-9]{40}|[a-f0-9]{64})$/);
const trialSchema = z.object({
  name: label, id: z.uuid(), revision: z.uuid(), tree: oid, omitted: z.number().int().nonnegative(),
  reviewed: z.boolean().default(false),
  // The merged trial has its own local baseline. Verification is valid
  // only for its immutable revision and never follows a fork or a save.
  merge: z.object({ head: oid, tree: oid, verifiedTask: z.uuid().optional() }).optional(),
});
const groupSchema = z.object({
  repo: z.string(), url: z.string(), head: oid, tree: oid, trials: z.array(trialSchema),
});

const help = [
  "/hocket start quick careful   Capture tracked files and create named trials",
  "/hocket list                  Show this session's trials",
  "/hocket fork quick variant    Branch from a saved trial",
  "/hocket merge quick checked   Combine a trial with current tracked edits in a new trial",
  "/hocket diff quick            Review a saved change and get its apply command",
  "/hocket apply quick REVISION  Apply the reviewed change without staging",
  "/hocket drop quick|all        Delete saved trials",
  "Ask for hocket_parallel with strategy=adaptive for one passing fix, or both to compare two.",
  "Ask the agent to use hocket_run. Each command needs approval and runs outside the DSH sandbox.",
].join("\n");

function lookup(group, name) {
  const trial = group.trials.find(t => t.name === name);
  if (!trial) throw new Error("Unknown trial. See /hocket list.");
  return trial;
}

function describe(trials) {
  return trials.map(t => `${t.name}  ${t.revision}` +
    (t.merge ? t.merge.verifiedTask ? `  verified by ${t.merge.verifiedTask}` : "  needs verification" : "") +
    (t.omitted ? `  (${t.omitted} new files omitted)` : "")).join("\n");
}

function verifyHint(name) {
  return `Ask for hocket_run on ${name} with verify=true and a trusted test command, then review /hocket diff ${name}.`;
}

function resetChecks(trial) {
  const merge = trial.merge && { head: trial.merge.head, tree: trial.merge.tree };
  return { ...trial, merge, reviewed: false };
}

function checkNames(names, existing = []) {
  if (!names.length || names.some(n => !label.safeParse(n).success || n === "all")) {
    throw new Error("Use names like fast or fix-2 (up to 32 characters). 'all' is reserved.");
  }
  const combined = [...existing.map(t => t.name), ...names];
  if (combined.length > 8 || new Set(combined).size !== combined.length) {
    throw new Error("Choose up to eight distinct trial names per session.");
  }
}

// A raw ToolDefinition lets the linked package share no runtime singletons
// with the host. Use the same shape for DSH's Native and programmatic tools.
function schema(spec) {
  const { $schema, ...shape } = z.toJSONSchema(spec);
  return shape;
}

export async function apply(ctx) {
  const client = new Hocket(process.env.HOCKET_DSH_PORT, process.env.HOCKET_DSH_TOKEN_FILE);
  const domain = await ctx.storageDomain.open({
    name: "hocket", version: 1, tables: { sessions: { valueSchema: groupSchema } },
  });
  const sessions = domain.table("sessions");
  const replace = (id, trial) => sessions.update(id, record => ({
    ...record, trials: record.trials.map(t => t.id === trial.id ? trial : t),
  }));
  const pending = new Map();
  const stopping = new AbortController();
  ctx.effect(() => async () => {
    stopping.abort();
    await Promise.allSettled([...pending.values()].flatMap(busy => [...busy.values()]));
    await domain.close();
  });

  // Serialize lifecycle commands with all trial operations. Different trials
  // may execute concurrently. Their durable updates merge at the table.
  async function use(exec, key, fn) {
    const { agent } = exec;
    const id = agent?.session.id;
    if (!id) throw new Error("Hocket requires a DSH session.");
    const signal = AbortSignal.any([exec.signal, stopping.signal]);
    signal.throwIfAborted();
    const busy = pending.get(id) ?? new Map();
    if (busy.has("*") || busy.has(key) || (key === "*" && busy.size)) {
      throw new Error("Hocket trial busy. Wait for the active command.");
    }
    const operation = (async () => {
      const cwd = await ctx.workingDirectory.ensure(agent, signal);
      const repo = await realpath(cwd);
      const group = sessions.get(id);
      if (group && (group.repo !== repo || group.url !== client.url)) {
        throw new Error("Return to the original repository root and Hocket daemon for this session.");
      }
      const writable = () => {
        signal.throwIfAborted();
        if (cwd !== ctx.workingDirectory.get(agent.session)) throw new Error("DSH changed directory.");
        const { mode } = ctx.sandboxPolicy.resolve({ session: agent.session, parent: exec.parent });
        if (!["workspace-write", "danger-full-access"].includes(mode)) {
          throw new Error("Hocket writes and commands are disabled in read-only mode.");
        }
      };
      return fn({ id, group, repo, signal, writable });
    })();
    pending.set(id, busy);
    busy.set(key, operation);
    try {
      return await operation;
    } finally {
      busy.delete(key);
      if (!busy.size) pending.delete(id);
    }
  }

  async function create({ id, repo, group, signal, writable }, names, parent, merge = false) {
    checkNames(names, group?.trials);
    const created = [];
    try {
      let next = group;
      if (merge) {
        created.push(await mergeSnapshot(repo, client, signal, parent, names[0]));
      } else if (!parent) {
        const { workspace, head, tree } = await importSnapshot(repo, client, signal);
        next = { repo, head, tree, url: client.url, trials: [] };
        parent = { id: workspace.id, revision: workspace.head, name: names[0], tree, omitted: 0 };
        created.push(parent);
      }
      for (const name of names.slice(created.length)) {
        const child = await client.fork(parent, signal);
        created.push({ ...resetChecks(parent), name, id: child.id, revision: child.head });
      }
      writable();
      const result = groupSchema.parse({ ...next, trials: [...next.trials, ...created] });
      await sessions.put(id, result);
      if (merge) return describe(created) + "\n" + verifyHint(names[0]);
      return describe(result.trials) + "\nAsk for hocket_parallel to compare two fixes or hocket_run for a single command. Untracked files were excluded.";
    } catch (error) {
      const cleanup = await Promise.allSettled(created.map(t => client.remove(t.id)));
      const left = created.filter((_, i) => cleanup[i].status === "rejected");
      if (left.length) throw new Error(`${error.message} Check cleanup for ${left.map(t => t.id).join(", ")}.`);
      throw error;
    }
  }

  async function command(exec) {
    const [verb, ...args] = exec.rawInput.trim().split(/\s+/);
    const [name, arg] = args;
    if (!verb || verb === "help") return help;
    return use(exec, "*", async context => {
      const { group, id, signal, writable } = context;
      if (verb === "start") {
        writable();
        if (group) throw new Error("Trials already exist. Use /hocket fork or /hocket drop all.");
        return create(context, args);
      }
      if (!group) throw new Error("No trials yet. Use /hocket start quick careful.");
      if (verb === "list" && !args.length) return describe(group.trials);
      if (verb === "diff" && args.length === 1) {
        const trial = lookup(group, name);
        const diff = await client.diff(trial, signal);
        if (!diff) return "No saved changes.";
        if (trial.merge && !trial.merge.verifiedTask) {
          return `${describe([trial])}\n${diff}\n${verifyHint(name)}`;
        }
        await replace(id, { ...trial, reviewed: true });
        return `${describe([trial])}\n${diff}\n/hocket apply ${name} ${trial.revision}`;
      }
      writable();
      if ((verb === "fork" || verb === "merge") && args.length === 2) {
        return create(context, [arg], lookup(group, name), verb === "merge");
      }
      if (verb === "apply" && args.length === 2) {
        const trial = lookup(group, name);
        if (trial.merge && !trial.merge.verifiedTask) throw new Error(verifyHint(name));
        if (!trial.reviewed || trial.revision !== arg) throw new Error("Review /hocket diff " + name + " first.");
        const diff = await client.diff(trial, signal);
        await applyDiff(group, trial, diff, signal, writable);
        return `Applied ${name} to the working tree. The Git index is unchanged. Check git diff.`;
      }
      if (verb === "drop" && args.length === 1) {
        for (const t of name === "all" ? group.trials : [lookup(group, name)]) {
          signal.throwIfAborted();
          await client.remove(t.id);
          const trials = sessions.get(id).trials.filter(other => other.id !== t.id);
          if (trials.length) await sessions.put(id, { ...group, trials });
          else await sessions.delete(id);
        }
        return "Removed " + name + ". Task logs remain on the daemon.";
      }
      throw new Error(help);
    });
  }

  ctx.commands.register({
    name: "hocket",
    description: "Try alternative fixes on independent copies of your tracked files",
    input: { hint: "start quick careful | list | fork | merge | diff | apply | drop" },
    async handler(exec) {
      try {
        return { kind: "success", text: await command(exec) };
      } catch (error) {
        return { kind: "error", text: error.message };
      }
    },
  });

  function tool(name, description, input, output, run) {
    ctx.tools.register({
      name, description, parameters: schema(input),
      output: {
        schema: schema(output),
        render: (_, result) => [{ type: "text", text: typeof result === "string" ? result || "No changes." : JSON.stringify(result) }],
      },
      async execute(args, exec) {
        const parsed = input.parse(args);
        return use(exec, parsed.trial ?? "*", async context => {
          if (!context.group) throw new Error("Ask the user to run /hocket start quick careful.");
          return run(parsed, exec, context);
        });
      },
    });
  }

  tool("hocket_list", "List named trials in this DSH session. Only the user can create or apply trials.",
    z.strictObject({}), z.array(z.strictObject({ trial: z.string(), revision: z.string() })),
    (_, __, { group }) => group.trials.map(t => ({ trial: t.name, revision: t.revision })));

  tool("hocket_diff", "Get a trial's Git diff relative to the tracked files at start or merge.",
    z.strictObject({ trial: z.string() }), z.string(),
    ({ trial }, _, { group, signal }) => client.diff(lookup(group, trial), signal));

  const output = z.strictObject({
    task: z.string(), state: z.string(), revision: z.string(), omitted: z.number(),
    stdout: z.string(), stderr: z.string(), error: z.string(),
  });
  tool("hocket_run", "Run one trusted foreground command in a named Hocket trial on the local host. " +
    "Each call needs user approval outside the DSH sandbox. Use relative paths only. " +
    "Set save=true for edits. Run tests separately with save=false. Never change the original directory.",
    z.strictObject({
      trial: z.string(), command: z.string(),
      save: z.boolean().optional().describe("Save on success. Defaults to false and discards writes."),
      verify: z.boolean().optional().describe("Re-test a merged trial for review. Requires save=false and explicit approval."),
      include_new: z.array(z.string()).optional().describe("Relative new files to keep on save. Others are omitted."),
    }), output, async (args, exec, context) => {
      const trial = lookup(context.group, args.trial);
      return (await run(args, exec, context, trial)).output;
    });

  registerParallel(tool, ctx, lookup, run, output);

  async function run(args, exec, { id, signal, writable }, trial, edits) {
    writable();
    if (!args.command.trim() || args.command.includes("\0") || (!args.save && args.include_new?.length)) {
      throw new Error("Use a nonempty command. include_new requires save=true.");
    }
    if (args.verify && (!trial.merge || args.save)) {
      throw new Error("Use verify=true only for a merged trial, without saving changes.");
    }
    const decision = await ctx.approval.request({
      agent: exec.agent, callId: exec.callId, signal, toolName: "hocket_run",
      reason: `Run outside the DSH sandbox as the hocketd user on trial ${trial.name} ${trial.revision}? ` +
        `${args.save ? "Save tracked edits and " + JSON.stringify(args.include_new ?? []) : "Discard checkout writes"}.` +
        " Host side effects can persist." +
        (args.verify ? " A successful exit will mark this merged revision verified for human review." : "") +
        (edits ? "\nProposed edits:\n" + JSON.stringify(edits, null, 2) : "") +
        "\n" + args.command,
    });
    writable();
    if (decision !== "allowed-once") throw new Error("Hocket command was not approved.");
    // A failed, cancelled or interrupted recheck must not leave an earlier
    // approval usable. Plain reads (including a successful cat) never count.
    if (args.verify) await replace(id, resetChecks(trial));
    const task = await client.run(trial, args, signal);
    let current = trial;
    if (args.save && task.status.state === "completed") {
      const saved = task.workspace.saved;
      current = trialSchema.parse({ ...resetChecks(trial), revision: saved.revision, tree: saved.tree,
        omitted: saved.omitted_files });
      await replace(id, current);
    }
    const [stdout, stderr] = await Promise.all(["stdout", "stderr"].map(stream => client.log(task.id, stream, signal)));
    if (args.verify && task.status.state === "completed") {
      writable();
      current = trialSchema.parse({ ...trial, reviewed: false, merge: { ...trial.merge, verifiedTask: task.id } });
      await replace(id, current);
    }
    return { current, output: { task: task.id, state: task.status.state, revision: current.revision,
      omitted: current.omitted, stdout, stderr, error: task.status.error ?? "" } };
  }
}
