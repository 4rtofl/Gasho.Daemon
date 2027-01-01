// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Checks the terminals and the update of the direct way (docs/direct-connection.md) as a machine without a registration
// runs them: releases of two versions are served by a local HTTP server as gasho.4rtofl.org/daemon/ serves them
// (serve-releases.ts), the first is installed with its install.sh and runs as the service, and a screen connected to
// direct.sock, which this script is, has it update. CI runs it on macOS (launchd, .github/workflows/ci.yml) and on
// Windows (gasho-daemon-service, scripts/check-windows-as.ps1); on Linux it wants a user systemd. It installs into the
// machine's own home: run it in a container or on a runner, never at home.
//
//   - the screen is told the newer version, starts a session of the mock agents and types into a terminal
//   - the update to a version that does not start well (it is killed before its trial ends): the version before is back,
//     says so, and the direct way is open again, with the session and the terminal
//   - the update again: the newer version is confirmed, with the same session and the same shell in the terminal
//
//   node scripts/check-direct-update.ts <releases> <from> <to>
//
// <releases> holds <version>/, as check-update.sh takes it.
import { execFileSync, spawn } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import http from "node:http";
import type { Socket } from "node:net";
import os from "node:os";
import path from "node:path";

type Json = Record<string, any>;

const HOME = os.homedir();
const STATE = path.join(HOME, ".config/gasho");
const MAC = process.platform === "darwin";
const WINDOWS = process.platform === "win32";
const ROOT = WINDOWS ? path.join(process.env.LOCALAPPDATA!, "gasho/daemon") : path.join(HOME, ".local/share/gasho/daemon");
const BIN = WINDOWS ? path.join(ROOT, "current/gasho-daemon.exe") : path.join(HOME, ".local/bin/gasho-daemon");
const WAIT_MS = 120_000;
/** Long enough to end the new version while it is on trial. */
const TRIAL_MS = 15_000;

const sleep = (ms: number) => new Promise((done) => setTimeout(done, ms));

async function until<T>(what: string, f: () => T | undefined | false | Promise<T | undefined | false>): Promise<T> {
  const end = Date.now() + WAIT_MS;
  while (Date.now() < end) {
    const v = await f();
    if (v) return v;
    await sleep(50);
  }
  throw new Error(`timed out waiting for ${what}`);
}

function check(ok: unknown, what: string): asserts ok {
  if (!ok) throw new Error(what);
}

/** Where direct.sock is connected to: on Windows, it is a file that names the pipe. Undefined while there is none. */
function directSocket(): string | undefined {
  const file = path.join(STATE, "direct.sock");
  if (!WINDOWS) return file;
  try {
    return fs.readFileSync(file, "utf8").trim() || undefined;
  } catch {
    return undefined;
  }
}

/** A screen connected to direct.sock: a WebSocket by hand, as Node.js's own connects to no Unix socket. */
class Screen {
  machine: Json = {};
  latest: Json = {};
  closed = false;
  told: Json[] = [];
  private asked = 0;
  private readonly socket: Socket;
  private rest: Buffer;
  private text: Buffer[] = [];

  private constructor(socket: Socket, head: Buffer) {
    this.socket = socket;
    this.rest = head;
    socket.on("data", (d) => {
      this.rest = Buffer.concat([this.rest, d]);
      this.read();
    });
    socket.on("error", () => {});
    socket.on("close", () => (this.closed = true));
    this.read();
  }

  static connect(): Promise<Screen | undefined> {
    const socketPath = directSocket();
    if (!socketPath) return Promise.resolve(undefined);
    return new Promise((done) => {
      const req = http.request({
        socketPath,
        path: "/ws/client?operations=latest",
        headers: {
          host: "gasho",
          connection: "Upgrade",
          upgrade: "websocket",
          "sec-websocket-version": "13",
          "sec-websocket-key": crypto.randomBytes(16).toString("base64"),
        },
      });
      req.on("upgrade", (_, socket, head) => done(new Screen(socket as Socket, head)));
      req.on("response", () => done(undefined));
      req.on("error", () => done(undefined));
      req.end();
    });
  }

  /** Connects once the direct way is open, and has the snapshot. */
  static async open(): Promise<Screen> {
    const s = await until("the direct way to open", () => Screen.connect());
    await until("the snapshot", () => s.machine.id);
    return s;
  }

  private read(): void {
    for (;;) {
      if (this.rest.length < 2) return;
      let size = this.rest[1] & 127;
      let at = 2;
      if (size >= 126) {
        at = size === 126 ? 4 : 10;
        if (this.rest.length < at) return;
        size = size === 126 ? this.rest.readUInt16BE(2) : Number(this.rest.readBigUInt64BE(2));
      }
      if (this.rest.length < at + size) return;
      const [last, kind] = [this.rest[0] & 128, this.rest[0] & 15];
      const body = this.rest.subarray(at, at + size);
      this.rest = this.rest.subarray(at + size);
      if (kind === 8) this.socket.end();
      if (kind === 9) this.frame(10, body);
      if (kind > 2) continue;
      this.text.push(body);
      if (!last) continue;
      const m = JSON.parse(Buffer.concat(this.text).toString()) as Json;
      this.text = [];
      this.take(m);
    }
  }

  private take(m: Json): void {
    if (m.type === "snapshot") {
      this.machine = m.machines[0];
      this.latest = m.latest ?? {};
    } else if (m.type === "machine") this.machine = m.machine;
    else if (m.type === "latest") this.latest = m.latest;
    else this.told.push(m);
  }

  private frame(kind: number, body: Buffer): void {
    const mask = crypto.randomBytes(4);
    const head = body.length < 126 ? Buffer.from([128 | kind, 128 | body.length]) : Buffer.from([128 | kind, 254, body.length >> 8, body.length & 255]);
    this.socket.write(Buffer.concat([head, mask, body.map((b, i) => b ^ mask[i % 4])]));
  }

  say(m: Json): void {
    this.frame(1, Buffer.from(JSON.stringify(m)));
  }

  /** What is told that `is` says, once it is there. */
  wait(what: string, is: (m: Json) => boolean): Promise<Json> {
    return until(what, () => {
      const i = this.told.findIndex(is);
      if (i >= 0) return this.told.splice(i, 1)[0];
      check(!this.closed, `closed while waiting for ${what}`);
      return undefined;
    });
  }

  async ask(m: Json): Promise<Json> {
    const requestId = `r${++this.asked}`;
    this.say({ ...m, requestId, machine: this.machine.id });
    return this.wait(m.type, (a) => a.requestId === requestId);
  }

  async terminal(sessionId: string): Promise<string> {
    await until("the terminals", () => this.machine.canTerminal);
    const opened = await this.ask({ type: "terminal.open", plugin: "terminal", sessionId, cols: 80, rows: 24 });
    check(opened.terminal, `no terminal: ${opened.error}`);
    return opened.terminal;
  }

  async shows(terminal: string, text: string): Promise<void> {
    let shown = "";
    while (!shown.includes(text)) {
      shown += (await this.wait(`${text} in the terminal`, (m) => m.type === "terminal.output" && m.terminal === terminal)).data;
    }
  }

  async ended(): Promise<void> {
    await until("the direct way to close", () => this.closed);
  }

  close(): void {
    this.socket.destroy();
  }
}

/** The service's gasho-daemon; 0 while there is none. */
function servicePid(): number {
  try {
    if (WINDOWS) {
      const query =
        "$all = Get-CimInstance Win32_Process -Filter \"Name like 'gasho-daemon%'\"; $service = ($all | Where-Object Name -EQ 'gasho-daemon-service.exe').ProcessId; " +
        "($all | Where-Object { $_.Name -eq 'gasho-daemon.exe' -and $service -contains $_.ParentProcessId }).ProcessId";
      // Without the modules of the PowerShell 7 that started this script, which Windows PowerShell cannot load.
      const { PSModulePath: _, ...env } = process.env;
      return Number(execFileSync("powershell.exe", ["-NoProfile", "-NonInteractive", "-Command", query], { encoding: "utf8", env }));
    }
    if (!MAC) return Number(execFileSync("systemctl", ["--user", "show", "-p", "MainPID", "--value", "gasho-daemon.service"], { encoding: "utf8" }));
    const agent = execFileSync("launchctl", ["print", `gui/${process.getuid!()}/local.gasho.daemon`], { encoding: "utf8", stdio: ["ignore", "pipe", "ignore"] });
    return Number(/^\s*pid = (\d+)/m.exec(agent)?.[1] ?? 0);
  } catch {
    return 0;
  }
}

/** The version `current` leads to. */
function current(): string {
  try {
    return path.basename(fs.readlinkSync(path.join(ROOT, "current")));
  } catch {
    return "";
  }
}

/** The trial on record, while an update is on one. */
function trial(): Json | undefined {
  try {
    return JSON.parse(fs.readFileSync(path.join(ROOT, "trial.json"), "utf8")) as Json;
  } catch {
    return undefined;
  }
}

/** The session and the terminal go on: what the shell was told before is still known to it. */
async function goesOn(s: Screen, sessionId: string, version: string, word: string): Promise<void> {
  await until(`gasho-daemon ${version}`, () => s.machine.daemonVersion === version);
  await until("the session", () => s.machine.sessions?.some((x: Json) => x.sessionId === sessionId));
  const terminal = await s.terminal(sessionId);
  s.say({ type: "terminal.input", terminal, data: `echo ${word}$kept\r` });
  await s.shows(terminal, `${word}42`);
}

async function main(releases: string, from: string, to: string): Promise<void> {
  check(!fs.existsSync(ROOT) && !fs.existsSync(path.join(STATE, "daemon.json")), "gasho-daemon is here already: run this on a machine without it");
  const served = spawn(process.execPath, [path.join(import.meta.dirname, "serve-releases.ts"), releases, "--latest", to], { stdio: ["ignore", "pipe", "inherit"] });
  const work = fs.mkdtempSync(path.join(os.tmpdir(), "direct-update-"));
  try {
    const base = await new Promise<string>((done) => served.stdout.once("data", (d: Buffer) => done(d.toString().split("\n")[0])));
    served.stdout.resume();
    fs.mkdirSync(STATE, { recursive: true });
    fs.writeFileSync(path.join(STATE, "daemon.env"), `GASHO_MOCK_AGENTS=1\nGASHO_DAEMON_RELEASES=${base}\nGASHO_DAEMON_PROBATION_MS=${TRIAL_MS}\n`);

    console.log(`--- install ${from}, and have it open the direct way`);
    const env = { ...process.env, GASHO_DAEMON_RELEASES: base };
    const script = (name: string) => path.join(releases, from, name);
    const [program, given] = WINDOWS
      ? ["powershell.exe", ["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", script("install.ps1")]]
      : ["sh", [script("install.sh")]];
    execFileSync(program, given, { env, stdio: ["ignore", "inherit", "inherit"] });
    execFileSync(BIN, ["direct", "enable"], { stdio: "inherit" });
    // Enabled, it is started as one registered is.
    if (!servicePid()) execFileSync(BIN, ["service", "install"], { stdio: "inherit" });

    let s = await Screen.open();
    await until("the newer version", () => s.latest.daemon === to);
    await until("the update", () => s.machine.update?.canUpdate);
    check(s.machine.daemonVersion === from, `gasho-daemon ${s.machine.daemonVersion} runs, not ${from}`);
    // Antigravity has not been tried on Windows (docs/windows.md).
    const agent = WINDOWS ? "claude" : "antigravity";
    await until("the agents", () => s.machine.agents?.[agent]?.canLaunch);
    const launched = (await s.ask({ type: "session.launch", cwd: work, agent, trust: true, name: "direct-update" })).result;
    check(launched.ok, `no session: ${launched.error}`);
    // The only one here: of Claude Code, the answer does not say which.
    const sessionId: string = launched.sessionId ?? (await until("the session", () => s.machine.sessions?.[0]?.sessionId));
    const terminal = await s.terminal(sessionId);
    // PowerShell on Windows, a shell of Unix elsewhere.
    s.say({ type: "terminal.input", terminal, data: `${WINDOWS ? "$" : ""}kept=42; echo was$kept\r` });
    await s.shows(terminal, "was42");

    console.log(`--- update to ${to}, which does not start well`);
    const update = async () => {
      const { result } = await s.ask({ type: "daemon.update", version: to });
      check(result.ok, `no update: ${result.error}`);
      await s.ended();
    };
    await update();
    await until(`${to} on trial`, () => trial()?.to === to && trial()!.starts >= 1);
    process.kill(await until("its process", servicePid), "SIGKILL");
    await until(`${from} to be back`, () => current() === from);
    s = await Screen.open();
    await goesOn(s, sessionId, from, "back");
    await until("why it went back", () => s.machine.update?.rolledBack?.from === to);
    console.log(`✓ went back to ${from}: ${s.machine.update.rolledBack.error}`);

    console.log(`--- update to ${to}`);
    await update();
    s = await Screen.open();
    await goesOn(s, sessionId, to, "new");
    await until("the trial to end", () => !trial() && !s.machine.update?.progress);
    check(current() === to, `${to} did not stay`);
    await goesOn(s, sessionId, to, "stays");
    s.close();
    console.log(`✓ gasho-daemon ${from} was updated to ${to} by a screen connected directly`);
  } finally {
    served.kill();
    // On Windows, the folder a session works in cannot be removed: it is left to the runner.
    if (!WINDOWS) fs.rmSync(work, { recursive: true, force: true });
  }
}

const args = process.argv.slice(2);
if (args.length !== 3) {
  console.error("usage: node scripts/check-direct-update.ts <releases> <from> <to>");
  process.exit(2);
}
await main(path.resolve(args[0]), args[1], args[2]).catch((e: Error) => {
  console.error(`✗ ${e.message}`);
  process.exitCode = 1;
});
process.exit();
