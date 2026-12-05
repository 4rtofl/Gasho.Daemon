// What the scenes about the sessions gasho-daemon keeps share: Claude Code's transcripts, written as it writes them,
// and a hibernated session as gasho-daemon saves it in managed.json (as the parity tests' hibernate scenes write it).
import fs from "node:fs";
import path from "node:path";
import type { Daemon } from "../../parity/lib/daemon.ts";
import type { Connection, Message } from "../../parity/lib/gasho.ts";
import { dashed, GONE } from "./compat.ts";

export const HOUR = 3_600_000;
export const work = (d: Daemon) => path.join(d.dir, "work");
export const managedFile = (d: Daemon) => path.join(d.stateDir, "managed.json");
export const transcriptOf = (d: Daemon, id: string) => path.join(d.home, ".claude", "projects", dashed(work(d)), `${id}.jsonl`);
export const ago = (ms: number) => new Date(Date.now() - ms).toISOString();

/** Adds records to the transcript of `id`, as Claude Code writes them. */
export function append(d: Daemon, id: string, ...records: Record<string, unknown>[]): void {
  const file = transcriptOf(d, id);
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.appendFileSync(file, records.map((r) => `${JSON.stringify({ sessionId: id, cwd: work(d), ...r })}\n`).join(""));
}

/** A reply of Claude, `ms` ago, with the tokens it used. */
export const reply = (id: string, ms: number, usage: Record<string, number> = {}) => ({
  type: "assistant",
  uuid: id,
  timestamp: ago(ms),
  effort: "low",
  message: { id: `msg_${id}`, role: "assistant", model: "claude-haiku-5-5", usage, content: [{ type: "text", text: "はい" }] },
});
export const said = (text: string, ms: number) => ({ type: "user", uuid: `u-${text}`, timestamp: ago(ms), message: { role: "user", content: text } });

/** A session hibernated an hour ago, as gasho-daemon saves it (`extra` and `hibernated` added). */
export const asleep = (d: Daemon, id: string, name: string, extra: Record<string, unknown> = {}, hibernated: Record<string, unknown> = {}) => ({
  sessionId: id,
  terminal: `gasho-${name}-0a1b`,
  pid: GONE,
  cwd: work(d),
  name,
  launchedAt: Date.now() - 5 * HOUR,
  ...extra,
  hibernated: { at: Date.now() - HOUR, model: "Haiku 5.5", effort: "low", permissionMode: "auto", ...hibernated },
});

/**
 * The names of the models as gasho-daemon keeps them (models.json), read from Claude Code's /model picker a moment ago:
 * so that neither gasho-daemon opens the picker in a session to read them, at a time of its own.
 */
export function knownModels(d: Daemon): void {
  fs.mkdirSync(d.stateDir, { recursive: true, mode: 0o700 });
  const options = [
    { id: "default", name: "Sonnet 5.5" },
    { id: "opus", name: "Opus 5.5" },
    { id: "haiku", name: "Haiku 5.5" },
  ];
  fs.writeFileSync(path.join(d.stateDir, "models.json"), `${JSON.stringify({ at: Date.now(), options })}\n`, { mode: 0o600 });
}

/** Writes managed.json as gasho-daemon saves it. */
export function keep(d: Daemon, sessions: Record<string, unknown>[]): void {
  fs.mkdirSync(d.stateDir, { recursive: true, mode: 0o700 });
  fs.mkdirSync(work(d), { recursive: true });
  fs.writeFileSync(managedFile(d), `${JSON.stringify(sessions, null, 2)}\n`, { mode: 0o600 });
}

export type Row = { sessionId: string; name?: string; status: string; hibernation?: string; resumeError?: string; pendingInputs?: number; tokens?: { output?: number } };
export const rowOf = (m: Message, id: string) => (m.sessions as Row[]).find((x) => x.sessionId === id);
/** The sessions message in which the session `id` is as `ok` says (undefined: not listed), waited for. */
export const until = (c: Connection, id: string, ok: (r: Row | undefined) => boolean, ms = 30_000) => c.next((m) => m.type === "sessions" && ok(rowOf(m, id)), ms);

/** Waits until `ok` holds for the file `p`'s JSON (it is written now and then). */
export async function saved(p: string, ok: (v: unknown) => boolean, ms = 30_000): Promise<void> {
  const end = Date.now() + ms;
  for (;;) {
    try {
      if (ok(JSON.parse(fs.readFileSync(p, "utf8")))) return;
    } catch {
      // not yet
    }
    if (Date.now() > end) throw new Error(`${p} was not saved as expected in ${ms} ms`);
    await new Promise((r) => setTimeout(r, 200));
  }
}
