// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// How release.ts decides the next version from the series of 4rtofl/Gasho.Epic's versions.json, which commit it releases
// from (the gitlink of Gasho.Epic's main), and what the release says: node --test scripts/
import assert from "node:assert/strict";
import fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import { execFileSync } from "node:child_process";
import { pathToFileURL } from "node:url";
import { after, test } from "node:test";
import { SOURCES as BUILT_FROM, ROOT } from "./native.ts";
import { makePlan, nextVersion, parseGitlink, parseSeries, type PlanDeps, readGitlink, readSeries, releaseNotes, SOURCES } from "./release.ts";

const dir = fs.mkdtempSync(path.join(os.tmpdir(), "release-"));
after(() => fs.rmSync(dir, { recursive: true, force: true }));

test("a series newer than the last tag makes <series>.0, changed or not", () => {
  assert.deepEqual(nextVersion("1.0.14", "1.3", true), { version: "1.3.0", bump: "series" });
  assert.deepEqual(nextVersion("1.0.14", "1.3", false), { version: "1.3.0", bump: "series" });
  assert.deepEqual(nextVersion("1.3.9", "1.4", false), { version: "1.4.0", bump: "series" });
});

test("x goes up with the series too", () => {
  assert.deepEqual(nextVersion("0.9.3", "1.3", false), { version: "1.3.0", bump: "series" });
  assert.deepEqual(nextVersion("1.3.2", "2.0", false), { version: "2.0.0", bump: "series" });
  assert.deepEqual(nextVersion("1.9.0", "2.0", true), { version: "2.0.0", bump: "series" });
});

test("the same series raises z only when something changed", () => {
  assert.deepEqual(nextVersion("1.3.0", "1.3", true), { version: "1.3.1", bump: "patch" });
  assert.deepEqual(nextVersion("1.3.9", "1.3", true), { version: "1.3.10", bump: "patch" });
  assert.equal(nextVersion("1.3.0", "1.3", false), undefined);
});

test("a series older than the last tag stops the release", () => {
  assert.throws(() => nextVersion("1.3.0", "1.2", true), /older/);
  assert.throws(() => nextVersion("2.0.0", "1.9", false), /older/);
  assert.throws(() => nextVersion("1.3.0", "1.3.0", true), /x\.y/);
});

test("versions.json is {series, issue}; anything else is refused", () => {
  assert.deepEqual(parseSeries('{"series": "1.3", "issue": 6}\n'), { series: "1.3", issue: 6 });
  for (const bad of ["", "not json", "{}", '{"series": "1.3"}', '{"series": 1.3, "issue": 6}', '{"series": "1.3.0", "issue": 6}', '{"series": "1.3", "issue": "6"}', '{"series": "1.3", "issue": 0}', "null"]) {
    assert.throws(() => parseSeries(bad), Error, bad);
  }
});

test("the series is read from a file: URL or over http, and not reading it throws", async () => {
  const file = path.join(dir, "versions.json");
  fs.writeFileSync(file, '{"series": "1.3", "issue": 6}\n');
  assert.deepEqual(await readSeries(pathToFileURL(file).href), { series: "1.3", issue: 6 });
  await assert.rejects(readSeries(pathToFileURL(path.join(dir, "missing.json")).href));

  const server = http.createServer((req, res) => {
    if (req.url === "/versions.json") res.end('{"series": "2.0", "issue": 12}');
    else if (req.url === "/broken.json") res.end("<html>");
    else res.writeHead(404).end("Not Found");
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  try {
    const { port } = server.address() as { port: number };
    assert.deepEqual(await readSeries(`http://127.0.0.1:${port}/versions.json`), { series: "2.0", issue: 12 });
    await assert.rejects(readSeries(`http://127.0.0.1:${port}/missing.json`), /404/);
    await assert.rejects(readSeries(`http://127.0.0.1:${port}/broken.json`), /not JSON/);
  } finally {
    server.close();
  }
});

test("the release says the Gasho.Epic issue that moved the series", () => {
  const series = { series: "1.3", issue: 6 };
  const pulls = [{ number: 60, title: "直す" }];
  assert.equal(releaseNotes("1.3.0", "1.0.14", [], series), "gasho-daemon 1.0.14 → 1.3.0（系列 1.3 に上げる。4rtofl/Gasho.Epic#6）\n\n## マージした PR\n\nなし\n");
  assert.equal(releaseNotes("1.3.0", "1.0.14", pulls, series), "gasho-daemon 1.0.14 → 1.3.0（系列 1.3 に上げる。4rtofl/Gasho.Epic#6）\n\n## マージした PR\n\n- #60 直す\n");
  // A series that has moved on since is not that of this version: no issue rather than a wrong one.
  assert.equal(releaseNotes("1.3.0", "1.0.14", [], { series: "1.4", issue: 9 }), "gasho-daemon 1.0.14 → 1.3.0（系列を上げる）\n\n## マージした PR\n\nなし\n");
  assert.equal(releaseNotes("1.3.1", "1.3.0", pulls, series), "gasho-daemon 1.3.0 → 1.3.1（修正）\n\n## マージした PR\n\n- #60 直す\n");
  assert.equal(releaseNotes("1.0.0", undefined, []), "gasho-daemon 1.0.0（最初の公開）\n");
});

test("the release says the Gasho.Epic pull request that moved the gitlink, when it is known", () => {
  const epic = { pull: { number: 240, title: "まとめる" }, issues: [232] };
  assert.equal(
    releaseNotes("1.3.1", "1.3.0", [{ number: 60, title: "直す" }], undefined, epic),
    "gasho-daemon 1.3.0 → 1.3.1（修正）\n\n## 元にした Gasho.Epic の PR\n\n- 4rtofl/Gasho.Epic#240 まとめる（4rtofl/Gasho.Epic#232）\n\n## マージした PR\n\n- #60 直す\n",
  );
  assert.equal(
    releaseNotes("1.3.1", "1.3.0", [], undefined, { pull: { number: 240, title: "まとめる" }, issues: [] }),
    "gasho-daemon 1.3.0 → 1.3.1（修正）\n\n## 元にした Gasho.Epic の PR\n\n- 4rtofl/Gasho.Epic#240 まとめる\n\n## マージした PR\n\nなし（main に直接入った変更）\n",
  );
});

const SHA = "0123456789abcdef0123456789abcdef01234567";

test("the gitlink is the sha of the contents API's JSON, or a sha alone; anything else is refused", () => {
  assert.equal(parseGitlink(JSON.stringify({ name: "Gasho.Daemon", sha: SHA, type: "submodule" })), SHA);
  assert.equal(parseGitlink(JSON.stringify({ sha: SHA })), SHA);
  assert.equal(parseGitlink(`${SHA.toUpperCase()}\n`), SHA);
  for (const bad of ["", "main", "0123", "{}", '{"sha": "0123"}', JSON.stringify({ sha: SHA, type: "file" }), "null", "<html>"]) {
    assert.throws(() => parseGitlink(bad), Error, bad);
  }
});

test("the gitlink is read from a file: URL or over http with the token, and not reading it throws", async () => {
  const file = path.join(dir, "gitlink");
  fs.writeFileSync(file, `${SHA}\n`);
  assert.equal(await readGitlink(pathToFileURL(file).href), SHA);
  await assert.rejects(readGitlink(pathToFileURL(path.join(dir, "missing")).href));

  let authorization: string | undefined;
  const server = http.createServer((req, res) => {
    authorization = req.headers.authorization;
    if (req.url === "/contents/Gasho.Daemon") res.end(JSON.stringify({ name: "Gasho.Daemon", sha: SHA, type: "submodule" }));
    else if (req.url === "/broken") res.end("<html>");
    else res.writeHead(404).end("Not Found");
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const token = process.env.GH_TOKEN;
  try {
    const { port } = server.address() as { port: number };
    process.env.GH_TOKEN = "t0ken";
    assert.equal(await readGitlink(`http://127.0.0.1:${port}/contents/Gasho.Daemon`), SHA);
    assert.equal(authorization, "Bearer t0ken");
    await assert.rejects(readGitlink(`http://127.0.0.1:${port}/missing`), /404/);
    await assert.rejects(readGitlink(`http://127.0.0.1:${port}/broken`), /neither a commit nor JSON/);
  } finally {
    if (token === undefined) delete process.env.GH_TOKEN;
    else process.env.GH_TOKEN = token;
    server.close();
  }
});

/**
 * A repository like this one: main with the release of 1.3.0 tagged, a pull request after it, and the gitlink and the
 * series in files that $GASHO_GITLINK_URL and $GASHO_VERSIONS_URL read.
 */
function fixture(name: string) {
  const repo = path.join(dir, name);
  fs.mkdirSync(path.join(repo, "daemon/src"), { recursive: true });
  const git = (...args: string[]) => execFileSync("git", args, { cwd: repo, encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] }).trim();
  git("init", "--quiet", "--initial-branch=main");
  git("config", "user.name", "test");
  git("config", "user.email", "test@example.com");
  git("config", "commit.gpgsign", "false");
  git("config", "tag.gpgsign", "false");
  const commit = (file: string, text: string) => {
    fs.mkdirSync(path.dirname(path.join(repo, file)), { recursive: true });
    fs.writeFileSync(path.join(repo, file), text);
    git("add", "--all");
    git("commit", "--quiet", "-m", `${file}: ${text}`);
    return git("rev-parse", "HEAD");
  };
  // release.ts of a commit that releases from the gitlink: it reads $GASHO_GITLINK_URL.
  commit("scripts/release.ts", "process.env.GASHO_GITLINK_URL\n");
  const tagged = commit("daemon/src/daemon.rs", 'pub const DAEMON_VERSION: &str = "1.3.0";\n');
  git("tag", "daemon-v1.3.0");
  const gitlink = path.join(dir, `${name}.gitlink`);
  const versions = path.join(dir, `${name}.versions.json`);
  fs.writeFileSync(versions, '{"series": "1.3", "issue": 6}');
  const point = (sha: string) => fs.writeFileSync(gitlink, JSON.stringify({ sha, type: "submodule" }));
  point(tagged);
  const ranges: string[] = [];
  const deps: PlanDeps = {
    cwd: repo,
    published: () => ["1.3.0"],
    pulls: (range) => {
      ranges.push(range);
      return [{ number: 60, title: "直す" }];
    },
    epic: () => ({ pull: { number: 240, title: "まとめる" }, issues: [232] }),
  };
  return { repo, git, commit, tagged, point, ranges, deps, env: { GASHO_GITLINK_URL: pathToFileURL(gitlink).href, GASHO_VERSIONS_URL: pathToFileURL(versions).href } };
}

async function withEnv<T>(env: Record<string, string>, f: () => Promise<T>): Promise<T> {
  const old = Object.fromEntries(Object.keys(env).map((k) => [k, process.env[k]]));
  Object.assign(process.env, env);
  try {
    return await f();
  } finally {
    for (const [k, v] of Object.entries(old)) {
      if (v === undefined) delete process.env[k];
      else process.env[k] = v;
    }
  }
}

test("a change on main is not released while the gitlink does not point past it", async () => {
  const f = fixture("unmoved");
  f.commit("daemon/src/lib.rs", "fix");
  const plan = await withEnv(f.env, () => makePlan(f.deps));
  assert.deepEqual(plan, { base: f.tagged, ref: f.tagged });
});

test("the gitlink moving past a change releases that commit, from the last tag to the gitlink", async () => {
  const f = fixture("moved");
  const fixed = f.commit("daemon/src/lib.rs", "fix");
  f.commit("daemon/src/lib.rs", "a later fix, not in Gasho.Epic yet");
  f.point(fixed);
  const plan = await withEnv(f.env, () => makePlan(f.deps));
  assert.deepEqual(plan, {
    base: fixed,
    ref: fixed,
    release: { from: "1.3.0", version: "1.3.1", tag: "daemon-v1.3.1", bump: "patch", why: "修正", pulls: [60], epic: { pull: { number: 240, title: "まとめる" }, issues: [232] } },
  });
  assert.deepEqual(f.ranges, [`daemon-v1.3.0..${fixed}`]);
});

test("the gitlink moving past changes outside the sources releases nothing, unless the series went up", async () => {
  const f = fixture("docs");
  const docs = f.commit("README.md", "docs");
  f.point(docs);
  assert.deepEqual(await withEnv(f.env, () => makePlan(f.deps)), { base: docs, ref: docs });
  fs.writeFileSync(new URL(f.env.GASHO_VERSIONS_URL), '{"series": "1.4", "issue": 9}');
  const plan = await withEnv(f.env, () => makePlan(f.deps));
  assert.equal(plan.release?.version, "1.4.0");
  assert.equal(plan.release?.bump, "series");
  assert.equal(plan.ref, docs);
});

for (const [name, file] of [
  ["wasm-host's source", "wasm-host/src/lib.rs"],
  ["the plugins' WIT", "wasm-host/wit/host.wit"],
  ["gasho-daemon's build script", "daemon/build.rs"],
  ["the entitlements gasho-daemon is signed with", "scripts/gasho-daemon.entitlements"],
]) {
  test(`a change of ${name} alone (${file}) releases z + 1`, async () => {
    const f = fixture(file.replaceAll("/", "-"));
    const changed = f.commit(file, "fix");
    f.point(changed);
    const plan = await withEnv(f.env, () => makePlan(f.deps));
    assert.equal(plan.release?.version, "1.3.1");
    assert.equal(plan.release?.bump, "patch");
    assert.equal(plan.ref, changed);
  });
}

test("a change of wasm-host's tests, its probe and READMEs alone releases nothing", async () => {
  const f = fixture("wasm-host-tests");
  f.commit("wasm-host/tests/limits.rs", "test");
  f.commit("wasm-host/probe/src/lib.rs", "probe");
  f.commit("wasm-host/probe/Cargo.toml", "probe");
  f.commit("wasm-host/README.md", "docs");
  const last = f.commit("README.md", "docs");
  f.point(last);
  assert.deepEqual(await withEnv(f.env, () => makePlan(f.deps)), { base: last, ref: last });
});

/**
 * The folders of the crates that `crate` (a folder of `root`) is built with: itself and its `path` dependencies, theirs
 * too. Those of [dev-dependencies] do not go into the programs. Cargo.toml is only read, without cargo.
 */
function cratesOf(root: string, crate: string, found = new Set<string>()): Set<string> {
  if (found.has(crate)) return found;
  found.add(crate);
  let table = "";
  for (const line of fs.readFileSync(path.join(root, crate, "Cargo.toml"), "utf8").split("\n")) {
    if (/^\s*#/.test(line)) continue;
    table = /^\s*\[+\s*(.+?)\s*\]+\s*(?:#.*)?$/.exec(line)?.[1] ?? table;
    // [dependencies], [build-dependencies], [target.'cfg(…)'.dependencies], and [dependencies.<name>] of each.
    if (!/(^|\.)(build-)?dependencies(\.|$)/.test(table)) continue;
    // Nothing here has it: where its path is would have to be read from [workspace.dependencies].
    assert.doesNotMatch(line, /\bworkspace\s*=\s*true/, `${crate}/Cargo.toml: ${line}`);
    const dependency = /(?:^|[\s{,.])path\s*=\s*["']([^"']+)["']/.exec(line)?.[1];
    if (dependency) cratesOf(root, path.posix.join(crate, dependency), found);
  }
  return found;
}

/** What the crates of the release's programs (native.ts builds these two) are built from and `sources` lacks. */
function lacking(root: string, sources: string[]): string[] {
  const listed = (file: string) => sources.some((s) => file === s || file.startsWith(`${s}/`));
  const crates = new Set(["daemon", "terminal-host"].flatMap((c) => [...cratesOf(root, c)]));
  return [...crates]
    .flatMap((c) => [`${c}/Cargo.toml`, `${c}/src`, `${c}/build.rs`])
    .filter((file) => fs.existsSync(path.join(root, file)) && !listed(file))
    .sort();
}

test("every crate the programs are built with is in both SOURCES: that of the hash, and that of the release", () => {
  assert.deepEqual(lacking(ROOT, BUILT_FROM), []);
  assert.deepEqual(lacking(ROOT, SOURCES), []);
  assert.deepEqual(BUILT_FROM.filter((s) => !SOURCES.includes(s)), []);
  for (const s of SOURCES) assert.ok(fs.existsSync(path.join(ROOT, s)), `${s} is in SOURCES, but not in the repository`);
});

test("a crate of a path dependency that SOURCES lacks is found, however Cargo.toml says it", () => {
  assert.deepEqual(lacking(ROOT, BUILT_FROM.filter((s) => !s.startsWith("wasm-host"))), ["wasm-host/Cargo.toml", "wasm-host/src"]);

  const root = path.join(dir, "crates");
  const crate = (name: string, toml: string, ...files: string[]) => {
    for (const file of ["src/lib.rs", ...files]) {
      fs.mkdirSync(path.dirname(path.join(root, name, file)), { recursive: true });
      fs.writeFileSync(path.join(root, name, file), "");
    }
    fs.writeFileSync(path.join(root, name, "Cargo.toml"), toml);
  };
  crate("daemon", '[package]\nname = "daemon"\n\n[dependencies]\n# old = { path = "../old" }\ninline = { version = "1", path = "../inline" }\n\n[dev-dependencies]\nfor-tests = { path = "../for-tests" }\n');
  crate("terminal-host", "[target.'cfg(unix)'.dependencies]\nunix = { path = '../unix' }\n\n[build-dependencies]\nbuild.path = \"../build\"\n");
  crate("inline", '[dependencies.table]\nversion = "1"\npath = "../table"\n');
  crate("table", "[package]\n", "build.rs");
  for (const name of ["unix", "build", "for-tests", "old"]) crate(name, "[package]\n");
  assert.deepEqual(
    lacking(root, ["daemon", "terminal-host", "table/Cargo.toml", "table/src"]),
    ["build/Cargo.toml", "build/src", "inline/Cargo.toml", "inline/src", "table/build.rs", "unix/Cargo.toml", "unix/src"],
  );
});

test("a last tag that is not in the history of the gitlink releases nothing, and ends well", async () => {
  const f = fixture("moving");
  const before = f.commit("daemon/src/lib.rs", "fix");
  f.commit("daemon/src/daemon.rs", 'pub const DAEMON_VERSION: &str = "1.3.1";\n');
  f.git("tag", "daemon-v1.3.1");
  f.point(before);
  const deps = { ...f.deps, published: () => ["1.3.0", "1.3.1"] };
  assert.deepEqual(await withEnv(f.env, () => makePlan(deps)), { base: before, ref: before });
  assert.deepEqual(f.ranges, []);
});

test("a gitlink older than releasing from the gitlink releases nothing, and ends well", async () => {
  const f = fixture("old-release-ts");
  f.commit("daemon/src/lib.rs", "fix");
  const old = f.commit("scripts/release.ts", "// pushes the version commit to main\n");
  f.point(old);
  assert.deepEqual(await withEnv(f.env, () => makePlan(f.deps)), { base: old, ref: old });
  assert.deepEqual(f.ranges, []);
  f.git("rm", "--quiet", "scripts/release.ts");
  f.git("commit", "--quiet", "-m", "no release.ts");
  const none = f.git("rev-parse", "HEAD");
  f.point(none);
  assert.deepEqual(await withEnv(f.env, () => makePlan(f.deps)), { base: none, ref: none });
  f.commit("scripts/release.ts", "process.env.GASHO_GITLINK_URL\n");
  f.point(f.git("rev-parse", "HEAD"));
  assert.equal((await withEnv(f.env, () => makePlan(f.deps))).release?.version, "1.3.1");
});

test("a tag left unpublished is published first, from the tag", async () => {
  const f = fixture("pending");
  const fixed = f.commit("daemon/src/lib.rs", "fix");
  f.git("tag", "daemon-v1.3.1");
  f.point(fixed);
  const deps = { ...f.deps, published: () => ["1.3.0"] };
  assert.deepEqual(await withEnv(f.env, () => makePlan(deps)), { base: fixed, ref: "daemon-v1.3.1", pending: "daemon-v1.3.1" });
});

test("a gitlink that cannot be read, or is not a commit here, stops the plan", async () => {
  const f = fixture("unreadable");
  f.commit("daemon/src/lib.rs", "fix");
  await assert.rejects(withEnv({ ...f.env, GASHO_GITLINK_URL: pathToFileURL(path.join(dir, "missing")).href }, () => makePlan(f.deps)), /cannot read the gitlink/);
  f.point(SHA);
  await assert.rejects(withEnv(f.env, () => makePlan(f.deps)), /not a commit of this repository/);
});
