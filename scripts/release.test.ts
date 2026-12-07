// How release.ts decides the next version from the series of 4rtofl/Gasho.Epic's versions.json, and what the release
// says: node --test scripts/
import assert from "node:assert/strict";
import fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import { pathToFileURL } from "node:url";
import { after, test } from "node:test";
import { nextVersion, parseSeries, readSeries, releaseNotes } from "./release.ts";

const dir = fs.mkdtempSync(path.join(os.tmpdir(), "release-"));
after(() => fs.rmSync(dir, { recursive: true, force: true }));

test("a series newer than the last tag makes <series>.0, changed or not", () => {
  assert.deepEqual(nextVersion("1.0.14", "1.3", true), { version: "1.3.0", bump: "series" });
  assert.deepEqual(nextVersion("1.0.14", "1.3", false), { version: "1.3.0", bump: "series" });
  assert.deepEqual(nextVersion("1.3.9", "1.4", false), { version: "1.4.0", bump: "series" });
});

test("x goes up with the series too", () => {
  assert.deepEqual(nextVersion("0.9.3", "1.3", false), { version: "1.3.0", bump: "series" });
  assert.deepEqual(nextVersion("1.3.2", "2.0", false), { version: "2.0.0", bump: "series" });
  assert.deepEqual(nextVersion("1.9.0", "2.0", true), { version: "2.0.0", bump: "series" });
});

test("the same series raises z only when something changed", () => {
  assert.deepEqual(nextVersion("1.3.0", "1.3", true), { version: "1.3.1", bump: "patch" });
  assert.deepEqual(nextVersion("1.3.9", "1.3", true), { version: "1.3.10", bump: "patch" });
  assert.equal(nextVersion("1.3.0", "1.3", false), undefined);
});

test("a series older than the last tag stops the release", () => {
  assert.throws(() => nextVersion("1.3.0", "1.2", true), /older/);
  assert.throws(() => nextVersion("2.0.0", "1.9", false), /older/);
  assert.throws(() => nextVersion("1.3.0", "1.3.0", true), /x\.y/);
});

test("versions.json is {series, issue}; anything else is refused", () => {
  assert.deepEqual(parseSeries('{"series": "1.3", "issue": 6}\n'), { series: "1.3", issue: 6 });
  for (const bad of ["", "not json", "{}", '{"series": "1.3"}', '{"series": 1.3, "issue": 6}', '{"series": "1.3.0", "issue": 6}', '{"series": "1.3", "issue": "6"}', '{"series": "1.3", "issue": 0}', "null"]) {
    assert.throws(() => parseSeries(bad), Error, bad);
  }
});

test("the series is read from a file: URL or over http, and not reading it throws", async () => {
  const file = path.join(dir, "versions.json");
  fs.writeFileSync(file, '{"series": "1.3", "issue": 6}\n');
  assert.deepEqual(await readSeries(pathToFileURL(file).href), { series: "1.3", issue: 6 });
  await assert.rejects(readSeries(pathToFileURL(path.join(dir, "missing.json")).href));

  const server = http.createServer((req, res) => {
    if (req.url === "/versions.json") res.end('{"series": "2.0", "issue": 12}');
    else if (req.url === "/broken.json") res.end("<html>");
    else res.writeHead(404).end("Not Found");
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  try {
    const { port } = server.address() as { port: number };
    assert.deepEqual(await readSeries(`http://127.0.0.1:${port}/versions.json`), { series: "2.0", issue: 12 });
    await assert.rejects(readSeries(`http://127.0.0.1:${port}/missing.json`), /404/);
    await assert.rejects(readSeries(`http://127.0.0.1:${port}/broken.json`), /not JSON/);
  } finally {
    server.close();
  }
});

test("the release says the Gasho.Epic issue that moved the series", () => {
  const series = { series: "1.3", issue: 6 };
  const pulls = [{ number: 60, title: "直す" }];
  assert.equal(releaseNotes("1.3.0", "1.0.14", [], series), "gasho-daemon 1.0.14 → 1.3.0（系列 1.3 に上げる。4rtofl/Gasho.Epic#6）\n\n## マージした PR\n\nなし\n");
  assert.equal(releaseNotes("1.3.0", "1.0.14", pulls, series), "gasho-daemon 1.0.14 → 1.3.0（系列 1.3 に上げる。4rtofl/Gasho.Epic#6）\n\n## マージした PR\n\n- #60 直す\n");
  // A series that has moved on since is not that of this version: no issue rather than a wrong one.
  assert.equal(releaseNotes("1.3.0", "1.0.14", [], { series: "1.4", issue: 9 }), "gasho-daemon 1.0.14 → 1.3.0（系列を上げる）\n\n## マージした PR\n\nなし\n");
  assert.equal(releaseNotes("1.3.1", "1.3.0", pulls, series), "gasho-daemon 1.3.0 → 1.3.1（修正）\n\n## マージした PR\n\n- #60 直す\n");
  assert.equal(releaseNotes("1.0.0", undefined, []), "gasho-daemon 1.0.0（最初の公開）\n");
});
