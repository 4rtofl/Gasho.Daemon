// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Scenarios from 4rtofl/Gasho's apps/daemon/test/media.test.ts (P in Gasho.Daemon#31's list of scenes): the images and
// videos Claude sent to the person (Claude Code's SendUserFile), read part by part for the Gasho screen (media.get),
// only those the session's conversation sent. The original calls readMediaPart, and the daemon with a conversation it
// parsed itself; here gasho-daemon is asked about a session whose transcript (where Claude Code keeps it) sent them.
// The other tests of the file (parsing) are R.
import fs from "node:fs";
import path from "node:path";
import type { Daemon } from "../lib/daemon.ts";
import type { Connection } from "../lib/gasho.ts";
import { type Scene, scenario } from "../lib/scenario.ts";

const MAX_MEDIA_PART = 1024 * 1024;
const projectDirName = (folder: string) => folder.replace(/[^a-zA-Z0-9]/g, "-");

/** A session (s1, in `<dir>/work`) whose conversation sent `files` with SendUserFile, as Claude Code 2.1.318 records it. */
async function sentBy(s: Scene, files: (d: Daemon) => string[]): Promise<{ d: Daemon; c: Connection; dir: string }> {
  const { d, c } = await s.connected();
  const cwd = path.join(d.dir, "work");
  const dir = path.join(d.dir, "media");
  fs.mkdirSync(dir);
  const transcript = path.join(d.home, ".claude", "projects", projectDirName(cwd), "s1.jsonl");
  fs.mkdirSync(path.dirname(transcript), { recursive: true });
  const call = {
    type: "assistant",
    uuid: "a-t1",
    cwd,
    timestamp: "2026-11-15T09:00:00.000Z",
    message: { model: "claude-opus-5-5", content: [{ type: "tool_use", id: "t1", name: "SendUserFile", input: { files: files(d), status: "normal" } }] },
  };
  fs.writeFileSync(transcript, `${JSON.stringify(call)}\n`);
  await s.session(d, c, { sessionId: "s1" });
  await s.settle(1500);
  return { d, c, dir };
}

const part = (c: Connection, sessionId: string, file: string, offset: number, length: number) => {
  const requestId = `m-${sessionId}-${path.basename(file)}-${offset}-${length}`;
  c.send({ type: "media.get", requestId, sessionId, path: file, offset, length });
  return c.next((m) => m.type === "media" && m.requestId === requestId);
};

scenario("media.test.ts:103", "a part of an image is read from where it is asked, up to the end of the file", async (s) => {
  const names = ["shot.png", "gone.png", "notes.txt", "dir.png"];
  const { c, dir } = await sentBy(s, (d) => [...names.map((n) => path.join(d.dir, "media", n)), "shot.png"]);
  const file = path.join(dir, "shot.png");
  fs.writeFileSync(file, Buffer.from(Array.from({ length: 300 }, (_, i) => i % 256)));
  await part(c, "s1", file, 100, 50);
  // Only what the file is, and the end of it.
  await part(c, "s1", file, 0, 0);
  await part(c, "s1", file, 280, 50);
  await part(c, "s1", file, 400, 10);
  await part(c, "s1", path.join(dir, "gone.png"), 0, 10);
  // Neither a file of another type, nor more than a part, nor a range before the start, nor a relative path, nor a folder.
  fs.writeFileSync(path.join(dir, "notes.txt"), "x");
  await part(c, "s1", path.join(dir, "notes.txt"), 0, 10);
  await part(c, "s1", file, 0, MAX_MEDIA_PART + 1);
  await part(c, "s1", file, -1, 10);
  await part(c, "s1", "shot.png", 0, 10);
  fs.mkdirSync(path.join(dir, "dir.png"));
  await part(c, "s1", path.join(dir, "dir.png"), 0, 10);
});

scenario("media.test.ts:137", "gasho-daemon reads only the images and videos that the session's conversation sent", async (s) => {
  const { c, dir } = await sentBy(s, (d) => [path.join(d.dir, "media", "shot.png")]);
  const shot = path.join(dir, "shot.png");
  const other = path.join(dir, "other.png");
  fs.writeFileSync(shot, "PNG!");
  fs.writeFileSync(other, "PNG?");
  await part(c, "s1", shot, 0, 100);
  // Another image next to it was not sent, and another session has no such file.
  await part(c, "s1", other, 0, 100);
  await part(c, "s2", shot, 0, 100);
  // Sent, then deleted.
  fs.rmSync(shot);
  await part(c, "s1", shot, 0, 100);
});
