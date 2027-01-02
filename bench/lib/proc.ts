// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What Linux says about processes and the machine (/proc and cgroups), as Gasho.Hub's tests/perf/proc.ts reads it.
import fs from "node:fs";
import os from "node:os";

export const TICKS = 100;

const read = (file: string): string => {
  try {
    return fs.readFileSync(file, "utf8");
  } catch {
    return "";
  }
};

/** User and system CPU time in ms of `pid`, with that of the children it has waited for when `children`. */
export function cpuMs(pid: number, children = false): number {
  const s = read(`/proc/${pid}/stat`);
  if (!s) return 0;
  const f = s.slice(s.lastIndexOf(")") + 2).split(" ");
  const n = (i: number) => Number(f[i] ?? 0);
  return ((n(11) + n(12) + (children ? n(13) + n(14) : 0)) * 1000) / TICKS;
}

/** A field of /proc/<pid>/status or smaps_rollup, in KiB; 0 when the process is gone. */
function kb(file: string, name: string): number {
  return Number(new RegExp(`^${name}:\\s+(\\d+)`, "m").exec(read(file))?.[1] ?? 0);
}
export const pssKb = (pid: number) => kb(`/proc/${pid}/smaps_rollup`, "Pss");
export const rssKb = (pid: number) => kb(`/proc/${pid}/status`, "VmRSS");
export const peakRssKb = (pid: number) => kb(`/proc/${pid}/status`, "VmHWM");
export const threads = (pid: number) => kb(`/proc/${pid}/status`, "Threads");
export function fds(pid: number): number {
  try {
    return fs.readdirSync(`/proc/${pid}/fd`).length;
  } catch {
    return 0;
  }
}

export interface Found {
  pid: number;
  cmdline: string[];
}

/**
 * The processes whose command line or environment names `dir` (a temporary folder of this measurement): only ones this
 * measurement started, directly or not.
 */
export function processesOf(dir: string): Found[] {
  const found: Found[] = [];
  for (const name of fs.readdirSync("/proc")) {
    const pid = Number(name);
    if (!Number.isInteger(pid) || pid === process.pid) continue;
    const cmdline = read(`/proc/${pid}/cmdline`);
    if (cmdline.includes(dir) || read(`/proc/${pid}/environ`).includes(dir)) found.push({ pid, cmdline: cmdline.split("\0").filter(Boolean) });
  }
  return found;
}

/** The cgroup (v2) folder of `pid`. */
export function cgroupOf(pid: number): string {
  const at = /^0::(.*)$/m.exec(read(`/proc/${pid}/cgroup`))?.[1];
  return at ? `/sys/fs/cgroup${at.trim()}` : "";
}

export const cgroupPeakKb = (dir: string) => Number(read(`${dir}/memory.peak`) || 0) / 1024;

/** The CPU time in ms all of the machine's cores have been busy since it started. */
export function machineBusyMs(): number {
  return os.cpus().reduce((n, c) => n + c.times.user + c.times.nice + c.times.sys + c.times.irq, 0);
}

/** Microseconds some task waited for I/O (pressure stall information). */
export function ioStallUs(): number | undefined {
  const m = /^some .*total=(\d+)/m.exec(read("/proc/pressure/io"));
  return m ? Number(m[1]) : undefined;
}

/** SIGKILL to the processes of `dir`; one that has ended meanwhile is no error. */
export function killAll(dir: string): void {
  for (const p of processesOf(dir)) {
    try {
      process.kill(p.pid, "SIGKILL");
    } catch {
      // already gone
    }
  }
}
