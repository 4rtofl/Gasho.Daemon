// A daemon part for the tests of gasho-daemon (Rust): each method shows one thing it says over fd 3.
import fs from "node:fs";
import path from "node:path";
import { defineDaemonPlugin, PluginError } from "@gasho/plugin-sdk/daemon";

let dataDir = "";

export default defineDaemonPlugin({
  async start(ctx) {
    dataDir = ctx.dataDir;
    if (ctx.settings.failStart === true) throw new Error("start failed");
    ctx.emit("started", { settings: ctx.settings, folders: ctx.folders(), machine: ctx.machine });
  },
  async stop() {
    fs.writeFileSync(path.join(dataDir, "stopped"), String(process.pid));
  },
  async onSessionStop(ctx) {
    return { title: `done ${ctx.session.sessionId}`, body: ctx.session.cwd };
  },
  methods: {
    echo: (params, ctx) => ({
      params: params === undefined ? "undefined" : params,
      settings: ctx.settings,
      session: ctx.session ?? null,
      folders: ctx.folders(),
      plugin: process.env.GASHO_PLUGIN,
    }),
    nothing: () => undefined,
    nul: () => null,
    fail: () => {
      throw new PluginError("not like this");
    },
    crash: () => {
      throw new Error("boom");
    },
    wait: (_params, ctx) =>
      new Promise((resolve) => {
        ctx.signal.addEventListener("abort", () => {
          fs.writeFileSync(path.join(dataDir, "aborted"), "1");
          resolve("aborted");
        });
      }),
    gh: async (params, ctx) => {
      try {
        return { ok: await ctx.github.read((params as { args: string[] }).args) };
      } catch (e) {
        const err = e as Error & Record<string, unknown>;
        return { error: err.message, code: err.code ?? null, killed: err.killed ?? null, stdout: err.stdout ?? null };
      }
    },
    ghWrite: async (params, ctx) => (await ctx.github.write((params as { args: string[] }).args, { repo: "o/n" })).stdout,
    ghWriteInRead: async (_params, ctx) => {
      try {
        await ctx.github.write(["x"], { repo: "o/n" });
        return "written";
      } catch (e) {
        return (e as Error).message;
      }
    },
    emit: (params, ctx) => {
      const p = params as { topic: string; data: unknown; retain?: boolean };
      ctx.emit(p.topic, p.data, { retain: p.retain });
      return true;
    },
    exit: () => {
      setTimeout(() => process.exit(3), 10);
      return "exiting";
    },
  },
});
