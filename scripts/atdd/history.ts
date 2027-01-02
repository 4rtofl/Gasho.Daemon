// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What a pull request changed, from git: its commits, its files by what they are, and where a Rust file is among the
// modules of its crate.
import { execFileSync } from "node:child_process";
import path from "node:path";
import { type Declared, implementation, parse, testsOf } from "./rust.ts";

export function git(...args: string[]): string {
  return execFileSync("git", ["-c", "core.quotePath=false", ...args], { encoding: "utf8", maxBuffer: 1024 * 1024 * 1024, stdio: ["ignore", "pipe", "pipe"] });
}

const shown = new Map<string, string | undefined>();

/** A file as it is at a commit, or undefined when it is not there. */
export function show(commit: string, file: string): string | undefined {
  const key = `${commit}:${file}`;
  if (!shown.has(key)) {
    let text: string | undefined;
    try {
      text = git("show", key);
    } catch {
      text = undefined;
    }
    shown.set(key, text);
  }
  return shown.get(key);
}

/** The files that differ between two commits; a file that is moved counts under both its names. */
export const changed = (from: string, to: string): string[] => git("diff-tree", "-r", "-z", "--name-only", "--no-renames", from, to).split("\0").filter(Boolean);

/** A commit of the pull request's branch and its parent there. A merge (of main) is not the pull request's work. */
export interface Commit {
  sha: string;
  parent: string;
  merge: boolean;
}

export interface Pull {
  /** Where the branch and main parted, or met last. */
  base: string;
  head: string;
  commits: Commit[];
  files: string[];
}

/** The pull request, or why its history cannot be told. */
export function pull(): Pull | { missing: string } {
  const { BASE_SHA = "", HEAD_SHA = "" } = process.env;
  for (const sha of [BASE_SHA, HEAD_SHA]) if (!/^[0-9a-f]{40,64}$/.test(sha)) return { missing: "PR の両端のコミットが分からない" };
  if (git("rev-parse", "--is-shallow-repository").trim() !== "false") return { missing: "clone が浅く、途中のコミットが無い" };
  let base: string;
  try {
    base = git("merge-base", BASE_SHA, HEAD_SHA).trim();
  } catch {
    return { missing: "main と分かれたコミットが見つからない" };
  }
  const commits = git("rev-list", "--reverse", "--first-parent", "--parents", `${base}..${HEAD_SHA}`)
    .split("\n")
    .filter(Boolean)
    .map((l) => l.split(" "))
    .map(([sha, parent, ...more]) => ({ sha, parent, merge: more.length > 0 }));
  if (commits.length === 0 || commits.some((c) => !c.parent)) return { missing: "PR のコミットをたどれない" };
  return { base, head: HEAD_SHA, commits, files: changed(base, HEAD_SHA) };
}

/** What a file is: a document; Rust of the workspace; for the tests of a crate alone; something else that the programs
 * are made of; or none of the workspace's (the scripts, the workflows), whose tests are not run here. */
export type Kind = "document" | "rust" | "test" | "product" | "other";

const listed = (commit: string, key: string): string[] => {
  const list = new RegExp(`^${key}\\s*=\\s*\\[([^\\]]*)\\]`, "m").exec(show(commit, "Cargo.toml") ?? "")?.[1] ?? "";
  return [...list.replace(/#.*$/gm, "").matchAll(/"([^"]+)"/g)].map((m) => m[1]);
};

/** The crate of the workspace (its folder) a file is in. */
export function crateOf(commit: string, file: string): string | undefined {
  const under = (folder: string) => file.startsWith(`${folder}/`);
  if (listed(commit, "exclude").some(under)) return undefined;
  return listed(commit, "members").find(under);
}

export function kindOf(commit: string, file: string): Kind {
  const crate = crateOf(commit, file);
  if (crate === undefined) {
    if (/^(?:Cargo\.(?:toml|lock)|rust-toolchain\.toml)$/.test(file) || file.startsWith("claude-plugin/")) return "product";
    return file.endsWith(".md") || /^(?:docs|LICENSES)\//.test(file) || /^(?:LICENSE|REUSE\.toml)$/.test(file) ? "document" : "other";
  }
  if (/\/(?:tests|testdata|fixtures|benches)\//.test(file.slice(crate.length))) return "test";
  return file.endsWith(".md") ? "document" : file.endsWith(".rs") ? "rust" : "product";
}

/** Where a Rust file is in its crate. */
export interface Place {
  /** Its modules, from the root of the program, the library or the test. */
  modules: string[];
  /** All of it is for the tests. */
  test: boolean;
  /** The tests' build on Linux does not have it. */
  off: boolean;
}

/** Follows `mod name;` from the file up to a root. */
export function placeOf(commit: string, file: string): Place {
  const crate = crateOf(commit, file) ?? "";
  const own = file.slice(crate.length + 1);
  const test = /(?:^|\/)(?:tests|testdata|fixtures|benches)\//.test(own);
  if (/^(?:build\.rs|src\/(?:main|lib)\.rs|src\/bin\/[^/]+\.rs|src\/bin\/[^/]+\/main\.rs|tests\/[^/]+\.rs|tests\/[^/]+\/main\.rs)$/.test(own)) return { modules: [], test, off: false };
  const dir = path.posix.dirname(file);
  const base = path.posix.basename(file, ".rs");
  const [name, folder] = base === "mod" ? [path.posix.basename(dir), path.posix.dirname(dir)] : [base, dir];
  for (const parent of [`${folder}/mod.rs`, `${folder}/main.rs`, `${folder}/lib.rs`, `${folder}.rs`]) {
    const source = parent === file ? undefined : show(commit, parent);
    if (source === undefined) continue;
    const is = (d: Declared) => (d.path === undefined ? d.name === name : path.posix.join(path.posix.dirname(parent), d.path) === file);
    const d = parse(source).declared.find(is);
    if (!d) continue;
    const above = placeOf(commit, parent);
    return { modules: [...above.modules, ...d.within, d.name], test: test || above.test || d.test, off: above.off || d.off };
  }
  // Not declared where it is looked for: as its path says.
  const modules = own.replace(/^(?:src|tests)\//, "").replace(/(?:\/mod)?\.rs$/, "").split("/");
  return { modules, test, off: false };
}

/** A test at a commit. */
export interface Found {
  text: string;
  off: boolean;
  /** What else of its file is for the tests. */
  support: string;
}

const tested = new Map<string, Map<string, Found>>();

/** The tests of a file at a commit, by their whole names. */
export function testsAt(commit: string, file: string): Map<string, Found> {
  const key = `${commit}:${file}`;
  const known = tested.get(key);
  if (known) return known;
  const out = new Map<string, Found>();
  const source = show(commit, file);
  if (source !== undefined) {
    const place = placeOf(commit, file);
    const { tests, support } = testsOf(source, place.test);
    for (const t of tests) out.set([...place.modules, t.name].join("::"), { text: t.text, off: t.off || place.off, support });
  }
  tested.set(key, out);
  return out;
}

/** A file's implementation at a commit: empty when it is not there, or is all tests. */
export function implementationAt(commit: string, file: string): string {
  const source = show(commit, file);
  return source === undefined || placeOf(commit, file).test ? "" : implementation(source);
}

/** Of the files, those whose change between two commits changes what the programs are made of. */
export function implemented(from: string, to: string, files = changed(from, to)): string[] {
  return files.filter((f) => {
    const kind = kindOf(to, f);
    return kind === "product" || (kind === "rust" && implementationAt(from, f) !== implementationAt(to, f));
  });
}

/** The lines of each Rust file at `to` that are not as they were at `from`. */
export function changedLines(from: string, to: string): Map<string, Set<number>> {
  const out = new Map<string, Set<number>>();
  const lines = git("diff", "-U0", "-M", "--no-color", "--no-ext-diff", "--src-prefix=a/", "--dst-prefix=b/", from, to, "--", "*.rs").split("\n");
  let file: string | undefined;
  for (let i = 0; i < lines.length; i++) {
    if (lines[i].startsWith("+++ ")) file = lines[i].startsWith("+++ b/") ? lines[i].slice(6).replace(/\t$/, "") : undefined;
    const hunk = /^@@ -\d+(?:,(\d+))? \+(\d+)(?:,(\d+))? @@/.exec(lines[i]);
    if (!hunk) continue;
    const [start, count] = [Number(hunk[2]), Number(hunk[3] ?? 1)];
    if (file !== undefined) {
      const set = out.get(file) ?? new Set<number>();
      for (let n = 0; n < count; n++) set.add(start + n);
      out.set(file, set);
    }
    // The lines themselves may look like a header.
    i += Number(hunk[1] ?? 1) + count;
    while (lines[i + 1]?.startsWith("\\")) i++;
  }
  return out;
}
