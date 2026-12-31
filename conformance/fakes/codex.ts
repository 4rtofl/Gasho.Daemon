#!/usr/bin/env -S node --disable-warning=ExperimentalWarning
// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The fake codex: what gasho-daemon runs of Codex's command line. It answers from a table the
// scenario writes ($CODEX_HOME/fake.json, read at every call; Daemon.codex), and records each call in
// $CODEX_HOME/fake.calls.jsonl ({ args }). Without an answer in the table:
//
// - `codex --version` prints "codex-cli 0.170.0"
// - `codex login status` says it is logged in (on stderr, as Codex does)
// - `codex app-server daemon start` prints the line of JSON Codex prints, with the socket the table names (`socket`):
//   the app-server is the scenario's own (lib/codex.ts), already listening there
import fs from "node:fs";
import path from "node:path";

type ArgPattern = string | { re: string };
interface Answer {
  args: ArgPattern[];
  stdout?: string;
  stderr?: string;
  exitCode?: number;
}
interface Table {
  answers?: Answer[];
  socket?: string;
}

const home = process.env.CODEX_HOME ?? path.join(process.env.HOME ?? "/", ".codex");
const args = process.argv.slice(2);
let table: Table = {};
try {
  table = JSON.parse(fs.readFileSync(path.join(home, "fake.json"), "utf8")) as Table;
} catch {
  // no table: the defaults
}
try {
  fs.appendFileSync(path.join(home, "fake.calls.jsonl"), `${JSON.stringify({ args })}\n`);
} catch {
  // no folder to record in
}

const matches = (pattern: ArgPattern[], a: string[]) =>
  pattern.length <= a.length && pattern.every((p, i) => (typeof p === "string" ? p === a[i] : new RegExp(p.re).test(a[i] ?? "")));

const defaults: Answer[] = [
  { args: ["--version"], stdout: "codex-cli 0.170.0\n" },
  { args: ["login", "status"], stderr: "Logged in using ChatGPT\n" },
  { args: ["app-server", "daemon", "start"], stdout: `${JSON.stringify({ status: "started", socketPath: table.socket ?? "" })}\n` },
];
const answer = [...(table.answers ?? []), ...defaults].find((a) => matches(a.args, args));
if (!answer) {
  process.stderr.write(`fake codex: no answer for ${JSON.stringify(args)}\n`);
  process.exit(2);
}
if (answer.stdout) process.stdout.write(answer.stdout);
if (answer.stderr) process.stderr.write(answer.stderr);
process.exitCode = answer.exitCode ?? 0;
