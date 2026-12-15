// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// How check-plugin-api.ts reads the two PLUGIN_API and compares them: node --test scripts/
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { compareApi, daemonApi, PLUGINS_RS, sdkApi } from "./check-plugin-api.ts";
import { ROOT } from "./native.ts";

test("versions compare as numbers, x first", () => {
  assert.ok(compareApi("1.9", "1.10") < 0);
  assert.ok(compareApi("1.21", "1.29") < 0);
  assert.equal(compareApi("1.29", "1.29"), 0);
  assert.ok(compareApi("1.30", "1.29") > 0);
  assert.ok(compareApi("2.0", "1.99") > 0);
});

test("PLUGIN_API is read from plugins.rs as it is", () => {
  assert.match(daemonApi(fs.readFileSync(path.join(ROOT, PLUGINS_RS), "utf8")), /^\d+\.\d+$/);
  assert.throws(() => daemonApi("pub const PLUGIN_API: &str = \"1\";"));
});

test("PLUGIN_API is read from the SDK's exports.js", () => {
  assert.equal(sdkApi('/** ... */\nexport const PLUGIN_API = "1.29";\n'), "1.29");
  assert.throws(() => sdkApi("export const OTHER = 1;"));
});
