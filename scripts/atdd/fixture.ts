// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Pull requests to run Red–Green and the mutation tests on, for the tests of this folder: a small cargo workspace of one
// crate without dependencies, in a git repository made in a temporary folder, and the scripts run as atdd.yml runs them,
// with the real cargo.
import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import type { TestContext } from "node:test";

/** Files to write: their text, or null for one to delete. */
export type Files = Record<string, string | null>;

const WORKSPACE: Files = {
  ".gitignore": "/target\n",
  "Cargo.toml": '[workspace]\nmembers = ["limit"]\nresolver = "3"\n',
  "Cargo.lock": 'version = 4\n\n[[package]]\nname = "limit"\nversion = "0.1.0"\n',
  "limit/Cargo.toml": '[package]\nname = "limit"\nversion = "0.1.0"\nedition = "2024"\n',
  "README.md": "readme\n",
  "scripts/tool.ts": "export {};\n",
};

export interface Repo {
  dir: string;
  git: (...args: string[]) => string;
  /** Writes the files and commits them, on the branch that is checked out: the commit. */
  commit: (message: string, files: Files) => string;
}

export function repo(t: TestContext, main: Files): Repo {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "atdd-"));
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const dir = path.join(root, "repo");
  fs.mkdirSync(dir);
  const git = (...args: string[]) =>
    execFileSync("git", ["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false", ...args], {
      cwd: dir,
      encoding: "utf8",
      env: { ...process.env, GIT_CONFIG_GLOBAL: os.devNull, GIT_CONFIG_NOSYSTEM: "1" },
      stdio: ["ignore", "pipe", "pipe"],
    }).trim();
  const commit = (message: string, files: Files) => {
    for (const [file, text] of Object.entries(files)) {
      const full = path.join(dir, file);
      fs.mkdirSync(path.dirname(full), { recursive: true });
      if (text === null) fs.rmSync(full);
      else fs.writeFileSync(full, text);
    }
    git("add", "-A");
    git("commit", "-q", "--allow-empty", "-m", message);
    return git("rev-parse", "HEAD");
  };
  git("init", "-q", "-b", "main");
  commit("main", { ...WORKSPACE, ...main });
  git("checkout", "-q", "-b", "pr");
  return { dir, git, commit };
}

export interface Ran {
  summary: string;
  log: string;
  /** Whether the step plan said that there is something to run. */
  ran: boolean;
}

/** Runs the two steps of a job of atdd.yml on the pull request from `main` to what is checked out, as the workflow does:
 * plan, and run when plan says so. Both must end well: what they find is a report, not a failure. */
export function atdd(r: Repo, script: "red-green" | "mutation", { body = "", env = {} }: { body?: string; env?: Record<string, string> } = {}): Ran {
  const out = fs.mkdtempSync(path.join(path.dirname(r.dir), "run-"));
  const file = (name: string, text = "") => {
    fs.writeFileSync(path.join(out, name), text);
    return path.join(out, name);
  };
  const output = file("output");
  const summary = file("summary");
  const given = {
    ...process.env,
    BASE_SHA: r.git("rev-parse", "main"),
    HEAD_SHA: r.git("rev-parse", "HEAD"),
    GITHUB_EVENT_PATH: file("event.json", JSON.stringify({ pull_request: { body } })),
    GITHUB_OUTPUT: output,
    GITHUB_STEP_SUMMARY: summary,
    GITHUB_ENV: file("env"),
    GITHUB_PATH: file("path"),
    GITHUB_STATE: file("state"),
    ...env,
  };
  let log = "";
  const step = (name: string) => {
    const ran = spawnSync(process.execPath, [path.join(import.meta.dirname, `${script}.ts`), name], { cwd: r.dir, encoding: "utf8", env: given, maxBuffer: 64 * 1024 * 1024 });
    log += `${ran.stdout}${ran.stderr}`;
    assert.equal(ran.status, 0, log);
  };
  step("plan");
  const said = fs.readFileSync(output, "utf8");
  assert.ok(said === "" || said === "run=true\n", said);
  if (said !== "") step("run");
  const text = fs.readFileSync(summary, "utf8");
  assert.notEqual(text, "", `no summary\n${log}`);
  assert.match(text, /所要時間：\d+ 秒/, "how long it took");
  return { summary: text, log, ran: said !== "" };
}

/** The line of the summary's judgement. */
export const verdict = (summary: string): string => /^\*\*判定：(.*)\*\*$/m.exec(summary)?.[1] ?? `no judgement in:\n${summary}`;

/** The cells of the summary's table whose row has `text`, as text. */
export function row(summary: string, text: string): string[] {
  const lines = summary.split("\n").filter((l) => l.startsWith("|") && plain(l).includes(text));
  assert.equal(lines.length, 1, `one row with ${text} in:\n${summary}`);
  return lines[0].split("|").slice(1, -1).map((c) => plain(c).trim());
}

/** What a reader sees of the summary's HTML. */
export const plain = (html: string): string =>
  html
    .replace(/<\/?(?:code|pre|br|details|summary)>/g, "")
    .replaceAll("&lt;", "<")
    .replaceAll("&gt;", ">")
    .replaceAll("&#124;", "|")
    .replaceAll("&#96;", "`")
    .replaceAll("&quot;", '"')
    .replaceAll("&amp;", "&");
