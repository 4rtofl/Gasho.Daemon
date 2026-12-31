// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Copied from Gasho.Hub's tests/parity/lib/normalize.ts (branch feat/parity-harness, 2026-12-03), so that the two repositories
// write recordings the same way. Change both together.
//
// Makes a recording comparable between two runs and two implementations: values that differ every run (ids, tokens,
// pairing codes, times, ports, temporary folders, the version of the Gasho server) become placeholders, numbered in the
// order they first appear, so that the same value is the same placeholder throughout one recording. Keys are sorted.
import { createHash } from "node:crypto";

const LONG = 4000;

export interface NormalizeContext {
  /** Exact strings to replace wherever they appear (longest first), such as the temporary folder or the port. */
  literals: Record<string, string>;
}

const UUID = /[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/gi;
/** A device token: 32 random bytes in base64url. */
const TOKEN = /(?<![\w-])[A-Za-z0-9_-]{43}(?![\w-])/g;
/** A VAPID public key: an uncompressed P-256 point (65 bytes) in base64url. */
const VAPID_KEY = /(?<![\w-])B[A-Za-z0-9_-]{86}(?![\w-])/g;
/** A pairing code: 8 characters of the code alphabet, with a hyphen in the middle. */
const CODE = /(?<![A-Za-z0-9])[A-Z2-9]{4}-[A-Z2-9]{4}(?![A-Za-z0-9])/g;
const ISO_TIME = /\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?Z/g;
/** A folder made by mkdtemp under the temporary folder (its last 6 characters are random). */
const TEMP_DIR = /(\/tmp\/[\w.-]*?-)[A-Za-z0-9]{6}(?![A-Za-z0-9])/g;
/** An ID of a tab of the IntegratedBrowser: the time it was made, in hex, and a number. */
const TAB = /(?<![\w-])1[0-9a-f]{10}(?=-\d+(?![\w-]))/g;
/** The short ID of an automation, alone or as the name of its folder. */
const SHORT_ID = /^[0-9a-f]{8}$|^[0-9a-f]{16}$|(?<=\/reactions\/|turn-|ID |id が |automation (?:edit|pause|resume|remove|runs) )[0-9a-f]{8}(?![\w])/g;
/** The random end of a terminal's name (gasho-<name>-1a2b). */
const TERMINAL = /(?<![\w-])(gasho-[\w-]*?-)([0-9a-f]{4})(?![\w-])/g;
/** The random end of the worktree of a subtask named with one letter (w-1a2b3c). */
const SUBTASK = /(?<![\w-])([a-z]-)([0-9a-f]{6})(?![\w-])/g;
/** What the mock agents make at random: the ids of tool calls, of background work and of a login. */
const MOCK_ID = /toolu_mock_[0-9a-f]+|(?<=<task-id>|tasks\/|ID: |agentId: )[0-9a-f]{9,17}(?![\w-])|MOCK-[0-9A-F]{4}/g;
/** Milliseconds since 1970 between 2001 and 2286: a time of now, not a count. */
const isTime = (n: number) => Number.isInteger(n) && n >= 1e12 && n < 1e13;

export class Normalizer {
  private seen = new Map<string, string>();
  private counts = new Map<string, number>();
  private literals: [string, string][];

  constructor(ctx: NormalizeContext) {
    this.literals = Object.entries(ctx.literals)
      .filter(([k]) => k.length > 0)
      .sort((a, b) => b[0].length - a[0].length);
  }

  private placeholder(kind: string, raw: string): string {
    const key = `${kind}:${raw}`;
    let p = this.seen.get(key);
    if (!p) {
      const n = (this.counts.get(kind) ?? 0) + 1;
      this.counts.set(kind, n);
      p = `<${kind}-${n}>`;
      this.seen.set(key, p);
    }
    return p;
  }

  string(s: string): string {
    let out = s;
    for (const [raw, name] of this.literals) out = out.split(raw).join(name);
    out = out.replace(MOCK_ID, (m) => this.placeholder("mock-id", m));
    out = out.replace(/(?<=-tmp-gdc-)[A-Za-z0-9]{6}(?=-)/g, "<temp>");
    out = out.replace(VAPID_KEY, (m) => this.placeholder("vapid-key", m));
    out = out.replace(UUID, (m) => this.placeholder("uuid", m.toLowerCase()));
    out = out.replace(TOKEN, (m) => this.placeholder("token", m));
    out = out.replace(CODE, (m) => this.placeholder("code", m));
    out = out.replace(ISO_TIME, "<time>");
    out = out.replace(TEMP_DIR, "$1<temp>");
    out = out.replace(/(?<=\(pid )\d+(?=\))/g, "<pid>");
    out = out.replace(TAB, (m) => this.placeholder("tab", m));
    out = out.replace(SHORT_ID, (m) => this.placeholder("id", m));
    out = out.replace(SUBTASK, (_m, head: string, end: string) => head + this.placeholder("subtask", end));
    out = out.replace(TERMINAL, (_m, head: string, end: string) => head + this.placeholder("terminal", end));
    return out;
  }

  value(v: unknown): unknown {
    // A long string (a file sent with an input) is kept as its length and hash.
    if (typeof v === "string") {
      // Hashed after the placeholders are put in: it may hold the temporary folder.
      const s = this.string(v);
      return s.length > LONG ? `<string ${s.length} chars, sha256 ${createHash("sha256").update(s).digest("hex").slice(0, 16)}>` : s;
    }
    if (typeof v === "number") return isTime(v) ? "<time>" : v;
    if (Array.isArray(v)) return v.map((x) => this.value(x));
    if (v && typeof v === "object") {
      const out: Record<string, unknown> = {};
      for (const k of Object.keys(v).sort()) {
        const x = (v as Record<string, unknown>)[k];
        // A process of its own (one the scenario started is named before this).
        out[this.string(k)] = k === "pid" && typeof x === "number" ? "<pid>" : this.value(x);
      }
      return out;
    }
    return v;
  }
}

/** JSON with sorted keys, as recordings are written and compared. */
export function canonical(v: unknown): string {
  return JSON.stringify(v, (_k, x: unknown) => {
    if (x && typeof x === "object" && !Array.isArray(x)) {
      return Object.fromEntries(Object.keys(x).sort().map((k) => [k, (x as Record<string, unknown>)[k]]));
    }
    return x;
  }, 2);
}

/** The first place two recordings differ, as a path and the two values, or undefined when they are the same. */
export function firstDifference(a: unknown, b: unknown, at = "$"): { at: string; expected: unknown; actual: unknown } | undefined {
  if (a === b) return undefined;
  if (typeof a !== typeof b || a === null || b === null || typeof a !== "object") return { at, expected: a, actual: b };
  if (Array.isArray(a) !== Array.isArray(b)) return { at, expected: a, actual: b };
  if (Array.isArray(a) && Array.isArray(b)) {
    for (let i = 0; i < Math.max(a.length, b.length); i++) {
      if (i >= a.length || i >= b.length) return { at: `${at}[${i}]`, expected: a[i], actual: b[i] };
      const d = firstDifference(a[i], b[i], `${at}[${i}]`);
      if (d) return d;
    }
    return undefined;
  }
  const ao = a as Record<string, unknown>;
  const bo = b as Record<string, unknown>;
  for (const k of [...new Set([...Object.keys(ao), ...Object.keys(bo)])].sort()) {
    const d = firstDifference(ao[k], bo[k], `${at}.${k}`);
    if (d) return d;
  }
  return undefined;
}
