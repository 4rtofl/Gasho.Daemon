// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Checks that a screen can have gasho-daemon install the agents, Git and the GitHub CLI on Windows (docs/tools.md), from
// where their makers give them: the install.ps1 of a release is run, as check-direct-update.ts does, and each tool is
// asked for on the direct way. Nothing is logged in. CI runs it as a user without the rights of an administrator
// (scripts/check-windows-as.ps1), when what it checks has changed: it fetches about 1 GB. It installs into the user's
// own home: run it on a runner, never at home.
//
//   - no tool is there; each is installed, and its version told by the gasho-daemon that ran before
//   - the user's execution policy, under which no script runs, stays as it is
//   - the bash Claude Code needs runs, and Git's name and email address can be set
//
//   node scripts/check-windows-tools.ts <releases> <version>
import { execFileSync, spawn } from "node:child_process";
import fs from "node:fs";
import path from "node:path";

import { BIN, ROOT, STATE, Screen, WINDOWS, check, servicePid, until, type Json } from "./direct-screen.ts";

const TOOLS = ["git", "gh", "claude", "codex", "antigravity", "qwen"];
const INSTALL_MS = 8 * 60_000;
const POLICY = "HKCU\\Software\\Microsoft\\PowerShell\\1\\ShellIds\\Microsoft.PowerShell";

const policy = () => /ExecutionPolicy\s+REG_SZ\s+(\S+)/.exec(execFileSync("reg.exe", ["query", POLICY, "/v", "ExecutionPolicy"], { encoding: "utf8" }))?.[1];

async function main(releases: string, version: string): Promise<void> {
  check(WINDOWS, "this is for Windows");
  check(!fs.existsSync(ROOT) && !fs.existsSync(STATE), "gasho-daemon is here already: run this on a machine without it");
  const served = spawn(process.execPath, [path.join(import.meta.dirname, "serve-releases.ts"), releases, "--latest", version], { stdio: ["ignore", "pipe", "inherit"] });
  try {
    const base = await new Promise<string>((done) => served.stdout.once("data", (d: Buffer) => done(d.toString().split("\n")[0])));
    served.stdout.resume();
    execFileSync("reg.exe", ["add", POLICY, "/v", "ExecutionPolicy", "/t", "REG_SZ", "/d", "Restricted", "/f"]);

    // A machine with nothing but Windows: not the runner's Git and GitHub CLI.
    const root = process.env.SystemRoot!;
    const { Path: _a, PATH: _b, PSModulePath: _c, ...rest } = process.env;
    const env = { ...rest, Path: `${root}\\System32;${root};${root}\\System32\\WindowsPowerShell\\v1.0`, GASHO_DAEMON_RELEASES: base };
    const run = (program: string, args: string[]) => execFileSync(program, args, { env, stdio: ["ignore", "inherit", "inherit"] });
    run(`${root}\\System32\\WindowsPowerShell\\v1.0\\powershell.exe`, ["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", path.join(releases, version, "install.ps1")]);
    run(BIN, ["direct", "enable"]);
    if (!servicePid()) run(BIN, ["service", "install"]);

    const s = await Screen.open();
    const pid = servicePid();
    const before: Json[] = (await s.ask({ type: "setup.get" })).result.setupTools;
    for (const t of before) check(!t.installed && !t.manualCommand, `before: ${JSON.stringify(t)}`);
    const failed: string[] = [];
    for (const tool of TOOLS) {
      const began = Date.now();
      const { result } = await s.ask({ type: "setup.install", tool, termsAccepted: true });
      check(result.ok, `${tool}: ${result.error}`);
      const over = (m: Json) => m.type === "setup.tool" && m.tool.id === tool && (!m.tool.install || m.tool.install.state === "failed");
      const t = (await s.wait(`${tool} to be installed`, over, INSTALL_MS)).tool;
      const took = `${Math.round((Date.now() - began) / 1000)} s`;
      if (t.installed && t.version && !t.install) console.log(`✓ ${tool} ${t.version} (${took})`);
      else {
        console.log(`✗ ${tool} (${took}): ${t.install?.error}`);
        failed.push(tool);
      }
    }
    check(!failed.length, `not installed: ${failed.join(", ")}`);
    check(policy() === "Restricted", `the user's execution policy is ${policy()} now`);
    check(pid && servicePid() === pid, "gasho-daemon was started again meanwhile");

    const git = path.join(STATE, "tools/git");
    check(/^git version .*windows/m.test(execFileSync(path.join(git, "bin/bash.exe"), ["-lc", "git --version"], { env, encoding: "utf8" })), "Git's bash does not run git");
    const identity = { name: "Gasho CI", email: "ci@example.invalid" };
    const set = (await s.ask({ type: "setup.git", ...identity })).result;
    check(set.ok && set.setupTools[0].identity.email === identity.email, `setup.git: ${JSON.stringify(set)}`);
    s.close();
    run(BIN, ["uninstall"]);
    await until("gasho-daemon to be gone", () => !servicePid());
    console.log("✓ the tools were installed by a screen, without an administrator");
  } finally {
    served.kill();
  }
}

const args = process.argv.slice(2);
if (args.length !== 2) {
  console.error("usage: node scripts/check-windows-tools.ts <releases> <version>");
  process.exit(2);
}
await main(path.resolve(args[0]), args[1]).catch((e: Error) => {
  console.error(`✗ ${e.message}`);
  process.exitCode = 1;
});
process.exit();
