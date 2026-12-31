// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// A fake Gasho server, the other party of gasho-daemon: POST /api/pair (registration) and the WebSocket /ws/daemon, on
// a free port of the loopback. It answers what the scenario tells it to and records what it is sent and what it sends:
// HTTP as "<name>:http", each WebSocket connection as "<name>:ws-<n>" ("in" is what gasho-daemon sent, "out" what the
// fake sent). It sends nothing by itself, not even welcome: the scenario does.
import http from "node:http";
import type { AddressInfo } from "node:net";
import { WebSocketServer, type WebSocket } from "ws";
import { type Match, matches, type Message, type Recording, WAIT_MS } from "./record.ts";

export interface Answer {
  status: number;
  /** JSON, or a string sent as it is. */
  body: unknown;
  contentType?: string;
}

/** The answer to POST /api/pair when the scenario gives none: a machine "m1" with a fixed token, named as asked. */
export const PAIRED = { deviceId: "m1", token: "machine-token-of-the-tests" };

/**
 * Fields of gasho-daemon's messages that depend on the machine and the moment, not on what gasho-daemon does (the
 * memory the machine uses): recorded as "<varies>" when present, by message type and the path to the field.
 */
export const VARIES: Record<string, string[][]> = {
  memory: [["memory", "total"], ["memory", "used"]],
  // What listens on this machine.
  "browser.ports": [["ports"]],
};

function masked(m: Message): Message {
  const paths = m.type ? VARIES[m.type] : undefined;
  if (!paths) return m;
  const out = structuredClone(m) as Record<string, unknown>;
  for (const p of paths) {
    let at: Record<string, unknown> | undefined = out;
    for (const k of p.slice(0, -1)) at = at?.[k] && typeof at[k] === "object" ? (at[k] as Record<string, unknown>) : undefined;
    const last = p.at(-1) ?? "";
    if (at && last in at) at[last] = "<varies>";
  }
  return out as Message;
}

/** The messages that each say a whole state, recorded as snapshots (Connection.snapshot). */
const STATES = ["sessions", "capabilities", "plugin.status"];

export class Connection {
  readonly party: string;
  private queue: Message[] = [];
  private waiters: { want?: Match; resolve: (m: Message) => void }[] = [];
  private ignored: Set<string>;
  readonly closed: Promise<number>;
  lastMessageAt = Date.now();
  private ws: WebSocket;
  private rec: Recording;

  constructor(rec: Recording, party: string, ws: WebSocket, ignore: Set<string>) {
    this.rec = rec;
    this.party = party;
    this.ws = ws;
    this.ignored = ignore;
    // The Gasho server pings every 30 seconds: gasho-daemon leaves a connection that brings nothing for 90.
    const pings = setInterval(() => ws.ping(), 30_000);
    ws.once("close", () => clearInterval(pings));
    this.closed = new Promise((resolve) => ws.once("close", (code, reason) => {
      // A close the fake made is recorded where it made it.
      if (!this.closing) rec.add(party, { closed: code, reason: String(reason) });
      resolve(code);
    }));
    ws.on("message", (data) => {
      this.lastMessageAt = Date.now();
      let m: Message;
      try {
        m = JSON.parse(String(data)) as Message;
      } catch {
        rec.add(party, { in: { text: String(data) } });
        return;
      }
      if (m.type && this.ignored.has(m.type)) return;
      if (process.env.CONFORMANCE_DEBUG) console.error(`${party} in ${JSON.stringify(m).slice(0, 400)}`);
      if (STATES.includes(String(m.type))) this.states.set(String(m.type), m);
      else if (m.type === "transcript.append") {
        const list = this.transcripts.get(String(m.sessionId)) ?? [];
        list.push(...((m.entries as unknown[] | undefined) ?? []));
        this.transcripts.set(String(m.sessionId), list);
      } else rec.add(party, { in: masked(m) });
      this.answering.get(String(m.type))?.(m);
      const i = this.waiters.findIndex((w) => matches(m, w.want));
      if (i >= 0) {
        const [w] = this.waiters.splice(i, 1);
        w?.resolve(m);
      } else this.queue.push(m);
    });
  }

  /** What is done at once when a message of a type comes (the Gasho server's own answers), besides queueing it. */
  readonly answering = new Map<string, (m: Message) => void>();

  /**
   * The states and the transcripts gasho-daemon sends are not recorded as they come. When it sends `sessions` (each
   * time the whole list) and `capabilities` (each time all of them, again once it has looked at Claude Code and Codex),
   * and how it cuts a transcript into transcript.append, depend on when it reads the screens, the files and the agents.
   * `snapshot` records the last of each state as "<party>:<type>" when it changed since the last snapshot
   * (Scene.settle takes one once all is quiet); the transcripts are recorded at the end, one entry per session with
   * all it was sent, as "<party>:transcripts".
   */
  private states = new Map<string, Message>();
  private snapped = new Map<string, string>();
  private transcripts = new Map<string, unknown[]>();

  snapshot(): void {
    for (const [type, m] of this.states) {
      const text = JSON.stringify(m);
      if (text === this.snapped.get(type)) continue;
      this.snapped.set(type, text);
      this.rec.add(`${this.party}:${type}`, { in: masked(m) });
    }
  }

  /** Records the transcripts (see snapshot), in the order of what they say. */
  recordTranscripts(): void {
    const said = (entries: unknown[]) =>
      JSON.stringify(entries.map((e) => ({ ...(e as Record<string, unknown>), uuid: undefined, ts: undefined })));
    const list = [...this.transcripts].sort(([, a], [, b]) => said(a).localeCompare(said(b)));
    for (const [sessionId, entries] of list) this.rec.add(`${this.party}:transcripts`, { sessionId, entries });
  }

  /** Sends a message; a string is sent as it is (something that is not JSON). */
  send(m: unknown): void {
    this.rec.add(this.party, { out: m });
    this.ws.send(typeof m === "string" ? m : JSON.stringify(m));
  }

  private closing = false;

  private requests = 0;

  /** Sends a command with the next requestId (r1, r2, …) and waits for its command.result. */
  command(m: Record<string, unknown>, ms = WAIT_MS): Promise<Message> {
    const requestId = `r${++this.requests}`;
    this.send({ requestId, ...m });
    return this.next((x) => x.type === "command.result" && x.requestId === requestId, ms);
  }

  /** Closes the connection from the Gasho server's side. */
  close(code: number, reason = ""): void {
    this.closing = true;
    this.rec.add(this.party, { close: code, reason });
    this.ws.close(code, reason);
  }

  /** The next message not taken yet that matches (by type or a test), waiting for it. Others stay for later. */
  next(want?: Match, ms = WAIT_MS): Promise<Message> {
    const i = this.queue.findIndex((m) => matches(m, want));
    if (i >= 0) return Promise.resolve(this.queue.splice(i, 1)[0] as Message);
    return new Promise((resolve, reject) => {
      const w = { want, resolve: (m: Message) => (clearTimeout(timer), resolve(m)) };
      const timer = setTimeout(() => {
        this.waiters.splice(this.waiters.indexOf(w), 1);
        reject(new Error(`${this.party}: no ${typeof want === "string" ? want : "matching message"} in ${ms} ms`));
      }, ms);
      this.waiters.push(w);
    });
  }

  /** Drops the messages received and not taken yet that match (they stay recorded): a wait then sees only new ones. */
  drop(want?: Match): void {
    this.queue = this.queue.filter((m) => !matches(m, want));
  }

  /** The messages received and not taken yet; they are recorded either way. */
  pending(): Message[] {
    return [...this.queue];
  }

  terminate(): void {
    this.ws.terminate();
  }
}

export class Gasho {
  readonly name: string;
  readonly port: number;
  readonly connections: Connection[] = [];
  /** How POST /api/pair is answered; by default PAIRED. */
  pair: (body: Record<string, unknown>) => Answer = (body) => ({ status: 201, body: { ...PAIRED, name: body.name } });
  /** Message types not recorded (sent again and again on a timer, in a scenario not about them). */
  ignore = new Set<string>();
  private connWaiters: { n: number; resolve: (c: Connection) => void }[] = [];
  private server: http.Server;
  private wss: WebSocketServer;
  private rec: Recording;

  private constructor(rec: Recording, name: string, server: http.Server, wss: WebSocketServer) {
    this.rec = rec;
    this.name = name;
    this.server = server;
    this.wss = wss;
    this.port = (server.address() as AddressInfo).port;
  }

  static async create(rec: Recording, name = "gasho"): Promise<Gasho> {
    const server = http.createServer();
    const wss = new WebSocketServer({ noServer: true, maxPayload: 64 * 1024 * 1024 });
    await new Promise<void>((r) => server.listen(0, "127.0.0.1", () => r()));
    const g = new Gasho(rec, name, server, wss);
    server.on("request", (req, res) => void g.onRequest(req, res));
    server.on("upgrade", (req, socket, head) => {
      if (new URL(req.url ?? "/", "http://x").pathname !== "/ws/daemon") {
        rec.add(`${name}:http`, { upgrade: req.url, refused: 404 });
        socket.end("HTTP/1.1 404 Not Found\r\n\r\n");
        return;
      }
      wss.handleUpgrade(req, socket, head, (ws) => g.onConnection(ws));
    });
    return g;
  }

  get url(): string {
    return `http://127.0.0.1:${this.port}`;
  }

  /** What GET <path> gives (a plugin's component), besides what is asked of the Gasho server's API. */
  readonly files = new Map<string, Buffer>();

  private async onRequest(req: http.IncomingMessage, res: http.ServerResponse): Promise<void> {
    const file = this.files.get(new URL(req.url ?? "/", "http://x").pathname);
    if (file && req.method === "GET") {
      const auth = req.headers.authorization ?? "";
      this.rec.add(`${this.name}:http`, { req: { method: "GET", path: req.url, authorization: auth.replace(/\..*/, ".<token>") }, res: { status: 200, length: file.length } });
      res.writeHead(200, { "content-type": "application/wasm" });
      res.end(file);
      return;
    }
    let text = "";
    for await (const d of req) text += String(d);
    let body: unknown = text;
    try {
      body = text ? JSON.parse(text) : undefined;
    } catch {
      // kept as text
    }
    const p = new URL(req.url ?? "/", "http://x").pathname;
    const answer: Answer = req.method === "POST" && p === "/api/pair"
      ? this.pair((body ?? {}) as Record<string, unknown>)
      : { status: 404, body: { error: "not found" } };
    const headers: Record<string, string> = {};
    for (const h of ["content-type", "origin"]) {
      const v = req.headers[h];
      if (typeof v === "string") headers[h] = v;
    }
    this.rec.add(`${this.name}:http`, { req: { method: req.method, path: req.url, headers, body }, res: answer });
    const raw = typeof answer.body === "string" ? answer.body : JSON.stringify(answer.body);
    res.writeHead(answer.status, { "content-type": answer.contentType ?? (typeof answer.body === "string" ? "text/html" : "application/json") });
    res.end(raw);
  }

  private onConnection(ws: WebSocket): void {
    const n = this.connections.length + 1;
    const c = new Connection(this.rec, `${this.name}:ws-${n}`, ws, this.ignore);
    this.connections.push(c);
    for (const w of this.connWaiters.filter((w) => w.n === n)) w.resolve(c);
    this.connWaiters = this.connWaiters.filter((w) => w.n !== n);
  }

  /** The n-th WebSocket connection (from 1), waiting for it. */
  connection(n = 1, ms = WAIT_MS): Promise<Connection> {
    const c = this.connections[n - 1];
    if (c) return Promise.resolve(c);
    return new Promise((resolve, reject) => {
      const w = { n, resolve: (c: Connection) => (clearTimeout(timer), resolve(c)) };
      const timer = setTimeout(() => {
        this.connWaiters.splice(this.connWaiters.indexOf(w), 1);
        reject(new Error(`${this.name}: no connection ${n} in ${ms} ms`));
      }, ms);
      this.connWaiters.push(w);
    });
  }

  /** Connection `n` (from 1), waited for, given hello, then welcomed. */
  async welcome(n = 1): Promise<Connection> {
    const c = await this.connection(n);
    await c.next("hello");
    c.send({ type: "welcome" });
    return c;
  }

  async dispose(): Promise<void> {
    for (const c of this.connections) c.terminate();
    this.wss.close();
    this.server.closeAllConnections();
    await new Promise<void>((r) => this.server.close(() => r()));
  }
}
