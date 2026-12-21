// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Fails when the copy of the plugins' WIT that gasho-daemon is built with (wasm-host/wit) is not the WIT of Gasho.Plugins'
// main (wit/, with its deps): a component made against it would then not be what gasho-daemon runs
// (4rtofl/Gasho.Epic#1175). While Gasho.Plugins' main has no wit/, there is nothing to compare: it passes, saying so.
//
//   node scripts/check-wit.ts [WIT_DIR]
//
// WIT_DIR is a folder to compare with instead of Gasho.Plugins' main (cloned from github.com); GASHO_PLUGINS_REF names
// another branch of it (the one of a pull request not merged yet).
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { ROOT } from "./native.ts";

export const OURS = "wasm-host/wit";
export const PLUGINS = "https://github.com/4rtofl/Gasho.Plugins.git";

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

/** Gasho.Plugins' wit/ at `ref`, cloned into a folder of its own; none when it has no wit/. */
function pluginsWit(ref: string): { dir?: string; tmp: string } {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "gasho-plugins-"));
  execFileSync("git", ["clone", "--quiet", "--depth", "1", "--branch", ref, PLUGINS, tmp], { stdio: "inherit" });
  const dir = path.join(tmp, "wit");
  return { dir: fs.existsSync(dir) ? dir : undefined, tmp };
}

function main(): void {
  const given = process.argv[2];
  const ref = process.env.GASHO_PLUGINS_REF || "main";
  let theirs = given;
  let tmp: string | undefined;
  if (!theirs) {
    const got = pluginsWit(ref);
    tmp = got.tmp;
    if (!got.dir) {
      console.log(`Gasho.Plugins' ${ref} has no wit/ yet: nothing to compare ${OURS} with.`);
      fs.rmSync(tmp, { recursive: true, force: true });
      return;
    }
    theirs = got.dir;
  }
  try {
    const problems = witDiff(path.join(ROOT, OURS), theirs);
    if (problems.length) {
      console.error(`${OURS} is not Gasho.Plugins' wit/ (${given ?? ref}):`);
      for (const p of problems) console.error(`  ${p}`);
      console.error(`Copy it again (wasm-host/README.md), with its deps.`);
      process.exit(1);
    }
    console.log(`${OURS} is Gasho.Plugins' wit/ (${given ?? ref})`);
  } finally {
    if (tmp) fs.rmSync(tmp, { recursive: true, force: true });
  }
}

if (import.meta.main) main();
