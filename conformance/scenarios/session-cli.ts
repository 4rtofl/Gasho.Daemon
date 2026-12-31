// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// `gasho-daemon session`, `automation`, `account` and `attach` against a running daemon.
import fs from "node:fs";
import path from "node:path";
import { sleep } from "../lib/record.ts";
import { scenario } from "../lib/scenario.ts";

scenario("session-cli:launch-send-list", "launch with every option, list, send at once and at a time, scheduled, unschedule, remove", async (s) => {
  const { d, c } = await s.connected();
  s.condensed = true;
  const work = path.join(d.dir, "work");
  fs.mkdirSync(work, { recursive: true });
  d.claude({ trust: {} });
  await s.cli(d, ["session", "launch", "--cwd", work, "--name", "a", "--trust", "--effort", "high", "--model", "sonnet", "--chrome", "--tables", "--g2rusl", "--no-screen"]);
  await s.settle(2000);
  await s.cli(d, ["session", "list"]);
  await s.cli(d, ["session", "list", "--json"]);
  await s.cli(d, ["session", "send", "a", "--text", "hello"]);
  await s.settle(2000);
  await s.cli(d, ["session", "send", "a", "-"], { stdin: "from stdin" });
  await s.settle(2000);
  await s.cli(d, ["session", "send", "a", "--text", "later", "--at", "2099-01-01T09:00+09:00"]);
  await s.cli(d, ["session", "send", "a", "--text", "later two", "--at", "2099-01-02T09:00"]);
  await s.cli(d, ["session", "send", "a", "--text", "past", "--at", "2000-01-01T00:00Z"]);
  await s.cli(d, ["session", "scheduled"]);
  await s.cli(d, ["session", "scheduled", "--json"]);
  const list = JSON.parse((await d.cli(["session", "scheduled", "--json"])).stdout) as { id: string }[];
  await s.cli(d, ["session", "unschedule", list[0]?.id ?? "none"]);
  await s.cli(d, ["session", "unschedule", "none"]);
  await s.cli(d, ["session", "scheduled", "--json"]);
  await s.cli(d, ["session", "answer", "a"]);
  await s.cli(d, ["session", "send", "nope", "--text", "x"]);
  await s.cli(d, ["session", "wait", "--for", "CI", "--then", "merge"], { env: { CLAUDE_CODE_SESSION_ID: "00000000-0000-4000-8000-0000000000ff" } });
  await s.cli(d, ["session", "wait", "--for", "CI", "--then", "merge"]);
  await s.cli(d, ["session", "remove", "a"]);
  await s.cli(d, ["session", "list"]);
  await s.settle(2000);
  s.file(path.join(d.stateDir, "scheduled-messages.json"));
}, { timeout: 180_000 });

scenario("session-cli:fork", "fork a session with a prompt, then remove both", async (s) => {
  const { d, c } = await s.connected();
  s.condensed = true;
  await s.launched(d, c, "src");
  await s.cli(d, ["session", "fork", "src", "--name", "copy", "--prompt", "continue"]);
  await s.settle(2000);
  await s.cli(d, ["session", "list", "--json"]);
  await s.cli(d, ["session", "remove", "copy"]);
  await s.cli(d, ["session", "remove", "src"]);
  await s.settle(2000);
}, { timeout: 180_000 });

scenario("session-cli:schedule-fires", "a message kept for a time is typed when the time comes", async (s) => {
  const { d, c } = await s.connected();
  s.condensed = true;
  const id = await s.launched(d, c, "one");
  await c.command({ type: "schedule.create", sessionId: id, text: "now due", sendAt: Date.now() + 1500 });
  await d.typed("now due");
  await s.settle(3000);
  await c.command({ type: "schedule.create", sessionId: id, text: "edited", sendAt: Date.now() + 3_600_000 });
  const m = c.pending().filter((x) => x.type === "scheduledMessages").at(-1) as { messages?: { id: string }[] } | undefined;
  const sid = m?.messages?.[0]?.id ?? "none";
  await c.command({ type: "schedule.edit", id: sid, sendAt: Date.now() + 1500 });
  await d.typed("edited");
  await s.settle(3000);
  await c.command({ type: "schedule.create", sessionId: id, text: "cancelled", sendAt: Date.now() + 2000 });
  const n = c.pending().filter((x) => x.type === "scheduledMessages").at(-1) as { messages?: { id: string }[] } | undefined;
  await c.command({ type: "schedule.cancel", id: n?.messages?.at(-1)?.id ?? "none" });
  await sleep(3000);
  await s.settle(1000);
  s.fact("typed cancelled", d.claudeLog().some((e) => String(e.keys ?? "").includes("cancelled")));
}, { timeout: 180_000 });

scenario("session-cli:attach", "attach lists the terminals, and shows one, until Ctrl+]", async (s) => {
  const { d, c } = await s.connected();
  s.condensed = true;
  await s.launched(d, c, "att");
  await s.cli(d, ["attach"]);
  const r = await d.cli(["attach", "att"], {}, "\x1d");
  s.fact("attach", { code: r.code, stderr: r.stderr, shown: r.stdout.length > 0 });
  await s.cli(d, ["attach", "nope"]);
}, { timeout: 180_000 });

scenario("session-cli:account", "account list, add-api, launch with it, remove while in use and after", async (s) => {
  const { d, c } = await s.connected();
  s.condensed = true;
  fs.writeFileSync(path.join(d.dir, "key"), "sk-secret-key\n");
  await s.cli(d, ["account", "list"]);
  const add = ["account", "add-api", "--name", "local", "--url", "http://127.0.0.1:9/v1", "--model", "my-model", "--key-file", "key", "--context-tokens", "100000"];
  await s.cli(d, add);
  await s.cli(d, add);
  for (const url of ["http://8.8.8.8", "ftp://x", "nonsense", "http://192.168.1.2:80", "http://100.64.0.1", "https://api.example.com/v1/"]) {
    await s.cli(d, ["account", "add-api", "--name", url, "--url", url, "--model", "m", "--key-stdin"], { stdin: "k\n" });
  }
  await s.cli(d, ["account", "add-api", "--name", "e", "--url", "https://x.example", "--model", "m", "--key-stdin"], { stdin: "\n" });
  const list = JSON.parse((await s.cli(d, ["account", "list"])).stdout) as Record<string, { id: string; name?: string }[]> | { id: string; name?: string }[];
  const id = Object.values(list).flat().find((a) => a && typeof a === "object" && (a as { name?: string }).name === "local") as { id: string } | undefined;
  fs.mkdirSync(path.join(d.dir, "work"), { recursive: true });
  d.claude({ trust: {} });
  await s.cli(d, ["session", "launch", "--cwd", "work", "--name", "api", "--trust", "--account", id?.id ?? "none"]);
  await s.settle(2000);
  await s.cli(d, ["account", "remove", id?.id ?? "none"]);
  await s.cli(d, ["session", "remove", "api"]);
  await s.settle(2000);
  await s.cli(d, ["account", "remove", id?.id ?? "none"]);
  await s.cli(d, ["account", "remove", "home"]);
  await s.cli(d, ["account", "list"]);
  for (const f of ["accounts.json"]) s.file(path.join(d.stateDir, f));
  await c.command({ type: "account.api.add", name: "from-gasho", url: "https://api.example.com", model: "m", key: "k" });
  await c.command({ type: "account.default.set", agent: "claude", account: "home" });
  await s.settle(2000);
}, { timeout: 180_000 });
