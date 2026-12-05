// The differences between the TypeScript and the Rust gasho-daemon that a pull request approved (differences.json;
// differences.md says why). A check with the Rust gasho-daemon turns each of them in what it recorded back into the
// TypeScript value before comparing, so only the differences not approved fail.
//
// Each approval names its scenes ("*" for every one, or "<file>:<line>") and where in the recording it is (`at`: one
// segment per key or index; "*" matches any, and a segment with "*" in it matches keys of that shape). It is one of:
// - value: the Rust value there is replaced by the TypeScript one.
// - text: in the strings there, the Rust text is replaced by the TypeScript text (or each of a list of such pairs).
// - order: in the lists there, of the two entries the TypeScript gasho-daemon sends in this order (each matched by the
//   keys it has), a first one the Rust gasho-daemon sends after a run of the second ones is moved back before them.
import fs from "node:fs";
import path from "node:path";

type Pair<T> = { ts: T; rust: T };
export type Approval = {
  title: string;
  scenes: "*" | string[];
  at: string[];
  value?: Pair<unknown>;
  text?: Pair<string> | Pair<string>[];
  order?: { ts: [unknown, unknown] };
};

const FILE = path.resolve(import.meta.dirname, "..", "differences.json");

/** The approvals in `file` (differences.json; tests/compat/ has one of its own). */
export function load(file = FILE): Approval[] {
  const all = (JSON.parse(fs.readFileSync(file, "utf8")) as { approved: Approval[] }).approved;
  for (const a of all) {
    const kinds = [a.value, a.text, a.order].filter((k) => k !== undefined).length;
    if (!a.title || !Array.isArray(a.at) || (a.scenes !== "*" && !Array.isArray(a.scenes)) || kinds !== 1) {
      throw new Error(`${path.basename(file)}: an approval needs title, scenes, at and one of value, text and order: ${JSON.stringify(a)}`);
    }
  }
  return all;
}

const glob = (pattern: string, key: string) =>
  pattern === "*" || pattern === key || (pattern.includes("*") && new RegExp(`^${pattern.split("*").map((p) => p.replace(/[.+?^${}()|[\]\\]/g, "\\$&")).join(".*")}$`).test(key));

/** Calls `fn` on each place under `node` that `at` names, with the object or list holding it and its key. */
function visit(node: unknown, at: string[], fn: (holder: Record<string, unknown> | unknown[], key: string | number) => void): void {
  const [head, ...rest] = at;
  if (head === undefined || node === null || typeof node !== "object") return;
  const keys: (string | number)[] = Array.isArray(node) ? node.map((_, i) => i) : Object.keys(node);
  for (const k of keys) {
    if (!glob(head, String(k))) continue;
    const holder = node as Record<string, unknown>;
    if (rest.length === 0) fn(node as Record<string, unknown> | unknown[], k);
    else visit(holder[k as string], rest, fn);
  }
}

/** Whether `value` has every key `pattern` has, with the same values. */
function matches(value: unknown, pattern: unknown): boolean {
  if (pattern === null || typeof pattern !== "object") return value === pattern;
  if (value === null || typeof value !== "object") return false;
  return Object.entries(pattern).every(([k, p]) => matches((value as Record<string, unknown>)[k], p));
}

export function apply(a: Approval, parties: Record<string, unknown>): void {
  visit(parties, a.at, (holder, key) => {
    const h = holder as Record<string | number, unknown>;
    if (a.value && JSON.stringify(h[key]) === JSON.stringify(a.value.rust)) h[key] = structuredClone(a.value.ts);
    if (a.text && typeof h[key] === "string") {
      for (const t of [a.text].flat()) h[key] = (h[key] as string).split(t.rust).join(t.ts);
    }
    const list = h[key];
    if (a.order && Array.isArray(list)) {
      const [first, then] = a.order.ts;
      // From the end, so that a `first` after a run of `then`s goes back before all of them.
      for (let i = list.length - 2; i >= 0; i--) {
        if (matches(list[i], then) && matches(list[i + 1], first)) [list[i], list[i + 1]] = [list[i + 1], list[i]];
      }
    }
  });
}

/** What the Rust gasho-daemon recorded in `source`, with the approved differences turned into the TypeScript values. */
export function approve(source: string, parties: Record<string, unknown>): Record<string, unknown> {
  const out = structuredClone(parties);
  for (const a of load()) if (a.scenes === "*" || a.scenes.includes(source)) apply(a, out);
  return out;
}
