// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// A screen connected to the direct way (docs/direct-connection.md) of the gasho-daemon installed on this machine, for
// the scripts that check one: check-direct-update.ts and check-windows-tools.ts.
import { execFileSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import http from "node:http";
import type { Socket } from "node:net";
import os from "node:os";
import path from "node:path";

export type Json = Record<string, any>;

const HOME = os.homedir();
export const STATE = path.join(HOME, ".config/gasho");
const MAC = process.platform === "darwin";
export const WINDOWS = process.platform === "win32";
export const ROOT = WINDOWS ? path.join(process.env.LOCALAPPDATA!, "gasho/daemon") : path.join(HOME, ".local/share/gasho/daemon");
export const BIN = WINDOWS ? path.join(ROOT, "current/gasho-daemon.exe") : path.join(HOME, ".local/bin/gasho-daemon");
const WAIT_MS = 120_000;

const sleep = (ms: number) => new Promise((done) => setTimeout(done, ms));

export async function until<T>(what: string, f: () => T | undefined | false | Promise<T | undefined | false>, ms = WAIT_MS): Promise<T> {
  const end = Date.now() + ms;
  while (Date.now() < end) {
    const v = await f();
    if (v) return v;
    await sleep(50);
  }
  throw new Error(`timed out waiting for ${what}`);
}

export function check(ok: unknown, what: string): asserts ok {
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
export class Screen {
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
  wait(what: string, is: (m: Json) => boolean, ms?: number): Promise<Json> {
    return until(what, () => {
      const i = this.told.findIndex(is);
      if (i >= 0) return this.told.splice(i, 1)[0];
      check(!this.closed, `closed while waiting for ${what}`);
      return undefined;
    }, ms);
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
export function servicePid(): number {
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
