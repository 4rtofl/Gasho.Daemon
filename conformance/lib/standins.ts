// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The mock agents as stand-ins for Codex, Antigravity and Qwen Code: scripts that run `gasho-daemon mock-agent <agent>`
// of the Rust gasho-daemon (CONFORMANCE_MOCK_BIN), so that they are the same whatever implementation is under test.
// Their folder is <dir>/mock, where they keep their threads and logins; Codex's CODEX_HOME is <dir>/mock/codex, as the
// mock's app-server listens in it.
import fs from "node:fs";
import path from "node:path";
import { mockBin } from "./impl.ts";
import type { Daemon, DaemonOptions } from "./daemon.ts";
import type { Scene } from "./scenario.ts";
import type { Connection } from "./gasho.ts";

export type Agent = "codex" | "antigravity" | "qwen";

const NAMES: Record<Agent, { mock: string; env: string }> = {
  codex: { mock: "codex", env: "GASHO_CODEX_BIN" },
  antigravity: { mock: "agy", env: "GASHO_AGY_BIN" },
  qwen: { mock: "qwen", env: "GASHO_QWEN_BIN" },
};

/** Writes the stand-ins into `d`'s folder and points gasho-daemon at them (call before it starts). */
export function standins(d: Daemon, agents: Agent[] = ["codex", "antigravity", "qwen"]): void {
  const mock = path.join(d.dir, "mock");
  const work = path.join(d.dir, "work");
  for (const dir of [mock, work, path.join(mock, "codex"), path.join(d.dir, "bin")]) fs.mkdirSync(dir, { recursive: true });
  const quoted = (s: string) => `'${s.replaceAll("'", `'\\''`)}'`;
  for (const a of agents) {
    const { mock: name, env } = NAMES[a];
    const file = path.join(d.dir, "bin", name);
    fs.writeFileSync(
      file,
      `#!/bin/sh\nGASHO_MOCK_HOME=${quoted(mock)}\nGASHO_MOCK_AGENTS_FOLDER=${quoted(work)}\nGASHO_MOCK_AGENTS_DELAY_MS=30\nexport GASHO_MOCK_HOME GASHO_MOCK_AGENTS_FOLDER GASHO_MOCK_AGENTS_DELAY_MS\nexec ${quoted(mockBin())} mock-agent ${name} "$@"\n`,
      { mode: 0o755 },
    );
    d.env[env] = file;
  }
  if (agents.includes("codex")) d.env.CODEX_HOME = path.join(mock, "codex");
}

/** A daemon connected with the stand-ins, `claude` kept as the fake. */
export async function withStandins(s: Scene, agents?: Agent[], opts: DaemonOptions = {}) {
  return s.connected(opts, (d) => standins(d, agents));
}

/** session.launch of `agent` in <dir>/work; its id. */
export async function launch(s: Scene, d: Daemon, c: Connection, agent: string, extra: Record<string, unknown> = {}): Promise<string> {
  const cwd = path.join(d.dir, "work");
  fs.mkdirSync(cwd, { recursive: true });
  const r = (await c.command({ type: "session.launch", cwd, agent, trust: true, ...extra }, 60_000)) as { result: { ok: boolean; sessionId?: string; error?: string } };
  await s.settle(2000);
  if (!r.result.ok || !r.result.sessionId) throw new Error(`the launch of ${agent} failed: ${r.result.error}`);
  return r.result.sessionId;
}

/** Sends `text` and waits until all is quiet (the mocks answer in small pieces). */
export async function say(s: Scene, c: Connection, sessionId: string, text: string, extra: Record<string, unknown> = {}) {
  const r = await c.command({ type: "session.input", sessionId, text, ...extra }, 30_000);
  await s.settle(2500);
  return r;
}
