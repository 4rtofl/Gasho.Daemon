// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// register, doctor, install, service install, update, version: with a fake systemctl (on PATH) and a fake releases
// server, everything under the scene's temporary HOME.
import fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import type { Daemon } from "../lib/daemon.ts";
import { type Scene, scenario } from "../lib/scenario.ts";

/** systemctl and loginctl that only write what they are run with, first on PATH. */
function fakeSystem(d: Daemon): Record<string, string> {
  const bin = path.join(d.dir, "system-bin");
  fs.mkdirSync(bin, { recursive: true });
  for (const name of ["systemctl", "loginctl", "systemd-run", "launchctl", "journalctl"]) {
    fs.writeFileSync(path.join(bin, name), `#!/bin/sh\necho "${name} $*" >> "${path.join(d.dir, "system.log")}"\ncase "$*" in *is-active*) echo active ;; *Linger*) echo Linger=yes ;; esac\nexit 0\n`, { mode: 0o755 });
  }
  return { PATH: `${bin}:${d.env.PATH}`, GASHO_DAEMON_HOME: path.join(d.dir, "installed") };
}

const systemLog = (s: Scene, d: Daemon) => {
  const file = path.join(d.dir, "system.log");
  s.fact("system commands", fs.existsSync(file) ? fs.readFileSync(file, "utf8").replaceAll(os.userInfo().username, "<user>").split("\n").filter(Boolean) : []);
};

async function releases(s: Scene, answers: Record<string, [number, string]>): Promise<string> {
  const asked: string[] = [];
  const server = http.createServer((req, res) => {
    asked.push(req.url ?? "");
    const [code, body] = answers[req.url ?? ""] ?? [404, "not found"];
    res.writeHead(code, { "content-type": "application/json" });
    res.end(body);
  });
  await new Promise<void>((r) => server.listen(0, "127.0.0.1", r));
  const port = (server.address() as { port: number }).port;
  s.secret(`127.0.0.1:${port}`, "<releases>");
  s.afterwards(() => {
    server.close();
  });
  return `http://127.0.0.1:${port}`;
}

const manifest = (version: string) => JSON.stringify({ version, platforms: {} });

scenario("lifecycle:doctor", "doctor with nothing set up, then with hooks installed and the daemon running", async (s) => {
  const d = await s.daemon();
  await s.cli(d, ["doctor"], { env: fakeSystem(d) });
  await s.cli(d, ["hooks", "install"]);
  await s.cli(d, ["doctor"], { env: fakeSystem(d) });
  const r = await s.connected();
  await r.d.cli(["hooks", "install"]);
  await s.cli(r.d, ["doctor"], { env: fakeSystem(r.d) });
}, { timeout: 180_000 });

scenario("lifecycle:service", "service print, service install with a fake systemctl, and what it wrote", async (s) => {
  const d = await s.daemon();
  const env = fakeSystem(d);
  await s.cli(d, ["service", "print"], { env });
  await s.cli(d, ["service", "install"], { env });
  await s.cli(d, ["service", "bogus"], { env });
  s.file(path.join(d.dir, "config", "systemd", "user", "gasho-daemon.service"));
  systemLog(s, d);
}, { timeout: 180_000 });

scenario("lifecycle:install", "install this release in a folder of its own, with a fake systemctl, twice, and with a bad server", async (s) => {
  const d = await s.daemon();
  const env = fakeSystem(d);
  await s.cli(d, ["install"], { env });
  await s.cli(d, ["install"], { env });
  await s.cli(d, ["install", "--server", "http://8.8.8.8", "--code", "ABCD-EFGH"], { env });
  await s.cli(d, ["install", "--server"], { env });
  await s.cli(d, ["install", "--bogus"], { env });
  const root = env.GASHO_DAEMON_HOME!;
  s.fact("installed", fs.existsSync(root) ? fs.readdirSync(root, { recursive: true }).map(String).filter((f) => !f.includes("claude-plugin/")).sort() : []);
  s.file(path.join(d.dir, "config", "systemd", "user", "gasho-daemon.service"));
  systemLog(s, d);
}, { timeout: 180_000 });

scenario("lifecycle:register", "register: a code taken and refused, an http URL, missing arguments, the code from the environment", async (s) => {
  const g = await s.gasho();
  const d = await s.daemon();
  await s.cli(d, ["register"]);
  await s.cli(d, ["register", "--server", g.url]);
  await s.cli(d, ["register", "--server", "http://8.8.8.8", "--code", "ABCD-EFGH"]);
  await s.cli(d, ["register", "--server", "ftp://x", "--code", "ABCD-EFGH"]);
  await s.cli(d, ["register", "--server", g.url, "--code", "ABCD-EFGH", "--name", "box"]);
  await s.cli(d, ["register", "--server", g.url, "--code", "ZZZZ-ZZZZ"]);
  await s.cli(d, ["register", "--server", g.url, "--name", "again"], { env: { GASHO_CODE: "ABCD-EFGH" } });
  s.file(d.env.GASHO_DAEMON_CONFIG!);
}, { timeout: 120_000 });

scenario("lifecycle:update", "update with no daemon running, and with one that no service runs: versions asked for, refused", async (s) => {
  const base = await releases(s, { "/latest.json": [200, manifest("99.0.0")], "/99.0.0/manifest.json": [200, manifest("99.0.0")] });
  const env = { GASHO_DAEMON_RELEASES: base };
  const d = await s.daemon();
  await s.cli(d, ["update"], { env });
  await s.cli(d, ["update", "not-a-version"], { env });
  await s.cli(d, ["update", "1.2.3", "extra"], { env });
  const r = await s.connected({ env });
  await s.cli(r.d, ["update"], { env });
  await s.cli(r.d, ["update", "99.0.0"], { env });
  await s.cli(r.d, ["update", "0.0.1"], { env });
  await r.c.command({ type: "daemon.update", version: "99.0.0" }, 60_000);
  await r.c.command({ type: "daemon.update", version: "nope" }, 60_000);
  await s.settle(3000);
}, { timeout: 180_000 });

scenario("lifecycle:update-check", "the latest release told: newer, older and none", async (s) => {
  for (const [name, answers] of [["older", { "/latest.json": [200, manifest("0.0.1")] }], ["none", {}], ["broken", { "/latest.json": [500, "oops"] }]] as [string, Record<string, [number, string]>][]) {
    const base = await releases(s, answers);
    const r = await s.connected({ env: { GASHO_DAEMON_RELEASES: base } });
    s.fact("case", name);
    await s.cli(r.d, ["update"], { env: { GASHO_DAEMON_RELEASES: base } });
    await r.d.dispose();
  }
}, { timeout: 180_000 });
