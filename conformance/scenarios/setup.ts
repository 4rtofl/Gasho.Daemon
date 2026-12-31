// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Scenarios from 4rtofl/Gasho's apps/daemon/test/setup.test.ts (P in Gasho.Daemon#31's list of scenes): what
// `gasho-daemon doctor` finds and says: the registration, the Gasho server answering, Claude Code, gh, the hooks and the
// daemon. The original calls doctor() with programs and servers of its own; here the command is run, with the fake
// claude and gh and servers the scenario starts. The other tests of the file are R, I or X.
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import http from "node:http";
import type { AddressInfo } from "node:net";
import os from "node:os";
import path from "node:path";
import type { Daemon } from "../lib/daemon.ts";
import { type Scene, scenario } from "../lib/scenario.ts";

/** An HTTP server that answers every request with `status`, named `name` in the recording. */
async function listen(s: Scene, status: number, name: string, port = 0): Promise<{ port: number; close: () => Promise<void> }> {
  const server = http.createServer((_req, res) => res.writeHead(status).end());
  await new Promise<void>((resolve) => server.listen(port, "127.0.0.1", resolve));
  const p = (server.address() as AddressInfo).port;
  s.secret(String(p), name);
  return { port: p, close: () => new Promise((r) => server.close(() => r())) };
}

/** A port nothing listens on, named `name` in the recording. */
async function freePort(s: Scene, name: string): Promise<number> {
  const free = await listen(s, 200, name);
  await free.close();
  return free.port;
}

/** What doctor reads of this machine, named in the recording: git's and Node.js's versions, and the host's name. */
function machine(s: Scene): void {
  s.secret(execFileSync("git", ["--version"], { encoding: "utf8" }).trim().replace(/^git version /, ""), "<git-version>");
  s.secret(process.versions.node, "<node-version>");
  // Only where doctor names the machine: the host's name may be a short word found elsewhere (in "args", say).
  s.secret(`「${os.hostname()}」として`, "「<hostname>」として");
}

/** Registered with a Gasho server at `server`, as `name`. */
function registered(d: Daemon, server: string, name: string): void {
  fs.mkdirSync(path.dirname(d.credentials), { recursive: true });
  fs.writeFileSync(d.credentials, `${JSON.stringify({ server, machineId: "m1", token: "t", name })}\n`, { mode: 0o600 });
}

const VERSION = { args: ["--version"], stdout: "2.1.326 (Claude Code)\n" };
const GH_VERSION = { args: ["--version"], stdout: "gh version 2.80.0 (2025-10-01)\n" };

scenario("setup.test.ts:257", "doctor finds all that gasho-daemon needs: registered, the Gasho server answering, claude, gh logged in, the hooks, the daemon running", async (s) => {
  const d = await s.daemon();
  machine(s);
  const hub = await listen(s, 200, "<gasho-port>");
  // What answers on the hooks' port stands for the daemon running.
  const daemon = await listen(s, 404, "<hook-port-1>", d.hookPort);
  try {
    registered(d, `http://127.0.0.1:${hub.port}`, "ubuntu");
    d.fake("claude", { answers: [VERSION] });
    d.fake("gh", { answers: [GH_VERSION, { args: ["auth"], stdout: "  ✓ Logged in to github.com account someone\n" }] });
    await s.cli(d, ["hooks", "install"]);
    await s.cli(d, ["doctor"]);
  } finally {
    await hub.close();
    await daemon.close();
  }
});

scenario("setup.test.ts:277", "doctor says what is missing and how to get it, with the command for gasho-daemon as installed", async (s) => {
  const d = await s.daemon();
  machine(s);
  await s.cli(d, ["doctor"], { env: { GASHO_CLAUDE_BIN: path.join(d.dir, "no-claude"), GASHO_GH_BIN: path.join(d.dir, "no-gh") } });
});

scenario("setup.test.ts:297", "doctor tells a Gasho server that refuses this machine from one it cannot reach, gh logged out, and hooks without PermissionRequest", async (s) => {
  const d = await s.daemon();
  machine(s);
  d.fake("claude", { answers: [VERSION] });
  d.fake("gh", { answers: [GH_VERSION, { args: ["auth"], stderr: "You are not logged into any GitHub hosts.\n", exitCode: 1 }] });
  const refusing = await listen(s, 403, "<gasho-port>");
  try {
    registered(d, `http://127.0.0.1:${refusing.port}`, "");
    const settings = path.join(d.home, ".claude", "settings.json");
    fs.mkdirSync(path.dirname(settings), { recursive: true });
    fs.writeFileSync(settings, JSON.stringify({ hooks: { Stop: [{ hooks: [{ type: "http", url: `http://127.0.0.1:${d.hookPort}/hooks` }] }] } }));
    await s.cli(d, ["doctor"]);
  } finally {
    await refusing.close();
  }
  const gone = await freePort(s, "<gone-port>");
  registered(d, `http://127.0.0.1:${gone}`, "ubuntu");
  await s.cli(d, ["doctor"]);
});
