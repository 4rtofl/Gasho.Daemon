// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Keeps one gasho-daemon under a mixed load for hours: hooks, pages of a conversation, git graphs, sessions started and
// removed, and now and then the Gasho server's connection cut. Every interval it records the memory, file descriptors
// and threads of the daemon and its terminal hosts, and the ends nobody asked for; at the end, how much each grew an
// hour (least squares).
//
//   node bench/soak.ts --impl <name>=<folder> [--hours 8] [--interval 60] [--out <file>]
import fs from "node:fs";
import path from "node:path";
import { parseArgs } from "node:util";
import { launch, mixedRound, mixedSetup, memory } from "./items.ts";
import { parseImpl, sleep, withDaemon } from "./lib/daemon.ts";
import { fds, pssKb, threads } from "./lib/proc.ts";
import { slope } from "./lib/stats.ts";

const { values } = parseArgs({
  options: { impl: { type: "string" }, hours: { type: "string", default: "8" }, interval: { type: "string", default: "60" }, out: { type: "string" } },
});
if (!values.impl) {
  console.error("usage: node bench/soak.ts --impl <name>=<folder> [--hours 8] [--interval 60] [--out <file>]");
  process.exit(2);
}
const impl = parseImpl(values.impl);
const hours = Number(values.hours);
const interval = Number(values.interval) * 1000;
const out = path.resolve(values.out ?? path.join(import.meta.dirname, ".out", `soak-${impl.name}-${Date.now()}.json`));
fs.mkdirSync(path.dirname(out), { recursive: true });

interface Sample {
  hours: number;
  daemonPssKb: number;
  fds: number;
  threads: number;
  hosts: number;
  hostsPssKb: number;
  rounds: number;
  errors: number;
  abnormalExits: number;
}
const samples: Sample[] = [];
const errors: string[] = [];
const WATCHED = ["daemonPssKb", "fds", "threads", "hosts", "hostsPssKb"] as const;
const slopesNow = () => Object.fromEntries(WATCHED.map((k) => [`${k}PerHour`, slope(samples.map((x) => x.hours), samples.map((x) => x[k]))]));
const save = (done: boolean, more: object = {}) => fs.writeFileSync(out, `${JSON.stringify({ impl, hours, done, samples, slopes: slopesNow(), errors, ...more }, null, 2)}\n`);

const main = () => withDaemon(impl, {}, async (d, hub) => {
  const ids = await mixedSetup(d, hub);
  const started = Date.now();
  let next = started;
  let rounds = 0;
  let exits = 0;
  let failed = 0;
  let live: string[] = [];
  while (Date.now() - started < hours * 3_600_000) {
    try {
      if (d.ended) {
        exits++;
        errors.push(`gasho-daemon ended: ${d.log.slice(-2000)}`);
        await d.start(hub);
      }
      await mixedRound(d, hub, ids, rounds);
      if (rounds % 50 === 0) live.push(await launch(d, hub, `soak-${rounds}`));
      if (live.length > 3) {
        const r = await d.cli(["session", "remove", live.shift()!]);
        if (r.code !== 0) throw new Error(`session remove: ${r.stderr}`);
      }
      if (rounds % 500 === 499) {
        const hello = hub.next("hello", 120_000);
        hub.conn?.destroy();
        await hello;
      }
      rounds++;
    } catch (e) {
      failed++;
      if (errors.length < 100) errors.push(String(e));
      await sleep(1000);
    }
    if (Date.now() >= next && !d.ended) {
      next += interval;
      const m = memory(d);
      const s: Sample = {
        hours: (Date.now() - started) / 3_600_000,
        daemonPssKb: pssKb(d.pid),
        fds: fds(d.pid),
        threads: threads(d.pid),
        hosts: m.hosts.length,
        hostsPssKb: m.hosts.reduce((a, b) => a + b, 0),
        rounds,
        errors: failed,
        abnormalExits: exits,
      };
      samples.push(s);
      save(false);
      console.log(JSON.stringify(s));
    }
    await sleep(100);
  }
  save(true, { rounds, failedRounds: failed, abnormalExits: exits });
});
try {
  await main();
} catch (e) {
  // Not even started (or lost for good): say so, with what was sampled.
  save(true, { failed: String(e instanceof Error ? e.message : e).slice(0, 2000) });
  console.error(`soak failed: ${e instanceof Error ? e.message : e}`);
  process.exit(1);
}

const slopes = WATCHED.map((k) => `| ${k} | ${samples[0]?.[k]} | ${samples.at(-1)?.[k]} | ${slope(samples.map((x) => x.hours), samples.map((x) => x[k])).toFixed(2)} |`);
const last = samples.at(-1);
console.log(["", "| 項目 | 最初 | 最後 | 1 時間あたりの傾き |", "|---|---:|---:|---:|", ...slopes, "", `回した周：${last?.rounds}、失敗した周：${last?.errors}、求めていない終了：${last?.abnormalExits}`, "", out].join("\n"));
process.exit(0);
