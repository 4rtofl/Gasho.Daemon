// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Builds gasho-daemon and gasho-terminal-host into native/<platform>-<arch>/ (the platform and the CPU as Node.js names
// them), where pack.ts takes them into the tarball of each machine. gasho-daemon finds gasho-terminal-host beside
// itself, so the two go into one folder, built from one source: a session's terminal host must know what the daemon of
// its version asks of it (the question hook, #15). Needs cargo (and rustup, for a release target). For darwin, both are
// signed as sign.ts says: with Developer ID and notarized when the release's secrets are there, with a certificate of
// the run for GASHO_SIGNING=trial (CI), else left as the linker signed them (ad hoc), with a warning. They are built
// with the release's profile, or with ci (Cargo.toml: lighter, for a pull request's CI) for GASHO_CARGO_PROFILE=ci.
//
//   node scripts/native.ts                       for this machine
//   node scripts/native.ts <platform>-<arch>     for one of RELEASE_TARGETS (the release builds each on a runner of its
//                                                own: .github/workflows/release.yml)
import { execFileSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { APPLE_SECRETS, signRelease } from "./sign.ts";

export const ROOT = path.resolve(import.meta.dirname, "..");
export const NATIVE_DIR = path.join(ROOT, "native");
/** The programs of a release, side by side in each folder of native/ (and at the top of each tarball). */
export const BINARIES = ["gasho-daemon", "gasho-terminal-host"];
/** gasho-plugin-host for Windows, which gasho-hub runs beside itself there (4rtofl/Gasho.Hub#469): a file of its own in a
 * release. For macOS and Linux, Gasho.Hub's release builds it from this source. */
export const PLUGIN_HOST = "gasho-plugin-host";
export const isWindows = (platform: string): boolean => platform.startsWith("windows-");
/** The file of the program `name` on `platform`. */
export const programFile = (name: string, platform: string): string => (isWindows(platform) ? `${name}.exe` : name);
/** The files of the programs of gasho-daemon's tarball for `platform`: on Windows, gasho-daemon-service too, which keeps
 * gasho-daemon running there (docs/windows.md). */
export const programsOf = (platform: string): string[] => [...BINARIES, ...(isWindows(platform) ? ["gasho-daemon-service"] : [])].map((b) => programFile(b, platform));
/** This machine, as a release names it. */
export const MACHINE = `${process.platform === "win32" ? "windows" : process.platform}-${process.arch}`;
/** Beside the programs: the sourceHash they were built from. */
export const SOURCE_FILE = "source";
/** The machines a release has a tarball for (as Node.js names them), and Rust's target for each. */
export const RELEASE_TARGETS: Record<string, string> = {
  "darwin-arm64": "aarch64-apple-darwin",
  // musl, linked statically: it runs whatever glibc the machine has.
  "linux-x64": "x86_64-unknown-linux-musl",
  // With the C runtime linked in (build below): it runs on a Windows without Visual C++'s redistributable.
  "windows-x64": "x86_64-pc-windows-msvc",
};
/** What the programs are built from: the workspace's files, and those of the crates of gasho-daemon and
 * gasho-terminal-host, with the crates of this repository they depend on (release.test.ts looks for one left out), but
 * not their tests. release.ts releases a change of these. */
export const SOURCES = [
  "Cargo.toml",
  "Cargo.lock",
  "rust-toolchain.toml",
  "daemon/Cargo.toml",
  // It embeds the mock agents' scenarios and samples.
  "daemon/build.rs",
  "daemon/src",
  "g2rusl/Cargo.toml",
  "g2rusl/src",
  // Of its fixtures, the good ones: g2_guide's examples are among them (daemon/src/g2/guide.rs).
  "g2rusl/fixtures/good",
  "log/Cargo.toml",
  "log/src",
  "os/Cargo.toml",
  "os/src",
  "plugin-host/Cargo.toml",
  "plugin-host/src",
  "service/Cargo.toml",
  "service/src",
  "terminal-host/Cargo.toml",
  "terminal-host/src",
  "machine/Cargo.toml",
  "machine/src",
  "protocol/Cargo.toml",
  "protocol/src",
  "wasm-host/Cargo.toml",
  "wasm-host/src",
  // The plugins' WIT, which wasm-host/src/bindings.rs is made from as it is compiled.
  "wasm-host/wit",
];

/** A hash of the programs' source, so that no program built from another source gets into a release. */
export function sourceHash(root = ROOT): string {
  const h = crypto.createHash("sha256");
  const walk = (rel: string) => {
    const full = path.join(root, rel);
    if (fs.statSync(full).isDirectory()) {
      for (const e of fs.readdirSync(full).sort()) walk(path.posix.join(rel, e));
    } else {
      h.update(`${rel}\0`).update(fs.readFileSync(full)).update("\0");
    }
  };
  for (const s of SOURCES) walk(s);
  return h.digest("hex");
}

/** Cargo's profiles native.ts builds with (GASHO_CARGO_PROFILE): the release's, the default, and CI's lighter one. */
const CARGO_PROFILES = ["release", "ci"];

/** What cargo builds with for GASHO_CARGO_PROFILE, and the folder of target/ (of the target) the programs are put in. */
export function cargoProfile(env: NodeJS.ProcessEnv): { args: string[]; dir: string } {
  const profile = env.GASHO_CARGO_PROFILE || "release";
  if (!CARGO_PROFILES.includes(profile)) throw new Error(`GASHO_CARGO_PROFILE is ${profile}: it is ${CARGO_PROFILES.join(", ")} or not set`);
  return profile === "release" ? { args: ["--release"], dir: "release" } : { args: ["--profile", profile], dir: profile };
}

function build(platform: string, target: string | undefined): void {
  // The build (the crates' build scripts) does not see the secrets of the signature: sign.ts alone reads them.
  const env = Object.fromEntries(Object.entries(process.env).filter(([k]) => !(APPLE_SECRETS as readonly string[]).includes(k)));
  if (isWindows(platform)) env.CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS = "-C target-feature=+crt-static";
  if (target) execFileSync("rustup", ["target", "add", target], { stdio: "inherit", cwd: ROOT, env });
  const profile = cargoProfile(process.env);
  const args = ["build", ...profile.args, "--locked", "-p", "gasho-daemon", "-p", "gasho-terminal-host", ...(isWindows(platform) ? ["-p", "gasho-daemon-service", "-p", PLUGIN_HOST] : []), ...(target ? ["--target", target] : [])];
  execFileSync("cargo", args, { stdio: "inherit", cwd: ROOT, env });
  const targetDir = process.env.CARGO_TARGET_DIR ? path.resolve(ROOT, process.env.CARGO_TARGET_DIR) : path.join(ROOT, "target");
  const dir = path.join(NATIVE_DIR, platform);
  fs.mkdirSync(dir, { recursive: true });
  const files = [...programsOf(platform), ...(isWindows(platform) ? [programFile(PLUGIN_HOST, platform)] : [])];
  for (const name of files) {
    const built = path.join(targetDir, ...(target ? [target] : []), profile.dir, name);
    fs.copyFileSync(built, path.join(dir, name));
    fs.chmodSync(path.join(dir, name), 0o755);
  }
  if (platform.startsWith("darwin-")) signRelease(dir);
  fs.writeFileSync(path.join(dir, SOURCE_FILE), `${sourceHash()}\n`);
  console.log(`built ${files.map((b) => path.relative(process.cwd(), path.join(dir, b))).join(", ")}`);
}

if (import.meta.main) {
  const platform = process.argv[2];
  if (platform === undefined) {
    build(MACHINE, undefined);
  } else if (RELEASE_TARGETS[platform]) {
    build(platform, RELEASE_TARGETS[platform]);
  } else {
    console.error(`usage: node scripts/native.ts [${Object.keys(RELEASE_TARGETS).join(" | ")}]`);
    process.exit(2);
  }
}
