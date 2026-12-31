// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// `gasho-daemon mcp`: Gasho's MCP server on stdio. The messages of one run of it are given on standard input and its
// answers, one line each, are recorded as JSON under "mcp".
import type { Daemon } from "./daemon.ts";
import type { Scene } from "./scenario.ts";

export const rpc = (id: number, method: string, params?: unknown) => ({ jsonrpc: "2.0", id, method, ...(params === undefined ? {} : { params }) });
export const tool = (id: number, name: string, args?: unknown) => rpc(id, "tools/call", { name, ...(args === undefined ? {} : { arguments: args }) });
export const init = (id = 0, protocolVersion = "2025-06-18") =>
  rpc(id, "initialize", { protocolVersion, capabilities: {}, clientInfo: { name: "conformance", version: "1" } });

/** Runs `gasho-daemon mcp` with `args`, sends each message (a string is sent as it is) and records what it answers. */
export async function mcp(s: Scene, d: Daemon, args: string[], messages: unknown[], env: Record<string, string> = {}) {
  const stdin = `${messages.map((m) => (typeof m === "string" ? m : JSON.stringify(m))).join("\n")}\n`;
  const r = await d.cli(["mcp", ...args], env, stdin);
  const answers = r.stdout
    .split("\n")
    .filter(Boolean)
    .map((l) => {
      try {
        return JSON.parse(l) as unknown;
      } catch {
        return { text: l };
      }
    });
  s.rec.add("mcp", { args, code: r.code, stderr: r.stderr });
  for (const a of answers) s.rec.add("mcp", { answer: a });
  return answers;
}
