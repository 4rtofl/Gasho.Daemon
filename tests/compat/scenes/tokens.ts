// The tokens counted per day (token-days.json) and when each fork was made (token-forks.json), from 4rtofl/Gasho's
// apps/daemon/test/tokens.test.ts:175, 201 and 217 (D in Gasho.Daemon#31's list of scenes; hibernate.test.ts:1126 is
// the restart of the same files, and is the scene at 201 too): kept over a restart, also when the other gasho-daemon
// starts. The original calls TokenDays; here the first gasho-daemon counts sessions started from Gasho (the fake
// claude's replies, with their tokens) and saves them, and the second sends what it read to the Gasho server
// (token.days) and counts on from there.
import fs from "node:fs";
import path from "node:path";
import type { Daemon } from "../../parity/lib/daemon.ts";
import { compat } from "../lib/compat.ts";
import { append, asleep, HOUR, keep, knownModels, managedFile, reply, saved, transcriptOf, until, work } from "../lib/sessions.ts";

const KEPT = "11111111-2222-3333-4444-555555555555";
const days = (d: Daemon) => path.join(d.stateDir, "token-days.json");
const forks = (d: Daemon) => path.join(d.stateDir, "token-forks.json");


compat("tokens.test.ts:175", "the days stay after a restart into the other gasho-daemon, also those of a session that is gone", {
  // A hibernated session that goes on, with its transcript (two replies, a minute ago: on the same day). Both at the
  // same time, so that they are in the same hour (tokenHours) whenever the scene runs; a minute apart, they were in
  // two hours when it ran in the first minutes of an hour.
  setup: ({ d }) => {
    knownModels(d);
    keep(d, [asleep(d, KEPT, "残るセッション")]);
    const k1 = reply("k1", 60_000, { input_tokens: 3, output_tokens: 7 });
    append(d, KEPT, k1, { ...reply("k2", 60_000, { output_tokens: 11 }), timestamp: k1.timestamp });
  },
  write: async (st) => {
    const { s, d } = st;
    const c = await st.up();
    // A session that is gone by the time the other starts: its replies counted, and then it is removed.
    const id = await s.launched(d, c, "消えるセッション", { replies: [{ text: "go", reply: "done", usage: { input_tokens: 5, output_tokens: 40 } }] });
    st.vars.removed = id;
    await c.command({ type: "session.input", sessionId: id, text: "go" }, 30_000);
    await until(c, id, (r) => r?.tokens?.output === 40, 90_000);
    await c.command({ type: "session.remove", sessionId: id }, 30_000);
    await saved(days(d), (v) => Object.keys(v as object).includes(id));
    await s.settle(1000);
  },
  compared: (d) => [days(d), forks(d), managedFile(d)],
  kept: (d) => [transcriptOf(d, KEPT)],
  fixture: true,
  read: async (st) => {
    // The whole year on connecting (in the setup), the session that is gone in it; the one that goes on is read again
    // from its transcript, and nothing is counted twice.
    st.s.secret(KEPT, "<kept>");
    st.s.secret(st.vars.removed ?? "", "<removed>");
    await st.up();
    await st.s.settle(3000);
    await st.down();
    st.s.file(days(st.d));
  },
});

const ORIGINAL = "22222222-2222-3333-4444-555555555555";

compat("tokens.test.ts:201", "when a fork was made stays after a restart into the other gasho-daemon, and a fork opened again leaves out what it copied", {
  // A fork made long ago, too old to be shown: forgotten when the forks are saved.
  setup: ({ d }) => {
    knownModels(d);
    fs.writeFileSync(forks(d), JSON.stringify({ old: Date.now() - 400 * 24 * HOUR }), { mode: 0o600 });
    keep(d, [asleep(d, ORIGINAL, "元の会話")]);
    // The folder trusted, as Claude Code keeps it: a fork needs it.
    fs.writeFileSync(path.join(d.home, ".claude.json"), JSON.stringify({ projects: { [work(d)]: { hasTrustDialogAccepted: true } } }));
    append(d, ORIGINAL, reply("o1", 10 * 60_000, { output_tokens: 1000 }));
  },
  write: async (st) => {
    const { s, d } = st;
    const c = await st.up();
    d.claude({ replies: [{ text: "go", reply: "done", usage: { output_tokens: 20 } }] });
    // Forked from the hibernated session; the fork's transcript starts with a copy of the conversation before.
    const r = (await c.command({ type: "session.fork", sessionId: ORIGINAL }, 60_000)) as { result: { ok: boolean; sessionId?: string } };
    if (!r.result.sessionId) throw new Error(`the fork failed: ${JSON.stringify(r)}`);
    const fork = r.result.sessionId;
    st.vars.fork = fork;
    await s.settle(1500);
    const copy = fs.readFileSync(transcriptOf(d, ORIGINAL), "utf8").split(ORIGINAL).join(fork);
    fs.mkdirSync(path.dirname(transcriptOf(d, fork)), { recursive: true });
    fs.writeFileSync(transcriptOf(d, fork), copy);
    await c.command({ type: "session.input", sessionId: fork, text: "go" }, 30_000);
    await until(c, fork, (x) => x?.tokens?.output === 20, 90_000);
    // Removed: only token-forks.json still knows it is a fork.
    await c.command({ type: "session.remove", sessionId: fork }, 30_000);
    await saved(forks(d), (v) => Object.keys(v as object).includes(fork));
    await s.settle(1000);
  },
  compared: (d) => [days(d), forks(d), managedFile(d)],
  kept: (d) => [transcriptOf(d, ORIGINAL), ...fs.readdirSync(path.dirname(transcriptOf(d, ORIGINAL))).filter((f) => f !== `${ORIGINAL}.jsonl`).map((f) => path.join(path.dirname(transcriptOf(d, ORIGINAL)), f))],
  fixture: true,
  read: async (st) => {
    const { s, d } = st;
    s.secret(ORIGINAL, "<original>");
    s.secret(st.vars.fork ?? "", "<fork>");
    const c = await st.up();
    // Opened again from the history: its tokens leave out the 1000 of the conversation it copied.
    const fork = st.vars.fork ?? "";
    await c.command({ type: "session.resume", sessionId: fork }, 60_000);
    await until(c, fork, (x) => x?.tokens?.output !== undefined, 90_000);
    await s.settle(2000);
    await st.down();
    s.file(forks(d));
  },
});
