// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The fake Codex app-server: 4rtofl/Gasho's FakeAppServer (apps/daemon/test/codex-sessions.test.ts
// at ts-daemon/COMMIT), listening on a socket in the scene's folder, which the fake codex names for `codex app-server
// daemon start` (fakes/codex.ts). Besides answering, it records, as the party "codex", what gasho-daemon asked
// ({ call }, its method and params), what it answered to the app-server's requests ({ answer }), and what the scene
// had the app-server say ({ notify }, { ask }) and do ({ drop }), in the order they came.
import fs from "node:fs";
import http from "node:http";
import path from "node:path";
import { type WebSocket, WebSocketServer } from "ws";
import type { Daemon } from "./daemon.ts";
import type { Recording } from "./record.ts";
import type { Scene } from "./scenario.ts";

export const THREAD = "thread-1";
export const FAKE_CODEX = path.resolve(import.meta.dirname, "..", "fakes", "codex.ts");

interface Call {
  method: string;
  params: Record<string, unknown>;
}

type Handler = (params: Record<string, unknown>) => unknown;

/** Answers what gasho-daemon asks, and says what the scene tells it to. */
export class AppServer {
  calls: Call[] = [];
  answers: { id: unknown; result?: unknown; error?: unknown }[] = [];
  clients = new Set<WebSocket>();
  handlers = new Map<string, Handler>();
  status: Record<string, unknown> = { type: "idle" };
  readonly socket: string;
  private rec: Recording;
  private http: http.Server;
  private wss: WebSocketServer;

  private constructor(socket: string, rec: Recording) {
    this.socket = socket;
    this.rec = rec;
    this.http = http.createServer();
    this.wss = new WebSocketServer({ server: this.http });
    this.wss.on("connection", (ws) => {
      this.clients.add(ws);
      ws.on("close", () => this.clients.delete(ws));
      ws.on("message", (data) => this.onMessage(ws, JSON.parse(String(data)) as Record<string, unknown>));
    });
  }

  /**
   * An app-server for `d`, listening (before gasho-daemon starts, which asks for it only when a session of Codex is
   * started or loaded), named by the fake codex's table (Codex logged in, unless `answers` say not).
   */
  static for(scene: Scene, d: Daemon, answers: unknown[] = []): AppServer {
    const server = new AppServer(path.join(d.dir, "cx.sock"), scene.rec);
    server.http.listen(server.socket);
    scene.afterwards(() => server.close());
    codexTable(d, { socket: server.socket, answers });
    return server;
  }

  close(): Promise<void> {
    for (const c of this.clients) c.terminate();
    this.wss.close();
    return new Promise((resolve) => this.http.close(() => resolve()));
  }

  private onMessage(ws: WebSocket, m: Record<string, unknown>): void {
    if (typeof m.method !== "string") {
      this.answers.push({ id: m.id, result: m.result, error: m.error });
      this.rec.add("codex", { answer: { id: m.id, ...(m.result !== undefined ? { result: m.result } : {}), ...(m.error !== undefined ? { error: m.error } : {}) } });
      return;
    }
    const params = (m.params ?? {}) as Record<string, unknown>;
    this.rec.add("codex", { call: { method: m.method, params, ...(m.id === undefined ? { notification: true } : {}) } });
    if (m.id === undefined) return;
    this.calls.push({ method: m.method, params });
    // A handler may answer later (a promise).
    Promise.resolve()
      .then(() => this.answer(m.method as string, params))
      .then(
        (result) => ws.send(JSON.stringify({ id: m.id, result })),
        (e: unknown) => ws.send(JSON.stringify({ id: m.id, error: { code: -32600, message: (e as Error).message } })),
      );
  }

  private answer(method: string, params: Record<string, unknown>): unknown {
    const handler = this.handlers.get(method);
    if (handler) return handler(params);
    const thread = { id: params.threadId ?? THREAD, cwd: params.cwd ?? "/work", status: this.status, name: null, createdAt: 100, updatedAt: 200 };
    switch (method) {
      case "thread/start":
      case "thread/resume":
        return { thread, model: "gpt-test" };
      case "turn/start":
        return { turn: { id: `turn-${this.called("turn/start").length}`, status: "inProgress" } };
      case "thread/turns/list":
        return { data: [], nextCursor: null };
      case "thread/items/list":
        return { data: [], nextCursor: null };
      default:
        return {};
    }
  }

  called(method: string): Call[] {
    return this.calls.filter((c) => c.method === method);
  }

  notify(method: string, params: Record<string, unknown>): void {
    const full = { threadId: THREAD, ...params };
    this.rec.add("codex", { notify: { method, params: full } });
    for (const c of this.clients) c.send(JSON.stringify({ method, params: full }));
  }

  ask(id: string | number, method: string, params: Record<string, unknown>): void {
    const full = { threadId: THREAD, ...params };
    this.rec.add("codex", { ask: { id, method, params: full } });
    for (const c of this.clients) c.send(JSON.stringify({ id, method, params: full }));
  }

  dropClients(): void {
    this.rec.add("codex", { drop: true });
    for (const c of this.clients) c.terminate();
  }
}

/** The fake codex's table for `d` (fakes/codex.ts), and gasho-daemon pointed at it. */
export function codexTable(d: Daemon, table: { socket?: string; answers?: unknown[] }): void {
  const home = d.env.CODEX_HOME ?? "";
  fs.mkdirSync(home, { recursive: true });
  fs.writeFileSync(path.join(home, "fake.json.tmp"), JSON.stringify(table));
  fs.renameSync(path.join(home, "fake.json.tmp"), path.join(home, "fake.json"));
}

/** Waits until `ok`, up to `ms`. */
export async function until(what: string, ok: () => boolean, ms = 10_000): Promise<void> {
  const end = Date.now() + ms;
  while (!ok()) {
    if (Date.now() > end) throw new Error(`timed out waiting: ${what}`);
    await new Promise((r) => setTimeout(r, 10));
  }
}
