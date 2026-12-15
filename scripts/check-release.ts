// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Checks the files of a release that pack.ts built (or that were downloaded from one), as what reads them will:
//
//   - manifest.json has the version in the source, and a SHA-256 and size that match each
//     tarball; with GASHO_NATIVE_REQUIRED=1, a tarball for each of RELEASE_TARGETS
//   - each tarball has gasho-daemon, gasho-terminal-host and claude-plugin/ at its top, and nothing else
//   - install.sh has the version and the SHA-256 of each tarball of manifest.json, and is scripts/install.sh with them
//   - the tarball of this machine, unpacked, runs: `gasho-daemon version` says the version, and
//     `gasho-terminal-host --version` works
//   - on macOS, gasho-daemon's designated requirement (`codesign -d -r-`) is said; with GASHO_SIGNING_REQUIRED=1 (CI),
//     it must be the identifier and a certificate (sign.ts), the same in every version
//
//   node scripts/check-release.ts [dir]      dir: dist/release by default
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { RELEASE_TARGETS } from "./native.ts";
import { DESIGNATED_RE, designated, IDENTIFIER } from "./sign.ts";
import { CONTENTS, daemonVersion, INSTALL_SH, INSTALL_TEMPLATE, installScript, MANIFEST, OUT, readInstallScript, readManifest, sha256, tarballName } from "./pack.ts";

function check(dir: string): void {
  const manifest = readManifest(dir);
  const want = daemonVersion();
  const problems: string[] = [];
  if (manifest.version !== want) problems.push(`${MANIFEST} says ${manifest.version}, not ${want}`);
  const platforms = Object.keys(manifest.platforms).sort();
  const missing = Object.keys(RELEASE_TARGETS).filter((p) => !platforms.includes(p));
  if (process.env.GASHO_NATIVE_REQUIRED === "1" && missing.length > 0) problems.push(`no tarball for ${missing.join(", ")}`);

  for (const platform of platforms) {
    const p = manifest.platforms[platform];
    const file = path.join(dir, p.file);
    if (p.file !== tarballName(platform)) problems.push(`${platform}: the file is ${p.file}, not ${tarballName(platform)}`);
    if (!fs.existsSync(file)) {
      problems.push(`${platform}: ${p.file} is not there`);
      continue;
    }
    const size = fs.statSync(file).size;
    const hash = sha256(file);
    if (size !== p.size) problems.push(`${platform}: ${p.file} is ${size} bytes, ${MANIFEST} says ${p.size}`);
    if (hash !== p.sha256) problems.push(`${platform}: ${p.file} has sha256 ${hash}, ${MANIFEST} says ${p.sha256}`);
    const tops = [...new Set(execFileSync("tar", ["-tzf", file], { encoding: "utf8" }).split("\n").filter(Boolean).map((e) => e.replace(/^\.\//, "").split("/")[0]))].sort();
    if (tops.join(" ") !== [...CONTENTS].sort().join(" ")) problems.push(`${platform}: ${p.file} has ${tops.join(", ")} at its top, not ${CONTENTS.join(", ")}`);
    console.log(`${platform}: ${p.file} ${size} bytes, sha256 ${hash}`);
  }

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

  const here = `${process.platform}-${process.arch}`;
  const mine = manifest.platforms[here];
  if (mine && fs.existsSync(path.join(dir, mine.file))) {
    const into = fs.mkdtempSync(path.join(os.tmpdir(), "gasho-daemon-release-"));
    try {
      execFileSync("tar", ["-xzf", path.join(dir, mine.file), "-C", into]);
      const said = execFileSync(path.join(into, "gasho-daemon"), ["version"], { encoding: "utf8" }).trim();
      console.log(`${here}: gasho-daemon version: ${said}`);
      if (said !== want) problems.push(`${here}: gasho-daemon version says ${said}, not ${want}`);
      const host = execFileSync(path.join(into, "gasho-terminal-host"), ["--version"], { encoding: "utf8" }).trim();
      console.log(`${here}: gasho-terminal-host --version: ${host}`);
      if (!fs.existsSync(path.join(into, "claude-plugin/.claude-plugin/plugin.json"))) problems.push(`${here}: claude-plugin/.claude-plugin/plugin.json is not there`);
      if (process.platform === "darwin") {
        const requirement = designated(path.join(into, "gasho-daemon"));
        console.log(`${here}: gasho-daemon ${requirement ?? "has no designated requirement"}`);
        if (process.env.GASHO_SIGNING_REQUIRED === "1" && !DESIGNATED_RE.test(requirement ?? "")) problems.push(`${here}: gasho-daemon is not signed with a certificate and the identifier ${IDENTIFIER}`);
      }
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
