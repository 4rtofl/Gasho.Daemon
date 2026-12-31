// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The screen tools of the Senjus: the Gasho server tells of them, a session is given the tools, and the calls go through
// the daemon (who may, what is asked of the person, what the Gasho server is sent, and what the tool answers).
import type { Connection } from "../lib/gasho.ts";
import { init, mcp, rpc, tool } from "../lib/mcp.ts";
import { type Scene, scenario } from "../lib/scenario.ts";
import { mcpOf } from "../lib/sessionmcp.ts";

const device = (id: string, over: Record<string, unknown> = {}) => ({ id, name: `senju ${id}`, connected: true, version: "1.0.0", platform: "x11", screens: [{ id: "main", width: 1280, height: 800, primary: true }], commands: ["screenshot", "zoom", "click", "type_text", "key", "scroll", "move", "drag"], policy: "ask", ...over });
const DEVICES = [device("d1"), device("d2", { stopped: true }), device("d3", { needsHuman: "lock" }), device("d4", { connected: false }), device("d5", { policy: "off" }), device("d6", { policy: "operate" }), device("d7", { policy: "view" })];

async function setup(s: Scene) {
  const { d, c, g } = await s.connected();
  s.condensed = true;
  c.send({ type: "senju", devices: DEVICES });
  await s.settle(1000);
  c.answering.set("screen.request", (m) => {
    const command = m.command as { type: string };
    c.send({ type: "screen.result", requestId: m.requestId, result: command.type === "screenshot" || command.type === "zoom" ? { image: { data: "aGVsbG8=", mime: "image/png", width: 1280, height: 800 }, text: "shot" } : { text: `did ${command.type}` } });
  });
  const id = await s.launched(d, c, "one");
  return { d, c, g, id };
}

async function call(s: Scene, d: Awaited<ReturnType<typeof setup>>["d"], c: Connection, messages: unknown[], decision?: string, sessionId?: string) {
  const server = mcpOf(d);
  s.fact("server", server && { args: server.args, env: Object.keys(server.env).sort() });
  const run = mcp(s, d, ["--tools", "screen"], messages, server?.env ?? {});
  if (decision) {
    const ask = (await c.next((m) => m.type === "sessions" && JSON.stringify(m).includes('"permissionRequests"'), 20_000).catch(() => undefined)) as { sessions?: { sessionId: string; permissionRequests?: { id: string }[] }[] } | undefined;
    const request = ask?.sessions?.find((x) => x.sessionId === sessionId)?.permissionRequests?.[0];
    await c.command({ type: "permission.answer", sessionId, permissionId: request?.id ?? "none", decision }, 30_000);
  }
  await run;
  await s.settle(1500);
}

scenario("senju:devices", "screen_devices and the refusals: unknown device, stopped, needs a human, off, not connected, bad arguments", async (s) => {
  const { d, c } = await setup(s);
  await call(s, d, c, [init(), rpc(1, "tools/list"), tool(2, "screen_devices", {}), tool(3, "screen_screenshot", { device: "nope" }), tool(4, "screen_screenshot", { device: "d2" }), tool(5, "screen_screenshot", { device: "d3" }), tool(6, "screen_screenshot", { device: "d4" }), tool(7, "screen_screenshot", { device: "d5" }), tool(8, "screen_screenshot", {}), tool(9, "screen_click", { device: "d6", x: -1, y: 5 }), tool(10, "screen_click", { device: "d6" }), tool(11, "screen_type_text", { device: "d6", text: "" }), tool(12, "screen_screenshot", { device: "d6", screen: "nope" })]);
}, { timeout: 180_000 });

scenario("senju:free", "policy operate and view: the calls go without asking, one of each kind", async (s) => {
  const { d, c } = await setup(s);
  await call(s, d, c, [tool(1, "screen_screenshot", { device: "d6" }), tool(2, "screen_zoom", { device: "d6", x: 1, y: 2, width: 10, height: 10 }), tool(3, "screen_click", { device: "d6", x: 10, y: 20, button: "right", count: 2 }), tool(4, "screen_type_text", { device: "d6", text: "こんにちは" }), tool(5, "screen_key", { device: "d6", keys: "ctrl+a", count: 3 }), tool(6, "screen_scroll", { device: "d6", x: 1, y: 1, dx: 0, dy: -3 }), tool(7, "screen_move", { device: "d6", x: 3, y: 4 }), tool(8, "screen_drag", { device: "d6", x: 1, y: 2, toX: 3, toY: 4 }), tool(9, "screen_drag", { device: "d6", x: 1, y: 2 }), tool(10, "screen_wait", { device: "d6", seconds: 1 }), tool(11, "screen_screenshot", { device: "d7" })]);
}, { timeout: 180_000 });

for (const decision of ["allow", "always", "deny"]) {
  scenario(`senju:ask-${decision}`, `a device that asks: the answer ${decision}, then the same call again`, async (s) => {
    const { d, c, id } = await setup(s);
    await call(s, d, c, [tool(1, "screen_screenshot", { device: "d1" })], decision, id);
    await call(s, d, c, [tool(2, "screen_screenshot", { device: "d1" })], decision === "deny" ? undefined : "allow", id);
    await c.command({ type: "screen.grant", sessionId: id, device: "d1", level: "view" }, 30_000);
    await c.command({ type: "screen.revoke", sessionId: id, device: "d1" }, 30_000);
    await s.settle(1500);
  }, { timeout: 200_000 });
}
