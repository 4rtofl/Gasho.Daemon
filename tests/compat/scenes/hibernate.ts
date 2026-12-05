// A hibernated session and the inputs kept for it (managed.json), from 4rtofl/Gasho's
// apps/daemon/test/hibernate.test.ts:140 and 586 (D in Gasho.Daemon#31's list of scenes; 1126 is the scene
// tokens.test.ts:201): what the first gasho-daemon saved of it, read by the second, which brings the session back and
// types what was kept, once. The original calls ManagedSessions; here the session starts in managed.json as gasho-daemon
// saves it (as the parity tests' hibernate scenes start it: it hibernates only after an hour without activity), the
// first gasho-daemon is sent inputs for it while its Claude Code cannot come back, and the second brings it back.
import type { Daemon } from "../../parity/lib/daemon.ts";
import { compat, type Stage } from "../lib/compat.ts";
import { append, asleep, HOUR, keep, knownModels, managedFile, reply, transcriptOf, until } from "../lib/sessions.ts";

const SID = "11111111-2222-3333-4444-555555555555";
const NAME = "眠るセッション";

/** The session, hibernated an hour ago, with its transcript written hours ago. */
function setup({ d, s }: Stage): void {
  s.secret(SID, "<session>");
  knownModels(d);
  keep(d, [asleep(d, SID, NAME)]);
  append(d, SID, reply("a1", 5 * HOUR));
}

const input = (st: Stage, text: string) => st.c!.command({ type: "session.input", sessionId: SID, text }, 60_000);
/** Hibernated, and saying why it did not come back. */
const notBack = (st: Stage) => until(st.c!, SID, (r) => r?.hibernation === "hibernated" && r.resumeError !== undefined);

/** The second gasho-daemon brings the session back, and types what was kept for it. */
async function brought(st: Stage, ...typed: string[]): Promise<void> {
  const { s, d } = st;
  const c = await st.up();
  await c.command({ type: "session.wake", sessionId: SID }, 30_000);
  for (const text of typed) await d.typed(text);
  await until(c, SID, (r) => r !== undefined && r.hibernation === undefined && r.status === "idle");
  await s.settle(3000);
  await st.down();
  s.file(managedFile(d));
}

const files = (d: Daemon) => [managedFile(d)];

compat("hibernate.test.ts:140", "what waits for a hibernated session is saved with it, and the other gasho-daemon types it once the session is back", {
  setup,
  write: async (st) => {
    // Its Claude Code cannot start: the input waits for it, and so does its new name.
    st.d.claude({ exitAtOnce: 1 });
    await st.up();
    await input(st, "続きを");
    await notBack(st);
    await st.c!.command({ type: "session.rename", sessionId: SID, name: "新しい名前" }, 30_000);
    await st.s.settle(2000);
    st.d.claude({ exitAtOnce: undefined, dieOnPaste: undefined });
  },
  compared: files,
  kept: (d) => [transcriptOf(d, SID)],
  fixture: true,
  read: (st) => brought(st, "続きを", "/rename 新しい名前"),
});

compat("hibernate.test.ts:586", "inputs kept while they were being typed stay saved, and the other gasho-daemon types each once", {
  setup,
  write: async (st) => {
    // Brought back, its Claude Code ends as soon as the input is pasted, before it was taken: it is hibernated again,
    // with the input. A second input waits, as its Claude Code cannot start.
    st.d.claude({ dieOnPaste: true });
    await st.up();
    await input(st, "預けた発言");
    await notBack(st);
    await st.s.settle(2000);
    st.d.claude({ exitAtOnce: 1 });
    await input(st, "次の発言");
    await st.s.settle(3000);
    st.d.claude({ exitAtOnce: undefined, dieOnPaste: undefined });
  },
  compared: files,
  kept: (d) => [transcriptOf(d, SID)],
  fixture: true,
  read: (st) => brought(st, "預けた発言", "次の発言"),
});
