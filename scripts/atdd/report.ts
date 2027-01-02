// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What goes into the run's summary. Names, reasons and what the tests say come from the pull request: each is put in so
// that none of it is read as HTML or Markdown.
import fs from "node:fs";
import { spent } from "./cargo.ts";
import { type Kind, kindOf, type Pull } from "./history.ts";

/** As text in HTML. */
export const html = (text: string): string => text.replaceAll("&", "&amp;").replaceAll("<", "&lt;").replaceAll(">", "&gt;");

/** As text in a line, or in a cell of a table. */
export const inline = (text: string): string =>
  html(text.replace(/\s+/g, " ").trim()).replace(/[|`*[\]\\~]/g, (c) => `&#${c.charCodeAt(0)};`);

export const code = (text: string): string => `<code>${inline(text)}</code>`;

/** A text of several lines, folded. */
export function folded(title: string, text: string, most = 3000): string {
  const shown = text.length > most ? `${text.slice(0, most)}\n…（続きは job のログ）` : text;
  return `<details><summary>${title}</summary>\n\n<pre>${html(shown)}</pre>\n\n</details>`;
}

export const table = (head: string[], rows: string[][]): string => [head, head.map(() => "---"), ...rows].map((r) => `| ${r.join(" | ")} |`).join("\n");

/** Writes the summary: the heading, the judgement, and the rest. */
export function summary(heading: string, verdict: string, parts: string[]): void {
  const text = [`## ${heading}`, `**判定：${verdict}**`, `所要時間：${spent()} 秒`, ...parts.filter(Boolean)].join("\n\n");
  if (process.env.GITHUB_STEP_SUMMARY) fs.appendFileSync(process.env.GITHUB_STEP_SUMMARY, `${text}\n`);
  console.log(`${heading}：${verdict}`);
}

/** The reasons for no test (`試験にしない：`) in the pull request's 完了の条件と試験. */
export function reasons(): string[] {
  const file = process.env.GITHUB_EVENT_PATH;
  const body: unknown = file ? JSON.parse(fs.readFileSync(file, "utf8")).pull_request?.body : "";
  const lines = (typeof body === "string" ? body : "").split(/\r?\n/);
  const from = lines.findIndex((l) => /^## 完了の条件と試験\s*$/.test(l));
  if (from < 0) return [];
  const rest = lines.slice(from + 1);
  const to = rest.findIndex((l) => /^#{1,2} /.test(l));
  return rest.slice(0, to < 0 ? undefined : to).flatMap((l) => /^\s*(?:[-*]\s+)?試験にしない：\s*(.+)$/.exec(l)?.[1] ?? []);
}

export const reasoned = (): string => {
  const all = reasons();
  return all.length === 0 ? "" : `PR の本文の「試験にしない」の理由：\n\n${all.slice(0, 20).map((r) => `- ${inline(r.slice(0, 500))}`).join("\n")}`;
};

/** Why there is nothing to look at, when no file is of the workspace's programs or tests. */
export function outside(p: Pull): string | undefined {
  const kinds = new Set<Kind>(p.files.map((f) => kindOf(p.head, f)));
  if (kinds.size === 0) return "対象外（変わったファイルが無い）";
  kinds.delete("document");
  if (kinds.size === 0) return "対象外（文書だけの変更）";
  kinds.delete("other");
  return kinds.size === 0 ? "未対応（Rust のワークスペースの外の変更だけ。スクリプトや workflow の試験は流さない）" : undefined;
}

/** Tells the workflow that the step run has something to do. */
export const goOn = (): void => {
  if (process.env.GITHUB_OUTPUT) fs.appendFileSync(process.env.GITHUB_OUTPUT, "run=true\n");
};
