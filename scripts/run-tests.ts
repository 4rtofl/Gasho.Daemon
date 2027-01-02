// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Runs a command that runs tests (cargo test, cargo nextest), as it would run without this: what it prints passes
// through, and it ends with the same code. A line in the job's summary then says how many tests there were, how they
// ended and how long they took, so that runs can be compared on GitHub's page (4rtofl/Gasho.Epic#2316).
//
//   node scripts/run-tests.ts <what they are> <command> [<argument>...]
import { spawn } from "node:child_process";
import { appendFileSync } from "node:fs";
import { type Counts, counts } from "./test-log.ts";

/** The summary's line. ms: how long the command ran; built: the part of it that was the build, when it said its end. */
export function summary(name: string, c: Counts | undefined, code: number, ms: number, built?: number): string {
  const s = (n: number) => `${Math.round(n / 1000)} s`;
  const time = built === undefined ? `in ${s(ms)}` : `in ${s(ms - built)} after ${s(built)} of building`;
  const how = c ? `${c.passed + c.failed + c.ignored} tests, ${c.passed} passed, ${c.failed} failed, ${c.ignored} left out` : `no result (ended with ${code})`;
  return `- ${name}: ${how}, ${time}\n`;
}

async function main([name, command, ...args]: string[]): Promise<number> {
  const start = Date.now();
  let built: number | undefined;
  let text = "";
  const child = spawn(command, args, { stdio: ["inherit", "pipe", "pipe"] });
  for (const [from, to] of [
    [child.stdout, process.stdout],
    [child.stderr, process.stderr],
  ] as const) {
    from.setEncoding("utf8");
    // Each output by whole lines, so that the two do not cut each other's in what is read.
    let rest = "";
    from.on("data", (chunk: string) => {
      to.write(chunk);
      const at = chunk.lastIndexOf("\n") + 1;
      if (at === 0) return void (rest += chunk);
      const whole = rest + chunk.slice(0, at);
      rest = chunk.slice(at);
      text += whole;
      if (built === undefined && /^ +Finished `/m.test(whole.replace(/\x1b\[[0-9;]*m/g, ""))) built = Date.now() - start;
    });
    from.on("end", () => (text += rest));
  }
  const code = await new Promise<number>((resolve) => {
    child.on("error", (e) => {
      console.error(`${command}: ${e.message}`);
      resolve(127);
    });
    // Ended by a signal, it has no code. A process that a test left behind can keep the outputs open: what is still on its
    // way is waited for, and it is not.
    child.on("exit", (code) => {
      const end = () => resolve(code ?? 1);
      child.on("close", end);
      setTimeout(end, 5_000).unref();
    });
  });
  child.stdout.destroy();
  child.stderr.destroy();
  const line = summary(name, counts(text), code, Date.now() - start, built);
  process.stdout.write(line);
  if (process.env.GITHUB_STEP_SUMMARY) appendFileSync(process.env.GITHUB_STEP_SUMMARY, line);
  return code;
}

if (import.meta.main) process.exitCode = await main(process.argv.slice(2));
