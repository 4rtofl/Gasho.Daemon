// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Scenarios from 4rtofl/Gasho's apps/daemon/test/skills.test.ts (P in Gasho.Daemon#31's list of scenes): what a
// session's Claude Code takes after "/" (session.skills), read from the places Claude Code reads, with its names and
// precedence, and without what it leaves out of its "/" menu. The original calls listSkills with the folders it made;
// here gasho-daemon is asked about sessions in a real worktree (lib/git.ts), with the person's files in the scene's home
// folder (GASHO_CLAUDE_DIR, ~/.claude.json). The test at 85 (frontmatter) is R.
import fs from "node:fs";
import path from "node:path";
import type { Daemon } from "../lib/daemon.ts";
import type { Connection } from "../lib/gasho.ts";
import { commit, git } from "../lib/git.ts";
import { type Scene, scenario } from "../lib/scenario.ts";

function write(file: string, text: string): void {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, text);
}

const skill = (description: string, extra = "") => `---\ndescription: ${description}\n${extra}---\n\n# Body\n`;

async function sessionIn(s: Scene, d: Daemon, c: Connection, sessionId: string, cwd: string): Promise<void> {
  s.pid(d.agent({ sessionId, cwd }), sessionId);
  await c.next((m) => m.type === "sessions" && (m.sessions as { sessionId: string }[]).some((x) => x.sessionId === sessionId), 20_000);
}

scenario("skills.test.ts:17", "the person's, the folder's (up to the top of its worktree), the plugins' and the synced skills, by name", async (s) => {
  const { d, c } = await s.connected();
  const root = path.join(d.dir, "skills");
  const claude = path.join(d.home, ".claude");
  const repo = path.join(root, "repo");
  const wt = path.join(root, "repo-wt");
  const cwd = path.join(wt, "apps", "web");
  fs.mkdirSync(repo, { recursive: true });
  git(repo, "init", "-q", "-b", "main");
  commit(repo, "first");
  git(repo, "worktree", "add", "-q", "-b", "feat/wt", wt);
  fs.mkdirSync(cwd, { recursive: true });

  // The person's: a skill whose frontmatter names it, one hidden from "/", and command files.
  write(path.join(claude, "skills", "review-dir", "SKILL.md"), skill("個人のレビュー", "name: review\n"));
  write(path.join(claude, "skills", "quiet", "SKILL.md"), skill("Claude だけが使う", "user-invocable: false\n"));
  write(path.join(claude, "skills", "deploy", "SKILL.md"), skill("個人の deploy"));
  write(path.join(claude, "commands", "frontend", "component.md"), "部品を作る\n");
  write(path.join(claude, "commands", "deploy.md"), "---\ndescription: 隠れるコマンド\n---\n");
  // The folder's and those above it, up to the worktree's top (the repository's main checkout has its own).
  write(path.join(cwd, ".claude", "skills", "near", "SKILL.md"), skill("フォルダーのスキル"));
  write(path.join(wt, ".claude", "skills", "deploy", "SKILL.md"), skill("プロジェクトの deploy"));
  write(path.join(wt, ".claude", "skills", "top", "SKILL.md"), skill("worktree の上のスキル"));
  write(path.join(wt, ".claude", "commands", "off-one.md"), "設定で消す\n");
  write(path.join(cwd, ".claude", "settings.local.json"), JSON.stringify({ skillOverrides: { "off-one": "off" } }));
  write(path.join(root, ".claude", "skills", "above", "SKILL.md"), skill("リポジトリの外"));
  write(path.join(repo, ".claude", "skills", "main-only", "SKILL.md"), skill("main checkout のスキル"));
  // Plugins: one for everyone, one disabled, one installed for another project.
  const plugin = path.join(root, "plugins", "tools");
  write(path.join(plugin, ".claude-plugin", "plugin.json"), JSON.stringify({ name: "tools", skills: ["./extra"] }));
  write(path.join(plugin, "skills", "lint", "SKILL.md"), skill("プラグインの lint"));
  write(path.join(plugin, "extra", "fmt", "SKILL.md"), skill("manifest が足す fmt"));
  write(path.join(plugin, "commands", "status.md"), "状態を出す\n");
  write(path.join(root, "plugins", "off", "skills", "nope", "SKILL.md"), skill("無効"));
  write(path.join(root, "plugins", "elsewhere", "skills", "there", "SKILL.md"), skill("ほかのプロジェクト"));
  write(
    path.join(claude, "plugins", "installed_plugins.json"),
    JSON.stringify({
      version: 2,
      plugins: {
        "tools@market": [{ scope: "user", installPath: plugin }],
        "off@market": [{ scope: "user", installPath: path.join(root, "plugins", "off") }],
        "elsewhere@market": [{ scope: "project", projectPath: path.join(root, "other"), installPath: path.join(root, "plugins", "elsewhere") }],
      },
    }),
  );
  write(path.join(claude, "settings.json"), JSON.stringify({ enabledPlugins: { "off@market": false } }));
  // Synced from claude.ai: only the account Claude Code is signed in with.
  write(path.join(claude, "skills", "synced", "org_acct", "pdf", "SKILL.md"), skill("PDF を扱う"));
  write(path.join(claude, "skills", "synced", "org_other", "old", "SKILL.md"), skill("別のアカウント"));
  write(path.join(d.home, ".claude.json"), JSON.stringify({ oauthAccount: { organizationUuid: "org", accountUuid: "acct" } }));

  await sessionIn(s, d, c, "s1", cwd);
  await c.command({ type: "session.skills", sessionId: "s1" });
  // A linked worktree without skills at its top gets those of the main checkout.
  fs.rmSync(path.join(wt, ".claude", "skills"), { recursive: true });
  await sessionIn(s, d, c, "s2", wt);
  await c.command({ type: "session.skills", sessionId: "s2" });
  await c.command({ type: "session.skills", sessionId: "s3" });
});
