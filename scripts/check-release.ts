// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Checks the files of a release that pack.ts built (or that were downloaded from one), as what reads them will:
//
//   - manifest.json has the version in the source, and a SHA-256 and size that match each
//     tarball; with GASHO_NATIVE_REQUIRED=1, a tarball for each of RELEASE_TARGETS
//   - each tarball has gasho-daemon, gasho-terminal-host and claude-plugin/ at its top (on Windows, the programs with
//     .exe and gasho-daemon-service.exe too), and nothing else; gasho-plugin-host's has it alone
//   - install.sh has the version and the SHA-256 of each tarball of manifest.json, and is scripts/install.sh with them;
//     so is install.ps1 scripts/install.ps1
//   - the tarball of this machine, unpacked, runs: `gasho-daemon version` says the version, and
//     `gasho-terminal-host --version` works
//   - on macOS, the designated requirement (`codesign -d -r-`) of gasho-daemon and gasho-terminal-host is said. With
//     GASHO_SIGNING_REQUIRED (sign.ts), each must be signed with the hardened runtime and its identifier, and:
//       trial          (CI) a certificate, as sign.ts signs with one made for the run
//       developer-id   (the release, with its secrets) Developer ID, with Apple's timestamp, and a requirement that
//                      names the identifier and the team of APPLE_TEAM_ID, the same in every version
//
//   node scripts/check-release.ts [dir]      dir: dist/release by default
import { execFileSync, spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { isWindows, MACHINE, PLUGIN_HOST, programFile, RELEASE_TARGETS } from "./native.ts";
import { designated, developerIdProblem, display, SIGNED, signatureProblems, trialProblem } from "./sign.ts";
import { type Asset, contentsOf, daemonVersion, INSTALL_PS1, INSTALL_PS1_TEMPLATE, INSTALL_SH, INSTALL_TEMPLATE, installScript, MANIFEST, OUT, pluginHostName, readInstallScript, readManifest, sha256, TAR, tarballName } from "./pack.ts";

/** What is wrong with the signatures of the programs unpacked in <into>, as GASHO_SIGNING_REQUIRED asks (see the top). */
function signingProblems(into: string, here: string, env: NodeJS.ProcessEnv): string[] {
  const required = env.GASHO_SIGNING_REQUIRED ?? "";
  if (!["", "trial", "developer-id"].includes(required)) return [`GASHO_SIGNING_REQUIRED is ${required}: it is trial, developer-id or not set`];
  const problems: string[] = [];
  for (const [name, identifier] of Object.entries(SIGNED)) {
    const file = path.join(into, name);
    const requirement = designated(file);
    console.log(`${here}: ${name} ${requirement ?? "has no designated requirement"}`);
    if (required === "") continue;
    const developerId = required === "developer-id";
    const found = [developerId ? developerIdProblem(requirement, identifier, env.APPLE_TEAM_ID?.trim() ?? "") : trialProblem(requirement, identifier), ...signatureProblems(display(file), developerId)];
    for (const p of found) if (p !== undefined) problems.push(`${here}: ${name}: ${p}`);
  }
  if (required === "developer-id") {
    // Said, not checked: what Gatekeeper makes of gasho-daemon as a browser downloaded it (Apple's notarization).
    const assess = spawnSync("spctl", ["-a", "-vvv", "-t", "install", path.join(into, "gasho-daemon")], { encoding: "utf8" });
    console.log(`${here}: spctl -a -vvv -t install gasho-daemon: ${`${assess.stdout}${assess.stderr}`.trim()}`);
  }
  return problems;
}

function check(dir: string): void {
  const manifest = readManifest(dir);
  const want = daemonVersion();
  const problems: string[] = [];
  if (manifest.version !== want) problems.push(`${MANIFEST} says ${manifest.version}, not ${want}`);
  const platforms = Object.keys(manifest.platforms).sort();
  const missing = Object.keys(RELEASE_TARGETS).filter((p) => !platforms.includes(p));
  if (process.env.GASHO_NATIVE_REQUIRED === "1" && missing.length > 0) problems.push(`no tarball for ${missing.join(", ")}`);

  /** The tarball `p` of `platform`: its name, its size and SHA-256, and what it has at its top. */
  const checkTarball = (platform: string, p: Asset, name: string, contents: string[]) => {
    const file = path.join(dir, p.file);
    if (p.file !== name) problems.push(`${platform}: the file is ${p.file}, not ${name}`);
    if (!fs.existsSync(file)) {
      problems.push(`${platform}: ${p.file} is not there`);
      return;
    }
    const size = fs.statSync(file).size;
    const hash = sha256(file);
    if (size !== p.size) problems.push(`${platform}: ${p.file} is ${size} bytes, ${MANIFEST} says ${p.size}`);
    if (hash !== p.sha256) problems.push(`${platform}: ${p.file} has sha256 ${hash}, ${MANIFEST} says ${p.sha256}`);
    const tops = [...new Set(execFileSync(TAR, ["-tzf", file], { encoding: "utf8" }).split(/\r?\n/).filter(Boolean).map((e) => e.replace(/^\.\//, "").split("/")[0]))].sort();
    if (tops.join(" ") !== [...contents].sort().join(" ")) problems.push(`${platform}: ${p.file} has ${tops.join(", ")} at its top, not ${contents.join(", ")}`);
    console.log(`${platform}: ${p.file} ${size} bytes, sha256 ${hash}`);
  };
  for (const platform of platforms) checkTarball(platform, manifest.platforms[platform], tarballName(platform), contentsOf(platform));
  const hosts = manifest.pluginHost ?? {};
  for (const platform of platforms.filter((p) => isWindows(p) && !hosts[p])) problems.push(`${platform}: ${MANIFEST} has no ${PLUGIN_HOST}`);
  for (const [platform, p] of Object.entries(hosts)) checkTarball(platform, p, pluginHostName(platform), [programFile(PLUGIN_HOST, platform)]);

  const script = path.join(dir, INSTALL_SH);
  if (!fs.existsSync(script)) {
    problems.push(`${INSTALL_SH} is not there`);
  } else {
    const text = fs.readFileSync(script, "utf8");
    const said = readInstallScript(text);
    if (said.version !== want) problems.push(`${INSTALL_SH} says ${said.version || "no version"}, not ${want}`);
    for (const [platform, hash] of Object.entries(said.sha256)) {
      const p = manifest.platforms[platform];
      if (hash !== (p?.sha256 ?? "")) problems.push(`${INSTALL_SH} has sha256 ${hash || "(none)"} for ${platform}, ${MANIFEST} ${p?.sha256 ?? "(none)"}`);
    }
    if (text !== installScript(fs.readFileSync(INSTALL_TEMPLATE, "utf8"), manifest)) problems.push(`${INSTALL_SH} is not scripts/${INSTALL_SH} with the version and the SHA-256 written into it`);
    console.log(`${INSTALL_SH}: ${said.version}, ${Object.entries(said.sha256).filter(([, h]) => h).map(([p]) => p).join(", ")}`);
  }

  const ps1 = path.join(dir, INSTALL_PS1);
  if (!fs.existsSync(ps1)) problems.push(`${INSTALL_PS1} is not there`);
  else if (fs.readFileSync(ps1, "utf8") !== installScript(fs.readFileSync(INSTALL_PS1_TEMPLATE, "utf8"), manifest)) problems.push(`${INSTALL_PS1} is not scripts/${INSTALL_PS1} with the version and the SHA-256 written into it`);

  const here = MACHINE;
  const mine = manifest.platforms[here];
  if (mine && fs.existsSync(path.join(dir, mine.file))) {
    const into = fs.mkdtempSync(path.join(os.tmpdir(), "gasho-daemon-release-"));
    try {
      execFileSync(TAR, ["-xzf", path.join(dir, mine.file), "-C", into]);
      const said = execFileSync(path.join(into, programFile("gasho-daemon", here)), ["version"], { encoding: "utf8" }).trim();
      console.log(`${here}: gasho-daemon version: ${said}`);
      if (said !== want) problems.push(`${here}: gasho-daemon version says ${said}, not ${want}`);
      const host = execFileSync(path.join(into, programFile("gasho-terminal-host", here)), ["--version"], { encoding: "utf8" }).trim();
      console.log(`${here}: gasho-terminal-host --version: ${host}`);
      if (!fs.existsSync(path.join(into, "claude-plugin/.claude-plugin/plugin.json"))) problems.push(`${here}: claude-plugin/.claude-plugin/plugin.json is not there`);
      if (process.platform === "darwin") problems.push(...signingProblems(into, here, process.env));
    } finally {
      fs.rmSync(into, { recursive: true, force: true });
    }
  } else {
    problems.push(`no tarball for this machine (${here}) to run`);
  }

  if (problems.length > 0) {
    for (const p of problems) console.error(`✗ ${p}`);
    process.exit(1);
  }
  console.log(`✓ gasho-daemon ${want}: ${platforms.join(", ")}`);
}

if (import.meta.main) check(path.resolve(process.argv[2] ?? OUT));
