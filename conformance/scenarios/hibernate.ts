// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Scenarios from 4rtofl/Gasho's apps/daemon/test/hibernate.test.ts (P in Gasho.Daemon#31's list of scenes): a session
// started from Gasho that is hibernated (its Claude Code ended), and brought back with `claude --resume` when it is
// used. gasho-daemon hibernates a session only after an hour without activity at least, so the scenes start it with
// the hibernated session already in its file of the sessions it keeps (managed.json), as it saved it, and the
// session's transcript written hours ago. The scenes about a session that has just come back, with inputs kept for it,
// start a session from Gasho, stop gasho-daemon, and write into that file what it would have saved, before starting it
// again. The original drives the daemon's code against a fake terminal; here the fake claude is brought back. The other
// tests of the file (what decides to hibernate, and the moments inside the daemon) are R.
import fs from "node:fs";
import path from "node:path";
import type { Daemon } from "../lib/daemon.ts";
import type { Connection, Gasho, Message } from "../lib/gasho.ts";
import { sleep } from "../lib/record.ts";
import { type Scene, scenario } from "../lib/scenario.ts";

const SID = "11111111-2222-3333-4444-555555555555";
const OLD = "00000000-2222-3333-4444-777777777777";
const NEXT = "22222222-2222-3333-4444-666666666666";
const NAME = "眠るセッション";
const HOUR = 3_600_000;
/** The pid of a Claude Code that has ended: no process has it. */
const GONE = 4_194_000;

const work = (d: Daemon) => path.join(d.dir, "work");
const transcriptOf = (d: Daemon, id: string) => path.join(d.home, ".claude", "projects", work(d).replace(/[^a-zA-Z0-9]/g, "-"), `${id}.jsonl`);
const ago = (ms: number) => new Date(Date.now() - ms).toISOString();

/** Adds records to the transcript of `id`, as Claude Code writes them. */
function append(d: Daemon, id: string, ...records: Record<string, unknown>[]): void {
  const file = transcriptOf(d, id);
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.appendFileSync(file, records.map((r) => `${JSON.stringify({ sessionId: id, ...r })}\n`).join(""));
}
/** Claude's last reply, hours ago, with Haiku 5.5 at a low effort level. */
const reply = (d: Daemon) => ({
  type: "assistant",
  uuid: "a1",
  timestamp: ago(5 * HOUR),
  cwd: work(d),
  effort: "low",
  message: { role: "assistant", model: "claude-haiku-5-5", content: [{ type: "text", text: "はい" }] },
});
const said = (text: string, at: number) => ({ type: "user", uuid: `u${at}`, timestamp: new Date(at).toISOString(), message: { role: "user", content: text } });

/** The session, hibernated an hour ago, as gasho-daemon saves it (`extra` and `hibernated` added). */
const asleep = (d: Daemon, extra: Record<string, unknown> = {}, hibernated: Record<string, unknown> = {}) => ({
  sessionId: SID,
  terminal: "gasho-眠るセッション-0a1b",
  pid: GONE,
  cwd: work(d),
  name: NAME,
  launchedAt: Date.now() - 5 * HOUR,
  ...extra,
  hibernated: { at: Date.now() - HOUR, model: "Haiku 5.5", effort: "low", permissionMode: "auto", ...hibernated },
});

const managedFile = (d: Daemon) => path.join(d.stateDir, "managed.json");
function keep(d: Daemon, sessions: Record<string, unknown>[]): void {
  fs.mkdirSync(d.stateDir, { recursive: true, mode: 0o700 });
  fs.writeFileSync(managedFile(d), `${JSON.stringify(sessions, null, 2)}\n`, { mode: 0o600 });
}

/**
 * gasho-daemon started with the sessions `sessions` gives in its file, the session's transcript written hours ago, and
 * the fake claude answering from `table`. `before` runs first.
 */
async function started(
  s: Scene,
  sessions: (d: Daemon) => Record<string, unknown>[],
  table: Record<string, unknown> = {},
  before?: (d: Daemon) => void,
  ready?: (d: Daemon) => Promise<void>,
) {
  return s.connected({}, (d) => {
    s.pid(GONE, "gone");
    before?.(d);
    fs.mkdirSync(work(d), { recursive: true });
    append(d, SID, reply(d));
    keep(d, sessions(d));
    d.claude(table);
  }, ready);
}

type Row = { sessionId: string; status: string; hibernation?: string; resumeError?: string; pendingInputs?: number; permissionRequests?: { id: string }[] };
const rowOf = (m: Message, id: string) => (m.sessions as Row[]).find((x) => x.sessionId === id);
/** The sessions message in which the session `id` is as `ok` says (undefined: not listed), waited for. */
const until = (c: Connection, id: string, ok: (r: Row | undefined) => boolean, ms = 30_000) =>
  c.next((m) => m.type === "sessions" && ok(rowOf(m, id)), ms);
/** Back, and idle. */
const back = (c: Connection, id = SID) => until(c, id, (r) => r !== undefined && r.hibernation === undefined && r.status === "idle");
const input = (c: Connection, sessionId: string, text: string) => c.command({ type: "session.input", sessionId, text }, 60_000);

/**
 * Sessions started from Gasho (one per name, each sent a first message), which gasho-daemon is stopped with; then
 * `edit` changes what it saved of each (and may add to its transcript) as if each had just come back with inputs kept
 * for it, and it is started again. Gives the ids, and the connection after the restart.
 */
async function cameBack(
  s: Scene,
  names: string[],
  edit: (d: Daemon, saved: Record<string, unknown>, i: number) => void,
): Promise<{ g: Gasho; d: Daemon; c: Connection; ids: string[] }> {
  const { g, d, c } = await s.connected();
  const ids: string[] = [];
  for (const name of names) {
    const id = await s.launched(d, c, name, { sessionFile: true });
    await input(c, id, "はじめ");
    await s.settle(1500);
    ids.push(id);
  }
  const again = await restarted(g, d, 2, (m) => {
    const i = ids.indexOf(m.sessionId as string);
    if (i >= 0) edit(d, m, i);
  });
  return { g, d, c: again, ids };
}

/** Stops gasho-daemon, lets `edit` change what it saved of each session, and starts it again (its `n`-th connection). */
async function restarted(g: Gasho, d: Daemon, n: number, edit: (saved: Record<string, unknown>) => void): Promise<Connection> {
  await d.stop();
  const saved = JSON.parse(fs.readFileSync(managedFile(d), "utf8")) as Record<string, unknown>[];
  for (const m of saved) edit(m);
  keep(d, saved);
  d.start();
  return g.welcome(n);
}
/** Inputs kept for a session that has come back, as gasho-daemon saves them. */
const kept = (...texts: string[]) => texts.map((text, i) => ({ id: `r${i}`, text, keptAt: Date.now() - 1000 }));
const wokenFrom = (inputs: Record<string, unknown>[]) => ({ at: Date.now() - 2000, effort: "medium", permissionMode: "auto", inputs });

/** Waits until the process `pid` has ended. */
async function ended(pid: number): Promise<void> {
  for (let i = 0; i < 100; i++) {
    try {
      process.kill(pid, 0);
    } catch {
      return;
    }
    await sleep(50);
  }
}

scenario("hibernate.test.ts:361", "an input brings the session back as it was, and is typed once it runs", async (s) => {
  const { d, c } = await started(s, (d) => [asleep(d, {}, { ultracode: true })]);
  await input(c, SID, "続きをお願いします");
  await d.typed("続きをお願いします");
  await back(c);
  await s.settle(2000);
});

scenario("hibernate.test.ts:543", "a session comes back in the permission mode it was in", async (s) => {
  const { c } = await started(s, (d) => [asleep(d, {}, { permissionMode: "plan" })]);
  await c.command({ type: "session.wake", sessionId: SID }, 30_000);
  await back(c);
  await s.settle(2000);
});

scenario("hibernate.test.ts:558", "a session started with Claude in Chrome comes back with it", async (s) => {
  const { c } = await started(s, (d) => [asleep(d, { chrome: true })]);
  await c.command({ type: "session.wake", sessionId: SID }, 30_000);
  await back(c);
  await s.settle(2000);
});

scenario("hibernate.test.ts:636", "a restart right after a session came back types the input kept for it, once", async (s) => {
  const { d } = await cameBack(s, [NAME], (d, m) => {
    m.wokenFrom = wokenFrom(kept("預けた発言"));
    // The same words said earlier are another message.
    append(d, m.sessionId as string, said("預けた発言", Date.now() - HOUR));
  });
  await d.typed("預けた発言");
  await s.settle(3000);
  s.file(managedFile(d));
}, { timeout: 180_000 });

scenario("hibernate.test.ts:661", "a restart after the kept input was typed does not type it again", async (s) => {
  const { d } = await cameBack(s, [NAME], (d, m) => {
    m.wokenFrom = wokenFrom([{ ...kept("預けた発言")[0], typingAt: Date.now() - 500 }]);
    append(d, m.sessionId as string, said("預けた発言", Date.now()));
  });
  await s.settle(5000);
  s.file(managedFile(d));
}, { timeout: 180_000 });

const SECOND_INPUTS = [
  ["続けて", "続けて"],
  ["はい、この方針で進めてください", "はい"],
  ["@/home/u/.local/share/gasho/attachments/s/a.png", "@/home/u/.local/share/gasho/attachments/s/b.png"],
];
scenario("hibernate.test.ts:687", "a second kept input is typed after a restart", async (s) => {
  // The first was typed before the restart; the second is still kept. Each pair in turn, on the same session.
  const [[first = "", second = ""] = [], ...rest] = SECOND_INPUTS;
  const { g, d } = await cameBack(s, [NAME], (d, m) => {
    m.wokenFrom = wokenFrom(kept(second));
    append(d, m.sessionId as string, said(first, Date.now()));
  });
  await d.typed(second);
  await s.settle(2000);
  for (const [i, [first = "", second = ""]] of rest.entries()) {
    await restarted(g, d, i + 3, (m) => {
      m.wokenFrom = wokenFrom(kept(second));
      append(d, m.sessionId as string, said(first, Date.now()));
    });
    await d.typed(second);
    await s.settle(2000);
  }
}, { timeout: 240_000 });

scenario("hibernate.test.ts:772", "a session whose Claude Code ends with inputs still kept is hibernated again, and says so", async (s) => {
  // Brought back, its Claude Code ends before the input is typed.
  const { d, c } = await started(s, (d) => [asleep(d)], { dieOnPaste: true });
  await input(c, SID, "預けた発言");
  await until(c, SID, (r) => r?.hibernation === "hibernated" && r.resumeError !== undefined);
  await s.settle(2000);
  d.claude({ dieOnPaste: false });
  await c.command({ type: "session.wake", sessionId: SID }, 30_000);
  await d.typed("預けた発言", 2);
  await back(c);
  await s.settle(2000);
}, { timeout: 180_000 });

scenario("hibernate.test.ts:839", "a session that used the 1M context window comes back with it", async (s) => {
  const { c } = await started(s, (d) => [asleep(d, {}, { model: "Haiku 5.5 (1M context)" })]);
  await c.command({ type: "session.wake", sessionId: SID }, 30_000);
  await back(c);
  await s.settle(2000);
});

scenario("hibernate.test.ts:862", "a session that ended before the kept input was typed is hibernated again, and comes back with it", async (s) => {
  const { d } = await cameBack(s, [NAME], (_d, m) => {
    m.wokenFrom = wokenFrom(kept("預けた発言"));
    // Its Claude Code has ended meanwhile.
    process.kill(m.pid as number, "SIGKILL");
    // Until its terminal has seen it end: else the new gasho-daemon finds it still there.
    Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 3000);
  });
  await d.typed("預けた発言");
  await s.settle(3000);
}, { timeout: 180_000 });

scenario("hibernate.test.ts:906", "a restart of gasho-daemon keeps a hibernated session, and its conversation can still be read", async (s) => {
  const { c } = await started(s, (d) => [asleep(d)]);
  await s.settle(1500);
  c.send({ type: "transcript.get", requestId: "t1", sessionId: SID, limit: 50 });
  await c.next((m) => m.type === "transcript.page" && m.requestId === "t1");
  await s.settle(1000);
});

scenario("hibernate.test.ts:924", "renaming a hibernated session does not wake it; Claude Code is told once it is back", async (s) => {
  const { d, c } = await started(s, (d) => [asleep(d)]);
  await c.command({ type: "session.rename", sessionId: SID, name: "新しい名前" }, 30_000);
  await s.settle(2000);
  await c.command({ type: "session.wake", sessionId: SID }, 30_000);
  await d.typed("/rename 新しい名前");
  await s.settle(2000);
});

scenario("hibernate.test.ts:940", "a hibernated session opened outside Gasho is no longer Gasho's", async (s) => {
  const { d, c } = await started(
    s,
    (d) => [asleep(d)],
    {},
    // The Claude Code that was ended, still in a list read before it ended, changes nothing.
    (d) => d.agent({ sessionId: SID, cwd: work(d), pid: GONE }),
  );
  await s.settle(2000);
  d.agentGone(SID);
  s.pid(d.agent({ sessionId: SID, cwd: work(d) }), "outside");
  await until(c, SID, (r) => r !== undefined && r.hibernation === undefined);
  await s.settle(2000);
});

scenario("hibernate.test.ts:961", "inputs waiting for a session opened outside Gasho are kept, and it comes back only once that has ended", async (s) => {
  // Its Claude Code cannot start: the input waits.
  const { d, c } = await started(s, (d) => [asleep(d)], { exitAtOnce: 1 });
  await input(c, SID, "預けた発言");
  await until(c, SID, (r) => r?.hibernation === "hibernated" && r.resumeError !== undefined);
  d.claude({ exitAtOnce: undefined });
  s.pid(d.agent({ sessionId: SID, cwd: work(d) }), "outside");
  await until(c, SID, (r) => /Gasho の外/.test(r?.resumeError ?? ""));
  await s.settle(1500);
  // Asked to come back meanwhile: no second Claude Code on the conversation.
  await c.command({ type: "session.wake", sessionId: SID }, 30_000);
  await s.settle(2000);
  // Asked once gasho-daemon has seen that it ended. What it shows meanwhile depends on when it lists the agents.
  d.agentGone(SID);
  await d.listedAgain();
  await c.command({ type: "session.wake", sessionId: SID }, 30_000);
  await d.typed("預けた発言");
  await back(c);
  await s.settle(2000);
}, { timeout: 180_000 });

scenario("hibernate.test.ts:1107", "a PID that another conversation's Claude Code has taken does not keep a session from sleeping or coming back", async (s) => {
  let other = 0;
  const { c } = await started(
    s,
    (d) => [asleep(d, { pid: other }, { model: undefined, effort: undefined, permissionMode: undefined })],
    {},
    (d) => {
      other = d.agent({ sessionId: NEXT, cwd: work(d) });
      s.pid(other, "next");
    },
  );
  await s.settle(2000);
  await c.command({ type: "session.wake", sessionId: SID }, 30_000);
  await back(c);
  await s.settle(2000);
  s.fact("the other conversation's Claude Code runs on", (() => {
    try {
      process.kill(other, 0);
      return true;
    } catch {
      return false;
    }
  })());
});

scenario("hibernate.test.ts:1199", "a restart after the terminal it was coming back in has gone starts it once more", async (s) => {
  // Brought back as gasho-daemon starts: it has typed the input, and read the names of the models from the /model
  // picker, before what it sent on connecting is set aside (it sends nothing more after that).
  await started(
    s,
    (d) => [
      asleep(d, {}, { at: Date.now(), model: undefined, effort: undefined, permissionMode: undefined, resumingIn: "gasho-眠るセッション-0c2d", inputs: [{ id: "r1", text: "やり直す発言" }] }),
    ],
    {},
    undefined,
    async (d) => {
      await d.typed("やり直す発言");
      await d.typed("/model");
    },
  );
  await s.settle(2000);
});

scenario("hibernate.test.ts:1234", "an id the session had before /clear reaches it while it is hibernated", async (s) => {
  const { d, c } = await started(s, (d) => [asleep(d, { previousIds: [OLD] })]);
  await c.command({ type: "session.rename", sessionId: OLD, name: "新しい名前" }, 30_000);
  await s.settle(2000);
  await input(c, OLD, "前の ID への発言");
  await d.typed("前の ID への発言");
  await back(c);
  await s.settle(2000);
}, { timeout: 180_000 });

scenario("hibernate.test.ts:1287", "opening a conversation from before /clear opens that one, and leaves the hibernated session asleep", async (s) => {
  const { c } = await started(s, (d) => {
    append(d, OLD, { ...said("前の会話", Date.now()), cwd: work(d) });
    return [asleep(d, { previousIds: [OLD] })];
  });
  await c.command({ type: "session.resume", sessionId: OLD }, 60_000);
  await s.settle(3000);
}, { timeout: 180_000 });

scenario("hibernate.test.ts:1312", "removing a hibernated session signals nothing, and forgets it", async (s) => {
  const { d, c } = await started(s, (d) => [asleep(d)]);
  await c.command({ type: "session.remove", sessionId: SID }, 30_000);
  await until(c, SID, (r) => r === undefined);
  await s.settle(1500);
  s.file(managedFile(d));
});

// Claude's question (AskUserQuestion), left unanswered hours ago, as Claude Code writes it in the transcript.
const QUESTION = "どちらの案で進めますか？";
const askLine = () => ({
  type: "assistant",
  uuid: "a2",
  timestamp: ago(4 * HOUR),
  message: {
    role: "assistant",
    model: "claude-haiku-5-5",
    content: [{ type: "tool_use", id: "toolu_q", name: "AskUserQuestion", input: { questions: [{ question: QUESTION, header: "案", options: [{ label: "A 案" }, { label: "B 案" }], multiSelect: false }] } }],
  },
});

scenario("hibernate.test.ts:1358", "the question a session was hibernated with is shown, and its answer brings the session back and is typed", async (s) => {
  // Hibernated with the question open (by gasho-daemon 0.36.0 or before), and gasho-daemon restarted since.
  const { d, c } = await started(s, (d) => {
    append(d, SID, askLine());
    return [asleep(d)];
  });
  // Shown from the start (in the sessions sent on connecting).
  await s.settle(1500);
  await c.command(
    { type: "permission.answer", sessionId: SID, permissionId: "question:toolu_q", decision: "allow", answers: [{ picked: [1] }] },
    30_000,
  );
  await d.typed("→ B 案");
  await back(c);
  await s.settle(2000);
}, { timeout: 180_000 });

scenario("hibernate.test.ts:1403", "declining the question a session was hibernated with only stops showing it, and does not wake the session", async (s) => {
  const { c } = await started(s, (d) => {
    append(d, SID, askLine());
    return [asleep(d)];
  });
  // Shown from the start (in the sessions sent on connecting).
  await s.settle(1500);
  await c.command({ type: "permission.answer", sessionId: SID, permissionId: "question:toolu_q", decision: "deny" }, 30_000);
  await s.settle(3000);
});
