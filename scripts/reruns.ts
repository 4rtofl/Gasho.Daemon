// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Keeps what failed in a run of CI and passed when it was run again (4rtofl/Gasho.Epic#2316): the jobs, the tests that
// failed in them and the links to their failures, in the summary of its own run and as reruns.json, which
// .github/workflows/reruns.yml puts into an artifact. That workflow runs it when CI ends, with a GITHUB_TOKEN that only
// reads; CONTRIBUTING.md says how to look at what it kept.
//
// The names of jobs, of branches and of tests, and the logs, are a pull request's to choose: they are written as text
// (markdown()), and not into this program's own log, where GitHub would read commands in them.
//
//   RUN_ID=<a run of CI> [RUN_ATTEMPT=<n>] node scripts/reruns.ts [<reruns.json>]
//
// RUN_ATTEMPT: only what passed in this attempt (the one that just ended), so that each is kept once. Without it, in
// any attempt of the run.
//
// Environment: GITHUB_REPOSITORY, GH_TOKEN, GITHUB_STEP_SUMMARY, GITHUB_OUTPUT (`kept=true` when there is something).
import { appendFileSync, writeFileSync } from "node:fs";
import { type Failed, failedTests } from "./test-log.ts";

/** A job of an attempt, and a run, as far as GitHub's API is read here. */
export interface Job {
  id: number;
  name: string;
  conclusion: string | null;
  started_at: string;
  html_url: string;
  steps?: { name: string; conclusion: string | null }[];
}
export interface Run {
  id: number;
  run_attempt: number;
  head_branch: string;
  head_sha: string;
  event: string;
  html_url: string;
}

interface Attempt {
  attempt: number;
  job: Job;
}
export interface Recovered {
  job: string;
  passed: Attempt;
  failures: Attempt[];
}

/** The jobs that failed and passed when they were run again, of a run's attempts (the first one's jobs first). A job that
 * a new attempt does not run again is in it all the same, as it ended, under another id: it has the time it started. */
export function recovered(attempts: Job[][]): Recovered[] {
  const out: Recovered[] = [];
  const failures = new Map<string, Attempt[]>();
  const seen = new Set<string>();
  attempts.forEach((jobs, i) => {
    for (const job of jobs) {
      const run = JSON.stringify([job.name, job.started_at, job.conclusion]);
      if (seen.has(run)) continue;
      seen.add(run);
      const before = failures.get(job.name) ?? [];
      // Cancelled, skipped or not ended: neither.
      if (job.conclusion === "failure" || job.conclusion === "timed_out") failures.set(job.name, [...before, { attempt: i + 1, job }]);
      else if (job.conclusion === "success") {
        if (before.length > 0) out.push({ job: job.name, passed: { attempt: i + 1, job }, failures: before });
        failures.delete(job.name);
      }
    }
  });
  return out;
}

export interface Kept {
  run: { id: number; attempt: number; branch: string; sha: string; event: string; url: string };
  jobs: {
    job: string;
    passed: { attempt: number; url: string };
    /** steps: those that failed. */
    failures: ({ attempt: number; url: string; steps: string[] } & Failed)[];
  }[];
}

/** What GitHub has no more (a log is kept for some days). Any other failure to read fails the run, which can be run
 * again: a log that could not be read for the moment is not kept as one without names. */
export class Gone extends Error {}

/** What is kept of a run: log gives the log of a job. */
export async function record(run: Run, attempts: Job[][], log: (id: number) => Promise<string>, only?: number): Promise<Kept> {
  const jobs: Kept["jobs"] = [];
  for (const r of recovered(attempts).filter((r) => only === undefined || r.passed.attempt === only)) {
    const failures: Kept["jobs"][number]["failures"] = [];
    for (const { attempt, job } of r.failures) {
      const steps = (job.steps ?? []).filter((s) => s.conclusion === "failure" || s.conclusion === "timed_out").map((s) => s.name);
      const read = await log(job.id).then(failedTests, (e: Error) => {
        if (e instanceof Gone) return { tests: [], unread: `the log is no longer there: ${e.message}` };
        throw e;
      });
      failures.push({ attempt, url: job.html_url, steps, ...read });
    }
    jobs.push({ job: r.job, passed: { attempt: r.passed.attempt, url: r.passed.job.html_url }, failures });
  }
  return { run: { id: run.id, attempt: attempts.length, branch: run.head_branch, sha: run.head_sha, event: run.event, url: run.html_url }, jobs };
}

/** A text as Markdown shows it, whatever is in it: what could mean something there is written as its code. */
const text = (s: string) => {
  const cut = s.length > 300 ? `${s.slice(0, 300)}…` : s;
  return cut.replace(/[^A-Za-z0-9 ]/gu, (c) => `&#${c < " " ? 32 : c.codePointAt(0)};`);
};

const SHOWN = 50;

export function markdown({ run, jobs }: Kept): string {
  const out = ["## Passed only when run again", "", `[CI's run ${run.id}](${run.url}), attempt ${run.attempt}, of ${text(run.branch)} at ${text(run.sha.slice(0, 8))}.`, ""];
  for (const { job, passed, failures } of jobs) {
    out.push(`### ${text(job)}`, "", `Passed in [attempt ${passed.attempt}](${passed.url}). Before that:`, "");
    for (const f of failures) {
      out.push(`- [Attempt ${f.attempt} failed](${f.url})${f.steps.length > 0 ? ` in the step ${f.steps.map(text).join(", ")}` : ""}`);
      for (const name of f.tests.slice(0, SHOWN)) out.push(`  - <code>${text(name)}</code>`);
      if (f.tests.length > SHOWN) out.push(`  - and ${f.tests.length - SHOWN} more (reruns.json has them)`);
      if (f.unread !== undefined) out.push(`  - The failed tests are not read: ${text(f.unread)}`);
    }
    out.push("");
  }
  return out.join("\n");
}

async function main(): Promise<void> {
  const { GITHUB_REPOSITORY: repository, GH_TOKEN: token, RUN_ID = "", RUN_ATTEMPT, GITHUB_STEP_SUMMARY: summary, GITHUB_OUTPUT: output } = process.env;
  if (!/^\d+$/.test(RUN_ID) || (RUN_ATTEMPT && !/^\d+$/.test(RUN_ATTEMPT))) throw new Error("RUN_ID and RUN_ATTEMPT are numbers");
  const get = async (rest: string) => {
    const res = await fetch(`https://api.github.com/repos/${repository}/actions/${rest}`, {
      headers: { accept: "application/vnd.github+json", ...(token ? { authorization: `Bearer ${token}` } : {}) },
      signal: AbortSignal.timeout(60_000),
    });
    if (!res.ok) throw new (res.status === 404 || res.status === 410 ? Gone : Error)(`HTTP ${res.status}`);
    return res;
  };
  const run = (await (await get(`runs/${RUN_ID}`)).json()) as Run;
  const last = RUN_ATTEMPT ? Number(RUN_ATTEMPT) : run.run_attempt;
  const attempts: Job[][] = [];
  for (let n = 1; n <= last; n++) {
    const jobs: Job[] = [];
    for (let page = 1; ; page++) {
      const body = (await (await get(`runs/${RUN_ID}/attempts/${n}/jobs?per_page=100&page=${page}`)).json()) as { total_count: number; jobs: Job[] };
      jobs.push(...body.jobs);
      if (body.jobs.length === 0 || jobs.length >= body.total_count) break;
    }
    attempts.push(jobs);
  }
  const kept = await record(run, attempts, async (id) => (await get(`jobs/${id}/logs`)).text(), RUN_ATTEMPT ? last : undefined);
  console.log(`${kept.jobs.length} of the jobs passed only when run again`);
  if (kept.jobs.length === 0) return;
  writeFileSync(process.argv[2] ?? "reruns.json", `${JSON.stringify(kept, null, 2)}\n`);
  if (summary) appendFileSync(summary, markdown(kept));
  if (output) appendFileSync(output, "kept=true\n");
}

if (import.meta.main) await main();
