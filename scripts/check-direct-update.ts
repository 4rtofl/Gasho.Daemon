// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Checks the terminals and the update of the direct way (docs/direct-connection.md) as a machine without a registration
// runs them: releases of two versions are served by a local HTTP server as gasho.4rtofl.org/daemon/ serves them
// (serve-releases.ts), the first is installed with its install.sh and runs as the service, and a screen connected to
// direct.sock, which this script is, has it update. CI runs it on macOS (launchd, .github/workflows/ci.yml) and on
// Windows (gasho-daemon-service, scripts/check-windows-as.ps1); on Linux it wants a user systemd. It installs into the
// machine's own home: run it in a container or on a runner, never at home.
//
//   - the screen is told the newer version, starts a session of the mock agents and types into a terminal
//   - the update to a version that does not start well (it is killed before its trial ends): the version before is back,
//     says so, and the direct way is open again, with the session and the terminal
//   - the update again: the newer version is confirmed, with the same session and the same shell in the terminal
//
//   node scripts/check-direct-update.ts <releases> <from> <to>
//
// <releases> holds <version>/, as check-update.sh takes it.
import { execFileSync, spawn } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { BIN, ROOT, STATE, Screen, WINDOWS, check, servicePid, until, type Json } from "./direct-screen.ts";

/** Long enough to end the new version while it is on trial. */
const TRIAL_MS = 15_000;

/** The version `current` leads to. */
function current(): string {
  try {
    return path.basename(fs.readlinkSync(path.join(ROOT, "current")));
  } catch {
    return "";
  }
}

/** The trial on record, while an update is on one. */
function trial(): Json | undefined {
  try {
    return JSON.parse(fs.readFileSync(path.join(ROOT, "trial.json"), "utf8")) as Json;
  } catch {
    return undefined;
  }
}

/** The session and the terminal go on: what the shell was told before is still known to it. */
async function goesOn(s: Screen, sessionId: string, version: string, word: string): Promise<void> {
  await until(`gasho-daemon ${version}`, () => s.machine.daemonVersion === version);
  await until("the session", () => s.machine.sessions?.some((x: Json) => x.sessionId === sessionId));
  const terminal = await s.terminal(sessionId);
  s.say({ type: "terminal.input", terminal, data: `echo ${word}$kept\r` });
  await s.shows(terminal, `${word}42`);
}

async function main(releases: string, from: string, to: string): Promise<void> {
  check(!fs.existsSync(ROOT) && !fs.existsSync(path.join(STATE, "daemon.json")), "gasho-daemon is here already: run this on a machine without it");
  const served = spawn(process.execPath, [path.join(import.meta.dirname, "serve-releases.ts"), releases, "--latest", to], { stdio: ["ignore", "pipe", "inherit"] });
  const work = fs.mkdtempSync(path.join(os.tmpdir(), "direct-update-"));
  try {
    const base = await new Promise<string>((done) => served.stdout.once("data", (d: Buffer) => done(d.toString().split("\n")[0])));
    served.stdout.resume();
    fs.mkdirSync(STATE, { recursive: true });
    fs.writeFileSync(path.join(STATE, "daemon.env"), `GASHO_MOCK_AGENTS=1\nGASHO_DAEMON_RELEASES=${base}\nGASHO_DAEMON_PROBATION_MS=${TRIAL_MS}\n`);

    console.log(`--- install ${from}, and have it open the direct way`);
    const env = { ...process.env, GASHO_DAEMON_RELEASES: base };
    const script = (name: string) => path.join(releases, from, name);
    const [program, given] = WINDOWS
      ? ["powershell.exe", ["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", script("install.ps1")]]
      : ["sh", [script("install.sh")]];
    execFileSync(program, given, { env, stdio: ["ignore", "inherit", "inherit"] });
    execFileSync(BIN, ["direct", "enable"], { stdio: "inherit" });
    // Enabled, it is started as one registered is.
    if (!servicePid()) execFileSync(BIN, ["service", "install"], { stdio: "inherit" });

    let s = await Screen.open();
    await until("the newer version", () => s.latest.daemon === to);
    await until("the update", () => s.machine.update?.canUpdate);
    check(s.machine.daemonVersion === from, `gasho-daemon ${s.machine.daemonVersion} runs, not ${from}`);
    // Antigravity has not been tried on Windows (docs/windows.md).
    const agent = WINDOWS ? "claude" : "antigravity";
    await until("the agents", () => s.machine.agents?.[agent]?.canLaunch);
    const launched = (await s.ask({ type: "session.launch", cwd: work, agent, trust: true, name: "direct-update" })).result;
    check(launched.ok, `no session: ${launched.error}`);
    // The only one here: of Claude Code, the answer does not say which.
    const sessionId: string = launched.sessionId ?? (await until("the session", () => s.machine.sessions?.[0]?.sessionId));
    const terminal = await s.terminal(sessionId);
    // PowerShell on Windows, a shell of Unix elsewhere.
    s.say({ type: "terminal.input", terminal, data: `${WINDOWS ? "$" : ""}kept=42; echo was$kept\r` });
    await s.shows(terminal, "was42");

    console.log(`--- update to ${to}, which does not start well`);
    const update = async () => {
      const { result } = await s.ask({ type: "daemon.update", version: to });
      check(result.ok, `no update: ${result.error}`);
      await s.ended();
    };
    await update();
    await until(`${to} on trial`, () => trial()?.to === to && trial()!.starts >= 1);
    process.kill(await until("its process", servicePid), "SIGKILL");
    await until(`${from} to be back`, () => current() === from);
    s = await Screen.open();
    await goesOn(s, sessionId, from, "back");
    await until("why it went back", () => s.machine.update?.rolledBack?.from === to);
    console.log(`✓ went back to ${from}: ${s.machine.update.rolledBack.error}`);

    console.log(`--- update to ${to}`);
    await update();
    s = await Screen.open();
    await goesOn(s, sessionId, to, "new");
    await until("the trial to end", () => !trial() && !s.machine.update?.progress);
    check(current() === to, `${to} did not stay`);
    await goesOn(s, sessionId, to, "stays");
    s.close();
    console.log(`✓ gasho-daemon ${from} was updated to ${to} by a screen connected directly`);
  } finally {
    served.kill();
    // On Windows, the folder a session works in cannot be removed: it is left to the runner.
    if (!WINDOWS) fs.rmSync(work, { recursive: true, force: true });
  }
}

const args = process.argv.slice(2);
if (args.length !== 3) {
  console.error("usage: node scripts/check-direct-update.ts <releases> <from> <to>");
  process.exit(2);
}
await main(path.resolve(args[0]), args[1], args[2]).catch((e: Error) => {
  console.error(`✗ ${e.message}`);
  process.exitCode = 1;
});
process.exit();
