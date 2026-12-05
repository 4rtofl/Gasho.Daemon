// The differences between the TypeScript and the Rust gasho-daemon in the file compatibility tests that a pull request
// approved: those of the parity tests that hold for every scene ("*" in tests/parity/differences.json: what the Rust
// gasho-daemon says otherwise wherever it says it), when the Rust gasho-daemon reads, and those of this folder's
// differences.json (differences.md says why), which may name the pairs they hold for. The shape is the parity tests'
// (tests/parity/lib/differences.ts).
import path from "node:path";
import { type Approval, apply, load } from "../../parity/lib/differences.ts";
import type { Pair } from "./compat.ts";

const FILE = path.resolve(import.meta.dirname, "..", "differences.json");

/** What `pair` recorded in `source`, with the approved differences turned into the TypeScript values. */
export function approve(source: string, pair: Pair, parties: Record<string, unknown>): Record<string, unknown> {
  const out = structuredClone(parties);
  const reader = pair.split(">")[1];
  if (reader === "rust") for (const a of load()) if (a.scenes === "*") apply(a, out);
  for (const a of load(FILE) as (Approval & { pairs?: Pair[] })[]) {
    if ((a.scenes === "*" || a.scenes.includes(source)) && (!a.pairs || a.pairs.includes(pair))) apply(a, out);
  }
  return out;
}
