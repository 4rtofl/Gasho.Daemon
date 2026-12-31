// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// gasho-terminal-host driven by itself: a config file as gasho-daemon writes it, its socket (one JSON line per request),
// and its subcommands (the status line relay and the hooks), run with what is on standard input.
import { type ChildProcess, spawn } from "node:child_process";
import fs from "node:fs";
import http from "node:http";
import net from "node:net";
import path from "node:path";
import { install } from "./impl.ts";
import { sleep } from "./record.ts";

export const terminalHost = () => {
  const { versions, version } = install();
  return path.join(versions, version, "gasho-terminal-host");
};

export interface Run {
  code: number | null;
  stdout: string;
  stderr: string;
}

/** Runs a subcommand with `stdin` and exactly `env` (besides PATH and HOME). */
export function hostCommand(dir: string, args: string[], stdin: string, env: Record<string, string> = {}): Promise<Run> {
  const p = spawn(terminalHost(), args, { cwd: dir, env: { PATH: "/usr/local/bin:/usr/bin:/bin", HOME: dir, ...env } });
  let stdout = "";
  let stderr = "";
  p.stdout.on("data", (d) => (stdout += String(d)));
  p.stderr.on("data", (d) => (stderr += String(d)));
  p.stdin.on("error", () => undefined);
  p.stdin.end(stdin);
  const timer = setTimeout(() => p.kill("SIGKILL"), 30_000);
  return new Promise((r) => p.on("close", (code) => (clearTimeout(timer), r({ code, stdout, stderr }))));
}

/** An HTTP server on a Unix socket, as gasho-daemon's: it records the requests and answers what `answer` gives. */
export async function hookServer(dir: string, answer: (path: string, body: string) => { status?: number; body: string } | undefined) {
  const file = path.join(dir, "h.sock");
  const got: { path: string; secret: string | undefined; body: unknown }[] = [];
  const server = http.createServer(async (req, res) => {
    let text = "";
    for await (const d of req) text += String(d);
    let body: unknown = text;
    try {
      body = JSON.parse(text);
    } catch {
      // kept as text
    }
    got.push({ path: req.url ?? "", secret: req.headers["x-gasho-secret"] as string | undefined, body });
    const a = answer(req.url ?? "", text);
    if (!a) return void res.destroy();
    res.writeHead(a.status ?? 200, { "content-type": "application/json", "content-length": Buffer.byteLength(a.body) });
    res.end(a.body);
  });
  await new Promise<void>((r) => server.listen(file, r));
  return { file, got, close: () => new Promise<void>((r) => (server.closeAllConnections(), server.close(() => r()))) };
}

export class Terminal {
  readonly socket: string;
  log = "";
  private proc: ChildProcess;
  readonly exited: Promise<number | null>;

  private constructor(socket: string, proc: ChildProcess) {
    this.socket = socket;
    this.proc = proc;
    proc.stdout?.on("data", (d) => (this.log += String(d)));
    proc.stderr?.on("data", (d) => (this.log += String(d)));
    this.exited = new Promise((r) => proc.on("exit", (c) => r(c)));
  }

  static async start(dir: string, config: { name?: string; file?: string; args?: string[]; cols?: number; rows?: number; env?: Record<string, string> }): Promise<Terminal> {
    const name = config.name ?? "gasho-t";
    const socket = path.join(dir, `${name}.sock`);
    const file = path.join(dir, `${name}.json`);
    fs.writeFileSync(file, JSON.stringify({ name, socket, file: config.file ?? "/bin/sh", args: config.args ?? [], cwd: dir, env: { PATH: "/usr/bin:/bin", TERM: "xterm-256color", PS1: "$ ", HOME: dir, ...config.env }, cols: config.cols ?? 40, rows: config.rows ?? 8 }));
    const t = new Terminal(socket, spawn(terminalHost(), [file], { cwd: dir, env: { PATH: "/usr/bin:/bin", HOME: dir }, stdio: ["ignore", "pipe", "pipe"] }));
    for (let i = 0; i < 200 && !fs.existsSync(socket); i++) await sleep(25);
    return t;
  }

  /** One request and its answer line. */
  request(line: unknown): Promise<unknown> {
    return new Promise((resolve) => {
      const c = net.connect(this.socket);
      let got = "";
      const done = (v: unknown) => (c.destroy(), resolve(v));
      c.on("data", (d) => {
        got += String(d);
        const i = got.indexOf("\n");
        if (i >= 0) done(parsed(got.slice(0, i)));
      });
      c.on("error", (e) => done({ connect: (e as NodeJS.ErrnoException).code }));
      c.on("end", () => done(got ? parsed(got) : { closed: true }));
      c.on("connect", () => c.write(typeof line === "string" ? `${line}\n` : `${JSON.stringify(line)}\n`));
      setTimeout(() => done({ timeout: true }), 10_000).unref();
    });
  }

  /** A viewer: what it is sent so far is in `lines`; the output it got, all together, in `out()`. */
  attach(cols: number, rows: number) {
    const c = net.connect(this.socket);
    const lines: Record<string, unknown>[] = [];
    let got = "";
    const closed = new Promise<void>((r) => c.on("close", () => r()));
    c.on("data", (d) => {
      got += String(d);
      for (let i = got.indexOf("\n"); i >= 0; i = got.indexOf("\n")) {
        lines.push(parsed(got.slice(0, i)) as Record<string, unknown>);
        got = got.slice(i + 1);
      }
    });
    c.on("error", () => undefined);
    c.write(`${JSON.stringify({ op: "attach", cols, rows })}\n`);
    return {
      lines,
      closed,
      send: (m: unknown) => c.write(typeof m === "string" ? `${m}\n` : `${JSON.stringify(m)}\n`),
      /** The lines, with the chunks of output joined: how the output was cut differs between runs. */
      joined: () => {
        const out: Record<string, unknown>[] = [];
        for (const l of lines) {
          const last = out.at(-1);
          if (typeof l.out === "string" && !("reset" in l) && last && typeof last.out === "string" && !("reset" in last) && out.length > 2) last.out += l.out;
          else out.push({ ...l });
        }
        return out;
      },
      close: () => c.destroy(),
    };
  }

  async stop(): Promise<void> {
    if (this.proc.exitCode === null) this.proc.kill("SIGKILL");
    await this.exited;
  }
}

function parsed(line: string): unknown {
  try {
    return JSON.parse(line);
  } catch {
    return { text: line };
  }
}
