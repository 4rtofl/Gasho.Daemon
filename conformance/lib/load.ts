// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Imports every file of scenarios/, which registers them.
import fs from "node:fs";
import path from "node:path";
import { ROOT } from "./impl.ts";

for (const f of fs.readdirSync(path.join(ROOT, "scenarios")).filter((f) => f.endsWith(".ts")).sort()) {
  await import(path.join(ROOT, "scenarios", f));
}
