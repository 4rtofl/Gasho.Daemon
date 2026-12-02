// Publishes gasho-daemon to the GitHub Releases of this repository from main, as 4rtofl/Gasho's scripts/release.ts did
// for the TypeScript one on npm: the workflow .github/workflows/release.yml runs it. gasho-daemon is released when what
// goes into it changed since its last tag (daemon-v<version>); without any tag yet, it is released at the version in its
// source (its first release, 1.0.0: a version with a release already, or older than the newest release, stops the plan).
//
// Versions are x.y.z, x fixed at 1 (the TypeScript one is 0.y.z on npm). y goes up for a new feature and z for a fix; z
// goes back to 0 when y goes up. A release is a feature when a pull request merged since the last tag has the label
// "enhancement". Pull requests do not touch the version: the release writes it into the source (DAEMON_VERSION in
// daemon/src/daemon.rs, which gasho-daemon says to `version` and an update checks), commits that to main and tags the
// commit.
//
// A release is made as a draft, given all its files, and then published: a version counts as released when its release
// is published (not a draft). A tag pushed without a published release (a run that failed after the push) is published
// by the next run, alone; a draft left by a failed run is deleted and made again.
//
//   node scripts/release.ts plan          what to release, or the tag still to publish (also fine to run by hand)
//   node scripts/release.ts apply         writes the new version into the source
//   node scripts/release.ts pack          builds the files of the release (pack.ts) and checks their version
//   node scripts/release.ts commit        commits the version, tags the commit and pushes both to main at once
//   node scripts/release.ts publish       makes the release of $TAG with the files in dist/release and publishes it
//   node scripts/release.ts notes <tag>   prints what the release of <tag> says (to look at it by hand)
//
// The steps after plan read the plan from $PLAN. In GitHub Actions, plan and commit write their results to $GITHUB_OUTPUT.
// The programs for each machine are built before pack (scripts/native.ts), from the commit the plan chose (ref), with the
// version apply wrote. With DAEMON_PRERELEASE=true (the Actions variable), the release is a pre-release.
import { execFileSync, spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { DAEMON_RS, DAEMON_VERSION_RE, daemonVersion, OUT, pack, readManifest, releaseFiles } from "./pack.ts";
import { ROOT } from "./native.ts";

/** The label that makes a merged pull request a new feature (y goes up) instead of a fix (z goes up). */
export const FEATURE_LABEL = "enhancement";
export const TAG_PREFIX = "daemon-v";
export const MAJOR = 1;
/** What goes into a release: a change under these paths releases it. */
export const SOURCES = [
  "daemon/src",
  "daemon/Cargo.toml",
  "terminal-host/src",
  "terminal-host/Cargo.toml",
  "protocol/src",
  "protocol/Cargo.toml",
  "claude-plugin",
  "scripts/pack.ts",
  "scripts/native.ts",
  "scripts/install.sh",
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
  /** A tag without a published release (a run that failed after the tag was pushed): this run publishes only it. */
  pending?: string;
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

/** The newest of the tags `<prefix><x.y.z>`, older than `below` when given; other tags with the prefix are ignored. */
export function latestTag(tags: string[], prefix: string, below?: string): string | undefined {
  const versions = tags
    .filter((t) => t.startsWith(prefix) && /^\d+\.\d+\.\d+$/.test(t.slice(prefix.length)))
    .map((t) => t.slice(prefix.length))
    .filter((v) => below === undefined || compareVersions(v, below) < 0);
  versions.sort(compareVersions);
  const last = versions.at(-1);
  return last === undefined ? undefined : prefix + last;
}

export interface Pull {
  number: number;
  title: string;
  labels: string[];
}

/** What a release says: how the version went up, and the pull requests merged since the tag before it. */
export function releaseNotes(version: string, from: string | undefined, pulls: Pull[]): string {
  if (from === undefined) return `gasho-daemon ${version}（最初の公開）\n`;
  const features = pulls.filter((p) => p.labels.includes(FEATURE_LABEL)).map((p) => `#${p.number}`);
  const minor = parseVersion(version)[1] !== parseVersion(from)[1];
  const why = minor ? `機能の追加${features.length ? `。${FEATURE_LABEL}: ${features.join(", ")}` : ""}` : "修正";
  const list = pulls.length ? pulls.map((p) => `- #${p.number} ${p.title}`).join("\n") : "なし（main に直接入った変更）";
  return `gasho-daemon ${from} → ${version}（${why}）\n\n## マージした PR\n\n${list}\n`;
}

function makePlan(): Plan {
  const base = git("rev-parse", "HEAD");
  const tags = git("tag", "--list", "--merged", "HEAD").split("\n").filter(Boolean);
  const tag = latestTag(tags, TAG_PREFIX);
  const published = publishedVersions();
  if (!tag) {
    // Its first release: the version in its source, as it is (nothing to compare with).
    const version = daemonVersion();
    if (parseVersion(version)[0] !== MAJOR) fail(`${version} in ${DAEMON_RS} does not have the fixed x ${MAJOR}`);
    if (published.includes(version)) fail(`${TAG_PREFIX}${version} has a release already (made by hand?): write a newer version in ${DAEMON_RS}`);
    const newest = [...published].sort(compareVersions).at(-1);
    if (newest && compareVersions(version, newest) < 0) fail(`${version} is older than the release ${TAG_PREFIX}${newest}: write a newer version in ${DAEMON_RS}`);
    console.log(`gasho-daemon: no tag yet; first release ${version}`);
    return { base, ref: base, release: { from: "", version, tag: TAG_PREFIX + version, bump: "first", why: "最初の公開", pulls: [] } };
  }
  const from = tag.slice(TAG_PREFIX.length);
  // The programs carry the version: one run builds them from one commit. A tag left unpublished goes first, alone.
  if (!published.includes(from)) {
    console.log(`${tag}: tagged but its release is not published yet; publishing it, and what is new in the next run`);
    return { base, ref: tag, pending: tag };
  }
  const source = daemonVersion();
  if (source !== from) console.log(`::warning::gasho-daemon: the source says ${source}, the last tag ${tag}; the tag wins`);
  const changed = git("diff", "--name-only", tag, "HEAD", "--", ...SOURCES).split("\n").filter(Boolean);
  if (changed.length === 0) {
    console.log(`gasho-daemon: no change since ${tag}`);
    return { base, ref: base };
  }
  const pulls = pullRequests(`${tag}..HEAD`);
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
  };
}

/** The merged pull requests of the commits in `range` that touch the sources. A commit pushed to main directly has none. */
function pullRequests(range: string): Pull[] {
  const shas = git("log", "--format=%H", range, "--", ...SOURCES).split("\n").filter(Boolean);
  const pulls = new Map<number, Pull>();
  for (const sha of shas) {
    const args = ["api", `repos/{owner}/{repo}/commits/${sha}/pulls`, "--jq", "[.[] | select(.merged_at != null) | {number, title, labels: [.labels[].name]}]"];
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

interface Release {
  tagName: string;
  isDraft: boolean;
}

function releases(): Release[] {
  const out = run("gh", ["release", "list", "--limit", "1000", "--json", "tagName,isDraft"]);
  return (JSON.parse(out) as Release[]).filter((r) => r.tagName.startsWith(TAG_PREFIX));
}

/** The versions with a published release (not a draft). */
function publishedVersions(): string[] {
  return releases()
    .filter((r) => !r.isDraft)
    .map((r) => r.tagName.slice(TAG_PREFIX.length))
    .filter((v) => /^\d+\.\d+\.\d+$/.test(v));
}

function writeVersion(version: string): void {
  const file = path.join(ROOT, DAEMON_RS);
  const text = fs.readFileSync(file, "utf8");
  if (!DAEMON_VERSION_RE.test(text)) fail(`DAEMON_VERSION not found in ${DAEMON_RS}`);
  fs.writeFileSync(file, text.replace(DAEMON_VERSION_RE, `pub const DAEMON_VERSION: &str = "${version}";`));
}

function build(version: string): void {
  const manifest = pack();
  if (manifest.version !== version) fail(`built gasho-daemon ${manifest.version}, not ${version}`);
}

function commit(plan: Plan): string {
  const r = plan.release;
  if (!r) return "";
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
    return "";
  }
  console.log(`pushed ${git("rev-parse", "--short", "HEAD")} to main with ${r.tag}`);
  return r.tag;
}

/** What the release of `tag` says, from the tag before it (the newest older one in its history). */
function notesOf(tag: string): string {
  const version = tag.slice(TAG_PREFIX.length);
  const tags = git("tag", "--list", "--merged", tag).split("\n").filter(Boolean);
  const previous = latestTag(tags, TAG_PREFIX, version);
  return releaseNotes(version, previous?.slice(TAG_PREFIX.length), previous ? pullRequests(`${previous}..${tag}`) : []);
}

/**
 * Makes the release of `tag` with the files pack.ts built in dist/release, from the tag's commit (the checkout: a tag of an
 * earlier run is published by a run of its own), as a draft, and publishes it once all its files are there.
 */
function publish(tag: string): void {
  const version = tag.slice(TAG_PREFIX.length);
  const existing = releases().find((r) => r.tagName === tag);
  if (existing && !existing.isDraft) {
    console.log(`${tag} is already published`);
    return;
  }
  if (git("rev-parse", "HEAD") !== git("rev-parse", `${tag}^{commit}`)) fail(`the files were built from ${git("rev-parse", "--short", "HEAD")}, not from ${tag}`);
  const manifest = readManifest();
  if (manifest.version !== version) fail(`dist/release is of ${manifest.version}, not ${version}`);
  if (existing) {
    console.log(`${tag}: deleting the draft a failed run left`);
    run("gh", ["release", "delete", tag, "--yes"], "inherit");
  }
  const notes = path.join(fs.mkdtempSync(path.join(os.tmpdir(), "gasho-daemon-notes-")), "notes.md");
  fs.writeFileSync(notes, notesOf(tag));
  const prerelease = process.env.DAEMON_PRERELEASE === "true";
  const files = releaseFiles(manifest).map((f) => path.join(OUT, f));
  run("gh", ["release", "create", tag, "--draft", "--verify-tag", "--title", `gasho-daemon ${version}`, "--notes-file", notes, ...(prerelease ? ["--prerelease"] : []), ...files], "inherit");
  run("gh", ["release", "edit", tag, "--draft=false"], "inherit");
  console.log(`published ${tag}${prerelease ? " (pre-release)" : ""}: ${releaseFiles(manifest).join(", ")}`);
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
      todo: String(plan.release !== undefined || plan.pending !== undefined),
      pending: plan.pending ?? "",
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
    const plan = planFromEnv();
    const version = plan.release?.version ?? plan.pending?.slice(TAG_PREFIX.length);
    if (version) build(version);
  } else if (step === "commit") {
    output({ tag: commit(planFromEnv()) });
  } else if (step === "publish") {
    const tag = process.env.TAG;
    if (!tag) fail("TAG is not set: give it the tag to publish");
    publish(tag);
  } else if (step === "notes" && process.argv[3]) {
    process.stdout.write(notesOf(process.argv[3]));
  } else {
    console.error("usage: node scripts/release.ts plan | apply | pack | commit | publish | notes <tag>");
    process.exit(2);
  }
}
