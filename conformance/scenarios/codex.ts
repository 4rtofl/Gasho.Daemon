// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Scenarios from 4rtofl/Gasho's apps/daemon/test/codex.test.ts (P in Gasho.Daemon#31's list of scenes): how
// gasho-daemon finds Codex (GASHO_CODEX_BIN, or `codex` on PATH) and tells the Gasho server whether it can be used
// (agents.codex in capabilities): its version from `codex --version`, and from `codex login status` whether it is
// logged in. The original calls detectCodex with answers of its own; here gasho-daemon runs the fake codex
// (fakes/codex.ts) with them. The tests at 20 and 27 (the parsing) are R.
import fs from "node:fs";
import path from "node:path";
import { codexTable, FAKE_CODEX } from "../lib/codex.ts";
import { type Scene, scenario } from "../lib/scenario.ts";

const version = (stdout: string, exitCode = 0) => ({ args: ["--version"], stdout, exitCode });
const login = (stderr: string, exitCode: number) => ({ args: ["login", "status"], stderr, exitCode });

/** gasho-daemon with `codex` answering so, connected: what it tells of Codex. */
async function found(s: Scene, answers: unknown[], env: Record<string, string> = { GASHO_CODEX_BIN: FAKE_CODEX }) {
  await s.connected({ env }, (d) => codexTable(d, { answers }));
}

scenario("codex.test.ts:35", "a Codex that is logged in can be used, and says its version", async (s) => {
  await found(s, [version("codex-cli 0.170.0\n"), login("Logged in using ChatGPT\n", 0)]);
});

scenario("codex.test.ts:40", "a Codex that is not logged in says so, with its version", async (s) => {
  await found(s, [version("codex-cli 0.170.0\n"), login("Not logged in\n", 1)]);
});

scenario("codex.test.ts:45", "a Codex whose version cannot be read is still found", async (s) => {
  await found(s, [version("?\n")]);
  await found(s, [version("WARNING: something\ncodex-cli 0.171.0-alpha.2\n")]);
});

scenario("codex.test.ts:49", "no codex to run is not installed; one that fails to run is installed, in a state not known", async (s) => {
  // None there, one that may not be run, and one that fails.
  await found(s, [], { GASHO_CODEX_BIN: "/nonexistent/codex" });
  await s.connected({}, (d) => {
    const file = path.join(d.dir, "not-executable");
    fs.writeFileSync(file, "#!/bin/sh\n", { mode: 0o644 });
    d.env.GASHO_CODEX_BIN = file;
  });
  await found(s, [version("broken\n", 1)]);
});

scenario("codex.test.ts:55", "the commands are run for real: their exit codes and stderr decide the state", async (s) => {
  await found(s, [version("codex-cli 0.169.1\n"), login("Error loading configuration\n", 1)]);
  await found(s, [version("codex-cli 0.169.1\n"), login("WARNING: no aliases\nNot logged in\n", 1)]);
});

scenario("codex.test.ts:69", "GASHO_CODEX_BIN says where codex is; without it, or empty, it is looked for on PATH", async (s) => {
  // Empty: the codex on PATH (a folder of the scene's, before the others). Without one on PATH is not recorded: the
  // machine may have a Codex of its own.
  await s.connected({}, (d) => {
    const bin = path.join(d.dir, "bin");
    fs.mkdirSync(bin);
    fs.symlinkSync(FAKE_CODEX, path.join(bin, "codex"));
    codexTable(d, { answers: [version("codex-cli 0.172.0\n")] });
    d.env.GASHO_CODEX_BIN = "";
    d.env.PATH = `${bin}:${d.env.PATH}`;
  });
});
