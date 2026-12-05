// The files of an update, a trial and going back (current, update.json, trial.json, rollback.json, last-error.json;
// Gasho.Daemon#31's "同じにするもの" 6), as the TypeScript gasho-daemon writes and reads them, step by step, for the Rust
// gasho-daemon's unit test (daemon/src/self_update/tests.rs, `the_files_of_an_update_are_the_typescript_ones_step_by_step`)
// to compare with. Each gasho-daemon does these only as the service (its first steps, before anything else, at every
// start), which the parity tests cannot be on this machine or in CI; so the TypeScript gasho-daemon's own functions are
// run here (its package in tests/parity/.cache/, self-update.js), on a layout in a temporary folder holding both: the
// TypeScript 0.41.0 as npm put it, and a Rust release as install.sh puts it.
//
// Each step names the gasho-daemon that takes it on a working server (`by`), and what the layout holds after it. The
// Rust unit test takes each step `by` "rust" from the state the TypeScript gasho-daemon left before it, and must leave
// the same state; the steps `by` "ts" it takes as recorded: the TypeScript gasho-daemon reads what the Rust one wrote,
// since it is the same.
//
// The Rust release is put as its installer is to put it (RELEASE_LINKS), which the steps from the Rust one back to the
// TypeScript one depend on.
//
//   node tests/compat/update/record.ts     writes tests/compat/fixtures/update/steps.json
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { prepareDaemon, TS_DAEMON_DIR, VERSION } from "../../parity/ts-daemon/prepare.ts";

const RUST = "1.0.9";
const OUT = path.resolve(import.meta.dirname, "..", "fixtures", "update", "steps.json");
/** The times the steps are taken at (milliseconds since 1970), as both gasho-daemons take them. */
const NOW = 1_796_400_000_000;

prepareDaemon();
const lib = path.join(TS_DAEMON_DIR, "node_modules", "@4rtofl", "gasho-daemon", "lib");
const su = (await import(path.join(lib, "self-update.js"))) as Record<string, (...a: unknown[]) => unknown> & {
  Updater: new (o: Record<string, unknown>) => { load(): Promise<void>; info(): Record<string, unknown>; recordFailure(m: string): void };
};
const install = (await import(path.join(lib, "install.js"))) as { layoutOf(env: Record<string, string>): Layout };

interface Layout {
  root: string;
  versions: string;
  current: string;
  updateFile: string;
  trialFile: string;
  rollbackFile: string;
  lastErrorFile: string;
}

const FILES = ["update.json", "trial.json", "rollback.json", "last-error.json"] as const;
type State = { current: string | null; files: Record<string, string | null> };

/** What the layout holds: where `current` links, and each file as it is (null when there is none). */
function state(l: Layout): State {
  let current: string | null = null;
  try {
    current = fs.readlinkSync(l.current);
  } catch {
    // none
  }
  const files = Object.fromEntries(FILES.map((f) => [f, fs.existsSync(path.join(l.root, f)) ? fs.readFileSync(path.join(l.root, f), "utf8") : null]));
  return { current, files };
}

/**
 * The links a Rust release (versions/<version>) has for the TypeScript gasho-daemon, from the release's folder, with
 * `<machine>` for this machine as Node.js names it. The skills of the sessions a TypeScript one started call gasho-daemon
 * at bin/; and a TypeScript one sees a version installed only where its programIn looks (install.ts: BINARY_PATH,
 * native/<machine>/gasho-daemon, or lib/cli.js): without the link at native/, the TypeScript one gone back to from the
 * Rust one does not see the Rust one, and neither goes back to it nor shows it. Where the installer has to put these
 * (daemon/src/installer.rs, link_for_ts_skills), its test compares.
 */
const RELEASE_LINKS: Record<string, string> = {
  "node_modules/@4rtofl/gasho-daemon/bin/gasho-daemon": "../../../../gasho-daemon",
  "node_modules/@4rtofl/gasho-daemon/native/<machine>/gasho-daemon": "../../../../../gasho-daemon",
};
const MACHINE = `${process.platform}-${process.arch}`;

/** A layout with the TypeScript 0.41.0 (as npm put it) and a Rust release (RELEASE_LINKS), `current` at `at`. */
function layout(at: string): Layout {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "gasho-compat-update-"));
  const l = install.layoutOf({ GASHO_DAEMON_HOME: root });
  const ts = path.join(l.versions, VERSION, "node_modules", "@4rtofl", "gasho-daemon");
  fs.mkdirSync(path.join(ts, "lib"), { recursive: true });
  fs.writeFileSync(path.join(ts, "lib", "cli.js"), `console.log("${VERSION}");\n`);
  fs.writeFileSync(path.join(ts, "package.json"), JSON.stringify({ name: "@4rtofl/gasho-daemon", version: VERSION }));
  const rust = path.join(l.versions, RUST);
  fs.mkdirSync(rust, { recursive: true });
  for (const f of ["gasho-daemon", "gasho-terminal-host"]) fs.writeFileSync(path.join(rust, f), `#!/bin/sh\necho ${RUST}\n`, { mode: 0o755 });
  for (const [link, to] of Object.entries(RELEASE_LINKS)) {
    const at = path.join(rust, link.replace("<machine>", MACHINE));
    fs.mkdirSync(path.dirname(at), { recursive: true });
    fs.symlinkSync(to, at);
  }
  fs.symlinkSync(path.join("versions", at), l.current);
  return l;
}

/** The update's state as the version `version`, run as the service, tells it to the Gasho server. */
async function info(l: Layout, version: string): Promise<Record<string, unknown>> {
  const u = new su.Updater({
    install: { kind: "managed", version },
    layout: l,
    version,
    service: true,
    npm: "npm",
    node: process.execPath,
    env: {},
    waiting: () => 0,
    changed: () => undefined,
    exit: () => undefined,
    log: () => undefined,
    now: () => NOW + 10_000,
  });
  await u.load();
  const { previous, rolledBack, progress, installed } = u.info();
  return { previous, rolledBack, progress, installed };
}

type Step = { by: "ts" | "rust" | "current"; what: string; do: (l: Layout) => Promise<unknown> | unknown };

/** The steps from the TypeScript gasho-daemon to the Rust one, which does not start well and goes back. */
const forth = (from: string, to: string): Step[] => {
  const byFrom: Step["by"] = from === VERSION ? "ts" : "rust";
  const byTo: Step["by"] = to === VERSION ? "ts" : "rust";
  return [
    { by: byFrom, what: `${from} begins the trial of ${to} and switches current (beginTrial, recordUpdate)`, do: async (l) => {
      await su.beginTrial(l, from, to, NOW);
      await su.recordUpdate(l, from, to);
    } },
    { by: byTo, what: `${to} starts on trial: its start is counted (startOnTrial)`, do: (l) => su.startOnTrial(l, to, () => undefined, NOW + 1) },
    { by: byTo, what: `${to} on trial tells the version it came from, and that it is on trial`, do: (l) => info(l, to) },
    { by: byTo, what: `${to} is stopped (SIGTERM): its next start tries it again (stoppedOnTrial)`, do: (l) => su.stoppedOnTrial(l, to) },
    { by: byTo, what: `${to} starts on trial again (startOnTrial)`, do: (l) => su.startOnTrial(l, to, () => undefined, NOW + 2) },
    { by: byTo, what: `${to} on trial ends with an error, which it records (recordFailure)`, do: async (l) => {
      const u = new su.Updater({ install: { kind: "managed", version: to }, layout: l, version: to, service: true, npm: "npm", node: process.execPath, env: {}, waiting: () => 0, changed: () => undefined, exit: () => undefined, log: () => undefined, now: () => NOW + 3 });
      await u.load();
      u.recordFailure("Cannot read properties of undefined");
    } },
    { by: byTo, what: `${to} starts again, and goes back to ${from} (startOnTrial)`, do: (l) => su.startOnTrial(l, to, () => undefined, NOW + 4) },
    // The version current links to now: the one it went back to, and why; or the one that stayed, with nothing to go
    // back to.
    { by: "current", what: `the version current links to tells what became of the update`, do: (l) => info(l, path.basename(fs.readlinkSync(l.current))) },
  ];
};

const runs = [
  { what: `from the TypeScript ${VERSION} to the Rust ${RUST}`, start: VERSION, steps: forth(VERSION, RUST) },
  { what: `from the Rust ${RUST} back to the TypeScript ${VERSION} (Gasho's 前の版に戻す)`, start: RUST, steps: forth(RUST, VERSION) },
];

const out = [];
for (const run of runs) {
  const l = layout(run.start);
  const steps = [];
  try {
    for (const step of run.steps) {
      const result = await step.do(l);
      // Times written with Date.now() (update.json) are made the same every time.
      const s = state(l);
      if (s.files["update.json"]) s.files["update.json"] = s.files["update.json"].replace(/"at": \d+/, `"at": ${NOW}`);
      const by = step.by === "current" ? (path.basename(fs.readlinkSync(l.current)) === VERSION ? "ts" : "rust") : step.by;
      steps.push({ by, what: step.what, ...(result === undefined ? {} : { result: JSON.parse(JSON.stringify(result)) }), after: s });
    }
  } finally {
    fs.rmSync(l.root, { recursive: true, force: true });
  }
  out.push({ what: run.what, start: run.start, steps });
}
fs.mkdirSync(path.dirname(OUT), { recursive: true });
fs.writeFileSync(OUT, `${JSON.stringify({ ts: VERSION, rust: RUST, now: NOW, release: RELEASE_LINKS, runs: out }, null, 2)}\n`);
console.log(OUT);
