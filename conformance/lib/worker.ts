// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Runs one scenario (run.ts starts one of these for each): node lib/worker.ts record|check <ID>. The outcome is the
// last line of standard output, after "OUTCOME ".
import "./load.ts";
import { check, record, registry } from "./scenario.ts";

const [mode, id] = process.argv.slice(2);
const sc = registry.get(id ?? "");
if (!sc) throw new Error(`no scenario ${id}`);
const started = Date.now();
let outcome;
try {
  outcome = await (mode === "record" ? record(sc) : check(sc));
} catch (e) {
  outcome = { id: sc.id, title: sc.title, pass: false, error: e instanceof Error ? (e.stack ?? e.message) : String(e) };
}
process.stdout.write(`\nOUTCOME ${JSON.stringify({ ...outcome, ms: Date.now() - started })}\n`, () => process.exit(0));
