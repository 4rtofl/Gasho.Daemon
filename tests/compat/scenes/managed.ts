// The sessions gasho-daemon started and keeps (managed.json), from 4rtofl/Gasho's apps/daemon/test/managed.test.ts:69,
// 93 and 625 (D in Gasho.Daemon#31's list of scenes): read by the other gasho-daemon, which goes on with them. The
// original calls ManagedSessions; here the first gasho-daemon starts sessions from Gasho (or, for the form of
// gasho-daemon 0.10, finds them in its file), and the second takes over the sessions whose Claude Code still runs, in
// the terminals the first started, as after an update.
import fs from "node:fs";
import type { Daemon } from "../../parity/lib/daemon.ts";
import { compat, type Stage } from "../lib/compat.ts";
import { asleep, keep, knownModels, managedFile, until } from "../lib/sessions.ts";

type Saved = { sessionId: string; pid: number };
const saved = (d: Daemon) => JSON.parse(fs.readFileSync(managedFile(d), "utf8")) as Saved[];

compat("managed.test.ts:69", "sessions in zellij (from gasho-daemon 0.10 and before) are read and saved the way those daemons save them, by either", {
  // Hibernated, so that they are kept without a zellij on this machine: one in the form of gasho-daemon 0.10, one now.
  setup: ({ d, s }) => {
    s.secret("33333333-2222-3333-4444-555555555555", "<old>");
    s.secret("44444444-2222-3333-4444-555555555555", "<now>");
    knownModels(d);
    const { terminal: _, ...old } = asleep(d, "33333333-2222-3333-4444-555555555555", "古い");
    keep(d, [{ ...old, zellijSession: "gasho-old-ab12" }, asleep(d, "44444444-2222-3333-4444-555555555555", "新しい", { terminal: "gasho-new-cd34" })]);
  },
  write: async (st) => {
    await st.up();
    await st.s.settle(2000);
  },
  compared: (d) => [managedFile(d)],
  fixture: true,
  read: async (st) => {
    await st.up();
    await st.s.settle(2000);
    await st.down();
    st.s.file(managedFile(st.d));
  },
});

/** Sessions started from Gasho in `<dir>/work`, one per name: their ids, kept in `vars` as name → id. */
async function launched(st: Stage, ...names: string[]): Promise<void> {
  for (const name of names) st.vars[name] = await st.s.launched(st.d, st.c!, name);
}

/** The read part's start: the sessions' ids named, and gasho-daemon started. */
async function upWith(st: Stage, ...names: string[]): Promise<void> {
  names.forEach((name, i) => st.s.secret(st.vars[name] ?? "", `<session-${i + 1}>`));
  await st.up();
  await st.s.settle(2000);
}

compat("managed.test.ts:93", "the sessions the other gasho-daemon started are taken over, but one whose Claude Code has ended; the file stays private", {
  setup: ({ d }) => knownModels(d),
  write: async (st) => {
    await st.up();
    await launched(st, "x", "y");
  },
  compared: (d) => [managedFile(d)],
  read: async (st) => {
    const { s, d } = st;
    // x's Claude Code ended while no gasho-daemon ran.
    const x = saved(d).find((m) => m.sessionId === st.vars.x);
    if (x) process.kill(x.pid, "SIGKILL");
    await upWith(st, "x", "y");
    // y goes on: what it is sent is typed into the terminal the first gasho-daemon started, in order.
    const y = st.vars.y ?? "";
    await st.c!.command({ type: "session.input", sessionId: y, text: "one" }, 30_000);
    await d.typed("one");
    await until(st.c!, y, (r) => r?.status === "idle");
    await st.c!.command({ type: "session.input", sessionId: y, text: "two" }, 30_000);
    await d.typed("two");
    await s.settle(2000);
    await st.down();
    s.file(managedFile(d));
  },
});

compat("managed.test.ts:625", "a session's name, and the session a fork was made from and when, are kept by the other gasho-daemon", {
  setup: ({ d }) => knownModels(d),
  write: async (st) => {
    const c = await st.up();
    await launched(st, "x");
    const x = st.vars.x ?? "";
    await c.command({ type: "session.input", sessionId: x, text: "最初の指示" }, 30_000);
    await st.s.settle(1500);
    const r = (await c.command({ type: "session.fork", sessionId: x }, 60_000)) as { result: { sessionId?: string } };
    st.vars.fork = r.result.sessionId ?? "";
    await st.s.settle(1500);
    await c.command({ type: "session.rename", sessionId: st.vars.fork, name: "新しい名前" }, 30_000);
    await st.s.settle(2000);
  },
  compared: (d) => [managedFile(d)],
  read: async (st) => {
    await upWith(st, "x", "fork");
    // Renamed again by the second: the name it was given by the first is the one before.
    await st.c!.command({ type: "session.rename", sessionId: st.vars.fork ?? "", name: "もう一度" }, 30_000);
    await st.d.typed("/rename もう一度");
    await st.s.settle(2000);
    await st.down();
    st.s.file(managedFile(st.d));
  },
});

