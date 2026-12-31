// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Scenarios from 4rtofl/Gasho's apps/daemon/test/managed.test.ts (P in Gasho.Daemon#31's list of scenes): what the
// sessions gasho-daemon starts are given and may be asked: the environment of their Claude Code (cleanEnv), the
// folders a session may be started in (launchableFolders, in capabilities), the commands refused because they would
// change every new session's defaults (refusedCommand), and the names a session may have (sessionName, forkName). The
// original calls the functions; here gasho-daemon starts sessions of the fake claude, which records what it was run
// with and typed. The other tests of the file are R or I.
import fs from "node:fs";
import path from "node:path";
import { scenario } from "../lib/scenario.ts";

scenario("managed.test.ts:45", "cleanEnv keeps only what Claude Code and zellij need", async (s) => {
  // gasho-daemon itself run from a session of Claude Code in zellij, with the hooks' secret.
  s.secret("secret-of-the-hooks", "<hook-secret>");
  const { d, c } = await s.connected({
    env: { CLAUDECODE: "1", CLAUDE_CODE_SESSION_ID: "x", ZELLIJ_SESSION_NAME: "main", ZELLIJ: "0", GASHO_HOOK_SECRET: "secret-of-the-hooks" },
  });
  await s.launched(d, c, "s");
});

scenario("managed.test.ts:184", "launchableFolders lists trusted folders that exist, plus the given ones", async (s) => {
  const { d, c } = await s.connected({}, (d) => {
    const trusted = path.join(d.home, "repos", "a");
    const untrusted = path.join(d.home, "repos", "b");
    fs.mkdirSync(trusted, { recursive: true });
    fs.mkdirSync(untrusted, { recursive: true });
    fs.writeFileSync(
      path.join(d.home, ".claude.json"),
      JSON.stringify({
        oauthAccount: { emailAddress: "not-read@example.com" },
        projects: {
          [trusted]: { hasTrustDialogAccepted: true },
          [untrusted]: { hasTrustDialogAccepted: false },
          [path.join(d.home, "gone")]: { hasTrustDialogAccepted: true },
          [d.home]: { hasTrustDialogAccepted: true },
        },
      }),
    );
  });
  // The given ones: the folders of the sessions.
  s.pid(d.agent({ sessionId: "s1", cwd: path.join(d.home, "repos", "b") }), "s1");
  await c.next((m) => m.type === "sessions" && (m.sessions as { sessionId: string }[]).some((x) => x.sessionId === "s1"), 20_000);
  await s.settle(1500);
});

scenario("managed.test.ts:466", "commands that would change the defaults of every new session are refused", async (s) => {
  const { d, c } = await s.connected();
  const id = await s.launched(d, c, "s");
  for (const text of ["/model", "/model sonnet", "  /model\nopus", "/MODEL haiku", "/effort", "/effort high", "/effort ultracode", "/effort ultracode on please"]) {
    await c.command({ type: "session.input", sessionId: id, text }, 30_000);
  }
  for (const text of ["/effort ultracode on", "/models の説明をして", "model を変えて", "please /model", "/model-review を実行して", "/effort-estimate この課題", "/model:fast"]) {
    await c.command({ type: "session.input", sessionId: id, text }, 30_000);
    await s.settle(5000);
  }
}, { timeout: 180_000 });

scenario("managed.test.ts:595", "session names are one line of at most 60 characters, and a fork's default name fits", async (s) => {
  const { d, c } = await s.connected();
  const folder = path.join(d.dir, "work");
  fs.mkdirSync(folder);
  d.claude({ trust: {} });
  // Not started: no name, one too long, more than a line, a tab.
  for (const name of ["   ", "x".repeat(61), "一行目\n/model opus", "tab\there"]) {
    await c.command({ type: "session.launch", cwd: folder, name, trust: true }, 60_000);
  }
  // Trimmed, and at most 60 characters.
  await c.command({ type: "session.launch", cwd: folder, name: "  Bobert の調査  ", trust: true }, 60_000);
  await s.settle(1500);
  const long = await s.launched(d, c, "あ".repeat(60));
  // Renamed with /rename, which takes the rest of its line.
  await c.command({ type: "session.rename", sessionId: long, name: "一行目\n/model opus" }, 30_000);
  await c.command({ type: "session.rename", sessionId: long, name: "調査 その2" }, 30_000);
  await s.settle(1500);
  // A fork's default name fits: the session's name, cut, and " のフォーク".
  await c.command({ type: "session.input", sessionId: long, text: "はじめ" }, 30_000);
  await s.settle(1500);
  await c.command({ type: "session.rename", sessionId: long, name: "あ".repeat(60) }, 30_000);
  await s.settle(1500);
  await c.command({ type: "session.fork", sessionId: long }, 60_000);
  await s.settle(2000);
}, { timeout: 240_000 });
