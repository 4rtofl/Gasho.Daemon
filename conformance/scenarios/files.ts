// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Scenarios from 4rtofl/Gasho's apps/daemon/test/files.test.ts (P in Gasho.Daemon#31's list of scenes): the files of a
// session's folder, asked by the Gasho server (dir.get, file.get, file.write): what is listed, what is read (text as it
// is, images, or why not), what is written (only over the version that was read, in place, and never over something
// when making a new file), and that nothing outside the folder is reached. The original calls listDir, readFileAt and
// writeFileAt; here each is asked of a session gasho-daemon tracks. The test at 35 (relPathProblem) is R.
import fs from "node:fs";
import path from "node:path";
import type { Connection } from "../lib/gasho.ts";
import { type Scene, scenario } from "../lib/scenario.ts";

const MAX_ENTRIES = 2000;
const MAX_TEXT_BYTES = 1024 * 1024;

/** A session (s1) in `<dir>/work`, and a folder beside it with a file in it (`outside`). */
async function filesSession(s: Scene): Promise<{ c: Connection; root: string; outside: string }> {
  const { d, c } = await s.connected();
  await s.session(d, c, { sessionId: "s1" });
  const root = path.join(d.dir, "work");
  const outside = path.join(d.dir, "outside");
  fs.mkdirSync(outside);
  fs.writeFileSync(path.join(outside, "secret.txt"), "外のファイル");
  return { c, root, outside };
}

const asked = new WeakMap<Connection, number>();

/** Sends a request of the files panel and waits for its answer (by its requestId: f1, f2, … on each connection). */
async function ask(c: Connection, m: Record<string, unknown>): Promise<Record<string, unknown>> {
  const n = (asked.get(c) ?? 0) + 1;
  asked.set(c, n);
  const requestId = `f${n}`;
  c.send({ requestId, sessionId: "s1", ...m });
  return (await c.next((x) => x.requestId === requestId)) as Record<string, unknown>;
}

const dir = (c: Connection, p: string, sessionId = "s1") => ask(c, { type: "dir.get", path: p, sessionId });
const read = (c: Connection, p: string, sessionId = "s1") => ask(c, { type: "file.get", path: p, sessionId });
const write = (c: Connection, p: string, content: string, opts: { baseHash?: string; create?: boolean; sessionId?: string } = {}) =>
  ask(c, { type: "file.write", path: p, content, ...opts });

scenario("files.test.ts:44", "a folder lists folders first, then files by name with their sizes, without .git", async (s) => {
  const { c, root } = await filesSession(s);
  fs.mkdirSync(path.join(root, "src"));
  fs.mkdirSync(path.join(root, ".git"));
  fs.mkdirSync(path.join(root, ".claude"));
  fs.writeFileSync(path.join(root, "README.md"), "# Gasho\n");
  fs.writeFileSync(path.join(root, "file10.txt"), "");
  fs.writeFileSync(path.join(root, "file2.txt"), "12");
  await dir(c, "");
  await dir(c, "src");
});

scenario("files.test.ts:75", "links are listed as what they point to; one outside the folder, or broken, is marked and not opened", async (s) => {
  const { c, root, outside } = await filesSession(s);
  fs.mkdirSync(path.join(root, "docs"));
  fs.writeFileSync(path.join(root, "docs", "a.md"), "abc");
  fs.symlinkSync("docs", path.join(root, "docs-link"));
  fs.symlinkSync("docs/a.md", path.join(root, "a-link.md"));
  fs.symlinkSync(outside, path.join(root, "out"));
  fs.symlinkSync(path.join(outside, "secret.txt"), path.join(root, "secret.txt"));
  fs.symlinkSync("nowhere", path.join(root, "broken"));
  await dir(c, "");
  // A link inside the folder is followed; one outside is not, for listing, reading or writing.
  await dir(c, "docs-link");
  await read(c, "a-link.md");
  await dir(c, "out");
  await read(c, "secret.txt");
  await read(c, "out/secret.txt");
  await write(c, "secret.txt", "上書き");
  await write(c, "out/new.txt", "x", { create: true });
  s.fact("outside", fs.readdirSync(outside).map((f) => [f, fs.readFileSync(path.join(outside, f), "utf8")]));
  // ".." never reaches the folder above.
  await read(c, "../outside/secret.txt");
  await dir(c, "docs/../..");
});

scenario("files.test.ts:115", "a huge folder is cut at the limit, folders first", async (s) => {
  s.condensed = true;
  const { c, root } = await filesSession(s);
  fs.mkdirSync(path.join(root, "zz-folder"));
  for (let i = 0; i < MAX_ENTRIES + 5; i++) fs.writeFileSync(path.join(root, `f${i}`), "");
  const listed = (await dir(c, "")) as { dir?: { entries: { name: string }[]; truncated: boolean } };
  const entries = listed.dir?.entries ?? [];
  s.fact("listed", { count: entries.length, first: entries.slice(0, 3).map((e) => e.name), truncated: listed.dir?.truncated });
});

scenario("files.test.ts:130", "what is not a folder, or not there, is said in words", async (s) => {
  const { d, c } = await s.connected();
  // A session in a folder that is removed after it is listed.
  const gone = path.join(d.dir, "gone");
  fs.mkdirSync(gone);
  s.pid(d.agent({ sessionId: "s2", cwd: gone }), "s2");
  await s.session(d, c, { sessionId: "s1" });
  await s.settle(1500);
  fs.rmSync(gone, { recursive: true });
  const root = path.join(d.dir, "work");
  fs.writeFileSync(path.join(root, "a.txt"), "a");
  await dir(c, "a.txt");
  await dir(c, "missing");
  await read(c, "missing.txt");
  await read(c, "");
  fs.mkdirSync(path.join(root, "src"));
  await read(c, "src");
  await dir(c, "", "s2");
});

scenario("files.test.ts:146", "text is read as it is, with its byte order mark and line endings, and its hash", async (s) => {
  const { c, root } = await filesSession(s);
  fs.writeFileSync(path.join(root, "win.txt"), Buffer.concat([Buffer.from([0xef, 0xbb, 0xbf]), Buffer.from("一行目\r\n二行目\r\n")]));
  await read(c, "win.txt");
  // An empty file is text too.
  fs.writeFileSync(path.join(root, "empty"), "");
  await read(c, "empty");
});

scenario("files.test.ts:165", "binary files, text that is not UTF-8, and files too large are not sent; images are", async (s) => {
  const { c, root } = await filesSession(s);
  fs.writeFileSync(path.join(root, "a.bin"), Buffer.from([1, 2, 0, 3]));
  fs.writeFileSync(path.join(root, "sjis.txt"), Buffer.from([0x82, 0xa0, 0x82, 0xa2])); // "あい" in Shift_JIS
  fs.writeFileSync(path.join(root, "big.log"), Buffer.alloc(MAX_TEXT_BYTES + 1, 0x61));
  fs.writeFileSync(path.join(root, "shot.PNG"), Buffer.from("89504e470d0a1a0a0000000d49484452", "hex"));
  fs.writeFileSync(path.join(root, "logo.svg"), "<svg/>");
  fs.writeFileSync(path.join(root, "ok"), "ok");
  for (const f of ["a.bin", "sjis.txt", "big.log", "shot.PNG", "logo.svg", "ok"]) await read(c, f);
});

scenario("files.test.ts:192", "a read-only file says so", async (s) => {
  const { c, root } = await filesSession(s);
  fs.writeFileSync(path.join(root, "ro.txt"), "x", { mode: 0o444 });
  await read(c, "ro.txt");
  await write(c, "ro.txt", "y");
  s.fact("ro.txt", fs.readFileSync(path.join(root, "ro.txt"), "utf8"));
});

scenario("files.test.ts:203", "a file is written over the version that was read, in place; a file changed meanwhile is not", async (s) => {
  s.condensed = true;
  const { c, root } = await filesSession(s);
  const file = path.join(root, "run.sh");
  const state = (name: string) =>
    s.fact(name, { text: fs.readFileSync(file, "utf8"), mode: (fs.statSync(file).mode & 0o777).toString(8), link: fs.lstatSync(path.join(root, "run-link.sh")).isSymbolicLink() });
  fs.writeFileSync(file, "echo 1\n", { mode: 0o755 });
  fs.symlinkSync("run.sh", path.join(root, "run-link.sh"));
  const first = (await read(c, "run.sh")) as { file?: { hash?: string } };
  const written = (await write(c, "run.sh", "echo 2\n", { baseHash: first.file?.hash })) as { result?: { hash?: string } };
  state("after the first write");
  // Claude changed it after it was read: nothing is written.
  fs.writeFileSync(file, "echo 3\n");
  await write(c, "run.sh", "echo 4\n", { baseHash: written.result?.hash });
  state("after a write over a version changed meanwhile");
  // Asked to overwrite (no hash), it does.
  await write(c, "run.sh", "echo 4\n");
  // Through a link inside the folder, the file it points to is written, and the link stays a link.
  await write(c, "run-link.sh", "echo 5\n");
  state("after writing through the link");
  await write(c, "missing.txt", "x");
  await write(c, "", "x");
  await write(c, "../x.txt", "x", { create: true });
  await write(c, "run.sh", "あ".repeat(MAX_TEXT_BYTES / 3 + 1));
  state("at the end");
});

scenario("files.test.ts:240", "a new file is made in a folder that is there, and never over anything already there", async (s) => {
  const { c, root } = await filesSession(s);
  fs.mkdirSync(path.join(root, "notes"));
  fs.writeFileSync(path.join(root, "taken.md"), "前からある");
  fs.symlinkSync("nowhere", path.join(root, "dangling"));
  await write(c, "notes/今日.md", "", { create: true });
  await write(c, "taken.md", "x", { create: true });
  await write(c, "notes", "x", { create: true });
  // Not even through a broken link.
  await write(c, "dangling", "x", { create: true });
  await write(c, "missing/a.md", "x", { create: true });
  await write(c, "taken.md/a.md", "x", { create: true });
  await write(c, " a.md", "x", { create: true });
  await write(c, "a\nb.md", "x", { create: true });
  s.fact("files", {
    "notes/今日.md": fs.readFileSync(path.join(root, "notes", "今日.md"), "utf8"),
    "taken.md": fs.readFileSync(path.join(root, "taken.md"), "utf8"),
    nowhere: fs.existsSync(path.join(root, "nowhere")),
  });
});

scenario("files.test.ts:264", "gasho-daemon answers the files panel only for a session it tracks, each answer with its request's id", async (s) => {
  // The original also makes repo.register throw, which cannot be done from outside.
  const { c, root } = await filesSession(s);
  fs.writeFileSync(path.join(root, "a.txt"), "hello");
  await dir(c, "");
  await read(c, "a.txt");
  await read(c, "../outside/secret.txt");
  await dir(c, "", "s2");
  await read(c, "", "s2");
  await write(c, "b.txt", "new", { create: true });
  s.fact("b.txt", fs.readFileSync(path.join(root, "b.txt"), "utf8"));
  await write(c, "b.txt", "x", { create: true, sessionId: "s2" });
});
