// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Gasho's MCP server (`gasho-daemon mcp`): the protocol, the tools each set of --tools gives, the checks of the figures
// (visuals), of the steps and of the G2RUSL cards, and what the screen and orchestration tools answer without a daemon
// to reach. The daemon's own side of those is in senju.ts and orchestration.ts.
import fs from "node:fs";
import path from "node:path";
import { REPO } from "../lib/impl.ts";
import { init, mcp, rpc, tool } from "../lib/mcp.ts";
import { scenario } from "../lib/scenario.ts";

const ALL = "visuals,steps,screen,table,g2rusl,orchestration";

scenario("mcp:protocol", "initialize with each version, ping, unknown methods, notifications, batches and broken lines", async (s) => {
  const d = await s.daemon();
  await mcp(s, d, ["--tools", "visuals,steps"], [
    init(1, "2025-11-25"),
    init(2, "2025-06-18"),
    init(3, "2025-03-26"),
    init(4, "2024-11-05"),
    init(5, "1999-01-01"),
    rpc(6, "initialize"),
    { jsonrpc: "2.0", method: "notifications/initialized" },
    rpc(7, "ping"),
    rpc(8, "resources/list"),
    "not json",
    "[1,2]",
    [rpc(9, "ping"), { jsonrpc: "2.0", method: "notifications/x" }, rpc(10, "nope")],
    "[]",
    "[{\"jsonrpc\":\"2.0\",\"method\":\"n\"}]",
    "5",
    "\"x\"",
    { jsonrpc: "2.0", id: 11 },
    { jsonrpc: "2.0", id: 12, result: {} },
    { jsonrpc: "2.0", id: 13, error: { code: 1, message: "m" } },
    { jsonrpc: "2.0", id: "str", method: "ping" },
    { jsonrpc: "2.0", id: null, method: "ping" },
    "",
    "   ",
    tool(14, "nope"),
    rpc(15, "tools/call"),
  ]);
});

scenario("mcp:tools", "tools/list and initialize's instructions for each --tools", async (s) => {
  const d = await s.daemon();
  s.condensed = true;
  const sets: string[][] = [[], ["--tools", ""], ["--tools=visuals"], ["--tools", "steps"], ["--tools", "screen"], ["--tools", "table"], ["--tools", "visuals,table"], ["--tools", "g2rusl"], ["--tools", "orchestration"], ["--tools", ALL], ["--tools", " visuals , steps ,unknown"]];
  for (const args of sets) await mcp(s, d, args, [init(1), rpc(2, "tools/list"), tool(3, "set_steps", { steps: [{ title: "a", status: "pending" }] })]);
});

scenario("mcp:guides", "visual_guide for every part and every thing to show, with and without the tables, and g2_guide", async (s) => {
  const d = await s.daemon();
  const about = [undefined, "stat-card", "bar-chart", "donut-chart", "interactive-area-chart", "funnel-chart", "data-table", "比較", "推移", "内訳", "段階", "分布", "値動き", "リポジトリ別の内訳", "nothing-like-it", "", "BAR-CHART"];
  const msgs = about.map((a, i) => tool(i + 1, "visual_guide", a === undefined ? {} : { about: a }));
  await mcp(s, d, ["--tools", "visuals"], msgs);
  await mcp(s, d, ["--tools", "visuals,table"], msgs);
  await mcp(s, d, ["--tools", "g2rusl"], [tool(1, "g2_guide", {})]);
});

/** The gasho-ui blocks of the mock's scenario of figures (each component, and one that is wrong). */
function figureBlocks(): string[] {
  const text = fs.readFileSync(path.join(REPO, "daemon/src/mock_agents/scenarios/figures.md"), "utf8");
  return [...text.matchAll(/```gasho-ui\n([\s\S]*?)```/g)].map((m) => m[1]!);
}

/** Wrong forms of a valid block, one of each kind, made the same way every run. */
function broken(block: string): string[] {
  const v = JSON.parse(block) as Record<string, unknown>;
  const out: unknown[] = [
    { ...v, component: "nope" },
    { ...v, component: undefined },
    { ...v, v: 2 },
    { ...v, v: undefined },
    { ...v, title: 5 },
    { ...v, title: "" },
    { ...v, title: "長い題".repeat(80) },
    { ...v, extra: true },
    { ...v, caption: ["x"] },
    { ...v, source: 1 },
    { ...v, format: "percent" },
    { ...v, format: { style: "nope" } },
    { ...v, data: [] },
    { ...v, data: "x" },
    { ...v, data: null },
  ];
  const data = (v.data ?? v) as Record<string, unknown>;
  for (const [key, value] of Object.entries(data)) {
    if (!Array.isArray(value)) continue;
    const at = (next: unknown) => (v.data ? { ...v, data: { ...data, [key]: next } } : { ...v, [key]: next });
    out.push(at([]), at(value.slice(0, 1)), at(Array.from({ length: 200 }, (_, i) => value[i % value.length])), at([...value, null]), at([...value, { nope: 1 }]));
    const first = value[0];
    if (first && typeof first === "object") {
      for (const [k, x] of Object.entries(first as Record<string, unknown>)) {
        out.push(at([{ ...(first as object), [k]: typeof x === "number" ? "x" : 5 }, ...value.slice(1)]));
        out.push(at([{ ...(first as object), [k]: undefined }, ...value.slice(1)]));
        if (typeof x === "number") out.push(at([{ ...(first as object), [k]: -x - 1 }, ...value.slice(1)]), at([{ ...(first as object), [k]: 1e18 }, ...value.slice(1)]));
      }
    }
  }
  return out.map((o) => JSON.stringify(o));
}

scenario("mcp:visual-check-figures", "visual_check of a block of each component, and of each kind of wrong form of it", async (s) => {
  const d = await s.daemon();
  s.condensed = true;
  const blocks = figureBlocks();
  s.fact("blocks", blocks.length);
  const good = blocks.flatMap((b) => [b, "```gasho-ui\n" + b + "```"]);
  let n = 0;
  const call = (block: string) => tool(++n, "visual_check", { block });
  await mcp(s, d, ["--tools", "visuals,table"], good.map(call));
  await mcp(s, d, ["--tools", "visuals"], good.map(call));
  const wrong: string[] = [];
  for (const b of blocks) {
    try {
      wrong.push(...broken(b));
    } catch {
      wrong.push(b);
    }
  }
  s.fact("wrong", wrong.length);
  await mcp(s, d, ["--tools", "visuals,table"], wrong.map(call));
  await mcp(s, d, ["--tools", "visuals"], ["", "{", "null", "[]", "{}", "1", "\"x\"", "```json\n{}\n```", "  \n{}\n  "].map(call).concat([tool(9001, "visual_check"), tool(9002, "visual_check", { block: {} })]));
});

scenario("mcp:set-steps", "set_steps with every kind of accepted and refused input", async (s) => {
  const d = await s.daemon();
  const step = (title: unknown, status: unknown) => ({ title, status });
  const inputs: unknown[] = [
    undefined,
    {},
    { steps: [] },
    { steps: "x" },
    { steps: [step("a", "in_progress"), step("b", "pending")] },
    { steps: [step("a", "completed"), step("b", "completed")] },
    { steps: [step("  前後の空白  ", "in_progress")] },
    { steps: [step("a", "in_progress"), step("b", "in_progress"), step("c", "in_progress")] },
    { steps: [step("", "pending"), step("   ", "pending"), step(1, "pending"), { status: "pending" }] },
    { steps: [step("a", "done"), step("b", 1), { title: "c" }, "x", null, []] },
    { steps: Array.from({ length: 60 }, (_, i) => step(`s${i}`, i === 3 ? "in_progress" : "pending")) },
    { steps: [step("長".repeat(500), "pending")] },
  ];
  await mcp(s, d, ["--tools", "steps"], inputs.map((i, n) => tool(n + 1, "set_steps", i)));
});

const g2Dir = path.join(REPO, "g2rusl/fixtures");
const g2Files = (dir: string) => fs.readdirSync(dir).filter((f) => f.endsWith(".g2")).sort().map((f) => fs.readFileSync(path.join(dir, f), "utf8"));
const g2Check = (sources: string[]) => sources.map((source, i) => tool(i + 1, "g2_check", { source }));

for (const [name, dir] of [["good", path.join(g2Dir, "good")], ["agents", path.join(g2Dir, "agents")], ["mock", path.join(REPO, "daemon/src/mock_agents/scenarios")]] as const) {
  scenario(`mcp:g2-check-${name}`, `g2_check of every card of ${name}`, async (s) => {
    const d = await s.daemon();
    s.condensed = true;
    await mcp(s, d, ["--tools", "g2rusl"], g2Check(g2Files(dir)));
  });
}

scenario("mcp:g2-check-bad", "g2_check of every wrong text of the fixtures, and of odd input", async (s) => {
  const d = await s.daemon();
  s.condensed = true;
  const bad = JSON.parse(fs.readFileSync(path.join(g2Dir, "bad.json"), "utf8")) as { source: string }[];
  s.fact("cases", bad.length);
  await mcp(s, d, ["--tools", "g2rusl"], [...g2Check(bad.map((b) => b.source)), tool(9001, "g2_check"), tool(9002, "g2_check", { source: 1 }), tool(9003, "g2_check", { source: "<Card title=\"t\">\n" + "  <Text>a</Text>\n".repeat(2000) + "</Card>\n" })]);
});

scenario("mcp:no-daemon", "the screen and orchestration tools without a session's key, and with a socket nobody answers", async (s) => {
  const d = await s.daemon();
  const calls = [tool(1, "screen_devices", {}), tool(2, "screen_screenshot", { device: "x" }), tool(3, "orchestration_roster", {}), tool(4, "orchestration_delegate", { tasks: [] }), tool(5, "orchestration_collect", {})];
  await mcp(s, d, ["--tools", "screen,orchestration"], calls);
  await mcp(s, d, ["--tools", "screen,orchestration"], calls, { GASHO_SCREEN_KEY: "k", GASHO_SCREEN_SOCKET: path.join(d.dir, "none.sock") });
});
