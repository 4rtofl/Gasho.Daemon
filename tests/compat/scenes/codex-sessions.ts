// The sessions of Codex gasho-daemon keeps (codex-threads.json), from 4rtofl/Gasho's
// apps/daemon/test/codex-sessions.test.ts:429 (D in Gasho.Daemon#31's list of scenes): after a restart into the other
// gasho-daemon, they are loaded again from the file. The original makes CodexSessions again on the same file; here the
// first gasho-daemon starts a session of Codex from Gasho, and the second loads its thread from the scene's fake
// app-server (the parity tests' lib/codex.ts), which by then says Codex is working on it.
import fs from "node:fs";
import path from "node:path";
import { AppServer, FAKE_CODEX, THREAD } from "../../parity/lib/codex.ts";
import type { Scene } from "../../parity/lib/scenario.ts";
import { compat } from "../lib/compat.ts";
import { knownModels, until } from "../lib/sessions.ts";

const servers = new Map<Scene, AppServer>();

compat("codex-sessions.test.ts:429", "after a restart into the other gasho-daemon, the sessions of Codex are loaded again from the file", {
  env: () => ({ GASHO_CODEX_BIN: FAKE_CODEX }),
  setup: (st) => {
    knownModels(st.d);
    servers.set(st.s, AppServer.for(st.s, st.d));
    fs.mkdirSync(path.join(st.d.dir, "work"), { recursive: true });
  },
  write: async (st) => {
    const c = await st.up();
    await c.command({ type: "session.launch", agent: "codex", cwd: path.join(st.d.dir, "work"), name: "続きの作業" }, 60_000);
    await until(c, THREAD, (r) => r?.name === "続きの作業");
    await st.s.settle(1500);
  },
  compared: (d) => [path.join(d.stateDir, "codex-threads.json")],
  fixture: true,
  read: async (st) => {
    const server = servers.get(st.s)!;
    // Codex is working on it by now.
    server.status = { type: "active", activeFlags: [] };
    server.handlers.set("thread/turns/list", () => ({ data: [{ id: "turn-7", status: "inProgress" }], nextCursor: null }));
    // Loaded as it starts (shown busy in what it sends on connecting).
    const c = await st.up();
    await c.command({ type: "session.interrupt", sessionId: THREAD }, 30_000);
    await st.s.settle(1500);
    await st.down();
    st.s.file(path.join(st.d.stateDir, "codex-threads.json"));
  },
});
