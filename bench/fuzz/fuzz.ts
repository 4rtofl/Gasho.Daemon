// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Feeds a gasho-daemon mutated inputs from outside and looks for ends and hangs. The mutations follow from --seed, so
// that two implementations get the same inputs. What ended or hung it is kept in bench/fuzz/.found/.
//
//   node bench/fuzz/fuzz.ts --impl <name>=<folder> [--target transcript,hub,terminal,g2rusl] [--iterations 500]
//                           [--seed 1] [--seconds <n>] [--out <file>]
//
// With --seconds each target gets that much time instead of a number of inputs, and goes on after a finding (with a new
// gasho-daemon and the next inputs of the same seed), up to 20 findings.
import { spawn } from "node:child_process";
import fs from "node:fs";
import net from "node:net";
import path from "node:path";
import { createInterface } from "node:readline";
import { parseArgs } from "node:util";
import { type Impl, parseImpl, sleep, tmp, withDaemon } from "../lib/daemon.ts";
import { projectDir } from "../lib/fixtures.ts";
import { killAll } from "../lib/proc.ts";

const SEEDS = path.join(import.meta.dirname, "seeds");
const FOUND = path.join(import.meta.dirname, ".found");

/** mulberry32: the same numbers for the same seed. */
function random(seed: number): (n: number) => number {
  let a = seed >>> 0;
  return (n) => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = a;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return (((t ^ (t >>> 14)) >>> 0) % Math.max(1, n)) | 0;
  };
}

const WORDS = ["{", "}", "[", "]", '"', ":", ",", "null", "-1", "1e999", "18446744073709551616", "\\u0000", "\\ud800", "\x1b[", "\x1b]", "999999999;", "\x00", "\xff", "\n", "<", ">", "</", "${", "type", "{{{{{{{{{{{{{{{{"];

export function mutate(input: Buffer, rnd: (n: number) => number): Buffer {
  let b = input;
  for (let k = rnd(4); k >= 0; k--) {
    const at = rnd(b.length + 1);
    const len = rnd(32) + 1;
    const word = Buffer.from(WORDS[rnd(WORDS.length)]!, "latin1");
    const cut = [b.subarray(0, at), b.subarray(Math.min(b.length, at + len))] as const;
    switch (rnd(7)) {
      case 0:
        b = Buffer.from(b);
        if (b.length) b[rnd(b.length)]! ^= 1 << rnd(8);
        break;
      case 1:
        b = Buffer.concat([...cut]);
        break;
      case 2:
        b = Buffer.concat([b.subarray(0, at), word, b.subarray(at)]);
        break;
      case 3:
        b = Buffer.concat([cut[0], word, cut[1]]);
        break;
      case 4:
        b = b.subarray(0, at);
        break;
      case 5: {
        const piece = b.subarray(at, at + len);
        b = Buffer.concat([b.subarray(0, at), ...Array<Buffer>(2 ** rnd(10)).fill(piece), b.subarray(at)]).subarray(0, 1 << 20);
        break;
      }
      default:
        b = Buffer.concat([word, b]);
    }
  }
  return b;
}

interface Finding {
  iteration: number;
  what: string;
  input: Buffer;
}

/** Whether the i-th input (from 0) of this start of the target is still to be given. */
type More = (i: number) => boolean;
type Target = (impl: Impl, rnd: (n: number) => number, more: More) => Promise<Finding | undefined>;

const seed = (name: string) => fs.readFileSync(path.join(SEEDS, name));
const lines = (name: string) => seed(name).toString().split("\n").filter(Boolean);

const TARGETS: Record<string, Target> = {
  /** A conversation file, mutated, then asked for a page. */
  async transcript(impl, rnd, more) {
    // The sessions are looked at often, or each input waits for the next look.
    return withDaemon(impl, { env: { GASHO_POLL_MS: "200" } }, async (d, hub) => {
      const dir = path.join(d.claudeDir, "projects", projectDir(d.work));
      fs.mkdirSync(dir, { recursive: true });
      const pid = d.sleeper();
      for (let i = 0; more(i); i++) {
        const id = `00000000-0000-4000-8000-${String(i).padStart(12, "0")}`;
        const input = mutate(Buffer.from(seed("transcript.jsonl").toString().replaceAll('"S"', `"${id}"`)), rnd);
        fs.writeFileSync(path.join(dir, `${id}.jsonl`), input);
        const listed = hub.next((m) => m.type === "sessions" && m.sessions.some((s: any) => s.sessionId === id), 15_000, "sessions");
        d.session({ pid, sessionId: id });
        try {
          await listed;
          await hub.ask({ type: "transcript.get", sessionId: id, limit: 50 }, "transcript.page", 15_000);
        } catch (e) {
          return { iteration: i, what: d.ended ? `ended: ${d.log.slice(-500)}` : `hung: ${e}`, input };
        }
        if (d.ended) return { iteration: i, what: `ended: ${d.log.slice(-500)}`, input };
      }
      return undefined;
    });
  },

  /** A message of the Gasho server, mutated. */
  async hub(impl, rnd, more) {
    return withDaemon(impl, {}, async (d, hub) => {
      const seeds = lines("hub.jsonl");
      for (let i = 0; more(i); i++) {
        const input = mutate(Buffer.from(seeds[rnd(seeds.length)]!), rnd);
        if (!hub.conn || hub.conn.closed) await hub.next("hello", 120_000);
        hub.conn!.sendText(input.toString());
        try {
          if (i % 10 === 9) await hub.ask({ type: "transcript.get", sessionId: "none", limit: 1 }, "transcript.page", 15_000);
          else await sleep(5);
        } catch (e) {
          return { iteration: i, what: d.ended ? `ended: ${d.log.slice(-500)}` : `hung: ${e}`, input };
        }
        if (d.ended) return { iteration: i, what: `ended: ${d.log.slice(-500)}`, input };
      }
      // The messages after the last question are answered too.
      try {
        await hub.ask({ type: "transcript.get", sessionId: "none", limit: 1 }, "transcript.page", 15_000);
      } catch (e) {
        return { iteration: 0, what: d.ended ? `ended: ${d.log.slice(-500)}` : `hung after the last input: ${e}`, input: Buffer.alloc(0) };
      }
      return undefined;
    });
  },

  /** Bytes a program writes to its terminal, mutated, through gasho-terminal-host. */
  async terminal(impl, rnd, more) {
    for (let i = 0; more(i); i++) {
      const input = mutate(seed("terminal.bin"), rnd);
      const dir = tmp("gbf-");
      const env = { PATH: "/usr/bin:/bin", HOME: dir };
      fs.writeFileSync(path.join(dir, "in"), input);
      fs.writeFileSync(path.join(dir, "c.json"), JSON.stringify({ name: "fuzz", socket: path.join(dir, "s.sock"), file: "/bin/sh", args: ["-c", "cat in; sleep 30"], cwd: dir, env, cols: 80, rows: 24 }));
      const proc = spawn(path.join(impl.bin, "gasho-terminal-host"), [path.join(dir, "c.json")], { cwd: dir, env, stdio: "ignore" });
      try {
        // Until the host listens: on a busy machine a single try a moment after the start finds no socket yet.
        for (let tries = 0; !fs.existsSync(path.join(dir, "s.sock")) && tries < 1000 && proc.exitCode === null && proc.signalCode === null; tries++) await sleep(10);
        await sleep(100);
        const answered = await new Promise<boolean>((resolve) => {
          const s = net.connect(path.join(dir, "s.sock"));
          const late = setTimeout(() => (s.destroy(), resolve(false)), 10_000);
          s.on("error", () => (clearTimeout(late), resolve(false)));
          createInterface({ input: s })
            .on("line", (l) => (clearTimeout(late), s.destroy(), resolve(l.includes('"ok":true'))))
            .on("error", () => undefined);
          s.write('{"op":"screen"}\n');
        });
        if (!answered) return { iteration: i, what: proc.exitCode === null && proc.signalCode === null ? "hung" : `ended: ${proc.exitCode ?? proc.signalCode}`, input };
      } finally {
        proc.kill("SIGKILL");
        killAll(dir);
        fs.rmSync(dir, { recursive: true, force: true });
      }
    }
    return undefined;
  },

  /** A G2RUSL source, mutated, checked by `gasho-daemon mcp`'s g2_check. */
  async g2rusl(impl, rnd, more) {
    return withDaemon(impl, {}, async (d) => {
      const seeds = [seed("g2rusl-draw.g2"), seed("g2rusl-live.g2")];
      const proc = spawn(d.program, ["mcp", "--tools", "g2rusl"], { cwd: d.dir, env: d.env, stdio: ["pipe", "pipe", "ignore"] });
      let got: (() => void) | undefined;
      createInterface({ input: proc.stdout! }).on("line", () => got?.());
      try {
        for (let i = 0; more(i); i++) {
          const input = mutate(seeds[rnd(seeds.length)]!, rnd);
          const answered = await new Promise<boolean>((resolve) => {
            const late = setTimeout(() => resolve(false), 15_000);
            const gone = () => (clearTimeout(late), resolve(false));
            proc.once("exit", gone);
            got = () => (clearTimeout(late), proc.off("exit", gone), resolve(true));
            proc.stdin!.write(`${JSON.stringify({ jsonrpc: "2.0", id: i, method: "tools/call", params: { name: "g2_check", arguments: { source: input.toString() } } })}\n`);
          });
          if (!answered) return { iteration: i, what: proc.exitCode === null && proc.signalCode === null ? "hung" : `ended: ${proc.exitCode ?? proc.signalCode}`, input };
        }
        return undefined;
      } finally {
        proc.kill("SIGKILL");
      }
    });
  },
};

const { values } = parseArgs({
  options: {
    impl: { type: "string" },
    target: { type: "string" },
    iterations: { type: "string", default: "500" },
    seconds: { type: "string" },
    seed: { type: "string", default: "1" },
    out: { type: "string" },
  },
});
if (!values.impl) {
  console.error(`usage: node bench/fuzz/fuzz.ts --impl <name>=<folder> [--target ${Object.keys(TARGETS).join(",")}] [--iterations 500] [--seconds <n>] [--seed 1] [--out <file>]`);
  process.exit(2);
}
const impl = parseImpl(values.impl);
const MOST_FINDINGS = 20;
interface Done {
  inputs: number;
  seconds: number;
  findings: { input: number; what: string; file: string }[];
  /** The target itself could not go on (the daemon could not start, …). */
  error?: string;
}
const results: Record<string, Done> = {};
let bad = 0;
for (const name of values.target ? values.target.split(",") : Object.keys(TARGETS)) {
  const began = Date.now();
  // From the first input, so that a slow start of the gasho-daemon on a busy machine does not use the target's time.
  let deadline: number | undefined;
  const rnd = random(Number(values.seed));
  const done: Done = (results[name] = { inputs: 0, seconds: 0, findings: [] });
  for (;;) {
    const before = done.inputs;
    const more: More = (i) => {
      if (values.seconds) deadline ??= Date.now() + Number(values.seconds) * 1000;
      const on = deadline ? Date.now() < deadline : before + i < Number(values.iterations);
      if (on) done.inputs = before + i + 1;
      return on;
    };
    let f: Finding | undefined;
    try {
      f = await TARGETS[name]!(impl, rnd, more);
    } catch (e) {
      done.error = String(e instanceof Error ? e.message : e).slice(0, 2000);
      bad++;
      console.log(`${name}: could not go on after ${done.inputs} inputs: ${done.error.split("\n")[0]}`);
      break;
    }
    if (!f) break;
    bad++;
    fs.mkdirSync(FOUND, { recursive: true });
    const at = before + f.iteration;
    const file = path.join(FOUND, `${impl.name}-${name}-seed${values.seed}-${at}`);
    fs.writeFileSync(file, f.input);
    done.findings.push({ input: at, what: f.what.slice(0, 2000), file });
    console.log(`${name}: input ${at} ${f.what}\n  kept in ${file}`);
    if (!deadline || Date.now() >= deadline || done.findings.length >= MOST_FINDINGS) break;
  }
  done.seconds = (Date.now() - began) / 1000;
  console.log(`${name}: ${done.inputs} inputs, ${done.findings.length} findings (${done.seconds.toFixed(1)} s)`);
  if (values.out) {
    fs.mkdirSync(path.dirname(path.resolve(values.out)), { recursive: true });
    fs.writeFileSync(values.out, `${JSON.stringify({ impl, seed: Number(values.seed), seconds: values.seconds, results }, null, 2)}\n`);
  }
}
process.exit(bad ? 1 : 0);
