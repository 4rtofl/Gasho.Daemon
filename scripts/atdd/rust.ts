// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Reads a Rust source as far as Red–Green and the mutation tests need it: which of it is tests, which of it is built on
// this machine, and where its comparisons are. No parser: comments and literals are blanked, brackets are matched, and
// the rest is found by the form rustfmt gives it (CI checks it). What it takes wrongly does not build, or is a change
// that no test can find: either shows in the report as what it is.

export interface RustTest {
  /** With the modules it is in, of this file. */
  name: string;
  /** Its attributes and its code, without comments. */
  text: string;
  /** It is not built on Linux. */
  off: boolean;
}

export interface Mutant {
  line: number;
  /** Where `from` is in the source. */
  at: number;
  from: string;
  to: string;
}

interface Range {
  start: number;
  end: number;
}

interface Region extends Range {
  /** Built only for the tests. */
  test: boolean;
  /** Not in the tests' build on Linux. */
  off: boolean;
}

/** A `mod name;`: a file of its own. */
export interface Declared {
  name: string;
  /** Of its #[path]. */
  path?: string;
  /** The modules of this file it is in. */
  within: string[];
  test: boolean;
  off: boolean;
}

interface Parsed {
  /** The source with the comments, and the literals, blanked: as long as the source. */
  code: string;
  /** The source with the comments blanked. */
  bare: string;
  regions: Region[];
  modules: (Range & { name: string })[];
  tests: (Range & RustTest)[];
  declared: Declared[];
}

const blank = (text: string): string => text.replace(/[^\n]/g, " ");
const squeeze = (text: string): string => text.replace(/\s+/g, " ").trim();

/** Blanks the comments (bare), and the texts and characters too (code). */
function mask(source: string): { code: string; bare: string } {
  const code: string[] = [];
  const bare: string[] = [];
  let at = 0;
  const take = (end: number, what: "code" | "literal" | "comment") => {
    const text = source.slice(at, end);
    code.push(what === "code" ? text : blank(text));
    bare.push(what === "comment" ? blank(text) : text);
    at = end;
  };
  const match = (re: RegExp): RegExpExecArray | null => {
    re.lastIndex = at;
    return re.exec(source);
  };
  const raw = /(?:b|c)?r(#*)"/y;
  const word = /[\p{L}\p{N}_]+/uy;
  const text = /"[^"\\]*(?:\\[\s\S][^"\\]*)*(?:"|$)/y;
  const character = /'(?:\\(?:u\{[^}]*\}|x[0-9a-fA-F]{2}|[^ux])|[^\\'\n])'/uy;
  const plain = /[^\p{L}\p{N}_"'/]+/uy;
  while (at < source.length) {
    if (source.startsWith("//", at)) {
      const end = source.indexOf("\n", at);
      take(end < 0 ? source.length : end, "comment");
    } else if (source.startsWith("/*", at)) {
      let depth = 1;
      let end = at + 2;
      while (end < source.length && depth > 0) {
        if (source.startsWith("/*", end)) (depth++, (end += 2));
        else if (source.startsWith("*/", end)) (depth--, (end += 2));
        else end++;
      }
      take(end, "comment");
    } else {
      const r = match(raw);
      if (r) {
        const close = source.indexOf(`"${r[1]}`, at + r[0].length);
        take(close < 0 ? source.length : close + 1 + r[1].length, "literal");
        continue;
      }
      const literal = match(text) ?? match(character);
      const end = at + (literal ?? match(word) ?? match(plain) ?? [" "])[0].length;
      take(end, literal ? "literal" : "code");
    }
  }
  return { code: code.join(""), bare: bare.join("") };
}

/** The bracket that closes each one that opens. */
function pairs(code: string): Map<number, number> {
  const out = new Map<number, number>();
  const open: number[] = [];
  for (const m of code.matchAll(/[()[\]{}]/g)) {
    if ("([{".includes(m[0])) open.push(m.index);
    else {
      const from = open.pop();
      if (from !== undefined) out.set(from, m.index);
    }
  }
  return out;
}

/** What is known of this machine, by the name of its cfg. */
const HERE: Record<string, string | boolean> = {
  unix: true,
  windows: false,
  debug_assertions: true,
  target_os: "linux",
  target_family: "unix",
  target_vendor: "unknown",
  target_arch: "x86_64",
  target_env: "gnu",
  target_pointer_width: "64",
};

/** Whether the predicate of a cfg holds, or undefined when it cannot be told: with `here` false, of the machine too. */
function holds(predicate: string, test: boolean, here: boolean): boolean | undefined {
  const tokens = predicate.match(/[A-Za-z_]\w*|"[^"]*"|[(),=]/g) ?? [];
  let at = 0;
  const one = (): boolean | undefined => {
    const name = tokens[at++];
    if (tokens[at] === "(") {
      at++;
      const parts: (boolean | undefined)[] = [];
      while (at < tokens.length && tokens[at] !== ")") {
        if (tokens[at] === ",") at++;
        else parts.push(one());
      }
      at++;
      if (name === "not") return parts[0] === undefined ? undefined : !parts[0];
      const decides = name === "any";
      return parts.includes(decides) ? decides : parts.includes(undefined) ? undefined : !decides;
    }
    let value: string | undefined;
    if (tokens[at] === "=") {
      value = tokens[at + 1]?.slice(1, -1);
      at += 2;
    }
    if (name === "test") return test;
    if (!here || !(name in HERE)) return undefined;
    return value === undefined ? HERE[name] === true : HERE[name] === value;
  };
  return one();
}

/** Of the cfgs among the attributes of something: whether it is only for the tests, and whether it is not built here. */
function flags(attributes: string[]): { test: boolean; off: boolean } {
  const cfgs = attributes.flatMap((a) => /^cfg\s*\(([\s\S]*)\)$/.exec(a)?.[1] ?? []);
  return {
    test: cfgs.some((c) => holds(c, false, false) === false && holds(c, true, false) !== false),
    off: cfgs.some((c) => holds(c, true, true) === false),
  };
}

const VISIBLE = String.raw`(?:pub(?:\s*\([^)]*\))?\s+)?`;
/** What goes on to its semicolon, whatever braces it has. */
const STATEMENT = new RegExp(`^${VISIBLE}(?:let|use|type|static|const(?!\\s+(?:fn|async|unsafe|extern)\\b))\\b`);
const ITEM = new RegExp(`^${VISIBLE}(?:fn|impl|mod|struct|enum|union|trait|const|async|unsafe|extern|macro_rules)\\b`);
const FUNCTION = new RegExp(`^${VISIBLE}(?:const\\s+)?(?:async\\s+)?(?:unsafe\\s+)?fn\\s+([\\p{L}\\p{N}_]+)`, "u");

/** Where what starts at `at` ends: an item, a statement, or a field, an arm or an expression. */
function endOf(code: string, close: Map<number, number>, at: number): number {
  const head = code.slice(at, at + 200);
  const statement = STATEMENT.test(head);
  const item = ITEM.test(head);
  for (let i = at; i < code.length; i++) {
    const c = code[i];
    if (c === "(" || c === "[") i = close.get(i) ?? code.length;
    else if (c === "{") {
      i = close.get(i) ?? code.length;
      if (statement) continue;
      if (item || !/^\s*(?:[.?]|else\b)/.test(code.slice(i + 1, i + 200))) return i + 1;
    } else if (c === ";") return i + 1;
    else if (c === "," && !item && !statement) return i + 1;
    else if (c === "}" || c === ")" || c === "]") return i;
  }
  return code.length;
}

const cache = new Map<string, Parsed>();

export function parse(source: string): Parsed {
  const known = cache.get(source);
  if (known) return known;
  const { code, bare } = mask(source);
  const close = pairs(code);
  const regions: Region[] = [];
  const modules: Parsed["modules"] = [];
  const tests: Parsed["tests"] = [];
  const declared: Declared[] = [];

  for (const m of code.matchAll(/\bmod\s+(\w+)\s*\{/g)) {
    const open = m.index + m[0].length - 1;
    modules.push({ name: m[1], start: open, end: close.get(open) ?? code.length });
  }
  const within = (at: number): string[] => modules.filter((m) => m.start < at && at < m.end).map((m) => m.name);

  // #![cfg(..)]: the whole file.
  for (const m of code.matchAll(/#!\[/g)) {
    const end = close.get(m.index + 2);
    if (end === undefined) continue;
    const of = flags([bare.slice(m.index + 3, end).trim()]);
    if (of.test || of.off) regions.push({ start: 0, end: code.length, ...of });
  }

  // Each run of attributes, and what it is on.
  const paths = new Map<number, string>();
  const found: (Range & { body: number })[] = [];
  const opens = /#\[/g;
  for (let m = opens.exec(code); m; m = opens.exec(code)) {
    const attributes: string[] = [];
    let at = m.index;
    while (code.startsWith("#[", at)) {
      const end = close.get(at + 1);
      if (end === undefined) break;
      attributes.push(bare.slice(at + 2, end).trim());
      at = end + 1;
      while (/\s/.test(code[at] ?? "")) at++;
    }
    opens.lastIndex = Math.max(at, m.index + 2);
    const end = endOf(code, close, at);
    const of = flags(attributes);
    if (of.test || of.off) regions.push({ start: m.index, end, ...of });
    const path = attributes.flatMap((a) => /^path\s*=\s*"(.*)"$/.exec(a)?.[1] ?? [])[0];
    if (path !== undefined) paths.set(at, path);
    if (attributes.some((a) => /^(?:\w+\s*::\s*)*test\s*(?:\(|$)/.test(a)) && FUNCTION.test(code.slice(at, at + 400))) found.push({ start: m.index, body: at, end });
  }
  const at = (index: number) => {
    const around = regions.filter((r) => r.start <= index && index < r.end);
    return { test: around.some((r) => r.test), off: around.some((r) => r.off) };
  };
  for (const f of found) {
    const name = FUNCTION.exec(code.slice(f.body, f.body + 400))?.[1] ?? "";
    tests.push({ start: f.start, end: f.end, name: [...within(f.start), name].join("::"), text: squeeze(bare.slice(f.start, f.end)), off: at(f.start).off });
  }
  for (const m of code.matchAll(new RegExp(`${VISIBLE}\\bmod\\s+(\\w+)\\s*;`, "g"))) {
    declared.push({ name: m[1], path: paths.get(m.index), within: within(m.index), ...at(m.index) });
  }
  const parsed = { code, bare, regions, modules, tests, declared };
  cache.set(source, parsed);
  return parsed;
}

/** The text without the ranges (each leaves a space), or with them alone. */
function cut(text: string, ranges: Range[], keep = false): string {
  const out: string[] = [];
  let at = 0;
  for (const r of ranges.toSorted((a, b) => a.start - b.start)) {
    if (r.end <= at) continue;
    const start = Math.max(at, r.start);
    out.push(keep ? text.slice(start, r.end) : text.slice(at, start));
    at = r.end;
  }
  if (!keep) out.push(text.slice(at));
  return out.join(" ");
}

/** The tests of a source, and what else of it is for the tests: their helpers, their constants and what they use. Of a
 * file that is all tests (`whole`), everything but them is. */
export function testsOf(source: string, whole = false): { tests: RustTest[]; support: string } {
  const p = parse(source);
  if (whole) return { tests: p.tests, support: squeeze(cut(p.bare, p.tests)) };
  // The tests blanked, in place, so that the regions still hold.
  let bare = p.bare;
  for (const t of p.tests) bare = bare.slice(0, t.start) + " ".repeat(t.end - t.start) + bare.slice(t.end);
  return { tests: p.tests, support: squeeze(cut(bare, p.regions.filter((r) => r.test), true)) };
}

/** What of a source is not for the tests, without its comments: two sources whose implementation is the same differ in
 * nothing that the programs have. */
export function implementation(source: string): string {
  const p = parse(source);
  return squeeze(cut(p.bare, p.regions.filter((r) => r.test)));
}

/** What each operator is changed to. */
const CHANGES: Record<string, string> = { "<": "<=", "<=": "<", ">": ">=", ">=": ">", "==": "!=", "!=": "==", "&&": "||", "||": "&&" };

/** The comparisons, and the logical operators, on the lines that can be changed (`found`), and how many more are in code
 * that the tests' build on Linux does not have (`elsewhere`). rustfmt puts spaces around an operator, and none around
 * the brackets of a generic type. */
export function mutants(source: string, lines: Set<number>): { found: Mutant[]; elsewhere: number } {
  const p = parse(source);
  const found: Mutant[] = [];
  let elsewhere = 0;
  let line = 1;
  let counted = 0;
  for (const m of p.code.matchAll(/(?<=\s)(?:<=|>=|==|!=|<|>|&&|\|\|)(?=\s)/g)) {
    for (; counted < m.index; counted++) if (p.code[counted] === "\n") line++;
    if (!lines.has(line)) continue;
    // A closure without parameters, not an or: nothing before it is a value.
    const before = p.bare.slice(Math.max(0, m.index - 400), m.index).trimEnd();
    if (m[0] === "||" && (!/[\p{L}\p{N}_)\]}?"']$/u.test(before) || /\b(?:move|return|else|in|match|if|while|async)$/.test(before))) continue;
    const around = p.regions.filter((r) => r.start <= m.index && m.index < r.end);
    if (around.some((r) => r.test)) continue;
    if (around.some((r) => r.off)) elsewhere++;
    else found.push({ line, at: m.index, from: m[0], to: CHANGES[m[0]] });
  }
  return { found, elsewhere };
}
