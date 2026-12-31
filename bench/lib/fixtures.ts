// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Made-up inputs: conversations of Claude Code, and a git repository.
import { execFileSync } from "node:child_process";
import { randomUUID } from "node:crypto";
import fs from "node:fs";
import path from "node:path";

/** Claude Code's folder name for a working folder. */
export const projectDir = (cwd: string) => cwd.replace(/[^A-Za-z0-9]/g, "-");

/** The lines of a conversation of about `bytes`. */
export function conversation(sessionId: string, cwd: string, bytes: number): string {
  const lines: string[] = [];
  let size = 0;
  let parent: string | null = null;
  const text = "計測のための作り物の会話です。The quick brown fox jumps over the lazy dog. `code` と **強調** も混ぜます。\n".repeat(12);
  for (let i = 0; size < bytes; i++) {
    const uuid = randomUUID();
    const timestamp = new Date(1_700_000_000_000 + i * 1000).toISOString();
    const base = { parentUuid: parent, sessionId, cwd, uuid, timestamp, userType: "external", isSidechain: false, version: "2.1.345" };
    const line = JSON.stringify(
      i % 2 === 0
        ? { ...base, type: "user", message: { role: "user", content: `${i} 番目の指示です。\n${text}` } }
        : {
            ...base,
            type: "assistant",
            message: {
              id: `msg_${i}`,
              role: "assistant",
              model: "claude-sonnet-5-6",
              content: [{ type: "text", text: `${i} 番目の返事です。\n${text}` }],
              usage: { input_tokens: 10, output_tokens: 200, cache_read_input_tokens: 1000, cache_creation_input_tokens: 0 },
            },
          },
    );
    lines.push(line);
    size += Buffer.byteLength(line) + 1;
    parent = uuid;
  }
  return `${lines.join("\n")}\n`;
}

export function writeConversation(claudeDir: string, cwd: string, sessionId: string, bytes: number): string {
  const dir = path.join(claudeDir, "projects", projectDir(cwd));
  fs.mkdirSync(dir, { recursive: true });
  const file = path.join(dir, `${sessionId}.jsonl`);
  fs.writeFileSync(file, conversation(sessionId, cwd, bytes));
  return file;
}

/** A repository in `dir` with `commits` commits, a few branches and uncommitted changes. */
export function repository(dir: string, commits = 500): void {
  const env = { PATH: "/usr/bin:/bin", HOME: dir, GIT_CONFIG_NOSYSTEM: "1", GIT_AUTHOR_NAME: "bench", GIT_AUTHOR_EMAIL: "bench@example.invalid", GIT_COMMITTER_NAME: "bench", GIT_COMMITTER_EMAIL: "bench@example.invalid" };
  const git = (args: string[], input?: string) => execFileSync("git", args, { cwd: dir, env, input, stdio: ["pipe", "ignore", "inherit"] });
  fs.mkdirSync(dir, { recursive: true });
  git(["init", "-q", "-b", "main"]);
  let stream = "";
  const data = (s: string) => `data ${Buffer.byteLength(s)}\n${s}\n`;
  for (let i = 1; i <= commits; i++) {
    const branch = i % 50 === 0 ? `b${i / 50}` : "main";
    stream += `commit refs/heads/${branch}\nmark :${i}\ncommitter bench <bench@example.invalid> ${1_700_000_000 + i} +0000\n${data(`commit ${i}`)}`;
    // A branch starts at the last commit of main.
    if (branch !== "main") stream += `from :${i - 1}\n`;
    stream += `M 644 inline src/f${i % 200}.txt\n${data(`line ${i}\n`.repeat(20))}`;
  }
  git(["fast-import", "--quiet"], stream);
  git(["reset", "-q", "--hard", "main"]);
  for (let i = 0; i < 50; i++) fs.appendFileSync(path.join(dir, "src", `f${i}.txt`), "changed\n");
  for (let i = 0; i < 50; i++) fs.writeFileSync(path.join(dir, `new${i}.txt`), "new\n");
}
