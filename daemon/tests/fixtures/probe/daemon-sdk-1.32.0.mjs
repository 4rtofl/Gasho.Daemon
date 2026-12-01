import fs from "node:fs";
import path from "node:path";
import net from "node:net";
import { pathToFileURL } from "node:url";
import { spawn } from "node:child_process";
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
var dataDir$1 = "";
var daemon_default = defineDaemonPlugin({
	async start(ctx) {
		dataDir$1 = ctx.dataDir;
		if (ctx.settings.failStart === true) throw new Error("start failed");
		ctx.emit("started", {
			settings: ctx.settings,
			folders: ctx.folders(),
			machine: ctx.machine
		});
	},
	async stop() {
		fs.writeFileSync(path.join(dataDir$1, "stopped"), String(process.pid));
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
				fs.writeFileSync(path.join(dataDir$1, "aborted"), "1");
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
// ../node_modules/@gasho/plugin-sdk/lib/exec.js
var EXEC_TIMEOUT_MS = 3e4;
var EXEC_MAX_BUFFER = 8388608;
/** After SIGTERM, a command gets this long before SIGKILL. */
var EXEC_KILL_MS = 5e3;
/** Runs a command without a shell or a terminal, in a process group of its own (stopped as a whole). */
function exec(command, args, opts = {}, signal) {
	return new Promise((resolve, reject) => {
		if (typeof command !== "string" || !Array.isArray(args) || !args.every((a) => typeof a === "string")) {
			reject(/* @__PURE__ */ new Error("exec: give the command and its arguments as strings"));
			return;
		}
		const max = opts.maxBuffer ?? EXEC_MAX_BUFFER;
		const child = spawn(command, args, {
			cwd: opts.cwd,
			env: {
				...process.env,
				GH_PROMPT_DISABLED: "1",
				GIT_TERMINAL_PROMPT: "0",
				NO_COLOR: "1",
				...opts.env
			},
			stdio: [
				"ignore",
				"pipe",
				"pipe"
			],
			detached: true
		});
		const out = [];
		const err = [];
		let size = 0;
		let killed = false;
		let tooMuch = false;
		let killTimer;
		const stop = () => {
			if (killed || child.pid === void 0 || child.exitCode !== null) return;
			killed = true;
			try {
				process.kill(-child.pid, "SIGTERM");
			} catch {
				child.kill("SIGTERM");
			}
			killTimer = setTimeout(() => {
				try {
					if (child.pid !== void 0) process.kill(-child.pid, "SIGKILL");
				} catch {}
			}, EXEC_KILL_MS);
			killTimer.unref();
		};
		const timer = setTimeout(stop, opts.timeoutMs ?? EXEC_TIMEOUT_MS);
		const onAbort = () => stop();
		signal?.addEventListener("abort", onAbort, { once: true });
		const collect = (into) => (b) => {
			size += b.length;
			if (size > max) {
				tooMuch = true;
				stop();
				return;
			}
			into.push(b);
		};
		child.stdout?.on("data", collect(out));
		child.stderr?.on("data", collect(err));
		child.on("error", (e) => {
			clearTimeout(timer);
			signal?.removeEventListener("abort", onAbort);
			reject(Object.assign(/* @__PURE__ */ new Error(`${command}: ${e.message}`), {
				code: e.code,
				killed: false,
				stdout: "",
				stderr: ""
			}));
		});
		child.on("close", (code) => {
			clearTimeout(timer);
			if (killTimer) clearTimeout(killTimer);
			signal?.removeEventListener("abort", onAbort);
			const stdout = Buffer.concat(out).toString("utf8");
			const stderr = Buffer.concat(err).toString("utf8");
			if (code === 0 && !killed) {
				resolve({
					stdout,
					stderr
				});
				return;
			}
			const why = tooMuch ? "output too large" : killed ? "stopped (took too long or was aborted)" : `exit code ${code}`;
			reject(Object.assign(/* @__PURE__ */ new Error(`Command failed: ${command} ${args.join(" ")} (${why})\n${stderr}`), {
				code: code ?? void 0,
				killed,
				stdout,
				stderr
			}));
		});
	});
}
// ../node_modules/@gasho/plugin-sdk/lib/host.js
var given;
var socket;
var plugin = "?";
var machine = {
	id: "",
	name: ""
};
/**
* One object for the life of the process, its contents replaced when the settings change: what `start` got reads them
* as they are now, without waiting for a call.
*/
var settings = {};
var folders = [];
var dataDir = "";
var def;
var aborts = /* @__PURE__ */ new Map();
var asked = /* @__PURE__ */ new Map();
var nextAsk = 1;
var ending = false;
/** How long `stop` may take before this process ends anyway (as long as gasho-daemon waits). */
var STOP_MS = 5e3;
function send(m) {
	if (socket?.writable) socket.write(`${JSON.stringify(m)}\n`);
}
/** An error the person is shown as it is (what the plugin's PluginError is, made here). */
function userError(message) {
	return Object.assign(new Error(message), { gashoPluginError: true });
}
var log = (...args) => console.log(...args);
function takeSettings(next) {
	for (const key of Object.keys(settings)) delete settings[key];
	Object.assign(settings, next);
}
/** A topic of an event, at most (characters). */
var MAX_TOPIC = 100;
/** The data of an event, at most (as JSON, in bytes). */
var MAX_EVENT_BYTES = 262144;
/**
* The result of a call, at most (as JSON, in bytes). It goes to the Gasho server in one WebSocket message, which may be
* 16 MB at most (maxPayload): one over it closes the connection of the working server, and every session's with it.
*/
var MAX_RESULT_BYTES = 15728640;
/** ctx.emit: checks the event (a PluginError when it is not right) and hands it to gasho-daemon. */
function emit(topic, data, options) {
	if (typeof topic !== "string" || topic.length === 0 || topic.length > MAX_TOPIC || /[\u0000-\u001f]/.test(topic)) throw userError(`イベントの topic は、${MAX_TOPIC}文字までの文字列にしてください。`);
	let json;
	try {
		json = JSON.stringify(data);
	} catch {
		throw userError("イベントのデータを JSON にできません。");
	}
	if (json !== void 0 && Buffer.byteLength(json) > MAX_EVENT_BYTES) throw userError(`イベントのデータが大きすぎます（${MAX_EVENT_BYTES / 1024}KB まで）。`);
	send({
		t: "event",
		topic,
		data: json === void 0 ? null : JSON.parse(json),
		retain: options?.retain === true
	});
}
/** ctx.github of a call (`call`: its id), or of `start` (none): gh, run by gasho-daemon. */
function githubOf(call, signal) {
	const ask = (write) => (args, o = {}) => new Promise((resolve, reject) => {
		const id = nextAsk++;
		const onAbort = () => answer({
			ok: false,
			error: `gh ${args.join(" ")}: stopped (the call was aborted)`,
			killed: true,
			stdout: "",
			stderr: ""
		});
		const answer = (a) => {
			asked.delete(id);
			signal?.removeEventListener("abort", onAbort);
			if (a.ok) resolve({
				stdout: a.stdout,
				stderr: a.stderr
			});
			else {
				const { ok: _, error, user, ...rest } = a;
				reject(Object.assign(user ? userError(error) : new Error(error), rest));
			}
		};
		if (signal?.aborted) return onAbort();
		asked.set(id, answer);
		signal?.addEventListener("abort", onAbort, { once: true });
		const { repo, maxAgeSeconds, timeoutMs, maxBuffer } = o ?? {};
		send({
			t: "github",
			id,
			...call !== void 0 ? { call } : {},
			write,
			args,
			repo,
			maxAgeSeconds,
			timeoutMs,
			maxBuffer
		});
	});
	return {
		read: ask(false),
		write: ask(true)
	};
}
/** The session of a call, with `repo(path)`: its folder, or a repository gasho-daemon found inside it. */
function sessionOf(w) {
	const repos = w.repos.map((r) => ({
		path: r.path,
		dir: path.join(w.cwd, r.path),
		github: r.github,
		branch: r.branch
	}));
	return {
		...w,
		repos,
		repo(p) {
			if (p === void 0 || p === "") return {
				dir: w.cwd,
				github: w.github,
				branch: w.gitBranch
			};
			const r = repos.find((x) => x.path === p);
			if (!r) throw userError("このリポジトリは見つかりません。");
			return {
				dir: r.dir,
				github: r.github,
				branch: r.branch
			};
		}
	};
}
function baseContext() {
	return {
		machine,
		settings,
		dataDir,
		folders: () => [...folders],
		log,
		exec: (c, a, o) => exec(c, a, o),
		github: githubOf(),
		emit
	};
}
function isDefinition(d) {
	return typeof d === "object" && d !== null && typeof d.methods === "object" && d.methods !== null;
}
async function init(m) {
	plugin = m.plugin;
	machine = m.machine;
	takeSettings(m.settings);
	folders = m.local.folders;
	dataDir = m.local.dataDir;
	try {
		if (!isDefinition(given)) throw new Error("daemon.js does not export a plugin (export default defineDaemonPlugin({ methods }))");
		def = given;
		await def.start?.(baseContext());
		send({ t: "ready" });
	} catch (e) {
		send({
			t: "failed",
			error: e instanceof Error ? e.message : String(e)
		});
		setTimeout(() => process.exit(1), 100);
	}
}
async function call(m) {
	const controller = new AbortController();
	aborts.set(m.id, controller);
	takeSettings(m.settings);
	try {
		const method = def && Object.hasOwn(def.methods, m.method) ? def.methods[m.method] : void 0;
		if (!m.hook && typeof method !== "function") throw userError(`${plugin} に ${m.method} という処理はありません。`);
		const ctx = {
			...baseContext(),
			session: m.session ? sessionOf(m.session) : void 0,
			signal: controller.signal,
			exec: (c, a, o) => exec(c, a, o, controller.signal),
			github: githubOf(m.id, controller.signal)
		};
		const data = m.hook ? await def?.onSessionStop?.(ctx) : await method?.(m.params, ctx);
		const json = JSON.stringify(data);
		if (json !== void 0 && Buffer.byteLength(json) > MAX_RESULT_BYTES) throw userError(`${m.method} の答えが大きすぎます（JSON にして ${MAX_RESULT_BYTES / 1024 / 1024}MB まで）。`);
		send({
			t: "result",
			id: m.id,
			ok: true,
			data
		});
	} catch (e) {
		const user = e?.gashoPluginError === true;
		const error = e instanceof Error ? e.message : String(e);
		if (!user) console.error(`${m.method} failed:`, e);
		send({
			t: "result",
			id: m.id,
			ok: false,
			error,
			user
		});
	} finally {
		aborts.delete(m.id);
	}
}
/**
* Ends this process: the calls under way are aborted and the plugin's `stop` runs, for at most STOP_MS. Once only:
* gasho-daemon's "stop" and a signal sent to both may come one after the other.
*/
function end() {
	if (ending) return;
	ending = true;
	for (const a of aborts.values()) a.abort();
	setTimeout(() => process.exit(0), STOP_MS);
	(async () => {
		try {
			await def?.stop?.();
		} catch (e) {
			console.error("stop failed:", e);
		}
		process.exit(0);
	})();
}
function receive(m) {
	switch (m.t) {
		case "init":
			init(m);
			break;
		case "call":
			call(m);
			break;
		case "abort":
			aborts.get(m.id)?.abort();
			break;
		case "settings":
			takeSettings(m.settings);
			break;
		case "folders":
			folders = m.folders;
			break;
		case "github.result": {
			const { t: _, id, ...answer } = m;
			asked.get(id)?.(answer);
			break;
		}
		case "stop": end();
	}
}
/** A line from gasho-daemon: one message. */
function take(line) {
	if (!line.trim()) return;
	let m;
	try {
		m = JSON.parse(line);
	} catch {
		console.error("not a message of gasho-daemon:", line.slice(0, 200));
		return;
	}
	if (typeof m === "object" && m !== null) receive(m);
}
function serve() {
	try {
		socket = new net.Socket({
			fd: 3,
			readable: true,
			writable: true
		});
	} catch (e) {
		console.error(`daemon.js is run by gasho-daemon, which gives it a Unix socket at fd 3 (${e instanceof Error ? e.message : String(e)})`);
		process.exit(1);
	}
	socket.setEncoding("utf8");
	let head = "";
	socket.on("data", (chunk) => {
		let from = 0;
		for (let i = chunk.indexOf("\n"); i !== -1; i = chunk.indexOf("\n", from)) {
			take(head + chunk.slice(from, i));
			head = "";
			from = i + 1;
		}
		head += chunk.slice(from);
	});
	socket.on("error", () => void 0);
	socket.on("close", end);
	process.on("SIGTERM", end);
	process.on("SIGINT", end);
	for (const s of [process.stdout, process.stderr]) s.on("error", () => void 0);
	process.on("unhandledRejection", (e) => console.error("unhandled rejection:", e));
}
/** Whether Node.js runs this module's file itself, rather than importing it. */
function isMain(meta) {
	if (typeof meta.main === "boolean") return meta.main;
	try {
		return process.argv[1] !== void 0 && meta.url === pathToFileURL(fs.realpathSync(process.argv[1])).href;
	} catch {
		return false;
	}
}
/** Runs the daemon part `plugin` (daemon.js's default export) when Node.js runs daemon.js itself (`meta`: its import.meta). */
function runIfMain(plugin, meta) {
	if (!isMain(meta)) return;
	given = plugin;
	serve();
}
// \0gasho-daemon-entry
runIfMain(daemon_default, import.meta);
var _gasho_daemon_entry_default = daemon_default;
export { _gasho_daemon_entry_default as default };
