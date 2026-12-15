// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Builds gasho-daemon and gasho-terminal-host into native/<platform>-<arch>/ (the platform and the CPU as Node.js names
// them), where pack.ts takes them into the tarball of each machine. gasho-daemon finds gasho-terminal-host beside
// itself, so the two go into one folder, built from one source: a session's terminal host must know what the daemon of
// its version asks of it (the question hook, #15). Needs cargo (and rustup, for a release target). For darwin, with
// GASHO_SIGNING_P12, gasho-daemon is signed with the certificate of the releases (sign.ts); without it, it is left as
// the linker signed it (ad hoc).
//
//   node scripts/native.ts                       for this machine
//   node scripts/native.ts <platform>-<arch>     for one of RELEASE_TARGETS (the release builds each on a runner of its
//                                                own: .github/workflows/release.yml)
import { execFileSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { sign, signingKey } from "./sign.ts";

export const ROOT = path.resolve(import.meta.dirname, "..");
export const NATIVE_DIR = path.join(ROOT, "native");
/** The programs of a release, side by side in each folder of native/ (and at the top of each tarball). */
export const BINARIES = ["gasho-daemon", "gasho-terminal-host"];
/** Beside the programs: the sourceHash they were built from. */
export const SOURCE_FILE = "source";
/** The machines a release has a tarball for (as Node.js names them), and Rust's target for each. */
export const RELEASE_TARGETS: Record<string, string> = {
  "darwin-arm64": "aarch64-apple-darwin",
  // musl, linked statically: it runs whatever glibc the machine has.
  "linux-x64": "x86_64-unknown-linux-musl",
};
/** What the programs are built from (crates and files under the folders, but target/ and node_modules/). */
const SOURCES = ["Cargo.toml", "Cargo.lock", "rust-toolchain.toml", "daemon/Cargo.toml", "daemon/src", "terminal-host/Cargo.toml", "terminal-host/src", "protocol/Cargo.toml", "protocol/src"];

/** A hash of the programs' source, so that no program built from another source gets into a release. */
export function sourceHash(): string {
  const h = crypto.createHash("sha256");
  const walk = (rel: string) => {
    const full = path.join(ROOT, rel);
    if (fs.statSync(full).isDirectory()) {
      for (const e of fs.readdirSync(full).sort()) walk(path.posix.join(rel, e));
    } else {
      h.update(`${rel}\0`).update(fs.readFileSync(full)).update("\0");
    }
  };
  for (const s of SOURCES) walk(s);
  return h.digest("hex");
}

function build(platform: string, target: string | undefined): void {
  if (target) execFileSync("rustup", ["target", "add", target], { stdio: "inherit", cwd: ROOT });
  const args = ["build", "--release", "--locked", "-p", "gasho-daemon", "-p", "gasho-terminal-host", ...(target ? ["--target", target] : [])];
  execFileSync("cargo", args, { stdio: "inherit", cwd: ROOT });
  const targetDir = process.env.CARGO_TARGET_DIR ? path.resolve(ROOT, process.env.CARGO_TARGET_DIR) : path.join(ROOT, "target");
  const dir = path.join(NATIVE_DIR, platform);
  fs.mkdirSync(dir, { recursive: true });
  for (const name of BINARIES) {
    const built = path.join(targetDir, ...(target ? [target] : []), "release", name);
    fs.copyFileSync(built, path.join(dir, name));
    fs.chmodSync(path.join(dir, name), 0o755);
  }
  if (platform.startsWith("darwin-")) {
    const key = signingKey();
    if (key) sign(dir, key);
    else console.log("gasho-daemon is left signed ad hoc: no GASHO_SIGNING_P12 to sign it with");
  }
  fs.writeFileSync(path.join(dir, SOURCE_FILE), `${sourceHash()}\n`);
  console.log(`built ${BINARIES.map((b) => path.relative(process.cwd(), path.join(dir, b))).join(", ")}`);
}

if (import.meta.main) {
  const platform = process.argv[2];
  if (platform === undefined) {
    build(`${process.platform}-${process.arch}`, undefined);
  } else if (RELEASE_TARGETS[platform]) {
    build(platform, RELEASE_TARGETS[platform]);
  } else {
    console.error(`usage: node scripts/native.ts [${Object.keys(RELEASE_TARGETS).join(" | ")}]`);
    process.exit(2);
  }
}
