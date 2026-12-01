// Publishes gasho-daemon (@4rtofl/gasho-daemon) from main, as 4rtofl/Gasho's scripts/release.ts did for the TypeScript
// one: the workflow .github/workflows/release.yml runs it. gasho-daemon is released when what goes into it changed since
// its last tag (daemon-v<version>); without any tag yet, it is released at the version in its source (its first release
// from this repository, which must be newer than the TypeScript one's last: a version already published stops the plan).
//
// Versions are x.y.z, x fixed at 0. y goes up for a new feature and z for a fix; z goes back to 0 when y goes up. A
// release is a feature when a pull request merged since the last tag has the label "enhancement". Pull requests do not
// touch the version: the release writes it into the source (DAEMON_VERSION in daemon/src/daemon.rs, which gasho-daemon
// says to `version` and an update checks), commits that to main and tags the commit.
//
//   node scripts/release.ts plan      what to release, and the tags not published yet (also fine to run by hand)
//   node scripts/release.ts apply     writes the new version into the source
//   node scripts/release.ts pack      builds the package to release, to check it before anything is pushed
//   node scripts/release.ts commit    commits the version, tags the commit and pushes both to main at once
//   node scripts/release.ts publish   builds each tag still to publish and publishes it to GitHub Packages
//
// The steps after plan read the plan from $PLAN, and publish the new tags from $TAGS. In GitHub Actions, plan and commit
// write their results to $GITHUB_OUTPUT. The programs for each machine are built before pack and publish
// (scripts/native.ts), from the commit the plan was made on (base), with the version apply wrote.
import { execFileSync, spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { DAEMON_RS, DAEMON_VERSION_RE, daemonVersion, OUT, PACKAGE_NAME } from "./pack.ts";
import { ROOT } from "./native.ts";

/** The label that makes a merged pull request a new feature (y goes up) instead of a fix (z goes up). */
export const FEATURE_LABEL = "enhancement";
export const TAG_PREFIX = "daemon-v";
const MAJOR = 0;
/** What goes into the package: a change under these paths releases it. */
export const SOURCES = [
  "daemon/src",
  "daemon/Cargo.toml",
  "terminal-host/src",
  "terminal-host/Cargo.toml",
  "protocol/src",
  "protocol/Cargo.toml",
  "claude-plugin",
  "package",
  "scripts/pack.ts",
  "scripts/native.ts",
  "Cargo.toml",
  "Cargo.lock",
  "rust-toolchain.toml",
];

export type Bump = "minor" | "patch" | "first";

export interface Plan {
  /** The commit of main the plan was made on. */
  base: string;
  /** What this run builds and publishes from: `base` (with the new version written), or the tag still to publish. */
  ref: string;
  release?: { from: string; version: string; tag: string; bump: Bump; why: string; pulls: number[] };
  /** Tags whose version is not on GitHub Packages yet (a publish that failed after the tag was pushed). */
  pending: string[];
}

export function parseVersion(version: string): [number, number, number] {
  const m = /^(\d+)\.(\d+)\.(\d+)$/.exec(version);
  if (!m) throw new Error(`not a version of the form x.y.z: ${version}`);
  return [Number(m[1]), Number(m[2]), Number(m[3])];
}

/** The version after `last`: y up and z back to 0 for a feature, z up for a fix. x stays `major`. */
export function nextVersion(last: string, bump: Bump, major: number): string {
  const [x, y, z] = parseVersion(last);
  if (x !== major) throw new Error(`the last version ${last} does not have the fixed x ${major}`);
  return bump === "minor" ? `${x}.${y + 1}.0` : `${x}.${y}.${z + 1}`;
}

export function compareVersions(a: string, b: string): number {
  const va = parseVersion(a);
  const vb = parseVersion(b);
  return va[0] - vb[0] || va[1] - vb[1] || va[2] - vb[2];
}

/** The newest of the tags `<prefix><x.y.z>`; other tags with the prefix are ignored. */
export function latestTag(tags: string[], prefix: string): string | undefined {
  const versions = tags.filter((t) => t.startsWith(prefix) && /^\d+\.\d+\.\d+$/.test(t.slice(prefix.length))).map((t) => t.slice(prefix.length));
  versions.sort(compareVersions);
  const last = versions.at(-1);
  return last === undefined ? undefined : prefix + last;
}

function makePlan(): Plan {
  const base = git("rev-parse", "HEAD");
  const tags = git("tag", "--list", "--merged", "HEAD").split("\n").filter(Boolean);
  const tag = latestTag(tags, TAG_PREFIX);
  const published = publishedVersions();
  if (!tag) {
    // Its first release from here: the version in its source, as it is (nothing to compare with).
    const version = daemonVersion();
    if (published.includes(version)) fail(`${PACKAGE_NAME}@${version} is published already (by 4rtofl/Gasho or by hand): write a newer version in ${DAEMON_RS}`);
    const newest = [...published].sort(compareVersions).at(-1);
    if (newest && compareVersions(version, newest) < 0) fail(`${version} is older than ${PACKAGE_NAME}@${newest}: write a newer version in ${DAEMON_RS}`);
    console.log(`gasho-daemon: no tag yet; first release ${version}`);
    return { base, ref: base, release: { from: "", version, tag: TAG_PREFIX + version, bump: "first", why: "最初の公開", pulls: [] }, pending: [] };
  }
  const from = tag.slice(TAG_PREFIX.length);
  // The programs carry the version: one run builds them from one commit. A tag left unpublished goes first, alone.
  if (!published.includes(from)) {
    console.log(`${tag}: tagged but not on GitHub Packages yet; publishing it, and what is new in the next run`);
    return { base, ref: tag, pending: [tag] };
  }
  const source = daemonVersion();
  if (source !== from) console.log(`::warning::gasho-daemon: the source says ${source}, the last tag ${tag}; the tag wins`);
  const changed = git("diff", "--name-only", tag, "HEAD", "--", ...SOURCES).split("\n").filter(Boolean);
  if (changed.length === 0) {
    console.log(`gasho-daemon: no change since ${tag}`);
    return { base, ref: base, pending: [] };
  }
  const pulls = pullRequests(tag);
  const features = pulls.filter((p) => p.labels.includes(FEATURE_LABEL)).map((p) => p.number);
  const bump: Bump = features.length > 0 ? "minor" : "patch";
  const version = nextVersion(from, bump, MAJOR);
  console.log(`gasho-daemon: ${from} → ${version} (${bump}; ${changed.length} files changed; pull requests ${pulls.map((p) => `#${p.number}`).join(", ") || "none"})`);
  return {
    base,
    ref: base,
    release: {
      from,
      version,
      tag: TAG_PREFIX + version,
      bump,
      why: bump === "minor" ? `機能の追加。${FEATURE_LABEL}: ${features.map((n) => `#${n}`).join(", ")}` : "修正",
      pulls: pulls.map((p) => p.number),
    },
    pending: [],
  };
}

interface Pull {
  number: number;
  labels: string[];
}

/** The merged pull requests of the commits after `tag` that touch the sources. A commit pushed to main directly has none. */
function pullRequests(tag: string): Pull[] {
  const shas = git("log", "--format=%H", `${tag}..HEAD`, "--", ...SOURCES).split("\n").filter(Boolean);
  const pulls = new Map<number, Pull>();
  for (const sha of shas) {
    const args = ["api", `repos/{owner}/{repo}/commits/${sha}/pulls`, "--jq", "[.[] | select(.merged_at != null) | {number, labels: [.labels[].name]}]"];
    const gh = spawnSync("gh", args, { cwd: ROOT, encoding: "utf8" });
    if (gh.status !== 0) {
      if (/No commit found/.test(gh.stderr)) {
        console.log(`::warning::${sha.slice(0, 7)} is not on GitHub; it counts as a fix`);
        continue;
      }
      fail(`gh ${args.join(" ")} failed: ${gh.stderr || gh.error?.message}`);
    }
    for (const p of JSON.parse(gh.stdout) as Pull[]) pulls.set(p.number, p);
  }
  return [...pulls.values()].sort((a, b) => a.number - b.number);
}

/** The versions of the package on GitHub Packages; none for a package not published yet (npm's E404). */
function publishedVersions(): string[] {
  let out: string;
  try {
    out = execFileSync("npm", ["view", PACKAGE_NAME, "versions", "--json"], { cwd: ROOT, encoding: "utf8", stdio: ["ignore", "pipe", "pipe"], maxBuffer: 64 << 20 });
  } catch (e) {
    const said = `${(e as { stdout?: unknown }).stdout ?? ""}\n${(e as { stderr?: unknown }).stderr ?? ""}`;
    if (/\bE404\b/.test(said)) return [];
    process.stderr.write(said);
    throw e;
  }
  const versions = JSON.parse(out) as string | string[];
  return Array.isArray(versions) ? versions : [versions];
}

function writeVersion(version: string): void {
  const file = path.join(ROOT, DAEMON_RS);
  const text = fs.readFileSync(file, "utf8");
  if (!DAEMON_VERSION_RE.test(text)) fail(`DAEMON_VERSION not found in ${DAEMON_RS}`);
  fs.writeFileSync(file, text.replace(DAEMON_VERSION_RE, `pub const DAEMON_VERSION: &str = "${version}";`));
}

function build(version: string): void {
  run(process.execPath, [path.join(ROOT, "scripts/pack.ts")], "inherit");
  const built = JSON.parse(fs.readFileSync(path.join(OUT, "package.json"), "utf8")) as { name: string; version: string };
  if (built.name !== PACKAGE_NAME || built.version !== version) fail(`built ${built.name}@${built.version}, not ${PACKAGE_NAME}@${version}`);
}

function commit(plan: Plan): string[] {
  const r = plan.release;
  if (!r) return [];
  if (git("rev-parse", "HEAD") !== plan.base) fail("HEAD is not the commit the plan was made on");
  const others = git("diff", "--name-only", "HEAD").split("\n").filter((f) => f && f !== DAEMON_RS);
  if (others.length) fail(`files other than the version changed: ${others.join(", ")}`);
  const pulls = r.pulls.length ? `：${r.pulls.map((n) => `#${n}`).join(" ")}` : "";
  const line = r.bump === "first" ? `gasho-daemon ${r.version}（${r.why}）` : `gasho-daemon ${r.from} → ${r.version}（${r.why}）${pulls}`;
  // The version may be written already (by a pull request): then the tag goes on the commit the plan was made on.
  if (git("diff", "--name-only", "HEAD", "--", DAEMON_RS)) {
    git("-c", "user.name=github-actions[bot]", "-c", "user.email=41898282+github-actions[bot]@users.noreply.github.com",
      "commit", "-m", `gasho-daemon ${r.version} を公開する`, "-m", line, "--", DAEMON_RS);
  } else {
    console.log(`::notice::the source already says ${r.version}; tagging ${plan.base.slice(0, 7)} without a commit`);
  }
  git("tag", r.tag);
  // At once, so that main never gets the version without the tag, nor the tag without main.
  try {
    run("git", ["push", "--atomic", "origin", "HEAD:refs/heads/main", `refs/tags/${r.tag}`], "inherit");
  } catch (e) {
    const remote = git("ls-remote", "origin", "refs/heads/main").split(/\s/)[0] ?? "";
    if (remote === plan.base) throw e;
    git("tag", "-d", r.tag);
    console.log(`::notice::main moved on (${remote.slice(0, 7)}) while releasing; the next run releases it`);
    return [];
  }
  console.log(`pushed ${git("rev-parse", "--short", "HEAD")} to main with ${r.tag}`);
  return [r.tag];
}

/**
 * Publishes each tag not on GitHub Packages yet. The programs in native/ were built from its commit (plan.ref; a pending tag
 * of an earlier run is published by a run of its own: pack.ts refuses programs built from another source).
 */
function publish(tags: string[]): void {
  for (const tag of tags) {
    const version = tag.slice(TAG_PREFIX.length);
    if (publishedVersions().includes(version)) {
      console.log(`${PACKAGE_NAME}@${version} is already published`);
      continue;
    }
    if (git("rev-parse", "HEAD") !== git("rev-parse", `${tag}^{commit}`)) git("checkout", "--quiet", "--detach", tag);
    if (daemonVersion() !== version) fail(`${tag} does not match the version in its source, ${daemonVersion()}`);
    build(version);
    run("npm", ["publish", OUT], "inherit");
  }
}

function git(...args: string[]): string {
  return run("git", args).trim();
}

function run(cmd: string, args: string[], stdio: "pipe" | "inherit" = "pipe"): string {
  return execFileSync(cmd, args, { cwd: ROOT, encoding: "utf8", stdio: stdio === "inherit" ? "inherit" : ["ignore", "pipe", "inherit"], maxBuffer: 64 << 20 }) ?? "";
}

function fail(message: string): never {
  throw new Error(message);
}

function output(values: Record<string, string>): void {
  const file = process.env.GITHUB_OUTPUT;
  if (!file) return;
  fs.appendFileSync(file, Object.entries(values).map(([k, v]) => `${k}=${v}\n`).join(""));
}

function planFromEnv(): Plan {
  const text = process.env.PLAN;
  if (!text) fail("PLAN is not set: give it what plan wrote");
  return JSON.parse(text) as Plan;
}

if (import.meta.main) {
  const step = process.argv[2];
  if (step === "plan") {
    const plan = makePlan();
    console.log(JSON.stringify(plan, null, 2));
    output({
      plan: JSON.stringify(plan),
      release: String(plan.release !== undefined),
      todo: String(plan.release !== undefined || plan.pending.length > 0),
      ref: plan.ref,
      base: plan.base,
    });
  } else if (step === "apply") {
    const r = planFromEnv().release;
    if (r) {
      writeVersion(r.version);
      console.log(`gasho-daemon: wrote ${r.version}`);
    }
  } else if (step === "pack") {
    const r = planFromEnv().release;
    if (r) build(r.version);
  } else if (step === "commit") {
    output({ tags: JSON.stringify(commit(planFromEnv())) });
  } else if (step === "publish") {
    publish([...(JSON.parse(process.env.TAGS || "[]") as string[]), ...planFromEnv().pending]);
  } else {
    console.error("usage: node scripts/release.ts plan | apply | pack | commit | publish");
    process.exit(2);
  }
}
