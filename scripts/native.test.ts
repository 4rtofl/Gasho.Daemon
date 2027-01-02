// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The profile native.ts builds with: the release's (opt-level = "s", lto, codegen-units = 1) unless GASHO_CARGO_PROFILE
// says ci, the lighter one a pull request's CI builds darwin-arm64 with (.github/workflows/ci.yml). The release
// (release.yml) does not choose it, so that what it builds and signs stays as it was. And CI's macOS is one job. Also
// what changes the hash of the source the programs were built from.
// node --test scripts/
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { test } from "node:test";
import { cargoProfile, ROOT, SOURCES, sourceHash } from "./native.ts";
import { SOURCES as RELEASED } from "./release.ts";

/** The lines of a [section] of a TOML file, up to the next section, without comments and blank lines. */
function section(text: string, name: string): string[] {
  const lines = text.split("\n");
  const start = lines.indexOf(`[${name}]`);
  if (start < 0) return [];
  const end = lines.findIndex((l, i) => i > start && l.startsWith("["));
  return lines.slice(start + 1, end < 0 ? undefined : end).filter((l) => l.trim() !== "" && !l.startsWith("#"));
}

const read = (rel: string) => fs.readFileSync(path.join(ROOT, rel), "utf8");

test("without GASHO_CARGO_PROFILE, the release's profile", () => {
  assert.deepEqual(cargoProfile({}), { args: ["--release"], dir: "release" });
  assert.deepEqual(cargoProfile({ GASHO_CARGO_PROFILE: "" }), { args: ["--release"], dir: "release" });
  assert.deepEqual(cargoProfile({ GASHO_CARGO_PROFILE: "release" }), { args: ["--release"], dir: "release" });
});

test("GASHO_CARGO_PROFILE=ci builds with the profile ci, into target/…/ci", () => {
  assert.deepEqual(cargoProfile({ GASHO_CARGO_PROFILE: "ci" }), { args: ["--profile", "ci"], dir: "ci" });
});

test("another GASHO_CARGO_PROFILE is refused", () => {
  assert.throws(() => cargoProfile({ GASHO_CARGO_PROFILE: "dev" }), /GASHO_CARGO_PROFILE/);
});

test("the release's profile stays; ci is it unoptimized, without lto and with more codegen units", () => {
  const cargo = read("Cargo.toml");
  assert.deepEqual(section(cargo, "profile.release"), ['opt-level = "s"', "lto = true", "codegen-units = 1", 'panic = "abort"', "strip = true"]);
  assert.deepEqual(section(cargo, "profile.ci"), ['inherits = "release"', "opt-level = 0", "lto = false", "codegen-units = 16"]);
});

test("the release builds with the release's profile, and signs as its secrets say", () => {
  const release = read(".github/workflows/release.yml");
  assert.doesNotMatch(release, /GASHO_CARGO_PROFILE/);
  // GASHO_SIGNING (trial, ad-hoc) is CI's: the release signs with Developer ID from its secrets (scripts/sign.ts).
  assert.doesNotMatch(release, /GASHO_SIGNING\s*[:=]/);
  assert.match(release, /- run: node scripts\/native\.ts \$\{\{ matrix\.platform \}\}\n/);
});

test("a change of g2rusl, or of a text of it that gasho-daemon holds, or of gasho-log is another source and is released", () => {
  const held = [...read("daemon/src/g2/guide.rs").matchAll(/include_str!\("\.\.\/\.\.\/\.\.\/([^"]+)"\)/g)].map((m) => m[1]);
  assert.ok(held.length > 0, "no text of g2rusl found in guide.rs");
  for (const sources of [SOURCES, RELEASED]) {
    const missing = ["g2rusl/Cargo.toml", "g2rusl/src/lib.rs", "log/Cargo.toml", "log/src/lib.rs", ...held].filter((f) => !sources.some((s) => f === s || f.startsWith(`${s}/`)));
    assert.deepEqual(missing, []);
  }
  // What is hashed is there.
  for (const s of SOURCES) assert.ok(fs.existsSync(path.join(ROOT, s)), s);
});

test("CI runs one job on macOS", () => {
  const ci = read(".github/workflows/ci.yml");
  assert.equal(ci.match(/runs-on:.*macos/g)?.length, 1);
  assert.equal(ci.match(/os: macos/g), null);
});

test("the hash of the source changes with wasm-host's source and WIT, and not with its tests, its probe or its README", (t) => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "native-"));
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  for (const s of SOURCES) fs.cpSync(path.join(ROOT, s), path.join(root, s), { recursive: true });
  const append = (file: string) => {
    fs.mkdirSync(path.dirname(path.join(root, file)), { recursive: true });
    fs.appendFileSync(path.join(root, file), "\n// changed\n");
  };
  let hash = sourceHash(root);
  assert.equal(hash, sourceHash());
  for (const file of ["wasm-host/src/lib.rs", "wasm-host/wit/host.wit", "wasm-host/Cargo.toml"]) {
    append(file);
    const changed = sourceHash(root);
    assert.notEqual(changed, hash, file);
    hash = changed;
  }
  for (const file of ["wasm-host/tests/limits.rs", "wasm-host/probe/src/lib.rs", "wasm-host/README.md"]) append(file);
  assert.equal(sourceHash(root), hash);
});
