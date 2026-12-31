// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// A small fake Gasho server for measuring: POST /api/pair, GET /plugins/<id>/components/<sha256> and the WebSocket
// /ws/daemon (its own few lines of WebSocket, so that bench/ needs no package). It welcomes every hello, and does not
// accept permessage-deflate. Unlike conformance's, it records nothing.
import { createHash } from "node:crypto";
import http from "node:http";
import type { AddressInfo } from "node:net";
import type { Duplex } from "node:stream";

export type Message = Record<string, any> & { type: string };

export const TOKEN = "machine-token-of-the-bench";

export class Conn {
  private socket: Duplex;
  private buffer = Buffer.alloc(0);
  private fragments: Buffer[] = [];
  closed = false;

  constructor(socket: Duplex, head: Buffer, onMessage: (text: string) => void, onClose: () => void) {
    this.socket = socket;
    const feed = (data: Buffer) => {
      this.buffer = this.buffer.length ? Buffer.concat([this.buffer, data]) : data;
      for (;;) {
        const b = this.buffer;
        if (b.length < 2) return;
        const fin = (b[0]! & 0x80) !== 0;
        const opcode = b[0]! & 0x0f;
        const masked = (b[1]! & 0x80) !== 0;
        let len = b[1]! & 0x7f;
        let at = 2;
        if (len === 126) {
          if (b.length < 4) return;
          len = b.readUInt16BE(2);
          at = 4;
        } else if (len === 127) {
          if (b.length < 10) return;
          len = Number(b.readBigUInt64BE(2));
          at = 10;
        }
        const need = at + (masked ? 4 : 0) + len;
        if (b.length < need) return;
        const mask = masked ? b.subarray(at, at + 4) : undefined;
        const payload = Buffer.from(b.subarray(need - len, need));
        if (mask) for (let i = 0; i < payload.length; i++) payload[i]! ^= mask[i & 3]!;
        this.buffer = b.subarray(need);
        if (opcode === 8) {
          this.socket.end(frame(8, payload.subarray(0, 2)));
          return;
        }
        if (opcode === 9) this.socket.write(frame(10, payload));
        else if (opcode === 0 || opcode === 1 || opcode === 2) {
          this.fragments.push(payload);
          if (fin) {
            const text = Buffer.concat(this.fragments).toString("utf8");
            this.fragments = [];
            onMessage(text);
          }
        }
      }
    };
    socket.on("data", feed);
    // An upgraded socket stays half open when the other side ends it, and the server would not close.
    socket.on("end", () => socket.destroy());
    socket.on("error", () => undefined);
    socket.on("close", () => {
      this.closed = true;
      onClose();
    });
    if (head.length) feed(head);
  }

  /** Sends a text message as it is. */
  sendText(text: string): void {
    if (!this.closed) this.socket.write(frame(1, Buffer.from(text)));
  }
  /** Sends raw bytes on the connection, outside any framing. */
  sendRaw(bytes: Buffer): void {
    if (!this.closed) this.socket.write(bytes);
  }
  pause(): void {
    this.socket.pause();
  }
  resume(): void {
    this.socket.resume();
  }
  destroy(): void {
    this.socket.destroy();
  }
}

function frame(opcode: number, payload: Buffer): Buffer {
  const n = payload.length;
  const head = Buffer.alloc(n < 126 ? 2 : n < 65536 ? 4 : 10);
  head[0] = 0x80 | opcode;
  if (n < 126) head[1] = n;
  else if (n < 65536) {
    head[1] = 126;
    head.writeUInt16BE(n, 2);
  } else {
    head[1] = 127;
    head.writeBigUInt64BE(BigInt(n), 2);
  }
  return Buffer.concat([head, payload]);
}

interface Waiter {
  match: (m: Message) => boolean;
  resolve: (m: Message) => void;
}

export class Hub {
  port = 0;
  conn: Conn | undefined;
  /** How many times gasho-daemon has connected. */
  connections = 0;
  /** While true, a connection is refused. */
  refuse = false;
  readonly components = new Map<string, Buffer>();
  /** Told of every message (after the waiters). */
  onMessage: (m: Message) => void = () => undefined;
  private waiters: Waiter[] = [];
  private server = http.createServer();
  private requests = 0;
  private sockets = new Set<Duplex>();

  static async create(): Promise<Hub> {
    const hub = new Hub();
    hub.server.on("request", (req, res) => {
      let body = "";
      req.on("data", (d) => (body += String(d)));
      req.on("end", () => {
        const path = new URL(req.url ?? "/", "http://x").pathname;
        const component = hub.components.get(path.split("/").at(-1) ?? "");
        if (req.method === "POST" && path === "/api/pair") {
          const name = (() => {
            try {
              return JSON.parse(body).name;
            } catch {
              return "bench";
            }
          })();
          res.writeHead(201, { "content-type": "application/json" }).end(JSON.stringify({ deviceId: "m1", token: TOKEN, name }));
        } else if (path.startsWith("/plugins/") && component) {
          res.writeHead(200, { "content-type": "application/wasm", "content-length": component.length }).end(component);
        } else res.writeHead(404).end("{}");
      });
    });
    hub.server.on("upgrade", (req, socket, head) => {
      const key = req.headers["sec-websocket-key"];
      if (hub.refuse || typeof key !== "string" || !req.url?.startsWith("/ws/daemon")) {
        socket.end("HTTP/1.1 503 Service Unavailable\r\n\r\n");
        return;
      }
      const accept = createHash("sha1").update(`${key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11`).digest("base64");
      socket.write(`HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: ${accept}\r\n\r\n`);
      hub.connections++;
      hub.sockets.add(socket);
      socket.on("close", () => hub.sockets.delete(socket));
      hub.conn = new Conn(socket, head, (text) => hub.received(text), () => undefined);
    });
    await new Promise<void>((r) => hub.server.listen(0, "127.0.0.1", () => r()));
    hub.port = (hub.server.address() as AddressInfo).port;
    return hub;
  }

  get url(): string {
    return `http://127.0.0.1:${this.port}`;
  }

  private received(text: string): void {
    let m: Message;
    try {
      m = JSON.parse(text);
    } catch {
      return;
    }
    if (m.type === "hello") this.send({ type: "welcome" });
    for (let i = this.waiters.length - 1; i >= 0; i--) {
      const w = this.waiters[i]!;
      if (w.match(m)) {
        this.waiters.splice(i, 1);
        w.resolve(m);
      }
    }
    this.onMessage(m);
  }

  send(m: Message): void {
    this.conn?.sendText(JSON.stringify(m));
  }

  /** The first message from now on that matches. Call it before what makes gasho-daemon send it. */
  next(match: string | ((m: Message) => boolean), ms = 60_000, what = String(match)): Promise<Message> {
    const test = typeof match === "string" ? (m: Message) => m.type === match : match;
    return new Promise((resolve, reject) => {
      const w: Waiter = { match: test, resolve: (m) => (clearTimeout(timer), resolve(m)) };
      const timer = setTimeout(() => {
        this.waiters = this.waiters.filter((x) => x !== w);
        reject(new Error(`no ${what} from gasho-daemon in ${ms} ms`));
      }, ms);
      this.waiters.push(w);
    });
  }

  /** Sends `m` with a new requestId and waits for the message of type `answer` with it. */
  async ask(m: Message, answer: string, ms = 60_000): Promise<Message> {
    const requestId = `b${++this.requests}`;
    const got = this.next((x) => x.type === answer && x.requestId === requestId, ms, answer);
    this.send({ requestId, ...m });
    return got;
  }

  async close(): Promise<void> {
    for (const s of this.sockets) s.destroy();
    this.server.closeAllConnections();
    await new Promise<void>((r) => this.server.close(() => r()));
  }
}
