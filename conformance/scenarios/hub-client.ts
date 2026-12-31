// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Scenarios from 4rtofl/Gasho's apps/daemon/test/hub-client.test.ts (P in Gasho.Daemon#31's list of scenes): the
// registration with the Gasho server, and the connection to it. The test at 17 (the registration file) is D, and the
// one at 39 (the WebSocket address) is R.
import { PAIRED } from "../lib/gasho.ts";
import { scenario } from "../lib/scenario.ts";

scenario("hub-client.test.ts:61", "a registration code is exchanged for this machine's id and token, kept with the Gasho server's address alone", async (s) => {
  const g = await s.gasho();
  g.pair = () => ({ status: 200, body: { ...PAIRED, name: "ubuntu (2)" } });
  const d = await s.daemon();
  s.secret(PAIRED.token, "<machine-token>");
  await s.cli(d, ["register", "--server", `${g.url}/somewhere/`, "--code", "ABCD-EFGH", "--name", "ubuntu"]);
  // The name the Gasho server gave (made unique there) is kept, with the server's address alone.
  s.file(d.credentials);
});

scenario("hub-client.test.ts:74", "a refused registration says the status and the Gasho server's reason, and an answer without a token is refused", async (s) => {
  const g = await s.gasho();
  const d = await s.daemon();
  const answers = [
    { status: 400, body: { error: "invalid or expired code" } },
    { status: 200, body: { deviceId: "m1", name: "ubuntu" } },
    { status: 502, body: "<html>Bad Gateway</html>" },
  ];
  for (const answer of answers) {
    g.pair = () => answer;
    await s.cli(d, ["register", "--server", g.url, "--code", "WRONG", "--name", "ubuntu"]);
  }
  // Nothing is saved.
  s.file(d.credentials);
});

/** A hook event of Claude Code that gasho-daemon passes on as it is, told apart by `n`. */
const hook = (n: number) => ({ session_id: "s1", hook_event_name: "PostToolUse", cwd: "/work", tool_name: "Bash", tool_input: { command: `echo ${n}` } });

scenario("hub-client.test.ts:136", "hook events are kept while not connected and sent once welcomed (the latest 500); other messages are not kept", async (s) => {
  const g = await s.gasho();
  const d = await s.daemon();
  await s.register(d, g);
  d.start();
  // Connected but not welcomed yet: nothing is sent but hello.
  const c = await g.connection(1);
  await c.next("hello");
  await s.hookPortUp(d);
  const answers = new Set<number>();
  for (let n = 0; n < 502; n++) answers.add((await s.hook(d, hook(n), { record: false })).status);
  s.fact("what the hook port answered the 502 hook events", [...answers]);
  s.fact("sent before welcome", c.pending().map((m) => m.type));
  c.send({ type: "welcome" });
  await s.settle(1500);
  // A revoked registration: no connecting again.
  c.close(4001, "revoked");
  await new Promise((r) => setTimeout(r, 2500));
  s.fact("connections", g.connections.length);
});

scenario("hub-client.test.ts:174", "a connection that ends otherwise is made again, with hello again", async (s) => {
  const g = await s.gasho();
  const d = await s.daemon();
  await s.register(d, g);
  d.start();
  const c1 = await g.welcome(1);
  await s.settle(1500);
  c1.close(1011, "restarting");
  await s.hookPortUp(d);
  // Not connected meanwhile: a hook event waits for the next connection.
  await s.hook(d, hook(7));
  const c2 = await g.connection(2, 20_000);
  await c2.next("hello");
  c2.send({ type: "welcome" });
  await s.settle(1500);
  c2.close(4001, "");
  await new Promise((r) => setTimeout(r, 2500));
  s.fact("connections", g.connections.length);
});
