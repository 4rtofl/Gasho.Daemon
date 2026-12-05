// The hooks gasho-daemon puts in Claude Code's settings.json, from 4rtofl/Gasho's apps/daemon/test/hooks.test.ts:64 (D
// in Gasho.Daemon#31's list of scenes): `hooks install` keeps the other settings and hooks, and does not put its own
// twice, also over what the other gasho-daemon put there. The original calls installHooks twice; here each gasho-daemon
// runs `hooks install` once.
import fs from "node:fs";
import path from "node:path";
import type { Daemon } from "../../parity/lib/daemon.ts";
import { compat, type Stage } from "../lib/compat.ts";

const settings = (d: Daemon) => path.join(d.home, ".claude", "settings.json");

/** `hooks install`, recorded; the backup it writes beside the file is named after when it was written. */
async function install(st: Stage): Promise<void> {
  const { s, d } = st;
  const before = new Set(fs.readdirSync(path.dirname(settings(d))));
  const r = await d.cli(["hooks", "install"]);
  const backups = fs.readdirSync(path.dirname(settings(d))).filter((f) => !before.has(f) && f.startsWith("settings.json.gasho-backup-"));
  backups.forEach((f, i) => s.secret(f, `settings.json.gasho-backup-<${st.vars.backups ?? "0"}-${i + 1}>`));
  st.vars.backups = String(Number(st.vars.backups ?? "0") + 1);
  s.rec.add("cli", { args: ["hooks", "install"], code: r.code, stdout: r.stdout, stderr: r.stderr });
  for (const f of backups) s.fact("backup", fs.readFileSync(path.join(path.dirname(settings(d)), f), "utf8"));
}

compat("hooks.test.ts:64", "hooks install keeps other settings and hooks, and does not put its own twice over the other gasho-daemon's", {
  setup: ({ d, s }) => {
    s.secret("secret-of-the-hooks", "<hook-secret>");
    d.env.GASHO_HOOK_SECRET = "secret-of-the-hooks";
    // Modes of their own, not the umask's: the recording is the same on any machine.
    fs.mkdirSync(path.dirname(settings(d)), { recursive: true });
    fs.chmodSync(path.dirname(settings(d)), 0o755);
    fs.writeFileSync(settings(d), JSON.stringify({ theme: "dark", hooks: { Stop: [{ hooks: [{ type: "command", command: "echo hi" }] }] } }));
    fs.chmodSync(settings(d), 0o644);
  },
  write: async (st) => {
    await st.d.cli(["hooks", "install"]);
  },
  compared: (d) => [settings(d)],
  fixture: true,
  read: async (st) => {
    await install(st);
    st.s.file(settings(st.d));
  },
});
