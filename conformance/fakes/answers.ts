// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What the fake gh and npm share (from 4rtofl/Gasho's e2e/harness/fakes.ts and bin/run.ts): the call is recorded in
// $HOME/.gasho-e2e/<name>.calls.jsonl, then the first answer of $HOME/.gasho-e2e/<name>.json that fits its arguments
// is given. The table is read at every call, so a scenario can change the answers while it runs.
import fs from "node:fs/promises";
import os from "node:os";
import path from "node:path";

interface Answer {
  /** The call's arguments must start with these; { re } is a regular expression. */
  args: (string | { re: string })[];
  stdout?: string;
  stderr?: string;
  exitCode?: number;
  /** gh release download: the text written to the file that follows --output. */
  output?: string;
  /** …or the file copied there. */
  outputFile?: string;
  /** A folder copied into the folder the command runs in, at `to` (npm install). */
  copyInto?: { from: string; to: string };
  delayMs?: number;
}

export async function runFake(name: "gh" | "npm"): Promise<never> {
  const args = process.argv.slice(2);
  const dir = path.join(os.homedir(), ".gasho-e2e");
  // Not made when it is not there: the scenario is over and its folder removed.
  await fs.appendFile(path.join(dir, `${name}.calls.jsonl`), `${JSON.stringify({ args, cwd: process.cwd(), at: Date.now() })}\n`).catch(() => undefined);
  let table: { answers?: Answer[] } = {};
  try {
    table = JSON.parse(await fs.readFile(path.join(dir, `${name}.json`), "utf8")) as { answers?: Answer[] };
  } catch {
    // no table: nothing is answered
  }
  const fits = (a: Answer) => a.args.length <= args.length && a.args.every((p, i) => (typeof p === "string" ? p === args[i] : new RegExp(p.re).test(args[i] ?? "")));
  const answer = table.answers?.find(fits);
  if (!answer) {
    process.stderr.write(`fake ${name}: no answer for: ${args.join(" ")}\n`);
    return exit(1);
  }
  if (answer.delayMs) await new Promise((r) => setTimeout(r, answer.delayMs));
  const i = args.indexOf("--output");
  const out = i >= 0 ? args[i + 1] : undefined;
  if (out && answer.output !== undefined) await fs.writeFile(out, answer.output);
  if (out && answer.outputFile !== undefined) await fs.copyFile(answer.outputFile, out);
  if (answer.copyInto) await fs.cp(answer.copyInto.from, path.join(process.cwd(), answer.copyInto.to), { recursive: true, verbatimSymlinks: true });
  if (answer.stdout) process.stdout.write(answer.stdout);
  if (answer.stderr) process.stderr.write(answer.stderr);
  return exit(answer.exitCode ?? 0);
}

/** Ends once what was written has gone out (a pipe takes it in parts). */
function exit(code: number): Promise<never> {
  return new Promise(() => {
    process.stdout.write("", () => process.stderr.write("", () => process.exit(code)));
  });
}
