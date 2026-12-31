// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The command line: what each command says of wrong arguments, what it prints without a daemon running, and the
// commands that need none (version, hooks, service print, antigravity-hooks, setting, attach, wasm-check).
import fs from "node:fs";
import path from "node:path";
import type { Daemon } from "../lib/daemon.ts";
import { type Scene, scenario } from "../lib/scenario.ts";

/** Runs each list of arguments, one after the other. */
async function each(s: Scene, d: Daemon, commands: string[][], stdin = "") {
  for (const args of commands) await s.cli(d, args, { stdin });
}

scenario("cli:usage", "no command, an unknown one, and the usage of each command's wrong arguments", async (s) => {
  const d = await s.daemon();
  s.condensed = true;
  await each(s, d, [
    [], ["nope"], ["--help"], ["help"], ["-h"], ["version"], ["--version"], ["version", "extra"],
    ["hooks"], ["hooks", "nope"], ["hooks", "relay"], ["service"], ["service", "nope"],
    ["antigravity-hooks"], ["antigravity-hooks", "nope"], ["session"], ["session", "nope"], ["worktree"], ["worktree", "nope"],
    ["automation"], ["automation", "nope"], ["account"], ["account", "nope"], ["setting", "nope"], ["setting", "on"], ["setting", "on", "nope"],
    ["update", "a", "b"], ["update", "not-a-version"], ["register"], ["register", "--server"], ["register", "--code", "ABCD-EFGH"],
    ["register", "--server", "http://8.8.8.8", "--code", "ABCD-EFGH"], ["register", "--server", "ftp://127.0.0.1:9", "--code", "ABCD-EFGH"],
    ["register", "--server", "https://127.0.0.1:9", "--code", "bad"], ["register", "--server", "https://127.0.0.1:9", "--code", "ABCD-EFGH", "--nope"],
    ["install", "--code", "ABCD-EFGH"], ["run", "--nope"], ["mock-agent"], ["mock-agent", "nope"], ["acp-relay"], ["wasm-check"], ["wasm-check", "/nonexistent.wasm"],
  ]);
});

scenario("cli:arguments", "the arguments session, worktree, automation and account refuse before they ask the daemon", async (s) => {
  const d = await s.daemon();
  s.condensed = true;
  fs.writeFileSync(path.join(d.dir, "key"), "k\n");
  await each(s, d, [
    ["session", "launch"], ["session", "launch", "--cwd"], ["session", "launch", "--cwd", ".", "--agent", "nope"],
    ["session", "launch", "--cwd", ".", "--effort", "nope"], ["session", "launch", "--cwd", ".", "--agent", "qwen", "--effort", "nope"],
    ["session", "launch", "--cwd", ".", "--agent", "codex", "--effort", "nope"], ["session", "launch", "--cwd", ".", "--model", ""],
    ["session", "launch", "--cwd", ".", "--prompt", "a", "--prompt-file", "b"], ["session", "launch", "--cwd", ".", "--prompt-file", "missing"],
    ["session", "launch", "--cwd", ".", "--account", ""], ["session", "launch", "--cwd", ".", "--nope"],
    ["session", "send"], ["session", "send", "x"], ["session", "send", "x", "--text", "a", "--at", "yesterday"], ["session", "send", "x", "--file", "missing"],
    ["session", "answer"], ["session", "answer", "x", "--answer"], ["session", "wait"], ["session", "wait", "--for", "a"],
    ["session", "fork"], ["session", "remove"], ["session", "remove", "--x"], ["session", "unschedule"], ["session", "rename"],
    ["worktree", "remove"], ["worktree", "remove", "a", "b"], ["worktree", "name"], ["worktree", "name", "."], ["worktree", "name", ".", "n", "--clear"],
    ["automation", "add"], ["automation", "add", "--name", "n"], ["automation", "add", "--name", "n", "--worktree"],
    ["automation", "add", "--name", "n", "--cwd", ".", "--prompt", "p"], ["automation", "add", "--name", "n", "--on", "nope", "--worktree", "--prompt", "p"],
    ["automation", "add", "--name", "n", "--on", "schedule", "--at", "25:00", "--cwd", ".", "--prompt", "p"],
    ["automation", "add", "--name", "n", "--on", "schedule", "--at", "9:00", "--days", "xyz", "--cwd", ".", "--prompt", "p"],
    ["automation", "add", "--name", "n", "--on", "checks", "--conclusion", "nope", "--repo", "a/b", "--worktree", "--prompt", "p"],
    ["automation", "add", "--name", "n", "--on", "review", "--state", "nope", "--repo", "a/b", "--worktree", "--prompt", "p"],
    ["automation", "add", "--name", "n", "--on", "session", "--worktree", "--prompt", "p"],
    ["automation", "add", "--name", "n", "--on", "comment", "--comment-on", "x", "--repo", "a/b", "--worktree", "--prompt", "p"],
    ["automation", "add", "--name", "n", "--on", "review", "--repo", "bad", "--worktree", "--prompt", "p"],
    ["automation", "add", "--name", "n", "--name", "n"], ["automation", "add", "--unknown"], ["automation", "add", "--limit", "1"],
    ["automation", "edit"], ["automation", "pause"], ["automation", "pause", "a", "b"], ["automation", "resume", "--name", "x"], ["automation", "remove"],
    ["automation", "runs", "a", "b"], ["automation", "runs", "--limit", "x"], ["automation", "list", "x"],
    ["account", "list", "x"], ["account", "add-api"], ["account", "add-api", "--name", "n"], ["account", "add-api", "--name", "n", "--url", "u", "--model", "m"],
    ["account", "add-api", "--name", "n", "--url", "u", "--model", "m", "--key", "k"], ["account", "add-api", "--name=n", "--url=u", "--model=m", "--key-file=missing"],
    ["account", "add-api", "--name", "n", "--url", "u", "--model", "m", "--key-file", "key", "--key-stdin"],
    ["account", "add-api", "--name", "n", "--url", "u", "--model", "m", "--key-file", "key", "--context-tokens", "x"],
    ["account", "remove"], ["account", "remove", "a", "b"], ["account", "add-api", "--name"],
    ["update", "--nope"], ["attach", "nope"],
  ]);
});

scenario("cli:no-daemon", "with the daemon not running, what each command says", async (s) => {
  const d = await s.daemon();
  s.condensed = true;
  fs.writeFileSync(path.join(d.dir, "key"), "k\n");
  await each(s, d, [
    ["session", "list"], ["session", "scheduled"], ["session", "answer", "x"], ["session", "wait", "--for", "a", "--then", "b"],
    ["automation", "list"], ["automation", "add", "--name", "n", "--on", "schedule", "--at", "09:00", "--cwd", ".", "--prompt", "p"], ["automation", "runs"],
    ["account", "list"], ["account", "add-api", "--name", "n", "--url", "http://127.0.0.1:1", "--model", "m", "--key-file", "key"],
    ["account", "remove", "x"], ["worktree", "name", ".", "n"], ["update", "1.0.0"], ["attach"], ["attach", "x"], ["doctor"],
  ]);
});

scenario("cli:settings", "setting list, on and off, kept in the state folder", async (s) => {
  const d = await s.daemon();
  await each(s, d, [["setting"], ["setting", "list"], ["setting", "on", "codex-acp"], ["setting", "on", "codex-acp"], ["setting", "on", "acp-relay"], ["setting", "list"], ["setting", "off", "codex-acp"], ["setting", "off", "codex-acp"], ["setting", "list"], ["setting", "off", "bad"]]);
  s.fact("files", fs.readdirSync(d.stateDir).sort());
  for (const f of fs.readdirSync(d.stateDir).sort()) s.file(path.join(d.stateDir, f));
});

scenario("cli:hooks", "hooks print and install: new file, an existing one, again, a broken one, and antigravity's", async (s) => {
  const d = await s.daemon();
  const settings = path.join(d.home, ".claude", "settings.json");
  await each(s, d, [["hooks", "print"], ["hooks", "install"]]);
  s.file(settings);
  await each(s, d, [["hooks", "install"]]);
  s.file(settings);
  const other = path.join(d.dir, "s.json");
  fs.writeFileSync(other, JSON.stringify({ model: "opus", env: { A: "1" }, hooks: { Stop: [{ hooks: [{ type: "command", command: "echo mine" }] }], PreToolUse: [{ matcher: "Bash", hooks: [{ type: "command", command: "gasho-daemon hooks relay http://127.0.0.1:1/hooks" }] }] } }, null, 2));
  await each(s, d, [["hooks", "install", "--settings", other]]);
  s.file(other);
  fs.writeFileSync(other, "{ broken");
  await each(s, d, [["hooks", "install", "--settings", other]]);
  s.file(other);
  fs.writeFileSync(other, "[1]");
  await each(s, d, [["hooks", "install", "--settings", other], ["hooks", "install", "--settings"]]);
  await each(s, d, [["antigravity-hooks", "print"], ["antigravity-hooks", "install"], ["antigravity-hooks", "install"]]);
  const agy = path.join(d.home, ".gemini", "config", "hooks.json");
  s.file(agy);
  await each(s, d, [["antigravity-hooks", "uninstall"], ["antigravity-hooks", "uninstall"]]);
  s.file(agy);
  fs.writeFileSync(agy, JSON.stringify({ other: { PreToolUse: [] } }));
  await each(s, d, [["antigravity-hooks", "install"]]);
  s.file(agy);
});

scenario("cli:hook-commands", "antigravity-hook and hooks relay: what they answer to what they read", async (s) => {
  const d = await s.daemon();
  const inputs = ["", "not json", "{}", JSON.stringify({ tool_name: "Write", tool_input: { file_path: "/etc/passwd" }, cwd: "/tmp" })];
  for (const stdin of inputs) await s.cli(d, ["antigravity-hook"], { stdin });
  // Nothing listens: the relay says so (or nothing) and ends.
  for (const stdin of ["{}", ""]) await s.cli(d, ["hooks", "relay", "http://127.0.0.1:1/hooks"], { stdin });
  await s.cli(d, ["hooks", "relay", "not a url"], { stdin: "{}" });
});

scenario("cli:service-print", "service print: the unit of the service, and doctor before it is installed", async (s) => {
  const d = await s.daemon();
  await s.cli(d, ["service", "print"]);
});
