// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What run.ts measures. Each item starts what it needs itself and returns its measures; a measure's name ends with its
// unit (Ms, Kb, MBps, Bytes).
import { type ChildProcess, spawn } from "node:child_process";
import { createHash } from "node:crypto";
import fs from "node:fs";
import http from "node:http";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import { performance } from "node:perf_hooks";
import { createInterface } from "node:readline";
import { type Daemon, type Impl, type Options, REPO, sleep, tmp, withDaemon } from "./lib/daemon.ts";
import { repository, writeConversation } from "./lib/fixtures.ts";
import type { Hub } from "./lib/hub.ts";
import { cgroupOf, cgroupPeakKb, cpuMs, killAll, peakRssKb, pssKb } from "./lib/proc.ts";
import { median, percentile } from "./lib/stats.ts";

export interface Config {
  /** Round trips measured, after `warm` of them. */
  count: number;
  warm: number;
  /** How many MiB the terminal writes. */
  terminalMb: number;
  idleSecs: number;
  loadSecs: number;
  afterSecs: number;
  settleSecs: number;
  launches: number;
  component: string;
}

export const DEFAULTS: Config = {
  count: 3000,
  warm: 300,
  terminalMb: 256,
  idleSecs: 600,
  loadSecs: 60,
  afterSecs: 300,
  settleSecs: 10,
  launches: 5,
  component: path.join(os.homedir(), "repos/Gasho.Daemon-worktrees/exp-target/shim-test/daemon/wasm32-wasip3/release/gasho_wasm_probe.wasm"),
};

export type Measures = Record<string, number>;

async function timed(count: number, warm: number, once: (i: number) => Promise<unknown>): Promise<number[]> {
  const took: number[] = [];
  for (let i = 0; i < warm + count; i++) {
    const t = performance.now();
    await once(i);
    if (i >= warm) took.push(performance.now() - t);
  }
  return took;
}

const p = (name: string, xs: number[]): Measures => ({ [`${name}.p50Ms`]: percentile(xs, 50), [`${name}.p99Ms`]: percentile(xs, 99) });

/** The CPU time of the daemon (and the children it waited for) over `fn`. */
async function withCpu(d: Daemon, name: string, fn: () => Promise<Measures>): Promise<Measures> {
  const before = cpuMs(d.pid, true);
  const m = await fn();
  return { ...m, [`${name}.cpuMs`]: cpuMs(d.pid, true) - before };
}

/** Waits until the Gasho server is told of a `sessions` list that passes `test`, caused by `act`. */
async function listed(hub: Hub, test: (sessions: any[]) => boolean, act: () => void, ms = 60_000): Promise<void> {
  const got = hub.next((m) => m.type === "sessions" && test(m.sessions), ms, "sessions");
  act();
  await got;
}

/** Keeps the connection to the hook socket, as the round trips measure the daemon and not the connecting. */
const hookAgent = new http.Agent({ keepAlive: true });

/** POSTs a hook to the socket the hooks arrive on (hooks-<port>.sock in the state folder). */
function hook(d: Daemon, body: unknown): Promise<void> {
  return new Promise((resolve, reject) => {
    const req = http.request(
      { socketPath: path.join(d.stateDir, `hooks-${d.hookPort}.sock`), path: "/hooks", method: "POST", headers: { "content-type": "application/json" }, agent: hookAgent },
      (res) => {
        res.resume();
        res.on("end", () => (res.statusCode === 200 ? resolve() : reject(new Error(`POST /hooks answered ${res.statusCode}`))));
      },
    );
    req.on("error", reject);
    req.end(JSON.stringify(body));
  });
}

function control(d: Daemon, request: unknown): Promise<Record<string, unknown>> {
  return new Promise((resolve, reject) => {
    const socket = net.connect(path.join(d.stateDir, "control.sock"));
    let text = "";
    socket.on("data", (x) => (text += String(x)));
    socket.on("error", reject);
    socket.on("close", () => {
      try {
        resolve(JSON.parse(text));
      } catch {
        reject(new Error(`the control socket answered ${JSON.stringify(text.slice(0, 200))}`));
      }
    });
    socket.write(`${JSON.stringify(request)}\n`);
  });
}

/** `gasho-daemon mcp` kept running: ask() sends one request and waits for its answer. */
function mcp(d: Daemon, args: string[]) {
  const proc: ChildProcess = spawn(d.program, ["mcp", ...args], { cwd: d.dir, env: d.env, stdio: ["pipe", "pipe", "ignore"] });
  const waiting = new Map<number, (v: any) => void>();
  createInterface({ input: proc.stdout! }).on("line", (l) => {
    const v = JSON.parse(l);
    waiting.get(v.id)?.(v);
    waiting.delete(v.id);
  });
  let id = 0;
  return {
    ask(method: string, params?: unknown): Promise<any> {
      const n = ++id;
      return new Promise((resolve, reject) => {
        const late = setTimeout(() => reject(new Error(`mcp did not answer ${method}`)), 30_000);
        waiting.set(n, (v) => (clearTimeout(late), v.error ? reject(new Error(JSON.stringify(v.error))) : resolve(v.result)));
        proc.stdin!.write(`${JSON.stringify({ jsonrpc: "2.0", id: n, method, params })}\n`);
      });
    },
    pid: proc.pid!,
    end() {
      proc.kill("SIGKILL");
    },
  };
}

export async function launch(d: Daemon, hub: Hub, name: string): Promise<string> {
  const r = await hub.ask({ type: "session.launch", cwd: d.work, name, trust: true }, "command.result", 90_000);
  if (!r.result?.ok || !r.result.sessionId) throw new Error(`session.launch failed: ${JSON.stringify(r.result)}`);
  return r.result.sessionId;
}

/** Sessions started outside Gasho, each with a process of its own, waited for in the list. */
export async function outside(d: Daemon, hub: Hub, n: number): Promise<number[]> {
  const pids = Array.from({ length: n }, () => d.sleeper());
  await listed(hub, (s) => s.length >= n, () => pids.forEach((pid, i) => d.session({ pid, sessionId: `outside-${i}`, name: `外 ${i}` })));
  return pids;
}

/** withDaemon for a measurement: one whose gasho-daemon ended measured nothing. */
function measured(impl: Impl, opts: Options, fn: (d: Daemon, hub: Hub, startMs: number) => Promise<Measures>): Promise<Measures> {
  return withDaemon(impl, opts, async (d, hub, startMs) => {
    const m = await fn(d, hub, startMs);
    if (d.ended) throw new Error(`gasho-daemon ended during the measurement: ${d.log.slice(-500).replace(/\n/g, " ")}`);
    return m;
  });
}

async function transcript(impl: Impl, mb: number): Promise<Measures> {
  // The daemon looks for the file at its next look at the sessions: often, so that the wait is little of openMs.
  return measured(impl, { env: { GASHO_POLL_MS: "200" } }, async (d, hub) => {
    const id = "00000000-0000-4000-8000-000000000001";
    const file = writeConversation(d.claudeDir, d.work, id, mb * 1024 * 1024);
    // Aside until the session is listed, so that the first page asked for is what reads it.
    fs.renameSync(file, `${file}.aside`);
    const name = `transcript${mb}`;
    await listed(hub, (s) => s.some((x) => x.sessionId === id), () => d.session({ pid: d.sleeper(), sessionId: id }));
    return withCpu(d, name, async () => {
      const get = async (before?: number) => {
        const t = performance.now();
        const page = await hub.ask({ type: "transcript.get", sessionId: id, limit: 50, ...(before === undefined ? {} : { before }) }, "transcript.page", 300_000);
        return { ms: performance.now() - t, start: Number(page.start), entries: Number(page.entries?.length ?? 0), error: String(page.error ?? "") };
      };
      fs.renameSync(`${file}.aside`, file);
      const opened = performance.now();
      let first = await get();
      while (!first.entries) {
        if (performance.now() - opened > 300_000) throw new Error(`no page of the conversation: ${first.error}`);
        await sleep(10);
        first = await get();
      }
      const openMs = performance.now() - opened;
      const older: number[] = [];
      let start = first.start;
      for (let i = 0; i < 20 && start > 0; i++) {
        const r = await get(start);
        older.push(r.ms);
        start = r.start;
      }
      return { [`${name}.openMs`]: openMs, [`${name}.olderMs`]: median(older), [`${name}.pssKb`]: pssKb(d.pid) };
    });
  });
}

/** MiB/s of the output of a program through gasho-terminal-host to one viewer, and the host's memory. */
async function terminal(impl: Impl, c: Config): Promise<Measures> {
  const dir = tmp("gbt-");
  const host = path.join(impl.bin, "gasho-terminal-host");
  const socket = path.join(dir, "s.sock");
  const bytes = c.terminalMb * 1024 * 1024;
  fs.writeFileSync(
    path.join(dir, "c.json"),
    JSON.stringify({ name: "bench", socket, file: "/bin/sh", args: ["-c", `read x; yes ${"a".repeat(99)} | head -c ${bytes}; sleep 1`], cwd: dir, env: { PATH: "/usr/bin:/bin", HOME: dir }, cols: 120, rows: 40 }),
  );
  const proc = spawn(host, [path.join(dir, "c.json")], { cwd: dir, env: { PATH: "/usr/bin:/bin", HOME: dir }, stdio: "ignore" });
  // Cleared also when the measurement fails, or they keep the process running.
  let sample: NodeJS.Timeout | undefined;
  let late: NodeJS.Timeout | undefined;
  try {
    let viewer: net.Socket | undefined;
    for (let i = 0; !viewer; i++) {
      viewer = await new Promise<net.Socket | undefined>((r) => {
        const s = net.connect(socket, () => r(s));
        s.on("error", () => r(undefined));
      });
      if (!viewer && i > 500) throw new Error("gasho-terminal-host made no socket");
      if (!viewer) await sleep(10);
    }
    let began = 0;
    let got = 0;
    let lastAt = 0;
    let peakPss = 0;
    const before = cpuMs(proc.pid!);
    sample = setInterval(() => (peakPss = Math.max(peakPss, pssKb(proc.pid!))), 100);
    const done = new Promise<void>((resolve, reject) => {
      let tail = "";
      late = setTimeout(() => reject(new Error("the terminal's program did not end in 180 s")), 180_000);
      viewer!.on("data", (x) => {
        got += x.length;
        // The end of the output is the last data before the program's second of sleep.
        const now = performance.now();
        if (began) lastAt = now;
        tail = (tail + x.subarray(-200).toString()).slice(-200);
        if (tail.includes('"exit":')) {
          clearTimeout(late);
          resolve();
        }
      });
      viewer!.on("close", () => (clearTimeout(late), resolve()));
    });
    // Rejected while the loop below still waits: awaited there, not an unhandled rejection that ends the process.
    done.catch(() => undefined);
    let outputEnd = 0;
    viewer.write(`${JSON.stringify({ op: "attach", cols: 120, rows: 40 })}\n`);
    await sleep(300);
    got = 0;
    began = performance.now();
    viewer.write(`${JSON.stringify({ in: "\r" })}\n`);
    // Quiet for 0.5 s within the program's sleep: the output has ended.
    while (!outputEnd) {
      await sleep(50);
      if (lastAt && performance.now() - lastAt > 500) outputEnd = lastAt;
      if (performance.now() - began > 180_000) throw new Error("the output did not end in 180 s");
    }
    await done;
    clearInterval(sample);
    const cpu = cpuMs(proc.pid!) || NaN;
    viewer.destroy();
    if (got < bytes / 100) throw new Error(`the viewer got ${got} bytes of ${bytes}`);
    return {
      "terminal.MBps": c.terminalMb / ((outputEnd - began) / 1000),
      "terminal.pssKb": peakPss,
      "terminal.sentBytes": got,
      ...(Number.isNaN(cpu) ? {} : { "terminal.cpuMs": cpu - before }),
    };
  } finally {
    clearInterval(sample);
    clearTimeout(late);
    proc.kill("SIGKILL");
    killAll(dir);
    fs.rmSync(dir, { recursive: true, force: true });
  }
}

/** What each kind of process of the daemon's folder uses. */
export function memory(d: Daemon): { daemon: number; hosts: number[]; agents: number[] } {
  const hosts: number[] = [];
  const agents: number[] = [];
  for (const x of d.processes()) {
    if (x.pid === d.proc?.pid) continue;
    if (x.cmdline[0]?.endsWith("gasho-terminal-host")) hosts.push(pssKb(x.pid));
    else if (x.cmdline.includes("mock-agent")) agents.push(pssKb(x.pid));
  }
  return { daemon: pssKb(d.pid), hosts, agents };
}

const sum = (xs: number[]) => xs.reduce((a, b) => a + b, 0);

async function idleMemory(impl: Impl, c: Config, n: number): Promise<Measures> {
  return measured(impl, {}, async (d, hub) => {
    for (let i = 0; i < n; i++) await launch(d, hub, `s${i}`);
    await sleep(c.settleSecs * 1000);
    const m = memory(d);
    if (m.hosts.length !== n) throw new Error(`${m.hosts.length} terminal hosts for ${n} sessions`);
    const name = `idle${n}`;
    return {
      [`${name}.daemonPssKb`]: m.daemon,
      ...(n ? { [`${name}.hostPssKb`]: median(m.hosts), [`${name}.hostsPssKb`]: sum(m.hosts), [`${name}.agentsPssKb`]: sum(m.agents) } : {}),
    };
  });
}

/** Hooks, pages of a conversation and git graphs, one after the other, until `until`. */
export async function mixedRound(d: Daemon, hub: Hub, ids: { conversation: string; repo: string }, i: number): Promise<void> {
  for (let k = 0; k < 20; k++) await hook(d, { hook_event_name: k % 2 ? "PostToolUse" : "PreToolUse", session_id: ids.conversation, cwd: d.work, tool_name: "Bash", tool_input: { command: `echo ${i}` } });
  const page = await hub.ask({ type: "transcript.get", sessionId: ids.conversation, limit: 50 }, "transcript.page");
  if (page.error) throw new Error(page.error);
  const graph = await hub.ask({ type: "git.graph.get", sessionId: ids.repo }, "git.graph");
  if (graph.error) throw new Error(graph.error);
  await control(d, { op: "daemon.status" });
}

/** A conversation of 10 MiB and a repository, each with a session. */
export async function mixedSetup(d: Daemon, hub: Hub): Promise<{ conversation: string; repo: string }> {
  const conversation = "00000000-0000-4000-8000-000000000010";
  const repo = "00000000-0000-4000-8000-000000000011";
  const repoDir = path.join(d.dir, "repo");
  repository(repoDir);
  writeConversation(d.claudeDir, d.work, conversation, 10 * 1024 * 1024);
  await listed(hub, (s) => s.length >= 2, () => {
    d.session({ pid: d.sleeper(), sessionId: conversation });
    d.session({ pid: d.sleeper(), sessionId: repo, cwd: repoDir });
  });
  return { conversation, repo };
}

export const ITEMS: Record<string, (impl: Impl, c: Config) => Promise<Measures>> = {
  async startup(impl, c) {
    return measured(impl, {}, async (d, _hub, first) => {
      await sleep(Math.min(2, c.settleSecs) * 1000);
      return { "startup.helloMs": first, "startup.cpuMs": cpuMs(d.pid, true), "startup.peakRssKb": peakRssKb(d.pid) };
    });
  },

  async hooks(impl, c) {
    return measured(impl, {}, async (d, hub) =>
      withCpu(d, "hooks", async () => {
        const body = (i: number) => ({ hook_event_name: "PreToolUse", session_id: "s1", cwd: d.work, tool_name: "Bash", tool_input: { command: `echo ${i}` } });
        const answered = await timed(c.count, c.warm, (i) => hook(d, body(i)));
        const relayed = await timed(c.count, c.warm, async (i) => {
          const got = hub.next("hook");
          await hook(d, body(i));
          await got;
        });
        // As Claude Code runs a hook: the command `hooks relay <url>`, a process each time.
        const url = `http://127.0.0.1:${d.hookPort}/hooks`;
        const command = await timed(Math.ceil(c.count / 10), Math.ceil(c.warm / 10), async (i) => {
          const got = hub.next("hook");
          const r = await d.cli(["hooks", "relay", url], JSON.stringify(body(i)));
          if (r.code !== 0) throw new Error(`hooks relay ended with ${r.code}: ${r.stderr}`);
          await got;
        });
        return { ...p("hooks", answered), ...p("hooksToHub", relayed), ...p("hooksRelay", command) };
      }),
    );
  },

  async control(impl, c) {
    return measured(impl, {}, async (d) =>
      withCpu(d, "control", async () => p("control", await timed(c.count, c.warm, () => control(d, { op: "daemon.status" })))),
    );
  },

  async mcp(impl, c) {
    return measured(impl, {}, async (d) => {
      const server = mcp(d, ["--tools", "steps,visuals,g2rusl"]);
      try {
        await server.ask("initialize", { protocolVersion: "2025-06-18", capabilities: {}, clientInfo: { name: "bench", version: "1" } });
        const list = await timed(c.count, c.warm, () => server.ask("tools/list"));
        const source = fs.readFileSync(path.join(REPO, "daemon/src/mock_agents/scenarios/g2-draw.g2"), "utf8");
        const before = cpuMs(server.pid);
        const check = await timed(Math.ceil(c.count / 10), Math.ceil(c.warm / 10), async () => {
          const r = await server.ask("tools/call", { name: "g2_check", arguments: { source } });
          if (r.isError) throw new Error(`g2_check: ${JSON.stringify(r.content).slice(0, 300)}`);
        });
        return { ...p("mcp", list), ...p("g2check", check), "g2check.cpuMs": cpuMs(server.pid) - before, "mcp.pssKb": pssKb(server.pid) };
      } finally {
        server.end();
      }
    });
  },

  transcript10: (impl) => transcript(impl, 10),
  transcript100: (impl) => transcript(impl, 100),

  async sessions(impl, c) {
    return measured(impl, {}, async (d, hub) => {
      const began = performance.now();
      const pids = await outside(d, hub, 100);
      const appearMs = performance.now() - began;
      await sleep(c.settleSecs * 1000);
      return withCpu(d, "sessions", async () => {
        // The status, which Claude Code's file changes at once; a name waits for the next `claude agents --json`.
        const took = await timed(30, 2, async (i) => {
          const status = i % 2 ? "idle" : "busy";
          await listed(hub, (s) => s.some((x) => x.sessionId === "outside-7" && x.status === status), () => d.session({ pid: pids[7]!, sessionId: "outside-7", name: "外 7", status }));
        });
        return { "sessions.appear100Ms": appearMs, ...p("sessions.update", took), "sessions.pssKb": pssKb(d.pid) };
      });
    });
  },

  async launch(impl, c) {
    return measured(impl, {}, async (d, hub) => {
      // The first is left out: it reads the programs from the disk.
      const took = await timed(c.launches, 1, async (i) => {
        await launch(d, hub, `s${i}`);
      });
      return { "launch.p50Ms": median(took), "launch.pssKb": pssKb(d.pid) };
    });
  },

  async git(impl, c) {
    return measured(impl, {}, async (d, hub) => {
      const ids = await mixedSetup(d, hub);
      return withCpu(d, "git", async () => {
        const took = await timed(Math.min(30, c.count), 3, async () => {
          const g = await hub.ask({ type: "git.graph.get", sessionId: ids.repo }, "git.graph");
          if (g.error) throw new Error(g.error);
        });
        return p("git.graph", took);
      });
    });
  },

  terminal,

  async wasm(impl, c) {
    if (!fs.existsSync(c.component)) throw new Error(`no component at ${c.component} (--component)`);
    const bytes = fs.readFileSync(c.component);
    const sha256 = createHash("sha256").update(bytes).digest("hex");
    return measured(impl, {}, async (d, hub) => {
      const entry = { id: "probe", hash: "0000000000000000", run: true, settings: {}, wasm: { api: "2.3", components: [{ part: "daemon", sha256, size: bytes.length }] } };
      hub.components.set(sha256, bytes);
      const load = async () => {
        const running = hub.next(
          (m) => m.type === "plugin.status" && m.plugins.some((x: any) => x.id === "probe" && (x.state === "running" || x.state === "failed")),
          180_000,
          "plugin.status",
        );
        const t = performance.now();
        hub.send({ type: "plugins", plugins: [entry] });
        const s = (await running).plugins.find((x: any) => x.id === "probe");
        if (s.state !== "running") throw new Error(`the component failed: ${s.error}`);
        return performance.now() - t;
      };
      const firstMs = await load();
      await d.stop();
      await d.start(hub);
      const secondMs = await load();
      const calls = await timed(c.count, c.warm, async () => {
        const r = await hub.ask({ type: "plugin.request", plugin: "probe", method: "echo", params: { bench: true }, timeoutMs: 30_000 }, "plugin.response");
        if (r.error) throw new Error(r.error);
      });
      return { "wasm.firstLoadMs": firstMs, "wasm.secondLoadMs": secondMs, ...p("wasm.call", calls), "wasm.pssKb": pssKb(d.pid) };
    });
  },

  idle0: (impl, c) => idleMemory(impl, c, 0),
  idle20: (impl, c) => idleMemory(impl, c, 20),
  idle100: (impl, c) => idleMemory(impl, c, 100),

  async load(impl, c) {
    return measured(impl, { scope: true }, async (d, hub) => {
      const cgroup = cgroupOf(d.pid);
      if (!cgroup.endsWith(".scope")) throw new Error(`gasho-daemon is not in a scope of its own (${cgroup})`);
      const ids = await mixedSetup(d, hub);
      for (let i = 0; i < 5; i++) await launch(d, hub, `s${i}`);
      const until = performance.now() + c.loadSecs * 1000;
      let rounds = 0;
      const before = cpuMs(d.pid, true);
      while (performance.now() < until) await mixedRound(d, hub, ids, rounds++);
      const cpu = cpuMs(d.pid, true) - before;
      const peak = cgroupPeakKb(cgroup);
      const daemonPeak = peakRssKb(d.pid);
      await sleep(c.afterSecs * 1000);
      const m = memory(d);
      if (m.hosts.length !== 5) throw new Error(`${m.hosts.length} terminal hosts for 5 sessions after the load`);
      return {
        "load.cgroupPeakKb": peak,
        "load.daemonPeakRssKb": daemonPeak,
        "load.cpuMsPerRound": cpu / rounds,
        "load.afterDaemonPssKb": m.daemon,
        "load.afterHostsPssKb": sum(m.hosts),
        "load.afterAgentsPssKb": sum(m.agents),
      };
    });
  },

  async idlecpu(impl, c) {
    return measured(impl, {}, async (d, hub) => {
      await outside(d, hub, 20);
      await sleep(c.settleSecs * 1000);
      const before = cpuMs(d.pid, true);
      await sleep(c.idleSecs * 1000);
      return { "idlecpu.cpuMs": cpuMs(d.pid, true) - before };
    });
  },

  async sizes(impl) {
    const out: Measures = {};
    for (const x of ["gasho-daemon", "gasho-terminal-host", "gasho-plugin-host"]) {
      const file = path.join(impl.bin, x);
      if (fs.existsSync(file)) out[`sizes.${x}.Bytes`] = fs.statSync(file).size;
    }
    return out;
  },
};
