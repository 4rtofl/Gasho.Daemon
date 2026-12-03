// Fetches what the parity tests run against, into tests/parity/.cache/ (Gasho.Hub's tests/parity/ts-hub/prepare.ts
// does the same for gasho-hub):
//
// - the TypeScript gasho-daemon to compare with: the npm package @4rtofl/gasho-daemon at the version in ./VERSION, from
//   GitHub Packages (the user's .npmrc, or NODE_AUTH_TOKEN in CI), the same package the working servers run. It is put
//   in .cache/versions/<version>/ as an update of the TypeScript gasho-daemon puts it, and the Rust gasho-daemon under
//   test beside it (prepareRust), so that both run from a layout's `current` as on a working server (lib/daemon.ts)
// - the fake claude, gh and npm of 4rtofl/Gasho's end-to-end tests (e2e/harness/fakes.ts and bin/), at the commit in
//   ./COMMIT (the commit of that version), so that the copy does not grow old
//
//   node tests/parity/ts-daemon/prepare.ts          Gasho from GitHub (GASHO_REPO overrides it, such as a local clone's path)
//   node tests/parity/ts-daemon/prepare.ts harness  only the fakes: a check of the Rust gasho-daemon needs no TypeScript one
//
// It prints the two folders. Run again, it does nothing for a folder that is there.
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";

const HERE = import.meta.dirname;
const CACHE = path.resolve(HERE, "..", ".cache");
export const VERSION = fs.readFileSync(path.join(HERE, "VERSION"), "utf8").trim();
export const COMMIT = fs.readFileSync(path.join(HERE, "COMMIT"), "utf8").trim();
/** What the layouts of the scenarios link their `versions` to. */
export const VERSIONS_DIR = path.join(CACHE, "versions");
export const TS_DAEMON_DIR = path.join(VERSIONS_DIR, VERSION);
/** The TypeScript gasho-daemon's command line, in the fetched package. */
export const TS_DAEMON_CLI = path.join(TS_DAEMON_DIR, "node_modules", "@4rtofl", "gasho-daemon", "lib", "cli.js");
export const HARNESS_DIR = path.join(CACHE, `harness-${COMMIT}`);
/** The fakes, run as programs (they are TypeScript run by Node.js as it is). */
export const FAKE_BIN = path.join(HARNESS_DIR, "e2e", "harness", "bin");

/**
 * Makes `dir` with `make` (given the folder to fill) unless it is there. It is filled beside it and renamed into place,
 * so that test files running at once never see half of it.
 */
function ready(dir: string, make: (into: string) => void): string {
  if (fs.existsSync(dir)) return dir;
  fs.mkdirSync(path.dirname(dir), { recursive: true });
  const into = fs.mkdtempSync(`${dir}.making-`);
  try {
    make(into);
    fs.renameSync(into, dir);
  } catch (e) {
    fs.rmSync(into, { recursive: true, force: true });
    if (!fs.existsSync(dir)) throw e;
  }
  return dir;
}

export function prepareDaemon(): string {
  return ready(TS_DAEMON_DIR, (into) => {
    // What an update of the TypeScript gasho-daemon writes there (self-update.ts).
    fs.writeFileSync(path.join(into, "package.json"), `${JSON.stringify({ private: true, description: `gasho-daemon ${VERSION}`, dependencies: { "@4rtofl/gasho-daemon": `^${VERSION}` } }, null, 2)}\n`);
    // The scope's registry comes from the user's .npmrc; in CI, from NODE_AUTH_TOKEN through this one.
    if (process.env.NODE_AUTH_TOKEN) {
      fs.writeFileSync(path.join(into, ".npmrc"), "@4rtofl:registry=https://npm.pkg.github.com\n//npm.pkg.github.com/:_authToken=${NODE_AUTH_TOKEN}\n");
    }
    execFileSync("npm", ["install", "--no-audit", "--no-fund", "--save-exact", `@4rtofl/gasho-daemon@${VERSION}`], { cwd: into, stdio: ["ignore", "ignore", "inherit"] });
    fs.rmSync(path.join(into, ".npmrc"), { force: true });
    const pkg = path.join(into, "node_modules", "@4rtofl", "gasho-daemon", "package.json");
    const installed = JSON.parse(fs.readFileSync(pkg, "utf8")) as { version: string };
    if (installed.version !== VERSION) throw new Error(`npm installed gasho-daemon ${installed.version}, not ${VERSION}`);
  });
}

export function prepareHarness(repo = process.env.GASHO_REPO || "https://github.com/4rtofl/Gasho.git"): string {
  return ready(HARNESS_DIR, (into) => {
    const git = (...args: string[]) => execFileSync("git", args, { cwd: into, stdio: ["ignore", "ignore", "inherit"] });
    git("init", "-q");
    git("fetch", "-q", "--depth", "1", repo, COMMIT);
    git("checkout", "-q", "FETCH_HEAD", "--", "e2e/harness/fakes.ts", "e2e/harness/bin");
    fs.rmSync(path.join(into, ".git"), { recursive: true, force: true });
    // The fakes import each other as ES modules.
    fs.writeFileSync(path.join(into, "package.json"), `${JSON.stringify({ private: true, type: "module" })}\n`);
  });
}

/**
 * Puts the Rust gasho-daemon `bin` (built, or unpacked from a release) in .cache/versions/<its version>/ with what lies
 * beside it (gasho-terminal-host, claude-plugin/), copied as `gasho-daemon install` puts a release there, and gives its
 * version. A folder of that version holding another program (built again) is made again.
 */
export function prepareRust(bin: string): string {
  const version = execFileSync(bin, ["version"], { encoding: "utf8" }).trim();
  if (!/^\d+\.\d+\.\d+/.test(version)) throw new Error(`${bin} version printed ${JSON.stringify(version)}`);
  const dir = path.join(VERSIONS_DIR, version);
  const there = path.join(dir, "gasho-daemon");
  if (fs.existsSync(there) && !fs.readFileSync(there).equals(fs.readFileSync(bin))) fs.rmSync(dir, { recursive: true, force: true });
  ready(dir, (into) => {
    const from = path.dirname(path.resolve(bin));
    fs.copyFileSync(bin, path.join(into, "gasho-daemon"));
    fs.copyFileSync(path.join(from, "gasho-terminal-host"), path.join(into, "gasho-terminal-host"));
    // A build of the repository has claude-plugin/ at its root; a release, beside the program.
    const plugin = [path.join(from, "claude-plugin"), path.resolve(HERE, "..", "..", "..", "claude-plugin")].find((p) => fs.existsSync(p));
    if (plugin) fs.cpSync(plugin, path.join(into, "claude-plugin"), { recursive: true });
    for (const f of ["gasho-daemon", "gasho-terminal-host"]) fs.chmodSync(path.join(into, f), 0o755);
  });
  return version;
}

export function prepare(): void {
  prepareDaemon();
  prepareHarness();
}

if (import.meta.main) {
  if (process.argv[2] !== "harness") console.log(prepareDaemon());
  console.log(prepareHarness());
}
