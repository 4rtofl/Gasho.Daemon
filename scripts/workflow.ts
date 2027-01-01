// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Reads the workflows (.github/workflows) for the tests of scripts/, as far as these are written: the lines of a job
// and of its steps, and what GitHub Actions makes of their if:, name: and runs-on:. Only the tests use it.
import assert from "node:assert/strict";

/** The lines of the job `name` of a workflow, up to the next job. */
export function job(workflow: string, name: string): string[] {
  const lines = workflow.split("\n");
  const start = lines.indexOf(`  ${name}:`);
  assert.ok(start >= 0, `no job ${name}`);
  const end = lines.findIndex((l, i) => i > start && /^ {2}\S/.test(l));
  return lines.slice(start, end < 0 ? undefined : end);
}

/** The names of a workflow's jobs, in order. */
export function jobNames(workflow: string): string[] {
  const lines = workflow.split("\n");
  return lines.slice(lines.indexOf("jobs:") + 1).flatMap((l) => /^ {2}([\w-]+):$/.exec(l)?.[1] ?? []);
}

/** The steps of a job, each as its lines (from its "- " to the next step's), without comments. */
export function steps(lines: string[]): string[][] {
  const out: string[][] = [];
  for (const line of lines) {
    if (/^ {6}- /.test(line)) out.push([line]);
    else if (out.length > 0 && !/^\s*#/.test(line)) out[out.length - 1].push(line);
  }
  return out;
}

/** The value of `key` at `indent` spaces (a step's first key is after its "- "), or undefined: of one line, or of the
 * lines under `>-` (joined with spaces) or `|`. */
export function value(lines: string[], key: string, indent: number): string | undefined {
  const plain = lines.map((l) => l.replace(/^( *)- /, "$1  "));
  const at = plain.findIndex((l) => l.startsWith(`${" ".repeat(indent)}${key}:`));
  if (at < 0) return undefined;
  const first = plain[at].slice(indent + key.length + 1).trim();
  if (first !== ">-" && first !== "|") return first.replace(/ # .*$/, "");
  const body: string[] = [];
  for (const line of plain.slice(at + 1)) {
    if (line.trim() !== "" && !line.startsWith(" ".repeat(indent + 2))) break;
    body.push(line.slice(indent + 2));
  }
  return body.join(first === "|" ? "\n" : " ").trim();
}

/** What an expression is evaluated with: the values of its names (a name that is not there is empty, as GitHub has it),
 * and the status it is evaluated after. */
export interface Context {
  values: Record<string, unknown>;
  failed?: boolean;
  cancelled?: boolean;
}

const TOKEN = /\s+|'(?:[^']|'')*'|&&|\|\||==|!=|[!()]|[A-Za-z_][\w-]*(?:\.[\w-]+)*/y;
const STATUS = /\b(?:success|failure|always|cancelled)\(\)/;

/** The value of an expression: of the operators and functions ci.yml uses, and no others. */
export function evaluate(expression: string, context: Context): unknown {
  const functions: Record<string, boolean> = {
    always: true,
    cancelled: !!context.cancelled,
    failure: !!context.failed && !context.cancelled,
    success: !context.failed && !context.cancelled,
  };
  let js = "";
  TOKEN.lastIndex = 0;
  while (TOKEN.lastIndex < expression.length) {
    const at = TOKEN.lastIndex;
    const token = TOKEN.exec(expression)?.[0];
    assert.ok(token, `not an expression this reads: ${expression.slice(at)}`);
    if (token.startsWith("'")) js += JSON.stringify(token.slice(1, -1).replaceAll("''", "'"));
    else if (token === "true" || token === "false") js += token;
    else if (!/^[A-Za-z_]/.test(token)) js += token;
    else if (expression.startsWith("()", TOKEN.lastIndex)) {
      assert.ok(token in functions, `not a function this reads: ${token}`);
      js += functions[token];
      TOKEN.lastIndex += 2;
    } else js += JSON.stringify(context.values[token] ?? "");
  }
  return new Function(`return (${js});`)();
}

/** A text with its ${{ }} evaluated. */
export const fill = (text: string, context: Context): string => text.replace(/\$\{\{(.*?)\}\}/g, (_, e) => String(evaluate(e, context)));

/** Whether a job or a step with this if: runs: without a status function in it, only after success. */
export function runs(condition: string | undefined, context: Context): boolean {
  const e = (condition ?? "success()").replace(/^\$\{\{(.*)\}\}$/, "$1");
  return !!evaluate(STATUS.test(e) ? e : `success() && (${e})`, context);
}
