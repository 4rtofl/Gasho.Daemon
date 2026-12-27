// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Fails when the copy of the plugins' WIT that gasho-daemon is built with (wasm-host/wit) is not the WIT of Gasho.Plugins
// (wit/, with its deps): a component made against it would then not be what gasho-daemon runs
// (4rtofl/Gasho.Epic#1175). It is that of Gasho.Plugins' main, or of one of its open pull requests: where a person
// approves an Epic first, neither the pull request here nor the one there is merged before, and each would wait for the
// other (4rtofl/Gasho.Daemon#474). Those from forks do not count: anybody can open one.
//
//   node scripts/check-wit.ts [WIT_DIR]
//
// WIT_DIR is a folder to compare with instead of Gasho.Plugins (cloned from github.com); GASHO_PLUGINS_REF names one
// branch of it to compare with, and nothing else. GH_TOKEN: for GitHub's API, which answers more often with one.
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { ROOT } from "./native.ts";

export const OURS = "wasm-host/wit";
export const REPO = "4rtofl/Gasho.Plugins";
export const PLUGINS = `https://github.com/${REPO}.git`;

/** The files under `dir` ("/"-separated paths from it), with their bytes. */
export function files(dir: string): Map<string, Buffer> {
  const out = new Map<string, Buffer>();
  const walk = (rel: string) => {
    for (const e of fs.readdirSync(path.join(dir, rel), { withFileTypes: true })) {
      const p = rel ? `${rel}/${e.name}` : e.name;
      if (e.isDirectory()) walk(p);
      else if (e.isFile()) out.set(p, fs.readFileSync(path.join(dir, p)));
    }
  };
  walk("");
  return out;
}

/** How `ours` differs from `theirs`: a line for each file that is only in one, or not the same. */
export function witDiff(ours: string, theirs: string): string[] {
  const a = files(ours);
  const b = files(theirs);
  const problems: string[] = [];
  for (const [p, bytes] of b) {
    const mine = a.get(p);
    if (!mine) problems.push(`${p} is not in ${OURS}`);
    else if (!mine.equals(bytes)) problems.push(`${p} is not the same`);
  }
  for (const p of a.keys()) if (!b.has(p)) problems.push(`${p} is not in Gasho.Plugins' wit/`);
  return problems.sort();
}

/** An open pull request, as GitHub's API lists it. */
export interface Pull {
  number: number;
  head: { ref: string; repo: { full_name: string } | null };
}

/** The pull requests whose wit/ counts: those with their branch in Gasho.Plugins itself. */
export function ofRepo(pulls: Pull[]): Pull[] {
  return pulls.filter((p) => p.head.repo?.full_name === REPO);
}

async function openPulls(): Promise<Pull[]> {
  const all: Pull[] = [];
  const token = process.env.GH_TOKEN;
  for (let page = 1; ; page++) {
    const res = await fetch(`https://api.github.com/repos/${REPO}/pulls?state=open&per_page=100&page=${page}`, {
      headers: { accept: "application/vnd.github+json", ...(token ? { authorization: `Bearer ${token}` } : {}) },
    });
    if (!res.ok) throw new Error(`GitHub does not list the pull requests of ${REPO}: HTTP ${res.status}`);
    const got = (await res.json()) as Pull[];
    all.push(...got);
    if (got.length < 100) return ofRepo(all);
  }
}

/** The wit/ of refs of a repository ("refs/heads/main"), each in a folder of its own under `tmp`. */
export class Wits {
  readonly tmp = fs.mkdtempSync(path.join(os.tmpdir(), "gasho-plugins-"));
  private readonly git: string;
  private readonly url: string;

  constructor(url: string) {
    this.url = url;
    this.git = path.join(this.tmp, "git");
    execFileSync("git", ["init", "--quiet", "--bare", this.git], { stdio: "inherit" });
  }

  /** Gets the refs in one go. */
  fetch(refs: string[]): void {
    const specs = refs.map((r) => `+${r}:${r}`);
    execFileSync("git", ["-C", this.git, "fetch", "--quiet", "--depth", "1", this.url, ...specs], { stdio: "inherit" });
  }

  /** The wit/ of a ref got before; none when it has none. */
  dir(ref: string): string | undefined {
    const has = execFileSync("git", ["-C", this.git, "ls-tree", ref, "wit"], { encoding: "utf8" });
    if (!has) return undefined;
    const out = fs.mkdtempSync(path.join(this.tmp, "wit-"));
    const tar = execFileSync("git", ["-C", this.git, "archive", ref, "wit"], { maxBuffer: 1 << 28 });
    execFileSync("tar", ["-xf", "-", "-C", out], { input: tar });
    return path.join(out, "wit");
  }

  remove(): void {
    fs.rmSync(this.tmp, { recursive: true, force: true });
  }
}

function fail(than: string, problems: string[]): void {
  console.error(`${OURS} is not Gasho.Plugins' wit/ (${than}):`);
  for (const p of problems) console.error(`  ${p}`);
  console.error(`Copy it again (wasm-host/README.md), with its deps.`);
  process.exitCode = 1;
}

/** What a pull request has, also once its branch is gone: one merged meanwhile would else fail the whole fetch. */
const headOf = (p: Pull): string => `refs/pull/${p.number}/head`;

/**
 * Compares `ours` with the wit/ of `main`, and with those of `pulls` when it is another: what it is the same as, or how
 * it differs from main's.
 */
export async function compare(
  ours: string,
  wits: Wits,
  main: string,
  pulls: () => Promise<Pull[]>,
): Promise<{ same?: string; problems: string[] }> {
  wits.fetch([`refs/heads/${main}`]);
  const dir = wits.dir(`refs/heads/${main}`);
  const problems = dir ? witDiff(ours, dir) : [`${main} has no wit/`];
  if (!problems.length) return { same: main, problems };
  const open = await pulls();
  if (open.length) wits.fetch(open.map(headOf));
  for (const p of open) {
    const theirs = wits.dir(headOf(p));
    if (theirs && !witDiff(ours, theirs).length) return { same: `#${p.number}, ${p.head.ref}`, problems: [] };
  }
  return { problems };
}

async function main(): Promise<void> {
  const ours = path.join(ROOT, OURS);
  const given = process.argv[2];
  if (given) {
    const problems = witDiff(ours, given);
    if (problems.length) fail(given, problems);
    else console.log(`${OURS} is Gasho.Plugins' wit/ (${given})`);
    return;
  }
  const ref = process.env.GASHO_PLUGINS_REF;
  const wits = new Wits(PLUGINS);
  try {
    const { same, problems } = await compare(ours, wits, ref || "main", ref ? async () => [] : openPulls);
    if (same) console.log(`${OURS} is Gasho.Plugins' wit/ (${same})`);
    else fail(ref || "main; nor is it that of an open pull request", problems);
  } finally {
    wits.remove();
  }
}

if (import.meta.main) await main();
