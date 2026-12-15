// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Signs the macOS gasho-daemon with the certificate of the releases (one made for code signing and signed by itself,
// kept in the Actions secrets) and an identifier that stays, so that its designated requirement (`codesign -d -r-`) is
// the same in every version: identifier "org.4rtofl.gasho-daemon" and certificate leaf = H"<the certificate's SHA-1>".
// macOS (TCC) keeps what the user allowed gasho-daemon (the Documents folder and the like) by that requirement and the
// path it runs from, which the service keeps the same too (place_service_copy in daemon/src/install.rs).
// gasho-terminal-host is left as the linker signed it (ad hoc): it runs under gasho-daemon, which macOS asks for.
//
//   node scripts/sign.ts <dir>                       signs <dir>/gasho-daemon with GASHO_SIGNING_P12 (the .p12, in
//                                                    base64) and GASHO_SIGNING_PASSWORD (native.ts does, for darwin).
//                                                    One at a time: it changes the keychain search list while it signs
//   node scripts/sign.ts key <dir> [--name NAME] [--env]
//                                                    makes a certificate in <dir>: signing.p12 and its password in
//                                                    password (README.md「署名」). With --env, prints them as
//                                                    GASHO_SIGNING_P12=… and GASHO_SIGNING_PASSWORD=… (CI signs with
//                                                    one it makes)
import { execFileSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

export const IDENTIFIER = "org.4rtofl.gasho-daemon";
/** The program signed: the one macOS asks for. */
export const SIGNED = "gasho-daemon";
/** The designated requirement of a gasho-daemon signed here. */
export const DESIGNATED_RE = /^designated => identifier "org\.4rtofl\.gasho-daemon" and certificate leaf = H"([0-9a-f]{40})"$/;
/** The days a certificate made here lasts: macOS takes a signature for invalid once its certificate expires. */
const DAYS = 36500;

export interface SigningKey {
  p12: Buffer;
  password: string;
}

export function signingKey(env: NodeJS.ProcessEnv = process.env): SigningKey | undefined {
  const p12 = env.GASHO_SIGNING_P12?.trim();
  return p12 ? { p12: Buffer.from(p12, "base64"), password: env.GASHO_SIGNING_PASSWORD ?? "" } : undefined;
}

/** The program's designated requirement, as `codesign -d -r-` says it ("designated => …"; "# designated => cdhash …"
 * for one signed ad hoc, which has only the one implied). */
export function designated(file: string): string | undefined {
  const out = execFileSync("codesign", ["-d", "-r-", file], { encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] });
  return out.split("\n").find((l) => /^(# )?designated => /.test(l));
}

function security(...args: string[]): string {
  return execFileSync("security", args, { encoding: "utf8", stdio: ["ignore", "pipe", "inherit"] });
}

/** The user's keychain search list. */
function searchList(): string[] {
  return [...security("list-keychains", "-d", "user").matchAll(/"([^"]*)"/g)].map((m) => m[1]);
}

/** Signs <dir>/gasho-daemon with the key, in a keychain of its own that is removed afterwards. */
export function sign(dir: string, key: SigningKey): void {
  const file = path.join(dir, SIGNED);
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "gasho-signing-"));
  const keychain = path.join(tmp, "signing.keychain-db");
  const pass = crypto.randomBytes(16).toString("hex");
  try {
    fs.writeFileSync(path.join(tmp, "signing.p12"), key.p12, { mode: 0o600 });
    security("create-keychain", "-p", pass, keychain);
    security("set-keychain-settings", keychain);
    security("unlock-keychain", "-p", pass, keychain);
    security("import", path.join(tmp, "signing.p12"), "-k", keychain, "-P", key.password, "-T", "/usr/bin/codesign");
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
      execFileSync("codesign", ["--force", "--sign", hash, "--identifier", IDENTIFIER, "--timestamp=none", "--keychain", keychain, file], { stdio: "inherit" });
    } finally {
      security("list-keychains", "-d", "user", "-s", ...saved);
      process.off("SIGINT", wait).off("SIGTERM", wait);
    }
    const said = designated(file);
    if (said !== `designated => identifier "${IDENTIFIER}" and certificate leaf = H"${hash.toLowerCase()}"`) throw new Error(`${file} was signed, but its designated requirement is ${said}`);
    console.log(`signed ${path.relative(process.cwd(), file)}: ${said}`);
  } finally {
    try {
      security("delete-keychain", keychain);
    } catch {
      // Not made: nothing to remove.
    }
    fs.rmSync(tmp, { recursive: true, force: true });
  }
}

/** Makes a certificate for code signing, signed by itself, and its .p12 in <dir>. */
function makeKey(dir: string, name: string): SigningKey {
  fs.mkdirSync(dir, { recursive: true, mode: 0o700 });
  const at = (f: string) => path.join(dir, f);
  fs.writeFileSync(
    at("certificate.cnf"),
    `[req]\ndistinguished_name = dn\nx509_extensions = ext\nprompt = no\n[dn]\nCN = ${name}\n[ext]\nbasicConstraints = critical, CA:false\nkeyUsage = critical, digitalSignature\nextendedKeyUsage = critical, codeSigning\n`,
  );
  const password = crypto.randomBytes(24).toString("base64url");
  fs.writeFileSync(at("password"), password, { mode: 0o600 });
  const openssl = (...args: string[]) => execFileSync("openssl", args, { stdio: ["ignore", "ignore", "pipe"] });
  openssl("req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", String(DAYS), "-config", at("certificate.cnf"), "-keyout", at("key.pem"), "-out", at("certificate.pem"));
  fs.chmodSync(at("key.pem"), 0o600);
  // The ciphers macOS's `security import` reads: it does not read what OpenSSL 3 and later make by default ("MAC
  // verification failed").
  openssl("pkcs12", "-export", "-inkey", at("key.pem"), "-in", at("certificate.pem"), "-name", name, "-out", at("signing.p12"), "-passout", `file:${at("password")}`, "-certpbe", "PBE-SHA1-3DES", "-keypbe", "PBE-SHA1-3DES", "-macalg", "sha1");
  fs.rmSync(at("key.pem"));
  return { p12: fs.readFileSync(at("signing.p12")), password };
}

if (import.meta.main) {
  const args = process.argv.slice(2);
  const flag = (name: string) => {
    const i = args.indexOf(name);
    return i >= 0 ? args.splice(i, 1).length > 0 : false;
  };
  const opt = (name: string) => {
    const i = args.indexOf(name);
    return i >= 0 ? args.splice(i, 2)[1] : undefined;
  };
  const env = flag("--env");
  const name = opt("--name") ?? "Gasho Daemon";
  if (args[0] === "key" && args.length === 2) {
    const dir = path.resolve(args[1]);
    const key = makeKey(dir, name);
    if (env) console.log(`GASHO_SIGNING_P12=${key.p12.toString("base64")}\nGASHO_SIGNING_PASSWORD=${key.password}`);
    else console.log(`made ${path.join(dir, "signing.p12")} (${name}) and its password in ${path.join(dir, "password")}`);
  } else if (args.length === 1 && args[0] !== "key") {
    const key = signingKey();
    if (!key) {
      console.error("no GASHO_SIGNING_P12 to sign with");
      process.exit(1);
    }
    sign(path.resolve(args[0]), key);
  } else {
    console.error("usage: node scripts/sign.ts <dir> | node scripts/sign.ts key <dir> [--name NAME] [--env]");
    process.exit(2);
  }
}
