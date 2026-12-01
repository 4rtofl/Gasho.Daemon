import fs from "node:fs";
import path from "node:path";
// ../node_modules/@gasho/plugin-sdk/lib/daemon.js
/** Returns `def`; for TypeScript. */
function defineDaemonPlugin(def) {
	return def;
}
/** An error whose message is shown to the person as it is. Any other error shows as "処理に失敗しました". */
var PluginError = class extends Error {
	/** How gasho-daemon tells it apart (the class is the plugin's own copy, bundled into its daemon.js). */
	gashoPluginError = true;
	constructor(message) {
		super(message);
		this.name = "PluginError";
	}
};
// src/daemon/index.ts
var dataDir = "";
var daemon_default = defineDaemonPlugin({
	async start(ctx) {
		dataDir = ctx.dataDir;
		if (ctx.settings.failStart === true) throw new Error("start failed");
		ctx.emit("started", {
			settings: ctx.settings,
			folders: ctx.folders(),
			machine: ctx.machine
		});
	},
	async stop() {
		fs.writeFileSync(path.join(dataDir, "stopped"), String(process.pid));
	},
	async onSessionStop(ctx) {
		return {
			title: `done ${ctx.session.sessionId}`,
			body: ctx.session.cwd
		};
	},
	methods: {
		echo: (params, ctx) => ({
			params: params === void 0 ? "undefined" : params,
			settings: ctx.settings,
			session: ctx.session ?? null,
			folders: ctx.folders(),
			plugin: process.env.GASHO_PLUGIN
		}),
		nothing: () => void 0,
		nul: () => null,
		fail: () => {
			throw new PluginError("not like this");
		},
		crash: () => {
			throw new Error("boom");
		},
		wait: (_params, ctx) => new Promise((resolve) => {
			ctx.signal.addEventListener("abort", () => {
				fs.writeFileSync(path.join(dataDir, "aborted"), "1");
				resolve("aborted");
			});
		}),
		gh: async (params, ctx) => {
			try {
				return { ok: await ctx.github.read(params.args) };
			} catch (e) {
				const err = e;
				return {
					error: err.message,
					code: err.code ?? null,
					killed: err.killed ?? null,
					stdout: err.stdout ?? null
				};
			}
		},
		ghWrite: async (params, ctx) => (await ctx.github.write(params.args, { repo: "o/n" })).stdout,
		ghWriteInRead: async (_params, ctx) => {
			try {
				await ctx.github.write(["x"], { repo: "o/n" });
				return "written";
			} catch (e) {
				return e.message;
			}
		},
		emit: (params, ctx) => {
			const p = params;
			ctx.emit(p.topic, p.data, { retain: p.retain });
			return true;
		},
		exit: () => {
			setTimeout(() => process.exit(3), 10);
			return "exiting";
		}
	}
});
export { daemon_default as default };
