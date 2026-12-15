// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Fails when the plugin API this gasho-daemon says it runs (PLUGIN_API of daemon/src/plugins.rs) is older than the
// plugin SDK's (PLUGIN_API of packages/plugin-sdk/src/exports.js on Gasho.Web's main): the Gasho server would then take
// this gasho-daemon for too old for the daemon parts of plugins made with that SDK (4rtofl/Gasho.Epic#625).
//
//   node scripts/check-plugin-api.ts [EXPORTS_JS]
//
// EXPORTS_JS is a file to read the SDK's from instead of Gasho.Web's main (raw.githubusercontent.com).
import fs from "node:fs";
import path from "node:path";
import { ROOT } from "./native.ts";

export const PLUGINS_RS = "daemon/src/plugins.rs";
export const SDK_URL = "https://raw.githubusercontent.com/4rtofl/Gasho.Web/main/packages/plugin-sdk/src/exports.js";

const API_RE = /^\d{1,9}\.\d{1,9}$/;

/** PLUGIN_API of plugins.rs. */
export function daemonApi(text: string): string {
  const m = /^pub const PLUGIN_API: &str = "([^"]*)";$/m.exec(text);
  if (!m || !API_RE.test(m[1])) throw new Error(`PLUGIN_API not found in ${PLUGINS_RS}`);
  return m[1];
}

/** PLUGIN_API of the SDK's exports.js. */
export function sdkApi(text: string): string {
  const m = /^export const PLUGIN_API = "([^"]*)";$/m.exec(text);
  if (!m || !API_RE.test(m[1])) throw new Error("PLUGIN_API not found in the SDK's exports.js");
  return m[1];
}

/** Below 0 when `a` is older than `b`, 0 when they are the same, above 0 when it is newer (x.y, each as a number). */
export function compareApi(a: string, b: string): number {
  const [ax, ay] = a.split(".").map(Number);
  const [bx, by] = b.split(".").map(Number);
  return ax - bx || ay - by;
}

async function main(): Promise<void> {
  const file = process.argv[2];
  let sdk: string;
  if (file) {
    sdk = fs.readFileSync(file, "utf8");
  } else {
    const res = await fetch(SDK_URL);
    if (!res.ok) throw new Error(`${SDK_URL}: ${res.status} ${res.statusText}`);
    sdk = await res.text();
  }
  const ours = daemonApi(fs.readFileSync(path.join(ROOT, PLUGINS_RS), "utf8"));
  const theirs = sdkApi(sdk);
  if (compareApi(ours, theirs) < 0) {
    console.error(`PLUGIN_API of ${PLUGINS_RS} is ${ours}, older than the plugin SDK's ${theirs} (${file ?? SDK_URL}).`);
    console.error("Do in gasho-daemon what the SDK's daemon part (daemon.ts, host.ts) gained since, then raise it to the SDK's.");
    process.exit(1);
  }
  console.log(`PLUGIN_API ${ours} (the plugin SDK's: ${theirs})`);
}

if (import.meta.main) await main();
