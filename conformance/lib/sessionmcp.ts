// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The MCP server a session started by gasho-daemon is given (--mcp-config): its environment, so that a scenario calls
// its tools as the session's agent would.
import type { Daemon } from "./daemon.ts";

export interface Server {
  command: string;
  args: string[];
  env: Record<string, string>;
}

/** The server given to the latest fake claude that has one. */
export function mcpOf(d: Daemon): Server | undefined {
  for (const e of d.claudeLog().reverse()) {
    const args = (e.call as { args?: string[] } | undefined)?.args ?? [];
    for (const [i, a] of args.entries()) {
      const text = a.startsWith("--mcp-config=") ? a.slice("--mcp-config=".length) : a === "--mcp-config" ? args[i + 1] : undefined;
      if (!text) continue;
      const server = (JSON.parse(text) as { mcpServers?: { gasho?: Server } }).mcpServers?.gasho;
      if (server) return { command: server.command, args: server.args, env: server.env ?? {} };
    }
  }
  return undefined;
}
