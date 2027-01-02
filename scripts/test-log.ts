// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Reads how the tests ended out of what they print: cargo test's, cargo nextest's and node --test's, as they come or in
// the log of a job as GitHub gives it (each line with its time and its colors). It names only the tests the runner names
// itself in the list of those that failed, and says when that list is missing or not whole: a build that failed, a step
// that took too long, a log cut short.

export interface Counts {
  passed: number;
  failed: number;
  ignored: number;
}

export interface Failed {
  tests: string[];
  /** Why `tests` is not, or may not be, all that failed. */
  unread?: string;
}

interface Read {
  /** Undefined when no program said its result. */
  counts?: Counts;
  tests: string[];
  /** Programs (or a run of nextest) that began and did not say their result. */
  cut: boolean;
}

const lines = (log: string) => log.split(/\r?\n/).map((l) => l.replace(/^\uFEFF?\d{4}-\d\d-\d\dT[\d:.]+Z /, "").replace(/\x1b\[[0-9;]*m/g, ""));

/** What nextest says of a test that failed: FAIL, TIMEOUT, ABORT, a signal; "+ LEAK" when it left a process too. */
const NEXTEST_FAILED = /^ +(?:FAIL|TIMEOUT|ABORT|SIG[A-Z0-9]+|LEAK-FAIL)(?: \+ LEAK)? \[[^\]]*\] +(?:\( *\d+\/\d+\) +)?(\S+ \S.*)$/;

function read(log: string): Read {
  const counts: Counts = { passed: 0, failed: 0, ignored: 0 };
  const tests = new Set<string>();
  let results = 0;
  let cut = false;
  // cargo test's: the program that runs, the tests it said failed so far, and the list of them it ends with.
  let program: { failed: string[]; list: string[] } | undefined;
  let nextest = false;
  // node --test's: in the list at its end.
  let listed = false;
  const add = (passed: number, failed: number, ignored: number) => {
    results++;
    counts.passed += passed;
    counts.failed += failed;
    counts.ignored += ignored;
  };
  const end = () => {
    if (!program) return;
    cut = true;
    for (const name of program.failed) tests.add(name);
    program = undefined;
  };
  for (const line of lines(log)) {
    let m: RegExpExecArray | null;
    // cargo test. What a test of nextest's prints is indented, and not this.
    if (/^running \d+ tests?$/.test(line)) {
      end();
      program = { failed: [], list: [] };
    } else if ((m = /^test (.+) \.\.\. FAILED$/.exec(line))) program?.failed.push(m[1]);
    // Twice: before what the failed tests said, and before their names.
    else if (line === "failures:" && program) program.list = [];
    else if ((m = /^test result: \w+\. (\d+) passed; (\d+) failed; (\d+) ignored;/.exec(line))) {
      add(Number(m[1]), Number(m[2]), Number(m[3]));
      if (Number(m[2]) > 0) for (const name of program?.list ?? []) tests.add(name);
      program = undefined;
    } else if (program && (m = /^ {4}(\S.*)$/.exec(line))) program.list.push(m[1]);
    // cargo nextest.
    else if (/^ +Starting \d+ tests? across /.test(line)) nextest = true;
    else if ((m = NEXTEST_FAILED.exec(line))) tests.add(m[1]);
    else if ((m = /^ +Summary \[[^\]]*\] +\d+(?:\/\d+)? tests? run: (.*)$/.exec(line))) {
      nextest = false;
      const of = (what: string) => Number(new RegExp(`(\\d+) ${what}`).exec(m![1])?.[1] ?? 0);
      add(of("passed"), of("failed") + of("timed out") + of("exec failed"), of("skipped"));
    }
    // node --test.
    else if ((m = /^ℹ (pass|fail|cancelled|skipped) (\d+)$/.exec(line))) {
      const n = Number(m[2]);
      if (m[1] === "pass") add(n, 0, 0);
      else if (m[1] === "skipped") counts.ignored += n;
      else counts.failed += n;
    } else if (line === "✖ failing tests:") listed = true;
    else if (listed && (m = /^✖ (.+) \([\d.]+ms\)$/.exec(line))) tests.add(m[1]);
  }
  end();
  return { counts: results > 0 ? counts : undefined, tests: [...tests], cut: cut || nextest };
}

/** How many tests passed, failed and were left out, of all the programs in it; undefined when it has no result. */
export const counts = (log: string): Counts | undefined => read(log).counts;

/** The tests that failed. */
export function failedTests(log: string): Failed {
  const { counts, tests, cut } = read(log);
  const failed = counts?.failed ?? 0;
  if (cut) return { tests, unread: "a program of tests ended before its result" };
  if (tests.length !== failed) return { tests, unread: `the log says that ${failed} failed, and names ${tests.length}` };
  return tests.length > 0 ? { tests } : { tests, unread: "the log names no failed test" };
}
