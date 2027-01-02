// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Measures building the implementations of a table of commands (build.json), the dependencies fetched before: the first
// build of the release and of the development profile, the build after a one-line change (in a leaf, a central and a
// type-defining file) and checking only, each with its time, CPU time and largest memory (memory.peak of the command's
// cgroup). Each starts with empty caches, cargo's, Zig's and Blood's all under $CACHE. The changes are made one on top
// of the other (each is one line from the state before it) and put back at the end of the profile. The release profile
// measures the central change only. The Rust crates that Zig and Blood use as glue (with wasm-shim) are built apart:
// their release build is measured once a run, their development build once; the other builds that need the same get a
// copy. For the Rust version, its own crates with the dependencies already built are measured in the first run. All run
// with the same jobs and CPUs.
//
//   node bench/build.ts --src rust=<worktree> --src zig=<worktree> --src blood=<worktree> [--only <entry>,…]
//                       [--runs 3] [--profiles release,dev,check] [--edits leaf,central,types]
//                       [--release-edits central] --out <file>
//
// With an existing --out, the entries' runs that ended are not measured again. A file that is changed is put back also
// when a build fails or the measurement is stopped.
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { parseArgs } from "node:util";
import { buildEnv, CACHE_ROOT, cleanEnv, CPUS, git, JOBS, MEMORY_MAX, type Measured, readJson, run, stopAllScopes, writeJson } from "./lib/sh.ts";

export interface Edit {
  file: string;
  find: string;
  replace: string;
  /** Text that the daemon built with the change must hold: a build that gave back an old one is a failure. */
  inBinary?: string;
}

export interface Entry {
  src: "rust" | "zig" | "blood";
  cwd?: string;
  fetch?: string;
  /** Remove these of the source before each build from empty (outputs the build puts beside the sources). */
  clean?: string[];
  /** Where the built gasho-daemon is ($CACHE and $SRC, the source's folder). */
  daemon?: { release: string; dev: string };
  glueRelease?: string;
  glueDev?: string;
  libRelease?: string;
  libDev?: string;
  release?: string;
  dev?: string;
  check?: string;
  ownClean?: string;
  /** Only the first build is measured (an implementation that differs from another in the release build alone). */
  firstOnly?: boolean;
  /** The entry whose dev and check are the same commands. */
  sameDevAndCheck?: string;
}

export interface Table {
  edits: Record<string, Record<string, Edit>>;
  entries: Record<string, Entry>;
}

/** `copiedFrom`: the values are those of another build, whose output this one was given. */
export type Step = Partial<Measured> & { error?: string; copiedFrom?: string };

export interface BuildResult {
  jobs: number;
  cpus: string;
  memoryMax: string;
  sources: Record<string, { dir: string; commit: string }>;
  runs: Record<string, Record<string, { done: boolean; steps: Record<string, Step> }>>;
}

const { values } = parseArgs({
  options: {
    table: { type: "string", default: path.join(import.meta.dirname, "build.json") },
    src: { type: "string", multiple: true, default: [] },
    only: { type: "string" },
    runs: { type: "string", default: "3" },
    profiles: { type: "string", default: "release,dev,check" },
    edits: { type: "string", default: "leaf,central,types" },
    "release-edits": { type: "string", default: "central" },
    out: { type: "string" },
  },
});
const table = JSON.parse(fs.readFileSync(values.table, "utf8")) as Table;
const sources: Record<string, string> = Object.fromEntries(values.src.map((s) => [s.slice(0, s.indexOf("=")), path.resolve(s.slice(s.indexOf("=") + 1))]));
const names = values.only ? values.only.split(",") : Object.keys(table.entries);
const profiles = values.profiles.split(",");
const places = values.edits.split(",");
const releasePlaces = values["release-edits"].split(",");
const runs = Number(values.runs);
if (!values.out || names.some((n) => !table.entries[n]) || !(runs >= 1)) {
  console.error(`usage: node bench/build.ts --src rust=<dir> … --out <file>\nentries: ${Object.keys(table.entries).join(" ")}`);
  process.exit(2);
}
const out = path.resolve(values.out);
const logs = `${out.replace(/\.json$/, "")}.logs`;
fs.mkdirSync(logs, { recursive: true });

const result: BuildResult = readJson<BuildResult>(out) ?? { jobs: JOBS, cpus: CPUS, memoryMax: MEMORY_MAX, sources: {}, runs: {} };
for (const [k, dir] of Object.entries(sources)) result.sources[k] = { dir, commit: git(dir, "rev-parse", "HEAD") };

/** The files changed now, to put back when stopped. */
const changed = new Map<string, string>();
const restore = () => {
  for (const [file, text] of changed) fs.writeFileSync(file, text);
  changed.clear();
};
for (const signal of ["SIGINT", "SIGTERM", "SIGHUP"] as const) {
  process.on(signal, () => {
    restore();
    stopAllScopes();
    process.exit(130);
  });
}
// A previous measurement that was killed could have left its change.
for (const [lang, edits] of Object.entries(table.edits)) {
  const dir = sources[lang];
  if (!dir) continue;
  for (const e of Object.values(edits)) git(dir, "checkout", "-q", "--", e.file);
}

const home = fs.mkdtempSync("/tmp/gbb-");
process.on("exit", () => {
  restore();
  fs.rmSync(home, { recursive: true, force: true });
});

/** Where the built glues are kept, to be given to the other builds that need the same. */
const glues = `${out.replace(/\.json$/, "")}.glue`;

async function one(name: string, i: number): Promise<void> {
  const e = table.entries[name]!;
  const dir = sources[e.src];
  const record = ((result.runs[name] ??= {})[i] ??= { done: false, steps: {} });
  if (record.done) return;
  record.steps = {};
  const save = (key: string, step: Step) => {
    record.steps[key] = step;
    writeJson(out, result);
    const said = step.error ? `error: ${step.error.split("\n")[0]}` : `${step.seconds!.toFixed(1)} s, CPU ${step.cpuSeconds!.toFixed(1)} s, ${step.peakMb!.toFixed(0)} MB, load ${step.loadavg!.toFixed(2)}`;
    console.log(`${name} ${key} ${i}/${runs}: ${said}`);
  };
  if (!dir) {
    save("release.first", { error: `no source for ${e.src} (--src ${e.src}=<dir>)` });
    record.done = true;
    return;
  }
  const cwd = path.join(dir, e.cwd ?? ".");
  const log = path.join(logs, `${name}-${i}.log`);
  const edits = table.edits[e.src]!;

  for (const profile of profiles) {
    const command = e[profile as "release" | "dev" | "check"];
    if (!command) continue;
    const cache = path.join(CACHE_ROOT, `build-${name}-${profile}`);
    fs.rmSync(cache, { recursive: true, force: true });
    for (const c of e.clean ?? []) fs.rmSync(path.join(dir, c), { recursive: true, force: true });
    const env = cleanEnv(path.join(home, `${name}-${profile}`), {
      ...buildEnv(),
      CACHE: cache,
      CARGO_TARGET_DIR: path.join(cache, "cargo"),
      ZIG_GLOBAL_CACHE_DIR: path.join(cache, "zig-global"),
      XDG_CACHE_HOME: path.join(cache, "xdg"),
    });
    fs.mkdirSync(cache, { recursive: true });
    const sh = async (text: string): Promise<Step> => {
      fs.appendFileSync(log, `\n$ ${text}\n`);
      const r = await run(["/bin/sh", "-c", text], { cwd, env, log, cpus: CPUS, timeoutSecs: 3 * 3600 });
      if (r.status !== 0) return { error: `ended with ${r.status}${r.timedOut ? " (time limit)" : ""}: ${r.tail.slice(-600)}` };
      return { seconds: r.seconds, cpuSeconds: r.cpuSeconds, peakMb: r.peakMb, loadavg: r.loadavg };
    };
    try {
      if (e.fetch) {
        const f = await sh(e.fetch);
        if (f.error) {
          save(`${profile}.first`, { error: `fetch ${f.error}` });
          continue;
        }
      }
      let lib: string | undefined;
      let libTime = 0;
      const glue = profile === "release" ? e.glueRelease : profile === "dev" ? e.glueDev : undefined;
      if (glue) {
        // The same glue: of the same source, by the same command. The release one anew every run, the development one once.
        const key = createHash("sha256").update(`${result.sources[e.src]!.commit}\0${e.cwd}\0${glue}`).digest("hex").slice(0, 12);
        const kept = path.join(glues, `${e.src}-${profile}${profile === "release" ? `-${i}` : ""}-${key}`);
        const target = path.join(cache, "cargo");
        let g = readJson<Step>(path.join(kept, "step.json"));
        if (g) {
          // cargo goes by the times of the files, so they are kept.
          execFileSync("cp", ["-a", path.join(kept, "cargo"), target]);
        } else {
          g = await sh(glue);
          if (!g.error) {
            fs.rmSync(kept, { recursive: true, force: true });
            fs.mkdirSync(kept, { recursive: true });
            execFileSync("cp", ["-a", target, path.join(kept, "cargo")]);
            writeJson(path.join(kept, "step.json"), { ...g, copiedFrom: `${name} run ${i}` });
          }
        }
        save(`${profile}.glue`, g);
        if (g.error) {
          save(`${profile}.first`, { error: "the glue did not build" });
          continue;
        }
        lib = path.join(cache, (profile === "release" ? e.libRelease : e.libDev)!);
        libTime = fs.statSync(lib).mtimeMs;
      }
      const first = await sh(command);
      // The build must not have built the glue again, or its time would be counted twice.
      if (!first.error && lib && fs.statSync(lib).mtimeMs !== libTime) first.error = "the glue was built again by the build";
      save(`${profile}.first`, first);
      if (first.error) continue;
      if (e.ownClean && profile === "release" && i === 1) {
        const clean = await sh(`${e.ownClean}${profile === "release" ? " --release" : ""}`);
        save(`${profile}.own`, clean.error ? { error: `cargo clean ${clean.error}` } : await sh(command));
      }
      for (const place of e.firstOnly ? [] : profile === "release" ? places.filter((p) => releasePlaces.includes(p)) : places) {
        const edit = edits[place]!;
        const file = path.join(dir, edit.file);
        const text = fs.readFileSync(file, "utf8");
        if (text.split(edit.find).length !== 2) {
          save(`${profile}.${place}`, { error: `${edit.file} does not have the text to change exactly once` });
          continue;
        }
        if (!changed.has(file)) changed.set(file, text);
        fs.writeFileSync(file, text.replace(edit.find, () => edit.replace));
        const step = await sh(command);
        const binary = edit.inBinary && profile !== "check" ? e.daemon?.[profile as "release" | "dev"].replace("$CACHE", cache).replace("$SRC", dir) : undefined;
        if (!step.error && binary && !(fs.existsSync(binary) && fs.readFileSync(binary).includes(edit.inBinary!))) step.error = `the built gasho-daemon does not have the change (${binary})`;
        save(`${profile}.${place}`, step);
        // A change that does not build is taken back, so that the next one is measured on one that did.
        if (step.error) fs.writeFileSync(file, text);
      }
    } finally {
      restore();
      fs.rmSync(cache, { recursive: true, force: true });
      for (const c of e.clean ?? []) fs.rmSync(path.join(dir, c), { recursive: true, force: true });
    }
  }
  record.done = true;
  writeJson(out, result);
}

for (let i = 1; i <= runs; i++) {
  for (const name of names) await one(name, i);
  // This run's release glues have been used.
  for (const d of fs.existsSync(glues) ? fs.readdirSync(glues) : []) if (d.includes(`-release-${i}-`)) fs.rmSync(path.join(glues, d), { recursive: true, force: true });
}
fs.rmSync(glues, { recursive: true, force: true });
const failed = Object.values(result.runs).some((r) => Object.values(r).some((x) => Object.values(x.steps).some((s) => s.error)));
console.log(out);
process.exit(failed ? 1 : 0);
