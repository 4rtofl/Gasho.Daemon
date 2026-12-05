// The registration (daemon.json) and the daemon's own settings beside it (daemon.env), from 4rtofl/Gasho's
// apps/daemon/test/hub-client.test.ts:17 (D in Gasho.Daemon#31's list of scenes): saved for this user only and read
// back, also by the other gasho-daemon. The original calls saveCredentials and loadCredentials; here `register` writes
// it, and the other gasho-daemon connects with it, registers again over it, and reads it when it lacks a part.
import fs from "node:fs";
import path from "node:path";
import { compat } from "../lib/compat.ts";

compat("hub-client.test.ts:17", "the registration is saved for this user only and read back by the other gasho-daemon", {
  register: false,
  // daemon.env is written by hand (neither gasho-daemon writes it), and read by every command.
  setup: ({ d, s }) => {
    s.secret("secret-of-the-hooks", "<hook-secret>");
    fs.mkdirSync(d.stateDir, { recursive: true, mode: 0o700 });
    fs.writeFileSync(path.join(d.stateDir, "daemon.env"), "# the hooks' secret\nGASHO_HOOK_SECRET=secret-of-the-hooks\n", { mode: 0o600 });
  },
  write: async (st) => {
    await st.register();
  },
  compared: (d) => [d.credentials],
  kept: (d) => [path.join(d.stateDir, "daemon.env")],
  fixture: true,
  read: async (st) => {
    const { s, d } = st;
    // It connects with what was saved (hello, in the setup), and takes the hooks' secret from daemon.env.
    await st.up();
    await s.hook(d, { hook_event_name: "Stop", session_id: "s1" });
    await s.hook(d, { hook_event_name: "Stop", session_id: "s1" }, { headers: { "x-gasho-secret": "secret-of-the-hooks" } });
    await st.down();
    // Saved again over a file that others could read, it is made private again.
    fs.chmodSync(d.credentials, 0o644);
    await st.register();
    s.file(d.credentials);
    // Without its name, it is read as one with an empty name; without its token, it says to register again.
    const saved = JSON.parse(fs.readFileSync(d.credentials, "utf8")) as Record<string, unknown>;
    fs.writeFileSync(d.credentials, JSON.stringify({ ...saved, name: undefined }));
    await st.up();
    await st.down();
    fs.writeFileSync(d.credentials, JSON.stringify({ server: saved.server, machineId: saved.machineId }));
    await s.cli(d, ["run"]);
  },
});
