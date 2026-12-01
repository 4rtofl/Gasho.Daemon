// Builds the npm package of gasho-daemon (@4rtofl/gasho-daemon on GitHub Packages) in dist/package: no JavaScript, only
// gasho-daemon and gasho-terminal-host built for each machine in native/<platform>-<arch>/ (native.ts), the few lines
// of sh that npx runs (bin/gasho-daemon, which runs the one for this machine), the plugin gasho-daemon gives the
// sessions it starts (claude-plugin/, which it finds above its folder), a package.json and a README. The version is
// DAEMON_VERSION, the one gasho-daemon tells the Gasho server and says to `version`, which an update checks. Publish
// with `npm publish dist/package`. With GASHO_NATIVE_REQUIRED=1 (the release), the programs missing for one of
// RELEASE_TARGETS fail the build.
import fs from "node:fs";
import path from "node:path";
import { BINARIES, NATIVE_DIR, RELEASE_TARGETS, ROOT, SOURCE_FILE, sourceHash } from "./native.ts";

export const PACKAGE_NAME = "@4rtofl/gasho-daemon";
export const DAEMON_RS = "daemon/src/daemon.rs";
export const DAEMON_VERSION_RE = /^pub const DAEMON_VERSION: &str = "([^"]*)";$/m;
export const OUT = path.join(ROOT, "dist/package");

export function daemonVersion(): string {
  const version = DAEMON_VERSION_RE.exec(fs.readFileSync(path.join(ROOT, DAEMON_RS), "utf8"))?.[1];
  if (!version) throw new Error(`DAEMON_VERSION not found in ${DAEMON_RS}`);
  return version;
}

function pack(): void {
  const version = daemonVersion();
  fs.rmSync(OUT, { recursive: true, force: true });
  fs.mkdirSync(path.join(OUT, "bin"), { recursive: true });
  fs.copyFileSync(path.join(ROOT, "package/bin/gasho-daemon"), path.join(OUT, "bin/gasho-daemon"));
  fs.chmodSync(path.join(OUT, "bin/gasho-daemon"), 0o755);
  fs.cpSync(path.join(ROOT, "claude-plugin"), path.join(OUT, "claude-plugin"), { recursive: true });
  fs.copyFileSync(path.join(ROOT, "package/README.md"), path.join(OUT, "README.md"));

  // Only the programs built from this source, both of them for each machine.
  const source = sourceHash();
  const platforms = fs.existsSync(NATIVE_DIR) ? fs.readdirSync(NATIVE_DIR).filter((p) => BINARIES.some((b) => fs.existsSync(path.join(NATIVE_DIR, p, b)))).sort() : [];
  for (const platform of platforms) {
    const missing = BINARIES.filter((b) => !fs.existsSync(path.join(NATIVE_DIR, platform, b)));
    if (missing.length > 0) throw new Error(`native/${platform} has no ${missing.join(", ")}: build it again (scripts/native.ts)`);
    const stamp = path.join(NATIVE_DIR, platform, SOURCE_FILE);
    const built = fs.existsSync(stamp) ? fs.readFileSync(stamp, "utf8").trim() : undefined;
    if (built !== source) throw new Error(`native/${platform} was built from another source: build it again (scripts/native.ts)`);
    fs.mkdirSync(path.join(OUT, "native", platform), { recursive: true });
    for (const name of BINARIES) {
      fs.copyFileSync(path.join(NATIVE_DIR, platform, name), path.join(OUT, "native", platform, name));
      // An artifact of GitHub Actions does not keep the mode.
      fs.chmodSync(path.join(OUT, "native", platform, name), 0o755);
    }
  }
  if (platforms.length === 0) throw new Error("no gasho-daemon built in native/: build it first (scripts/native.ts)");
  const missing = Object.keys(RELEASE_TARGETS).filter((p) => !platforms.includes(p));
  if (process.env.GASHO_NATIVE_REQUIRED === "1" && missing.length > 0) throw new Error(`no gasho-daemon built for ${missing.join(", ")} in native/`);

  const pkg = {
    name: PACKAGE_NAME,
    version,
    description: "gasho-daemon: Gasho の working server で動き、Claude Code のセッションを Gasho サーバーにつなぐ",
    bin: { "gasho-daemon": "bin/gasho-daemon" },
    files: ["bin", "claude-plugin", "native"],
    engines: { node: ">=24" },
    repository: { type: "git", url: "git+https://github.com/4rtofl/Gasho.Daemon.git" },
    homepage: "https://github.com/4rtofl/Gasho/blob/main/docs/daemon-setup.md",
    publishConfig: { registry: "https://npm.pkg.github.com" },
  };
  fs.writeFileSync(path.join(OUT, "package.json"), `${JSON.stringify(pkg, null, 2)}\n`);
  console.log(`built ${PACKAGE_NAME}@${version} in ${path.relative(process.cwd(), OUT) || "."} (machines: ${platforms.join(", ")})`);
}

if (import.meta.main) pack();
