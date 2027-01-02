// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Serves releases from a folder as gasho.4rtofl.org/daemon/ does (infra/install), for a trial Gasho and the checks of the
// update (scripts/check-update.sh): point GASHO_DAEMON_RELEASES at what it prints. The folder holds a release per
// version, as pack.ts builds it in dist/release (scripts/next-release.ts puts one there):
//
//   <dir>/<version>/manifest.json, install.sh, install.ps1, gasho-daemon-<platform>.tar.gz
//
// and it answers:
//
//   /daemon/<version>/manifest.json, …/install.sh, …/install.ps1      the file
//   /daemon/<version>/<tarball>                                       302 to /github/…, which is 302 to /assets/… (the
//                                                                     two redirects of the real one), the file at last
//   /daemon/latest.json, /daemon/install.sh, /daemon/install.ps1      the --latest version's, else 404 (pre-releases only)
//
//   node scripts/serve-releases.ts <dir> [--port N] [--host H] [--latest VERSION]
//
// The port is 0 (any) by default; the first line it prints is the base URL. It logs each request after it.
import fs from "node:fs";
import http from "node:http";
import path from "node:path";

const VERSION_RE = /^\d{1,9}\.\d{1,9}\.\d{1,9}$/;
const FILE_RE = /^[A-Za-z0-9][A-Za-z0-9._-]*$/;

export interface Options {
  dir: string;
  latest?: string;
}

/** What a path is answered with: a file, a redirect, or 404. */
export function route(o: Options, url: string): { file: string } | { redirect: string } | { status: 404 } {
  const parts = url.split("?")[0].split("/").filter((p) => p !== "");
  const file = (version: string, name: string) => {
    if (!VERSION_RE.test(version) || !FILE_RE.test(name)) return undefined;
    const f = path.join(o.dir, version, name);
    return fs.existsSync(f) && fs.statSync(f).isFile() ? f : undefined;
  };
  const [top, a, b] = parts;
  if (parts.length === 2 && top === "daemon" && (a === "latest.json" || a === "install.sh" || a === "install.ps1") && o.latest) {
    const f = file(o.latest, a === "latest.json" ? "manifest.json" : a);
    if (f) return { file: f };
  }
  if (parts.length === 3 && top === "daemon") {
    const f = file(a, b);
    if (f && b.endsWith(".tar.gz")) return { redirect: `/github/${a}/${b}` };
    if (f) return { file: f };
  }
  if (parts.length === 3 && top === "github" && file(a, b)) return { redirect: `/assets/${a}/${b}` };
  if (parts.length === 3 && top === "assets") {
    const f = file(a, b);
    if (f) return { file: f };
  }
  return { status: 404 };
}

export function serve(o: Options, port: number, host: string): Promise<http.Server> {
  const server = http.createServer((req, res) => {
    const r = route(o, req.url ?? "/");
    const said = "file" in r ? 200 : "redirect" in r ? 302 : 404;
    console.log(`${req.method} ${req.url} ${said}`);
    if ("file" in r) {
      res.writeHead(200, { "content-type": "application/octet-stream", "content-length": fs.statSync(r.file).size });
      fs.createReadStream(r.file).pipe(res);
    } else if ("redirect" in r) {
      res.writeHead(302, { location: r.redirect, "content-length": 0 });
      res.end();
    } else {
      res.writeHead(404, { "content-type": "text/plain" });
      res.end("Not Found\n");
    }
  });
  return new Promise((resolve) => server.listen(port, host, () => resolve(server)));
}

if (import.meta.main) {
  const args = process.argv.slice(2);
  const opt = (name: string) => {
    const i = args.indexOf(name);
    if (i < 0) return undefined;
    const v = args[i + 1];
    args.splice(i, 2);
    return v;
  };
  const port = Number(opt("--port") ?? 0);
  const host = opt("--host") ?? "127.0.0.1";
  const latest = opt("--latest");
  const [dir] = args;
  if (!dir || args.length !== 1 || !fs.existsSync(dir) || (latest !== undefined && !VERSION_RE.test(latest))) {
    console.error("usage: node scripts/serve-releases.ts <dir> [--port N] [--host H] [--latest VERSION]");
    process.exit(2);
  }
  const server = await serve({ dir: path.resolve(dir), latest }, port, host);
  const at = server.address();
  if (at && typeof at === "object") console.log(`http://${host}:${at.port}/daemon`);
}
