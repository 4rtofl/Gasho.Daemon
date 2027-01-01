// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// install.sh and how a release fills it in (pack.ts): node --test scripts/
//
// install.sh runs here against a release made up in a temporary folder (GASHO_DAEMON_RELEASES=file://…), whose
// gasho-daemon only prints what it was given: nothing is installed. uname is faked through PATH for other machines.
// Folders are mounted noexec in a mount namespace of the test's own, which takes root: elsewhere than in CI, those
// tests are skipped where sudo asks for a password.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { after, test } from "node:test";
import { RELEASE_TARGETS } from "./native.ts";
import { contentsOf, INSTALL_PS1_TEMPLATE, INSTALL_TEMPLATE, installScript, type Manifest, pluginHostName, readInstallScript, releaseFiles, shaPlaceholder, tarballName } from "./pack.ts";

const template = fs.readFileSync(INSTALL_TEMPLATE, "utf8");
const here = `${process.platform}-${process.arch}`;
const made: string[] = [];
after(() => {
  for (const dir of made) fs.rmSync(dir, { recursive: true, force: true });
});

test("a release writes its version and the SHA-256 of each tarball into install.sh", () => {
  assert.equal(shaPlaceholder("darwin-arm64"), "@SHA256_DARWIN_ARM64@");
  const manifest: Manifest = {
    version: "1.2.3",
    platforms: { "linux-x64": { file: "gasho-daemon-linux-x64.tar.gz", sha256: "a".repeat(64), size: 1 } },
  };
  const text = installScript(template, manifest);
  assert.deepEqual(readInstallScript(text), { version: "1.2.3", sha256: { "darwin-arm64": "", "linux-x64": "a".repeat(64) } });
  assert.doesNotMatch(text, /@(VERSION|SHA256_[A-Z0-9_]+)@/);
  // The rest of it as it is.
  assert.equal(text.split("\n").length, template.split("\n").length);
  assert.throws(() => installScript(`${template}\nX="@SHA256_PLAN9_MIPS@"\n`, manifest), /@SHA256_PLAN9_MIPS@ is left unfilled/);
});

test("install.ps1 is given the version and Windows' SHA-256, and is text every PowerShell reads alike", () => {
  const ps1 = fs.readFileSync(INSTALL_PS1_TEMPLATE, "utf8");
  // Windows PowerShell 5.1 reads a file without a mark in the code page of the machine.
  assert.doesNotMatch(ps1, /[^\x00-\x7f]/);
  // With iex, it would close the window of whoever runs it.
  assert.doesNotMatch(ps1.replace(/^#.*$/gm, ""), /\bexit\b/);
  const asset = { file: "gasho-daemon-windows-x64.tar.gz", sha256: "b".repeat(64), size: 1 };
  const text = installScript(ps1, { version: "1.2.3", platforms: { "windows-x64": asset } });
  assert.match(text, /^    \$version = '1\.2\.3'$/m);
  assert.match(text, new RegExp(`^    \\$want = '${"b".repeat(64)}'$`, "m"));
});

test("a release has Windows' files beside those of macOS and Linux, whose names and contents stay", () => {
  const asset = (file: string) => ({ file, sha256: "a".repeat(64), size: 1 });
  const platforms = Object.fromEntries(Object.keys(RELEASE_TARGETS).map((p) => [p, asset(tarballName(p))]));
  assert.deepEqual(releaseFiles({ version: "1.2.3", platforms, pluginHost: { "windows-x64": asset(pluginHostName("windows-x64")) } }), [
    "gasho-daemon-darwin-arm64.tar.gz",
    "gasho-daemon-linux-x64.tar.gz",
    "gasho-daemon-windows-x64.tar.gz",
    "gasho-plugin-host-windows-x64.tar.gz",
    "manifest.json",
    "install.sh",
    "install.ps1",
  ]);
  for (const p of ["darwin-arm64", "linux-x64"]) assert.deepEqual(contentsOf(p), ["gasho-daemon", "gasho-terminal-host", "claude-plugin"]);
  assert.deepEqual(contentsOf("windows-x64"), ["gasho-daemon.exe", "gasho-terminal-host.exe", "gasho-daemon-service.exe", "claude-plugin"]);
});

interface Made {
  dir: string;
  releases: string;
  script: string;
  log: string;
  /** The GASHO_CODE its gasho-daemon was run with. */
  code: string;
}

/** A release of `version` for this machine in <dir>/releases/<version>/, and its install.sh. */
function makeRelease(version: string, o: { exit?: number; badSha?: boolean; in?: string } = {}): Made {
  const dir = fs.mkdtempSync(path.join(o.in ?? os.tmpdir(), "gasho-install-test-"));
  made.push(dir);
  const log = path.join(dir, "ran.log");
  const code = path.join(dir, "code.log");
  const unpacked = path.join(dir, "unpacked");
  fs.mkdirSync(path.join(unpacked, "claude-plugin"), { recursive: true });
  // Says how it was run.
  fs.writeFileSync(path.join(unpacked, "gasho-daemon"), `#!/bin/sh\nprintf '%s\\n' "$@" > "${log}"\nprintf '%s' "$GASHO_CODE" > "${code}"\nexit ${o.exit ?? 0}\n`, { mode: 0o755 });
  fs.writeFileSync(path.join(unpacked, "gasho-terminal-host"), "#!/bin/sh\n", { mode: 0o755 });
  const releases = path.join(dir, "releases");
  fs.mkdirSync(path.join(releases, version), { recursive: true });
  const file = `gasho-daemon-${here}.tar.gz`;
  const tarball = path.join(releases, version, file);
  const tar = spawnSync("tar", ["-czf", tarball, "-C", unpacked, "gasho-daemon", "gasho-terminal-host", "claude-plugin"]);
  assert.equal(tar.status, 0, String(tar.stderr));
  const sha = o.badSha ? "0".repeat(64) : crypto.createHash("sha256").update(fs.readFileSync(tarball)).digest("hex");
  const script = path.join(dir, "install.sh");
  fs.writeFileSync(script, installScript(template, { version, platforms: { [here]: { file, sha256: sha, size: 0 } } }));
  return { dir, releases, script, log, code };
}

function runScript(m: Made, args: string[], env: Record<string, string> = {}) {
  const tmp = path.join(m.dir, "tmp");
  fs.mkdirSync(tmp, { recursive: true });
  // As `curl … | sh -s -- …` runs it: the script on stdin.
  return spawnSync("sh", ["-s", "--", ...args], {
    input: fs.readFileSync(m.script),
    encoding: "utf8",
    env: { ...process.env, GASHO_DAEMON_RELEASES: `file://${m.releases}`, TMPDIR: tmp, ...env },
  });
}

const supported = here === "linux-x64" || here === "darwin-arm64";

test("install.sh downloads the release of this machine, checks it, and runs its gasho-daemon install with the arguments", { skip: !supported }, () => {
  const m = makeRelease("1.0.0");
  const r = runScript(m, ["--server", "http://gasho:7740", "--code", "123 456"]);
  assert.equal(r.status, 0, r.stderr);
  assert.match(r.stdout, new RegExp(`downloading gasho-daemon 1.0.0 for ${here} from file://.*/1.0.0/gasho-daemon-${here}.tar.gz`));
  assert.match(r.stdout, /checked its SHA-256/);
  assert.deepEqual(fs.readFileSync(m.log, "utf8").split("\n"), ["install", "--server", "http://gasho:7740", "--code", "123 456", ""]);
  // The temporary folder is gone.
  assert.deepEqual(fs.readdirSync(path.join(m.dir, "tmp")), []);
});

test("install.sh hands the code in GASHO_CODE to gasho-daemon install, in no argument and to nothing else it starts", { skip: !supported }, () => {
  const m = makeRelease("1.0.0");
  // What install.sh starts, each writing down the GASHO_CODE it was started with before it runs.
  const bin = path.join(m.dir, "bin");
  const started = path.join(m.dir, "started.log");
  fs.mkdirSync(bin);
  for (const tool of ["curl", "tar", "uname", "mktemp"]) {
    const real = spawnSync("sh", ["-c", `command -v ${tool}`], { encoding: "utf8" }).stdout.trim();
    fs.writeFileSync(path.join(bin, tool), `#!/bin/sh\necho "${tool} \${GASHO_CODE-unset}" >> "${started}"\nexec "${real}" "$@"\n`, { mode: 0o755 });
  }
  const r = runScript(m, ["--server", "http://gasho:7740"], { GASHO_CODE: "123 456", PATH: `${bin}:${process.env.PATH}` });
  assert.equal(r.status, 0, r.stderr);
  assert.deepEqual(fs.readFileSync(m.log, "utf8").split("\n"), ["install", "--server", "http://gasho:7740", ""]);
  assert.equal(fs.readFileSync(m.code, "utf8"), "123 456");
  assert.doesNotMatch(r.stdout + r.stderr, /123 456/);
  const lines = fs.readFileSync(started, "utf8").trim().split("\n");
  assert.deepEqual([...new Set(lines)].sort(), ["curl unset", "mktemp unset", "tar unset", "uname unset"]);
});

test("install.sh ends as gasho-daemon install ends, and cleans up", { skip: !supported }, () => {
  const m = makeRelease("1.0.0", { exit: 2 });
  const r = runScript(m, []);
  assert.equal(r.status, 2);
  assert.deepEqual(fs.readFileSync(m.log, "utf8").split("\n"), ["install", ""]);
  assert.deepEqual(fs.readdirSync(path.join(m.dir, "tmp")), []);
});

const namespace = [...(process.getuid?.() === 0 ? [] : ["sudo", "-n"]), "unshare", "-m"];
const mounts = here === "linux-x64" && (Boolean(process.env.CI) || spawnSync(namespace[0], [...namespace.slice(1), "true"]).status === 0);

/** A release outside /tmp, and a home for it. */
function makeReleaseWithHome() {
  const m = makeRelease("1.0.0", { in: "/var/tmp" });
  const home = path.join(m.dir, "home");
  fs.mkdirSync(home);
  return { m, home };
}

/** Runs install.sh, with no TMPDIR but the one in `env`, where the folders `noexec` are mounted so. `left`: what it left in /tmp. */
function runWithNoexec(m: Made, home: string, noexec: string[], env: Record<string, string> = {}) {
  const left = path.join(m.dir, "left.log");
  const all = { PATH: process.env.PATH ?? "", HOME: home, GASHO_DAEMON_RELEASES: `file://${m.releases}`, ...env };
  const script = `
    for dir in "$@"; do mount -t tmpfs -o noexec,mode=1777 tmpfs "$dir" || exit 99; done
    setpriv --reuid=${process.getuid?.()} --regid=${process.getgid?.()} --clear-groups sh -s
    code=$?
    ls -A /tmp >"${left}"
    exit $code`;
  const r = spawnSync(
    namespace[0],
    [...namespace.slice(1), "env", "-i", ...Object.entries(all).map(([k, v]) => `${k}=${v}`), "sh", "-c", script, "sh", ...noexec],
    { input: fs.readFileSync(m.script), encoding: "utf8" },
  );
  return { ...r, left: fs.existsSync(left) ? fs.readFileSync(left, "utf8") : undefined };
}

test("where programs cannot run in /tmp, install.sh unpacks the release beside where it is installed, and cleans up", { skip: !mounts }, () => {
  const { m, home } = makeReleaseWithHome();
  const share = path.join(home, ".local/share/gasho");
  const r = runWithNoexec(m, home, ["/tmp"]);
  assert.equal(r.status, 0, r.stderr);
  assert.ok(r.stdout.includes(`programs cannot run in /tmp, so the release is unpacked in ${share}`), r.stdout);
  assert.equal(r.stderr, "");
  assert.deepEqual(fs.readFileSync(m.log, "utf8").split("\n"), ["install", ""]);
  assert.equal(r.left, "");
  assert.deepEqual(fs.readdirSync(share), []);

  // Where GASHO_DAEMON_HOME puts it.
  const other = path.join(m.dir, "other");
  const moved = runWithNoexec(m, home, ["/tmp"], { GASHO_DAEMON_HOME: path.join(other, "daemon") });
  assert.equal(moved.status, 0, moved.stderr);
  assert.ok(moved.stdout.includes(`so the release is unpacked in ${other}`), moved.stdout);
  assert.deepEqual(fs.readdirSync(other), []);
});

test("where programs can run neither in /tmp nor there, install.sh says so", { skip: !mounts }, () => {
  const { m, home } = makeReleaseWithHome();
  const r = runWithNoexec(m, home, ["/tmp", home]);
  assert.equal(r.status, 1);
  assert.ok(r.stderr.includes(`programs can run neither in /tmp nor in ${home}/.local/share/gasho (are they mounted noexec?)`), r.stderr);
  assert.doesNotMatch(r.stderr, /has no gasho-daemon/);
  assert.equal(fs.existsSync(m.log), false);
  assert.equal(r.left, "");
});

test("install.sh keeps to TMPDIR when it is given", { skip: !mounts }, () => {
  const { m, home } = makeReleaseWithHome();
  const tmp = path.join(m.dir, "tmp");
  fs.mkdirSync(tmp);
  const runs = runWithNoexec(m, home, ["/tmp"], { TMPDIR: tmp });
  assert.equal(runs.status, 0, runs.stderr);
  assert.doesNotMatch(runs.stdout, /programs cannot run/);
  assert.deepEqual(fs.readdirSync(tmp), []);
  fs.rmSync(m.log);

  const r = runWithNoexec(m, home, [tmp], { TMPDIR: tmp });
  assert.equal(r.status, 1);
  assert.ok(r.stderr.includes(`programs cannot run in ${tmp} (is it mounted noexec?)`), r.stderr);
  assert.match(r.stderr, /set TMPDIR to a folder where they can/);
  assert.equal(fs.existsSync(m.log), false);
  // Nothing is made elsewhere.
  assert.deepEqual(fs.readdirSync(home), []);
});

test("a tarball whose SHA-256 does not match is not unpacked nor run", { skip: !supported }, () => {
  const m = makeRelease("1.0.0", { badSha: true });
  const r = runScript(m, []);
  assert.equal(r.status, 1);
  assert.match(r.stderr, /has SHA-256 [0-9a-f]{64}, not 0{64}: it is not the release of gasho-daemon 1.0.0, so nothing was changed/);
  assert.equal(fs.existsSync(m.log), false);
  assert.deepEqual(fs.readdirSync(path.join(m.dir, "tmp")), []);
});

test("a release that is not there stops install.sh", { skip: !supported }, () => {
  const m = makeRelease("1.0.0");
  fs.rmSync(path.join(m.releases, "1.0.0"), { recursive: true });
  const r = runScript(m, []);
  assert.equal(r.status, 1);
  assert.match(r.stderr, /could not download file:\/\//);
  assert.equal(fs.existsSync(m.log), false);
});

test("on another machine install.sh says which it runs on, and the template refuses to run", () => {
  const m = makeRelease("1.0.0");
  const bin = path.join(m.dir, "bin");
  fs.mkdirSync(bin);
  fs.writeFileSync(path.join(bin, "uname"), '#!/bin/sh\ncase "$1" in -s) echo Linux ;; -m) echo aarch64 ;; esac\n', { mode: 0o755 });
  const r = runScript(m, [], { PATH: `${bin}:${process.env.PATH}` });
  assert.equal(r.status, 1);
  assert.match(r.stderr, /no release for this machine \(Linux aarch64\); it runs on macOS \(Apple silicon\) and Linux \(x86_64\)/);
  assert.equal(fs.existsSync(m.log), false);

  // A release without the tarball of a supported machine.
  const other = here === "linux-x64" ? "darwin-arm64" : "linux-x64";
  fs.writeFileSync(path.join(bin, "uname"), other === "linux-x64" ? '#!/bin/sh\ncase "$1" in -s) echo Linux ;; -m) echo x86_64 ;; esac\n' : '#!/bin/sh\ncase "$1" in -s) echo Darwin ;; -m) echo arm64 ;; esac\n');
  const none = runScript(m, [], { PATH: `${bin}:${process.env.PATH}` });
  assert.equal(none.status, 1);
  assert.match(none.stderr, new RegExp(`gasho-daemon 1.0.0 has no release for ${other}`));

  fs.writeFileSync(m.script, template);
  const t = runScript(m, []);
  assert.equal(t.status, 1);
  assert.match(t.stderr, /this is the template of install.sh/);
});
