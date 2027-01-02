// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Builds the files of a release of gasho-daemon (GitHub Releases of 4rtofl/Gasho.Daemon) in dist/release:
//
//   gasho-daemon-<platform>-<arch>.tar.gz   for each machine built in native/<platform>-<arch>/ (native.ts):
//                                            gasho-daemon, gasho-terminal-host and claude-plugin/, side by side at the
//                                            top of the tarball (no folder above them). gasho-daemon finds
//                                            gasho-terminal-host and claude-plugin/ beside itself. On Windows the
//                                            programs end in .exe, and gasho-daemon-service.exe is beside them.
//   gasho-plugin-host-windows-x64.tar.gz     gasho-plugin-host.exe alone, for gasho-hub on Windows
//   manifest.json                            the version, and the file, SHA-256 and size of each tarball. The update of
//                                            gasho-daemon (#26) checks what it downloads with it. gasho-plugin-host's are
//                                            under "pluginHost", which gasho-daemon does not read.
//   install.sh                               scripts/install.sh with the version and the SHA-256 of each tarball written
//                                            into it (installScript): it checks what it downloads with them.
//   install.ps1                              the same for Windows, from scripts/install.ps1
//
// The version is DAEMON_VERSION, the one gasho-daemon tells the Gasho server and says to `version`. With
// GASHO_NATIVE_REQUIRED=1 (the release and CI), the programs missing for one of RELEASE_TARGETS fail the build.
import { execFileSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { isWindows, NATIVE_DIR, PLUGIN_HOST, programFile, programsOf, RELEASE_TARGETS, ROOT, SOURCE_FILE, sourceHash } from "./native.ts";

export const DAEMON_RS = "daemon/src/daemon.rs";
export const DAEMON_VERSION_RE = /^pub const DAEMON_VERSION: &str = "([^"]*)";$/m;
export const OUT = path.join(ROOT, "dist/release");
export const MANIFEST = "manifest.json";
export const INSTALL_SH = "install.sh";
/** The template of install.sh: "@VERSION@" and "@SHA256_<PLATFORM>@" (DARWIN_ARM64, LINUX_X64) are filled in. */
export const INSTALL_TEMPLATE = path.join(ROOT, "scripts", INSTALL_SH);
export const INSTALL_PS1 = "install.ps1";
/** The template of install.ps1: "@VERSION@" and "@SHA256_WINDOWS_X64@" are filled in. */
export const INSTALL_PS1_TEMPLATE = path.join(ROOT, "scripts", INSTALL_PS1);
/** What gasho-daemon's tarball for `platform` has at its top, and nothing else. */
export const contentsOf = (platform: string): string[] => [...programsOf(platform), "claude-plugin"];
/** Windows' own tar: that of Git for Windows, which may come first on the PATH, takes "C:" for another machine. */
export const TAR = process.platform === "win32" ? path.join(process.env.SystemRoot ?? "C:\\Windows", "System32", "tar.exe") : "tar";

export interface Asset {
  file: string;
  sha256: string;
  size: number;
}

export interface Manifest {
  version: string;
  platforms: Record<string, Asset>;
  /** gasho-plugin-host, for the machines a release has it for. */
  pluginHost?: Record<string, Asset>;
}

export function tarballName(platform: string): string {
  return `gasho-daemon-${platform}.tar.gz`;
}

export function pluginHostName(platform: string): string {
  return `${PLUGIN_HOST}-${platform}.tar.gz`;
}

export function daemonVersion(): string {
  const version = DAEMON_VERSION_RE.exec(fs.readFileSync(path.join(ROOT, DAEMON_RS), "utf8"))?.[1];
  if (!version) throw new Error(`DAEMON_VERSION not found in ${DAEMON_RS}`);
  return version;
}

export function sha256(file: string): string {
  return crypto.createHash("sha256").update(fs.readFileSync(file)).digest("hex");
}

/** The files of the release in OUT, the manifest, install.sh and install.ps1 last: what release.ts puts on the release. */
export function releaseFiles(manifest: Manifest): string[] {
  return [...[manifest.platforms, manifest.pluginHost ?? {}].flatMap((a) => Object.values(a).map((p) => p.file)), MANIFEST, INSTALL_SH, INSTALL_PS1];
}

/** The placeholder of a platform's SHA-256 in install.sh: darwin-arm64 → @SHA256_DARWIN_ARM64@. */
export function shaPlaceholder(platform: string): string {
  return `@SHA256_${platform.toUpperCase().replace(/-/g, "_")}@`;
}

/** install.sh (or install.ps1) for the release `manifest` says: the version and each tarball's SHA-256, empty for one not
 * built. */
export function installScript(template: string, manifest: Manifest): string {
  let text = template.replaceAll("@VERSION@", manifest.version);
  for (const platform of Object.keys(RELEASE_TARGETS)) text = text.replaceAll(shaPlaceholder(platform), manifest.platforms[platform]?.sha256 ?? "");
  const left = /@(VERSION|SHA256_[A-Z0-9_]+)@/.exec(text);
  if (left) throw new Error(`the install script: ${left[0]} is left unfilled (a platform not in RELEASE_TARGETS?)`);
  return text;
}

/** What install.sh says it installs: its version and the SHA-256 of each of its platforms (empty when it has none). */
export function readInstallScript(text: string): { version: string; sha256: Record<string, string> } {
  const value = (name: string) => new RegExp(`^${name}="([^"]*)"$`, "m").exec(text)?.[1];
  const sha256: Record<string, string> = {};
  for (const platform of Object.keys(RELEASE_TARGETS).filter((p) => !isWindows(p))) sha256[platform] = value(shaPlaceholder(platform).slice(1, -1)) ?? "";
  return { version: value("VERSION") ?? "", sha256 };
}

export function readManifest(dir = OUT): Manifest {
  return JSON.parse(fs.readFileSync(path.join(dir, MANIFEST), "utf8")) as Manifest;
}

/** The same bytes from the same files where GNU tar is there (the release and CI): no owner, no time, sorted. */
function tar(out: string, dir: string, contents: string[]): Asset {
  const gnu = /GNU tar/.test(execFileSync(TAR, ["--version"], { encoding: "utf8" }));
  const args = gnu ? ["--sort=name", "--owner=0", "--group=0", "--numeric-owner", "--mtime=@0", "--use-compress-program=gzip -n"] : ["-z"];
  execFileSync(TAR, [...args, "-cf", out, "-C", dir, ...contents], { stdio: "inherit" });
  return { file: path.basename(out), sha256: sha256(out), size: fs.statSync(out).size };
}

export function pack(): Manifest {
  const version = daemonVersion();
  fs.rmSync(OUT, { recursive: true, force: true });
  fs.mkdirSync(OUT, { recursive: true });

  // Only the programs built from this source, both of them for each machine.
  const source = sourceHash();
  const platforms = fs.existsSync(NATIVE_DIR) ? fs.readdirSync(NATIVE_DIR).filter((p) => programsOf(p).some((b) => fs.existsSync(path.join(NATIVE_DIR, p, b)))).sort() : [];
  if (platforms.length === 0) throw new Error("no gasho-daemon built in native/: build it first (scripts/native.ts)");
  const missing = Object.keys(RELEASE_TARGETS).filter((p) => !platforms.includes(p));
  if (process.env.GASHO_NATIVE_REQUIRED === "1" && missing.length > 0) throw new Error(`no gasho-daemon built for ${missing.join(", ")} in native/`);

  const manifest: Manifest = { version, platforms: {} };
  const stage = path.join(OUT, ".stage");
  for (const platform of platforms) {
    const programs = [...programsOf(platform), ...(isWindows(platform) ? [programFile(PLUGIN_HOST, platform)] : [])];
    const lacking = programs.filter((b) => !fs.existsSync(path.join(NATIVE_DIR, platform, b)));
    if (lacking.length > 0) throw new Error(`native/${platform} has no ${lacking.join(", ")}: build it again (scripts/native.ts)`);
    const stamp = path.join(NATIVE_DIR, platform, SOURCE_FILE);
    const built = fs.existsSync(stamp) ? fs.readFileSync(stamp, "utf8").trim() : undefined;
    if (built !== source) throw new Error(`native/${platform} was built from another source: build it again (scripts/native.ts)`);

    const dir = path.join(stage, platform);
    fs.mkdirSync(dir, { recursive: true });
    for (const name of programs) {
      fs.copyFileSync(path.join(NATIVE_DIR, platform, name), path.join(dir, name));
      // An artifact of GitHub Actions does not keep the mode.
      fs.chmodSync(path.join(dir, name), 0o755);
    }
    fs.cpSync(path.join(ROOT, "claude-plugin"), path.join(dir, "claude-plugin"), { recursive: true });
    manifest.platforms[platform] = tar(path.join(OUT, tarballName(platform)), dir, contentsOf(platform));
    if (isWindows(platform)) (manifest.pluginHost ??= {})[platform] = tar(path.join(OUT, pluginHostName(platform)), dir, [programFile(PLUGIN_HOST, platform)]);
  }
  fs.rmSync(stage, { recursive: true, force: true });
  fs.writeFileSync(path.join(OUT, MANIFEST), `${JSON.stringify(manifest, null, 2)}\n`);
  fs.writeFileSync(path.join(OUT, INSTALL_SH), installScript(fs.readFileSync(INSTALL_TEMPLATE, "utf8"), manifest), { mode: 0o755 });
  fs.writeFileSync(path.join(OUT, INSTALL_PS1), installScript(fs.readFileSync(INSTALL_PS1_TEMPLATE, "utf8"), manifest));
  for (const [platform, p] of [manifest.platforms, manifest.pluginHost ?? {}].flatMap((a) => Object.entries(a))) console.log(`${platform}: ${p.file} ${p.size} bytes, sha256 ${p.sha256}`);
  console.log(`built gasho-daemon ${version} in ${path.relative(process.cwd(), OUT) || "."} (machines: ${platforms.join(", ")})`);
  return manifest;
}

if (import.meta.main) pack();
