// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// How sign.ts chooses how to sign, what it runs codesign and notarytool with, and how it reads what they say, without
// a Mac nor Apple's secrets (CI has none of them; the job darwin-arm64 signs for real with a certificate of its run):
// node --test scripts/
import fs from "node:fs";
import assert from "node:assert/strict";
import { test } from "node:test";
import {
  APPLE_SECRETS,
  appleSigning,
  codesignArgs,
  ENTITLEMENTS,
  IDENTIFIERS,
  PLUGIN_HOST,
  developerIdProblem,
  developerIdRequirement,
  IDENTIFIER,
  notaryResult,
  notarytoolArgs,
  SIGNED,
  signatureProblems,
  signingOf,
  trialProblem,
  unsignedWarning,
} from "./sign.ts";

const SECRETS: NodeJS.ProcessEnv = {
  APPLE_DEVELOPER_ID_P12: Buffer.from("the p12").toString("base64"),
  APPLE_DEVELOPER_ID_PASSWORD: "pass word\n",
  APPLE_TEAM_ID: "ABCDE12345",
  APPLE_NOTARY_KEY: "-----BEGIN PRIVATE KEY-----\nkey\n-----END PRIVATE KEY-----\n",
  APPLE_NOTARY_KEY_ID: "KEYID12345",
  APPLE_NOTARY_ISSUER_ID: "00000000-0000-0000-0000-000000000000",
};

test("the programs signed and their identifiers stay", () => {
  assert.deepEqual(SIGNED, { "gasho-daemon": "org.4rtofl.gasho-daemon", "gasho-terminal-host": "org.4rtofl.gasho-terminal-host" });
  assert.equal(IDENTIFIER, "org.4rtofl.gasho-daemon");
});

test("with every secret, the release is signed with Developer ID and notarized", () => {
  const s = signingOf(SECRETS);
  assert.equal(s.kind, "developer-id");
  if (s.kind !== "developer-id") return;
  assert.equal(s.keys.p12.toString(), "the p12");
  assert.equal(s.keys.password, "pass word");
  assert.equal(s.keys.team, "ABCDE12345");
  assert.equal(s.keys.notaryKeyId, "KEYID12345");
  assert.equal(s.keys.notaryIssuer, "00000000-0000-0000-0000-000000000000");
  assert.match(s.keys.notaryKey, /^-----BEGIN PRIVATE KEY-----\nkey\n-----END PRIVATE KEY-----$/);
});

test("without one of the secrets, it is left signed ad hoc with a warning that names those missing", () => {
  for (const name of APPLE_SECRETS) {
    for (const value of [undefined, "", "  \n"]) {
      const env = { ...SECRETS, [name]: value };
      assert.deepEqual(appleSigning(env), { missing: [name] });
      const s = signingOf(env);
      assert.equal(s.kind, "ad-hoc");
      if (s.kind !== "ad-hoc") return;
      assert.ok(s.warning?.startsWith("::warning title=gasho-daemon is not signed with Developer ID::"));
      assert.ok(s.warning?.includes(`The Actions secrets ${name} are not set`));
    }
  }
  const none = signingOf({});
  assert.deepEqual(none, { kind: "ad-hoc", warning: unsignedWarning([...APPLE_SECRETS]) });
  assert.ok(unsignedWarning([...APPLE_SECRETS]).includes(APPLE_SECRETS.join(", ")));
});

test("GASHO_SIGNING=trial signs with a certificate of the run, whatever secrets there are; ad-hoc warns of nothing", () => {
  assert.deepEqual(signingOf({ ...SECRETS, GASHO_SIGNING: "trial" }), { kind: "trial" });
  assert.deepEqual(signingOf({ GASHO_SIGNING: "trial" }), { kind: "trial" });
  assert.deepEqual(signingOf({ ...SECRETS, GASHO_SIGNING: "ad-hoc" }), { kind: "ad-hoc" });
  assert.deepEqual(signingOf({ GASHO_SIGNING: "ad-hoc" }), { kind: "ad-hoc" });
  assert.throws(() => signingOf({ GASHO_SIGNING: "1" }), /GASHO_SIGNING is 1/);
});

test("codesign signs with the hardened runtime and the identifier; Apple's timestamp for Developer ID alone", () => {
  assert.deepEqual(codesignArgs("dir/gasho-daemon", IDENTIFIER, "A".repeat(40), "/tmp/k.keychain-db", true), [
    "--force",
    "--options",
    "runtime",
    "--timestamp",
    "--identifier",
    "org.4rtofl.gasho-daemon",
    "--keychain",
    "/tmp/k.keychain-db",
    "--sign",
    "A".repeat(40),
    "dir/gasho-daemon",
  ]);
  const trial = codesignArgs("dir/gasho-terminal-host", SIGNED["gasho-terminal-host"], "B".repeat(40), "k", false);
  assert.equal(trial[3], "--timestamp=none");
  assert.deepEqual(trial.slice(0, 3), ["--force", "--options", "runtime"]);
  assert.equal(trial[5], "org.4rtofl.gasho-terminal-host");
  assert.ok(!trial.includes("--entitlements"));
});

test("gasho-daemon is signed with the entitlements to run the code wasmtime compiles", () => {
  const args = codesignArgs("dir/gasho-daemon", IDENTIFIER, "A".repeat(40), "k", false, ENTITLEMENTS["gasho-daemon"]);
  const i = args.indexOf("--entitlements");
  assert.ok(i > 0 && args[i + 1].endsWith("scripts/gasho-daemon.entitlements"), args.join(" "));
  assert.equal(ENTITLEMENTS["gasho-terminal-host"], undefined);
  const plist = fs.readFileSync(ENTITLEMENTS["gasho-daemon"], "utf8");
  assert.match(plist, /<key>com\.apple\.security\.cs\.allow-jit<\/key>\s*<true\/>/);
  // CI's Mac runs a component without this one too (ci.yml): a Mac with System Integrity Protection on kills gasho-daemon.
  assert.match(plist, /<key>com\.apple\.security\.cs\.allow-unsigned-executable-memory<\/key>\s*<true\/>/);
});

test("gasho-plugin-host is signed by name, with its identifier and the entitlements to run the code wasmtime compiles, and is no program of the release", () => {
  assert.equal(PLUGIN_HOST, "gasho-plugin-host");
  assert.equal(SIGNED[PLUGIN_HOST], undefined);
  assert.equal(IDENTIFIERS[PLUGIN_HOST], "org.4rtofl.gasho-plugin-host");
  // Not allow-jit alone: a Mac with System Integrity Protection on kills it when a hub part runs (4rtofl/Gasho.Epic#1319).
  const plist = fs.readFileSync(ENTITLEMENTS[PLUGIN_HOST], "utf8");
  assert.match(plist, /<key>com\.apple\.security\.cs\.allow-jit<\/key>\s*<true\/>/);
  assert.match(plist, /<key>com\.apple\.security\.cs\.allow-unsigned-executable-memory<\/key>\s*<true\/>/);
  const args = codesignArgs("dir/gasho-plugin-host", IDENTIFIERS[PLUGIN_HOST], "A".repeat(40), "k", true, ENTITLEMENTS[PLUGIN_HOST]);
  assert.equal(args[args.indexOf("--identifier") + 1], "org.4rtofl.gasho-plugin-host");
  assert.ok(args.includes("--entitlements"));
});

test("notarytool submits with the App Store Connect API key and waits; its log is asked for with the same key", () => {
  const auth = { key: "/tmp/n/AuthKey.p8", keyId: "KEYID12345", issuer: "ISSUER" };
  assert.deepEqual(notarytoolArgs("submit", "/tmp/n/gasho-daemon.zip", auth), [
    "notarytool",
    "submit",
    "/tmp/n/gasho-daemon.zip",
    "--key",
    "/tmp/n/AuthKey.p8",
    "--key-id",
    "KEYID12345",
    "--issuer",
    "ISSUER",
    "--wait",
    "--timeout",
    "30m",
    "--output-format",
    "json",
  ]);
  assert.deepEqual(notarytoolArgs("log", "1234-abcd", auth), ["notarytool", "log", "1234-abcd", "--key", "/tmp/n/AuthKey.p8", "--key-id", "KEYID12345", "--issuer", "ISSUER"]);
});

test("the notarization's answer: Accepted, another status, or none", () => {
  assert.deepEqual(notaryResult('{"id":"1234-abcd","message":"Processing complete","status":"Accepted"}'), { id: "1234-abcd", status: "Accepted" });
  assert.deepEqual(notaryResult('{"id":"1234-abcd","status":"Invalid"}\n'), { id: "1234-abcd", status: "Invalid" });
  assert.deepEqual(notaryResult(""), { status: "unknown" });
  assert.deepEqual(notaryResult("Error: HTTP status code: 401"), { status: "unknown" });
});

test("Developer ID's designated requirement names the identifier and the team, quoted or not", () => {
  const said = 'designated => identifier "org.4rtofl.gasho-daemon" and anchor apple generic and certificate 1[field.1.2.840.113635.100.6.2.6] /* exists */ and certificate leaf[field.1.2.840.113635.100.6.1.13] /* exists */ and certificate leaf[subject.OU] = ABCDE12345';
  assert.equal(developerIdRequirement(IDENTIFIER, "ABCDE12345"), said);
  assert.equal(developerIdProblem(said, IDENTIFIER, "ABCDE12345"), undefined);
  assert.equal(developerIdProblem(said.replace("= ABCDE12345", '= "1BCDE12345"'), IDENTIFIER, "1BCDE12345"), undefined);
  assert.match(developerIdProblem(said, IDENTIFIER, "ZZZZZ99999") ?? "", /not designated => .*= ZZZZZ99999$/);
  assert.ok(developerIdProblem(said, SIGNED["gasho-terminal-host"], "ABCDE12345"));
  assert.equal(developerIdProblem(said, IDENTIFIER, ""), "no APPLE_TEAM_ID to check the team by");
  // Signed with a certificate of the run, ad hoc, or not at all.
  assert.ok(developerIdProblem(`designated => identifier "org.4rtofl.gasho-daemon" and certificate leaf = H"${"a".repeat(40)}"`, IDENTIFIER, "ABCDE12345"));
  assert.ok(developerIdProblem(`# designated => cdhash H"${"a".repeat(40)}"`, IDENTIFIER, "ABCDE12345"));
  assert.ok(developerIdProblem(undefined, IDENTIFIER, "ABCDE12345"));
  // Developer ID with something more or less in it is another requirement.
  assert.ok(developerIdProblem(said.replace(" and certificate leaf[field.1.2.840.113635.100.6.1.13] /* exists */", ""), IDENTIFIER, "ABCDE12345"));
});

test("a trial's designated requirement names the identifier and a certificate", () => {
  const said = `designated => identifier "org.4rtofl.gasho-terminal-host" and certificate leaf = H"${"0123456789".repeat(4)}"`;
  assert.equal(trialProblem(said, "org.4rtofl.gasho-terminal-host"), undefined);
  assert.ok(trialProblem(said, IDENTIFIER));
  assert.ok(trialProblem(`# designated => cdhash H"${"a".repeat(40)}"`, IDENTIFIER));
  assert.ok(trialProblem(undefined, IDENTIFIER));
});

// What `codesign -dv --verbose=4` writes, of one signed with Developer ID and of one signed ad hoc by the linker.
const DEVELOPER_ID_DISPLAY = `Executable=/tmp/x/gasho-daemon
Identifier=org.4rtofl.gasho-daemon
Format=Mach-O thin (arm64)
CodeDirectory v=20500 size=81234 flags=0x10000(runtime) hashes=2527+7 location=embedded
Hash type=sha256 size=32
CandidateCDHash sha256=0123456789abcdef0123456789abcdef01234567
Hash choices=sha256
CMSDigest=0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef
CMSDigestType=2
CDHash=0123456789abcdef0123456789abcdef01234567
Signature size=9046
Authority=Developer ID Application: 4rtofl (ABCDE12345)
Authority=Developer ID Certification Authority
Authority=Apple Root CA
Timestamp=Dec 18, 2026 at 10:00:00
Info.plist=not bound
TeamIdentifier=ABCDE12345
Runtime Version=15.0.0
Sealed Resources=none
Internal requirements count=1 size=180
`;
const AD_HOC_DISPLAY = `Executable=/tmp/x/gasho-daemon
Identifier=gasho_daemon-0123456789abcdef
Format=Mach-O thin (arm64)
CodeDirectory v=20400 size=81234 flags=0x20002(adhoc,linker-signed) hashes=2527+0 location=embedded
Signature=adhoc
Info.plist=not bound
TeamIdentifier=not set
Sealed Resources=none
Internal requirements count=0 size=12
`;

test("the signature has the hardened runtime, and for Developer ID its authority and a timestamp", () => {
  assert.deepEqual(signatureProblems(DEVELOPER_ID_DISPLAY, true), []);
  assert.deepEqual(signatureProblems(DEVELOPER_ID_DISPLAY, false), []);
  const trial = DEVELOPER_ID_DISPLAY.replace(/^Authority=.*\n/gm, "").replace(/^Timestamp=.*$/m, "Signed Time=Dec 18, 2026 at 10:00:00");
  assert.deepEqual(signatureProblems(`${trial}Authority=Gasho Daemon (trial)\n`, false), []);
  assert.deepEqual(signatureProblems(trial, true), ["it is not signed with a Developer ID Application certificate", "its signature has no timestamp of Apple's"]);
  assert.deepEqual(signatureProblems(AD_HOC_DISPLAY, false), ["it is not signed with the hardened runtime (flags=0x20002(adhoc,linker-signed))"]);
  assert.equal(signatureProblems(AD_HOC_DISPLAY, true).length, 3);
  assert.deepEqual(signatureProblems(DEVELOPER_ID_DISPLAY.replace("flags=0x10000(runtime)", "flags=0x0(none)"), true), ["it is not signed with the hardened runtime (flags=0x0(none))"]);
});
