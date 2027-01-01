// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Builds a release of this source under another version, for the checks of the update (scripts/check-update.sh) and
// for a trial Gasho: a copy of the source with DAEMON_VERSION changed (nothing here is changed or committed) is built
// for this machine (native.ts) and packed (pack.ts) into <out>/<version>/, the form serve-releases.ts serves.
//
//   node scripts/next-release.ts [VERSION] [--out DIR] [--platform PLATFORM]
//
// VERSION is the source's version with z + 1 by default; DIR is dist/releases. With PLATFORM (one of RELEASE_TARGETS),
// it is built as the release builds it (linux-x64: static, with musl) instead of for this machine as it is. The copy
// is in target/next-release, and builds into this checkout's target/ (CARGO_TARGET_DIR), so that only what changed is
// built again.
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { ROOT } from "./native.ts";
import { DAEMON_RS, DAEMON_VERSION_RE, daemonVersion } from "./pack.ts";

const VERSION_RE = /^\d{1,9}\.\d{1,9}\.\d{1,9}$/;
/** What is copied: every crate of the workspace, as cargo reads all their manifests, also of those not built. */
export const COPIED = ["Cargo.toml", "Cargo.lock", "rust-toolchain.toml", "daemon", "g2rusl", "log", "machine", "os", "protocol", "protocol-client", "protogen", "service", "terminal-host", "wasm-host", "plugin-host", "scripts", "claude-plugin"];

/** The version after `v`: z + 1. */
export function nextVersion(v: string): string {
  const [x, y, z] = v.split(".").map(Number);
  return `${x}.${y}.${z + 1}`;
}

/** The source with DAEMON_VERSION set to `version`. */
export function withVersion(text: string, version: string): string {
  if (!DAEMON_VERSION_RE.test(text)) throw new Error(`DAEMON_VERSION not found in ${DAEMON_RS}`);
  return text.replace(DAEMON_VERSION_RE, `pub const DAEMON_VERSION: &str = "${version}";`);
}

function main(): void {
  const args = process.argv.slice(2);
  const opt = (name: string) => {
    const i = args.indexOf(name);
    return i >= 0 ? args.splice(i, 2)[1] : undefined;
  };
  const out = path.resolve(opt("--out") ?? path.join(ROOT, "dist/releases"));
  const platform = opt("--platform");
  const version = args[0] ?? nextVersion(daemonVersion());
  if (args.length > 1 || !VERSION_RE.test(version)) {
    console.error("usage: node scripts/next-release.ts [VERSION] [--out DIR] [--platform PLATFORM]");
    process.exit(2);
  }
  const copy = path.join(ROOT, "target", "next-release");
  fs.rmSync(copy, { recursive: true, force: true });
  // What the build and pack.ts read: the workspace, the scripts and the plugin.
  for (const f of COPIED) {
    fs.cpSync(path.join(ROOT, f), path.join(copy, f), { recursive: true, filter: (from) => !/[/\\](target|node_modules)$/.test(from) });
  }
  const rs = path.join(copy, DAEMON_RS);
  fs.writeFileSync(rs, withVersion(fs.readFileSync(rs, "utf8"), version));
  const env = { ...process.env, CARGO_TARGET_DIR: process.env.CARGO_TARGET_DIR ?? path.join(ROOT, "target") };
  execFileSync(process.execPath, ["scripts/native.ts", ...(platform ? [platform] : [])], { cwd: copy, stdio: "inherit", env });
  execFileSync(process.execPath, ["scripts/pack.ts"], { cwd: copy, stdio: "inherit", env });
  const to = path.join(out, version);
  fs.rmSync(to, { recursive: true, force: true });
  fs.mkdirSync(out, { recursive: true });
  fs.cpSync(path.join(copy, "dist/release"), to, { recursive: true });
  console.log(`release ${version} in ${path.relative(process.cwd(), to) || "."}`);
}

if (import.meta.main) main();
