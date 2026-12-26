// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Signs the macOS gasho-daemon and gasho-terminal-host of a release with Apple's Developer ID (an Application
// certificate of the team, in the Actions secrets) and the hardened runtime, and has Apple notarize them, so that
// Gatekeeper lets them run when they were downloaded by a browser. Each keeps an identifier of its own that stays
// (SIGNED), so that its designated requirement (`codesign -d -r-`) names the identifier and the team, not a hash of
// the program nor the certificate: `identifier "org.4rtofl.gasho-daemon" and anchor apple generic and … certificate
// leaf[subject.OU] = <Team ID>`, the same in every version and with a renewed certificate. macOS (TCC) keeps what the
// user allowed gasho-daemon (the Documents folder and the like) by that requirement and the path it runs from, which
// the service keeps the same too (place_service_copy in daemon/src/install.rs). gasho-terminal-host runs under
// gasho-daemon, which macOS asks for; it is signed for the notarization.
//
// How it is signed is chosen by GASHO_SIGNING (signingOf):
//
//   (not set)   with every one of APPLE_SECRETS (the release's darwin-arm64 job alone has them): Developer ID, with a
//               timestamp, then notarized; a failure of either stops the release. Without one of them, both are left
//               as the linker signed them (ad hoc), with a warning that names the secrets missing
//   trial       a certificate made for this run in a keychain of its own, and thrown away with it (CI, which has none
//               of the secrets): the hardened runtime and the identifiers as a release, no timestamp, not notarized
//   ad-hoc      left as the linker signed them, without a warning (CI's build of the next version)
//
//   node scripts/sign.ts <dir>      signs <dir>/gasho-daemon and <dir>/gasho-terminal-host (native.ts does, for
//                                   darwin). One at a time: it changes the keychain search list while it signs
//   node scripts/sign.ts <dir> gasho-plugin-host
//                                   signs <dir>/gasho-plugin-host alone, as gasho-daemon is (CI checks that the signed
//                                   one runs a hub part; Gasho.Hub's release signs the one it ships itself)
import { execFileSync, spawnSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

/** gasho-daemon's identifier: the one macOS asks for. */
export const IDENTIFIER = "org.4rtofl.gasho-daemon";
/** The programs signed, and the identifier of each. */
export const SIGNED: Record<string, string> = {
  "gasho-daemon": IDENTIFIER,
  "gasho-terminal-host": "org.4rtofl.gasho-terminal-host",
};
/** gasho-plugin-host, which runs the hub parts of plugins beside gasho-hub: no program of gasho-daemon's release
 * (Gasho.Hub's release builds and signs it), signed here only by name (CI). */
export const PLUGIN_HOST = "gasho-plugin-host";
/** The identifier of each program sign.ts signs: those of SIGNED, and gasho-plugin-host's. */
export const IDENTIFIERS: Record<string, string> = { ...SIGNED, [PLUGIN_HOST]: "org.4rtofl.gasho-plugin-host" };
/** The entitlements of the programs that need any: gasho-daemon and gasho-plugin-host run the code wasmtime compiles
 * (the plugins' components of plugin API 2), which the hardened runtime refuses without them (the file says why each:
 * allow-jit alone is not enough on a Mac with System Integrity Protection on, 4rtofl/Gasho.Epic#1319). */
export const ENTITLEMENTS: Record<string, string> = {
  "gasho-daemon": path.join(import.meta.dirname, "gasho-daemon.entitlements"),
  [PLUGIN_HOST]: path.join(import.meta.dirname, "gasho-daemon.entitlements"),
};
/** The Actions secrets of Developer ID's signature and the notarization (docs/release.md「公開に要る設定」), the
 * names Gasho.Senju and Gasho.Hub read too. */
export const APPLE_SECRETS = [
  "APPLE_DEVELOPER_ID_P12",
  "APPLE_DEVELOPER_ID_PASSWORD",
  "APPLE_TEAM_ID",
  "APPLE_NOTARY_KEY",
  "APPLE_NOTARY_KEY_ID",
  "APPLE_NOTARY_ISSUER_ID",
] as const;
/** Apple's intermediate certificate of Developer ID, which codesign puts in the signature when the Mac lacks it. */
const DEVELOPER_ID_CA = "https://www.apple.com/certificateauthority/DeveloperIDG2CA.cer";
/** How long notarytool waits for Apple's answer. */
const NOTARY_TIMEOUT = "30m";

export interface AppleKeys {
  /** The .p12 of the Developer ID Application certificate and its key. */
  p12: Buffer;
  password: string;
  /** The team's ID (the certificate's OU), which the designated requirement names. */
  team: string;
  /** The App Store Connect API key (the .p8's text), its ID and its issuer. */
  notaryKey: string;
  notaryKeyId: string;
  notaryIssuer: string;
}

/** The keys of Developer ID and the notarization, or the secrets missing (empty counts as missing). */
export function appleSigning(env: NodeJS.ProcessEnv = process.env): { keys: AppleKeys } | { missing: string[] } {
  const value = (name: string) => env[name]?.trim() ?? "";
  const missing = APPLE_SECRETS.filter((name) => value(name) === "");
  if (missing.length > 0) return { missing };
  return {
    keys: {
      p12: Buffer.from(value("APPLE_DEVELOPER_ID_P12"), "base64"),
      // A password is kept as it was set: only its end of line goes.
      password: (env.APPLE_DEVELOPER_ID_PASSWORD ?? "").replace(/\r?\n$/, ""),
      team: value("APPLE_TEAM_ID"),
      notaryKey: value("APPLE_NOTARY_KEY"),
      notaryKeyId: value("APPLE_NOTARY_KEY_ID"),
      notaryIssuer: value("APPLE_NOTARY_ISSUER_ID"),
    },
  };
}

export type Signing = { kind: "developer-id"; keys: AppleKeys } | { kind: "trial" } | { kind: "ad-hoc"; warning?: string };

/** How the programs are signed, from GASHO_SIGNING and the secrets (see the top). */
export function signingOf(env: NodeJS.ProcessEnv = process.env): Signing {
  const mode = env.GASHO_SIGNING ?? "";
  if (mode === "trial") return { kind: "trial" };
  if (mode === "ad-hoc") return { kind: "ad-hoc" };
  if (mode !== "") throw new Error(`GASHO_SIGNING is ${mode}: it is trial, ad-hoc or not set`);
  const apple = appleSigning(env);
  return "keys" in apple ? { kind: "developer-id", keys: apple.keys } : { kind: "ad-hoc", warning: unsignedWarning(apple.missing) };
}

/** The warning of a release left signed ad hoc (a workflow command: GitHub Actions shows it on the run). */
export function unsignedWarning(missing: string[]): string {
  return `::warning title=gasho-daemon is not signed with Developer ID::The Actions secrets ${missing.join(", ")} are not set, so darwin-arm64's gasho-daemon and gasho-terminal-host are released signed ad hoc and not notarized: macOS asks again for the folders gasho-daemon reads after the update to it, and Gatekeeper stops them when a browser downloaded them (README.md, 署名).`;
}

/** The designated requirement of a program signed with Developer ID for `team`, as `codesign -d -r-` says it (the
 * team's ID unquoted; quoted too, when it does not read as a word). */
export function developerIdRequirement(identifier: string, team: string): string {
  return `designated => identifier "${identifier}" and anchor apple generic and certificate 1[field.1.2.840.113635.100.6.2.6] /* exists */ and certificate leaf[field.1.2.840.113635.100.6.1.13] /* exists */ and certificate leaf[subject.OU] = ${team}`;
}

/** What is wrong with `requirement` for a program signed with Developer ID for `team`, or undefined. */
export function developerIdProblem(requirement: string | undefined, identifier: string, team: string): string | undefined {
  if (!team) return "no APPLE_TEAM_ID to check the team by";
  const want = developerIdRequirement(identifier, team);
  if (requirement === want || requirement === developerIdRequirement(identifier, `"${team}"`)) return undefined;
  return `its designated requirement is ${requirement ?? "not there"}, not ${want}`;
}

/** The designated requirement of a program signed with a certificate made for the run (trial). */
export const TRIAL_RE = /^designated => identifier "([^"]+)" and certificate leaf = H"[0-9a-f]{40}"$/;

/** What is wrong with `requirement` for a program signed with a certificate of the run, or undefined. */
export function trialProblem(requirement: string | undefined, identifier: string): string | undefined {
  if (TRIAL_RE.exec(requirement ?? "")?.[1] === identifier) return undefined;
  return `its designated requirement is ${requirement ?? "not there"}, not the identifier "${identifier}" and a certificate`;
}

/** What is wrong with the signature `codesign -dv --verbose=4` describes: the hardened runtime; for Developer ID also
 * its authority and Apple's timestamp. */
export function signatureProblems(display: string, developerId: boolean): string[] {
  const problems: string[] = [];
  const flags = /^CodeDirectory .*\bflags=(0x[0-9a-f]+)\(([^)]*)\)/m.exec(display);
  if (!flags || (Number(flags[1]) & 0x10000) === 0) problems.push(`it is not signed with the hardened runtime (flags=${flags ? `${flags[1]}(${flags[2]})` : "none"})`);
  if (developerId) {
    if (!/^Authority=Developer ID Application: /m.test(display)) problems.push("it is not signed with a Developer ID Application certificate");
    if (!/^Timestamp=/m.test(display)) problems.push("its signature has no timestamp of Apple's");
  }
  return problems;
}

/** codesign's arguments that sign `file`: the hardened runtime, the identifier, the identity `hash` of `keychain`, and
 * the `entitlements` (a plist) when it needs any. */
export function codesignArgs(file: string, identifier: string, hash: string, keychain: string, timestamp: boolean, entitlements?: string): string[] {
  return [
    "--force",
    "--options",
    "runtime",
    timestamp ? "--timestamp" : "--timestamp=none",
    "--identifier",
    identifier,
    ...(entitlements ? ["--entitlements", entitlements] : []),
    "--keychain",
    keychain,
    "--sign",
    hash,
    file,
  ];
}

export interface NotaryAuth {
  /** The path of the .p8. */
  key: string;
  keyId: string;
  issuer: string;
}

/** xcrun's arguments for notarytool: submit `what` (the zip) and wait for the answer, or the log of submission `what`. */
export function notarytoolArgs(command: "submit" | "log", what: string, auth: NotaryAuth): string[] {
  const keys = ["--key", auth.key, "--key-id", auth.keyId, "--issuer", auth.issuer];
  if (command === "log") return ["notarytool", "log", what, ...keys];
  return ["notarytool", "submit", what, ...keys, "--wait", "--timeout", NOTARY_TIMEOUT, "--output-format", "json"];
}

/** The submission's ID and status in what `notarytool submit --output-format json` printed. */
export function notaryResult(out: string): { id?: string; status: string } {
  try {
    const json = JSON.parse(out) as { id?: unknown; status?: unknown };
    return { id: typeof json.id === "string" ? json.id : undefined, status: typeof json.status === "string" ? json.status : "unknown" };
  } catch {
    return { status: "unknown" };
  }
}

/** The program's designated requirement, as `codesign -d -r-` says it ("designated => …"; "# designated => cdhash …"
 * for one signed ad hoc, which has only the one implied). */
export function designated(file: string): string | undefined {
  const out = execFileSync("codesign", ["-d", "-r-", file], { encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] });
  return out.split("\n").find((l) => /^(# )?designated => /.test(l));
}

/** What `codesign -dv --verbose=4` says of the program's signature (it writes to stderr). */
export function display(file: string): string {
  const r = spawnSync("codesign", ["-dv", "--verbose=4", file], { encoding: "utf8" });
  if (r.status !== 0) throw new Error(`codesign -dv ${file}: ${r.stderr.trim()}`);
  return `${r.stdout}${r.stderr}`;
}

function security(...args: string[]): string {
  return execFileSync("security", args, { encoding: "utf8", stdio: ["ignore", "pipe", "inherit"] });
}

/** The user's keychain search list. */
function searchList(): string[] {
  return [...security("list-keychains", "-d", "user").matchAll(/"([^"]*)"/g)].map((m) => m[1]);
}

/** A certificate for code signing, signed by itself, and its .p12 in <dir>, for a trial: it lives as long as the run. */
function trialKey(dir: string): { p12: Buffer; password: string } {
  const at = (f: string) => path.join(dir, f);
  fs.writeFileSync(
    at("certificate.cnf"),
    "[req]\ndistinguished_name = dn\nx509_extensions = ext\nprompt = no\n[dn]\nCN = Gasho Daemon (trial)\n[ext]\nbasicConstraints = critical, CA:false\nkeyUsage = critical, digitalSignature\nextendedKeyUsage = critical, codeSigning\n",
  );
  const password = crypto.randomBytes(24).toString("base64url");
  fs.writeFileSync(at("password"), password, { mode: 0o600 });
  const openssl = (...args: string[]) => execFileSync("openssl", args, { stdio: ["ignore", "ignore", "pipe"] });
  openssl("req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "7", "-config", at("certificate.cnf"), "-keyout", at("key.pem"), "-out", at("certificate.pem"));
  // The ciphers macOS's `security import` reads: it does not read what OpenSSL 3 and later make by default ("MAC
  // verification failed").
  openssl("pkcs12", "-export", "-inkey", at("key.pem"), "-in", at("certificate.pem"), "-name", "Gasho Daemon (trial)", "-out", at("trial.p12"), "-passout", `file:${at("password")}`, "-certpbe", "PBE-SHA1-3DES", "-keypbe", "PBE-SHA1-3DES", "-macalg", "sha1");
  return { p12: fs.readFileSync(at("trial.p12")), password };
}

/** Signs the programs `names` (those of SIGNED, by default) in <dir>, in a keychain of its own that is removed
 * afterwards, and checks what codesign made of them: it throws when one is not signed as `signing` asks. */
export function sign(dir: string, signing: { kind: "developer-id"; keys: AppleKeys } | { kind: "trial" }, names: string[] = Object.keys(SIGNED)): void {
  const programs = names.map((name) => [name, IDENTIFIERS[name]] as const);
  const developerId = signing.kind === "developer-id";
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "gasho-signing-"));
  const keychain = path.join(tmp, "signing.keychain-db");
  const pass = crypto.randomBytes(16).toString("hex");
  try {
    fs.chmodSync(tmp, 0o700);
    const key = developerId ? signing.keys : trialKey(tmp);
    fs.writeFileSync(path.join(tmp, "signing.p12"), key.p12, { mode: 0o600 });
    security("create-keychain", "-p", pass, keychain);
    security("set-keychain-settings", keychain);
    security("unlock-keychain", "-p", pass, keychain);
    security("import", path.join(tmp, "signing.p12"), "-k", keychain, "-P", key.password, "-T", "/usr/bin/codesign");
    if (developerId) {
      // Not fatal: the runner may have it, and codesign says so if the chain is not whole.
      try {
        execFileSync("curl", ["-fsS", "-o", path.join(tmp, "DeveloperIDG2CA.cer"), DEVELOPER_ID_CA], { stdio: ["ignore", "ignore", "inherit"] });
        security("import", path.join(tmp, "DeveloperIDG2CA.cer"), "-k", keychain);
      } catch {
        console.log(`could not add ${DEVELOPER_ID_CA} to the keychain: codesign uses what the Mac has`);
      }
    }
    // codesign may use the key without asking.
    security("set-key-partition-list", "-S", "apple-tool:,apple:,codesign:", "-s", "-k", pass, keychain);
    const hash = /^\s*1\) ([0-9A-F]{40}) /m.exec(security("find-identity", "-p", "codesigning", keychain))?.[1];
    if (!hash) throw new Error("the .p12 has no certificate for code signing with its key");
    // codesign finds a certificate macOS does not trust only in a keychain of the search list (--keychain alone: "no
    // identity found"); the list is put back whatever happens. Meanwhile a signal does not end this process before
    // that (Ctrl+C stops codesign, which fails).
    const saved = searchList();
    const wait = () => {};
    process.on("SIGINT", wait).on("SIGTERM", wait);
    try {
      security("list-keychains", "-d", "user", "-s", keychain, ...saved);
      for (const [name, identifier] of programs) {
        execFileSync("codesign", codesignArgs(path.join(dir, name), identifier, hash, keychain, developerId, ENTITLEMENTS[name]), { stdio: "inherit" });
      }
    } finally {
      security("list-keychains", "-d", "user", "-s", ...saved);
      process.off("SIGINT", wait).off("SIGTERM", wait);
    }
    for (const [name, identifier] of programs) {
      const file = path.join(dir, name);
      execFileSync("codesign", ["--verify", "--strict", "--verbose=2", file], { stdio: "inherit" });
      const said = designated(file);
      const problems = [developerId ? developerIdProblem(said, identifier, signing.keys.team) : trialProblem(said, identifier), ...signatureProblems(display(file), developerId)].filter((p) => p !== undefined);
      if (problems.length > 0) throw new Error(`${file} was signed, but ${problems.join("; ")}`);
      console.log(`signed ${path.relative(process.cwd(), file)}: ${said}`);
    }
  } finally {
    try {
      security("delete-keychain", keychain);
    } catch {
      // Not made: nothing to remove.
    }
    fs.rmSync(tmp, { recursive: true, force: true });
  }
}

/** Has Apple notarize the programs of SIGNED in <dir> (signed with Developer ID), in one zip: it throws, with Apple's
 * log, unless they are Accepted. A program alone holds no ticket (nothing is stapled), so Gatekeeper asks Apple. */
export function notarize(dir: string, keys: AppleKeys, names: string[] = Object.keys(SIGNED)): void {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "gasho-notary-"));
  try {
    fs.chmodSync(tmp, 0o700);
    const auth: NotaryAuth = { key: path.join(tmp, "AuthKey.p8"), keyId: keys.notaryKeyId, issuer: keys.notaryIssuer };
    fs.writeFileSync(auth.key, `${keys.notaryKey}\n`, { mode: 0o600 });
    const programs = path.join(tmp, "gasho-daemon");
    fs.mkdirSync(programs);
    for (const name of names) fs.copyFileSync(path.join(dir, name), path.join(programs, name));
    const zip = path.join(tmp, "gasho-daemon.zip");
    execFileSync("ditto", ["-c", "-k", "--keepParent", programs, zip], { stdio: "inherit" });
    console.log(`submitting ${names.join(" and ")} to Apple's notary service (this takes some minutes)`);
    // It may fail with no JSON (a key Apple refuses) or end well with a status that is not Accepted: the status decides.
    const submit = spawnSync("xcrun", notarytoolArgs("submit", zip, auth), { encoding: "utf8", stdio: ["ignore", "pipe", "inherit"] });
    const result = notaryResult(submit.stdout ?? "");
    if (result.status !== "Accepted") {
      console.error(submit.stdout);
      if (result.id) spawnSync("xcrun", notarytoolArgs("log", result.id, auth), { stdio: ["ignore", "inherit", "inherit"] });
      throw new Error(`Apple did not notarize ${names.join(" and ")}: ${result.status}${result.id ? ` (submission ${result.id})` : ""}`);
    }
    console.log(`notarized ${names.join(" and ")} (submission ${result.id})`);
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
}

/** Signs the programs `names` in <dir> as GASHO_SIGNING and the secrets choose (see the top). */
export function signRelease(dir: string, env: NodeJS.ProcessEnv = process.env, names: string[] = Object.keys(SIGNED)): void {
  const signing = signingOf(env);
  if (signing.kind === "ad-hoc") {
    if (signing.warning) console.log(signing.warning);
    console.log(`${names.join(" and ")} are left signed ad hoc`);
    return;
  }
  sign(dir, signing, names);
  if (signing.kind === "developer-id") notarize(dir, signing.keys, names);
  else console.log("a trial: signed with a certificate made for this run, and not notarized");
}

if (import.meta.main) {
  const args = process.argv.slice(2);
  const names = args.slice(1);
  if (args.length < 1 || args[0].startsWith("-") || names.some((n) => !IDENTIFIERS[n])) {
    console.error(`usage: node scripts/sign.ts <dir> [${Object.keys(IDENTIFIERS).join(" | ")} ...]`);
    process.exit(2);
  }
  signRelease(path.resolve(args[0]), process.env, names.length > 0 ? names : undefined);
}
