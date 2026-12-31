// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The gasho-daemon under test: the programs in CONFORMANCE_BIN_DIR (gasho-daemon, gasho-terminal-host,
// gasho-plugin-host, and claude-plugin/ beside them or at the repository's root). They are put in
// .cache/<hash>/versions/<version>/ as `gasho-daemon install` puts a release there, so that every implementation runs
// from a layout's `current` as on a working server, and sees itself as installed there.
//
// The mock agents (`gasho-daemon mock-agent …`) used as stand-ins are always the Rust ones (CONFORMANCE_MOCK_BIN):
// they are part of what is tested too, and a broken mock of the implementation under test must not break the scenes
// that only use it as an agent.
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import fs from "node:fs";
import path from "node:path";

export const ROOT = path.resolve(import.meta.dirname, "..");
export const REPO = path.resolve(ROOT, "..");
const PROGRAMS = ["gasho-daemon", "gasho-terminal-host", "gasho-plugin-host"];

export function binDir(): string {
  const dir = process.env.CONFORMANCE_BIN_DIR;
  if (!dir) throw new Error("set CONFORMANCE_BIN_DIR to the folder of gasho-daemon, gasho-terminal-host and gasho-plugin-host");
  return path.resolve(dir);
}

/** The Rust gasho-daemon whose mock agents the scenarios use as stand-ins. */
export function mockBin(): string {
  const found = [
    process.env.CONFORMANCE_MOCK_BIN,
    path.join(process.env.HOME ?? "", "repos/Gasho.Daemon-worktrees/exp-target/release/gasho-daemon"),
    path.join(process.env.HOME ?? "", "repos/Gasho.Daemon-worktrees/exp-target/conf/gasho-daemon"),
    path.join(REPO, "target/release/gasho-daemon"),
  ].find((p) => p && fs.existsSync(p));
  if (!found) throw new Error("set CONFORMANCE_MOCK_BIN to the Rust gasho-daemon (its mock agents are the stand-ins)");
  return path.resolve(found);
}

export interface Installed {
  /** What the layouts of the scenarios link their `versions` to. */
  versions: string;
  version: string;
}

/** Puts the programs in .cache/, once per content; the workers are told where through CONFORMANCE_INSTALLED. */
export function install(): Installed {
  const told = process.env.CONFORMANCE_INSTALLED;
  if (told) return JSON.parse(told) as Installed;
  const from = binDir();
  const files = PROGRAMS.map((p) => path.join(from, p)).filter((p) => fs.existsSync(p));
  if (!files.includes(path.join(from, "gasho-daemon"))) throw new Error(`no gasho-daemon in ${from}`);
  const plugin = [path.join(from, "claude-plugin"), path.join(REPO, "claude-plugin")].find((p) => fs.existsSync(p));
  const hash = createHash("sha256");
  for (const f of files) hash.update(path.basename(f)).update(fs.readFileSync(f));
  const dir = path.join(ROOT, ".cache", hash.digest("hex").slice(0, 12));
  const version = execFileSync(files[0]!, ["version"], { encoding: "utf8" }).trim();
  if (!/^\d+\.\d+\.\d+/.test(version)) throw new Error(`gasho-daemon version printed ${JSON.stringify(version)}`);
  const versions = path.join(dir, "versions");
  const to = path.join(versions, version);
  if (!fs.existsSync(to)) {
    fs.mkdirSync(versions, { recursive: true });
    const into = fs.mkdtempSync(`${to}.making-`);
    for (const f of files) {
      fs.copyFileSync(f, path.join(into, path.basename(f)));
      fs.chmodSync(path.join(into, path.basename(f)), 0o755);
    }
    if (plugin) fs.cpSync(plugin, path.join(into, "claude-plugin"), { recursive: true });
    fs.renameSync(into, to);
  }
  return { versions, version };
}
