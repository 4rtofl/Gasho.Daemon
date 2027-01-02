// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Breaks things around a gasho-daemon and records what it does, as yes/no answers. What the Rust gasho-daemon does is
// what is expected (faults-expected.json, written with --record).
//
//   node bench/faults.ts --impl <name>=<folder> [--only <fault>,…] [--record]
import { execFile, spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { parseArgs } from "node:util";
import { launch } from "./items.ts";
import { freePort, type Impl, parseImpl, sleep, tmp, withDaemon, type Daemon } from "./lib/daemon.ts";
import { conversation, projectDir } from "./lib/fixtures.ts";
import { Hub } from "./lib/hub.ts";

type Seen = Record<string, boolean | number | string>;

const ok = (p: Promise<unknown>) =>
  p.then(
    () => true,
    () => false,
  );
const answers = async (d: Daemon) => (await d.cli(["session", "list"], "", 15_000)).code === 0;

const hookBody = { hook_event_name: "Stop", session_id: "s1", cwd: "/x", last_assistant_message: "x".repeat(2000) };
async function relayed(d: Daemon): Promise<boolean> {
  return (await d.cli(["hooks", "relay", `http://127.0.0.1:${d.hookPort}/hooks`], JSON.stringify(hookBody), 15_000)).code === 0;
}

const FAULTS: Record<string, (impl: Impl) => Promise<Seen>> = {
  async hubDisconnect(impl) {
    return withDaemon(impl, {}, async (d, hub) => {
      hub.refuse = true;
      hub.conn?.destroy();
      await sleep(3000);
      const whileDown = { alive: !d.ended, answersWhileDown: await answers(d), hookAnsweredWhileDown: await relayed(d) };
      const hello = ok(hub.next("hello", 120_000));
      hub.refuse = false;
      return { ...whileDown, reconnected: await hello };
    });
  },

  async slowHub(impl) {
    return withDaemon(impl, {}, async (d, hub) => {
      let got = 0;
      hub.onMessage = (m) => m.type === "hook" && got++;
      hub.conn?.pause();
      let answered = true;
      for (let i = 0; i < 200; i++) answered &&= await relayed(d);
      const during = { alive: !d.ended, hooksAnswered: answered, answers: await answers(d) };
      hub.conn?.resume();
      await sleep(5000);
      return { ...during, hooksDelivered: got };
    });
  },

  async brokenFromHub(impl) {
    return withDaemon(impl, {}, async (d, hub) => {
      for (const text of ["{broken", "[]", "null", "12", '{"type":"nope"}', '{"type":"transcript.get"}', '{"type":7}', `{"type":"plugins","plugins":"x"}`, "a".repeat(1 << 20)]) {
        hub.conn?.sendText(text);
        await sleep(100);
      }
      await sleep(1000);
      const alive = !d.ended;
      const page = await ok(hub.ask({ type: "transcript.get", sessionId: "none", limit: 1 }, "transcript.page", 15_000));
      const connections = hub.connections;
      // Bytes that are no WebSocket frame.
      const hello = ok(hub.next("hello", 120_000));
      hub.conn?.sendRaw(Buffer.from([0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff]));
      return { alive, stillAnswersHub: page, connectionsBefore: connections, reconnectsAfterBadFrame: await hello, aliveAfter: !d.ended };
    });
  },

  async truncatedTranscript(impl) {
    return withDaemon(impl, {}, async (d, hub) => {
      const id = "00000000-0000-4000-8000-000000000001";
      const dir = path.join(d.claudeDir, "projects", projectDir(d.work));
      fs.mkdirSync(dir, { recursive: true });
      const lines = conversation(id, d.work, 20_000).trimEnd().split("\n");
      const whole = lines.length;
      lines.splice(2, 0, "{not JSON", '{"type":"user"}', "");
      // The last line is cut in the middle of a character.
      fs.writeFileSync(path.join(dir, `${id}.jsonl`), Buffer.concat([Buffer.from(`${lines.join("\n")}\n{"type":"user","message":{"content":"`), Buffer.from([0xe3, 0x81])]));
      const listed = hub.next((m) => m.type === "sessions" && m.sessions.some((s: any) => s.sessionId === id), 30_000, "sessions");
      d.session({ pid: d.sleeper(), sessionId: id });
      await listed;
      const page = await hub.ask({ type: "transcript.get", sessionId: id, limit: 200 }, "transcript.page", 30_000);
      return { alive: !d.ended, error: page.error ?? "", entries: page.entries?.length ?? 0, allWholeLines: (page.entries?.length ?? 0) === whole };
    });
  },

  async killedDaemon(impl) {
    return withDaemon(impl, {}, async (d, hub) => {
      const id = await launch(d, hub, "kill");
      const hosts = () => d.processes().filter((p) => p.cmdline[0]?.endsWith("gasho-terminal-host")).length;
      await d.stop("SIGKILL");
      await sleep(2000);
      const survived = hosts() === 1;
      const listed = ok(hub.next((m) => m.type === "sessions" && m.sessions.some((s: any) => s.sessionId === id && s.managed), 60_000, "sessions"));
      await d.start(hub);
      return { hostSurvived: survived, restarted: true, listedAgain: await listed, hostsAfter: hosts() };
    });
  },

  async agentExit(impl) {
    return withDaemon(impl, {}, async (d, hub) => {
      const id = await launch(d, hub, "exit");
      await sleep(3000);
      const agent = d.processes().find((p) => p.cmdline.includes("mock-agent") && p.pid !== d.pid);
      if (!agent) throw new Error("no agent process");
      let last: any[] | undefined;
      hub.onMessage = (m) => {
        if (m.type === "sessions") last = m.sessions;
      };
      process.kill(agent.pid, "SIGKILL");
      await sleep(10_000);
      const s = last?.find((x) => x.sessionId === id);
      return {
        alive: !d.ended,
        toldOfChange: last !== undefined,
        status: s ? String(s.status) : "gone",
        hostGone: !d.processes().some((p) => p.cmdline[0]?.endsWith("gasho-terminal-host")),
      };
    });
  },

  /** In a container, with the state folder on a tmpfs of 2 MiB that is then filled. */
  async diskFull(impl) {
    const image = process.env.BENCH_DOCKER_IMAGE ?? "golang:1.27";
    if (spawnSync("docker", ["image", "inspect", image]).status !== 0) return { skipped: `no docker image ${image}` };
    const hub = await Hub.create();
    const dir = tmp("gbd-");
    const name = path.basename(dir);
    // The container shares the host's network: a port of its own, so that two of these can run at once.
    const port = await freePort();
    // Never synchronous: the fake Gasho server is this process.
    const docker = (...args: string[]) =>
      new Promise<{ status: number; stdout: string; stderr: string }>((resolve) =>
        execFile("docker", args, { encoding: "utf8", timeout: 60_000 }, (e, stdout, stderr) => resolve({ status: e ? Number(e.code ?? 1) || 1 : 0, stdout, stderr })),
      );
    const inside = (script: string) => docker("exec", name, "sh", "-c", script);
    try {
      const env = { HOME: "/tmp/home", GASHO_DAEMON_CONFIG: "/state/daemon.json", GASHO_DAEMON_HOME: "/tmp/layout", GASHO_HOOK_PORT: String(port), GASHO_CLAUDE_BIN: "/bin/false", GASHO_CODEX_BIN: "/bin/false", GASHO_GH_BIN: "/bin/false", GASHO_DAEMON_RELEASES: "http://127.0.0.1:9/releases" };
      const run = await docker(...["run", "-d", "--name", name, "--network", "host", "--pull", "never", "--memory", "1g", "--tmpfs", "/state:size=2m,mode=1777", "-v", `${impl.bin}:/impl:ro`, ...Object.entries(env).flatMap(([k, v]) => ["-e", `${k}=${v}`]), image, "sleep", "600"]);
      if (run.status !== 0) throw new Error(`docker run: ${run.stderr}`);
      const reg = await inside(`/impl/gasho-daemon register --server ${hub.url} --code ABCD-EFGH --name full`);
      if (reg.status !== 0) throw new Error(`register in the container: ${reg.stderr}`);
      const hello = hub.next("hello", 30_000);
      await docker("exec", "-d", name, "sh", "-c", "exec /impl/gasho-daemon run > /tmp/run.log 2>&1");
      await hello.catch(async (e) => {
        const log = await inside("tail -c 500 /tmp/run.log");
        throw new Error(`${e.message}: ${log.stdout.replace(/\n/g, " ")}`);
      });
      const running = async () => (await inside("grep -q '^gasho-daemon' /proc/[0-9]*/comm 2>/dev/null")).status === 0;
      await inside("dd if=/dev/zero of=/state/fill bs=1k 2>/dev/null; true");
      const hook = async () => (await inside(`echo '${JSON.stringify({ hook_event_name: "Stop", session_id: "s1" })}' | timeout 15 /impl/gasho-daemon hooks relay http://127.0.0.1:${port}/hooks`)).status === 0;
      const list = async () => (await inside("timeout 15 /impl/gasho-daemon session list")).status === 0;
      hub.send({ type: "machine.name", name: "full" });
      await sleep(3000);
      const full = { aliveWhenFull: await running(), hookWhenFull: await hook(), answersWhenFull: await list() };
      await inside("rm /state/fill");
      await sleep(1000);
      return { ...full, aliveAfter: await running(), answersAfter: await list() };
    } finally {
      await docker("rm", "-f", name);
      fs.rmSync(dir, { recursive: true, force: true });
      await hub.close();
    }
  },
};

const { values } = parseArgs({ options: { impl: { type: "string" }, only: { type: "string" }, record: { type: "boolean", default: false }, out: { type: "string" } } });
if (!values.impl) {
  console.error(`usage: node bench/faults.ts --impl <name>=<folder> [--only <fault>,…] [--record]\nfaults: ${Object.keys(FAULTS).join(" ")}`);
  process.exit(2);
}
const impl = parseImpl(values.impl);
const expectedFile = path.join(import.meta.dirname, "faults-expected.json");
const expected: Record<string, Seen> = fs.existsSync(expectedFile) ? JSON.parse(fs.readFileSync(expectedFile, "utf8")) : {};
let differing = 0;
const results: Record<string, { seen: Seen; matches: boolean }> = {};
for (const name of values.only ? values.only.split(",") : Object.keys(FAULTS)) {
  let seen: Seen;
  try {
    seen = await FAULTS[name]!(impl);
  } catch (e) {
    seen = { failed: String(e instanceof Error ? e.message : e).split("\n")[0]! };
  }
  console.log(`${name}: ${JSON.stringify(seen)}`);
  results[name] = { seen, matches: JSON.stringify(seen) === JSON.stringify(expected[name]) };
  if (values.out) {
    fs.mkdirSync(path.dirname(path.resolve(values.out)), { recursive: true });
    fs.writeFileSync(values.out, `${JSON.stringify({ impl, expected, results }, null, 2)}\n`);
  }
  if (values.record) expected[name] = seen;
  else if (!results[name].matches) {
    differing++;
    console.log(`  differs from the expected: ${JSON.stringify(expected[name])}`);
  }
}
if (values.record) fs.writeFileSync(expectedFile, `${JSON.stringify(expected, null, 2)}\n`);
process.exit(differing ? 1 : 0);
