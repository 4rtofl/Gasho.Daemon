// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Answers https://gasho.4rtofl.org/daemon/ with the releases of gasho-daemon, which live in the GitHub Releases of
// 4rtofl/Gasho.Daemon (tag daemon-v<version>; scripts/release.ts). install.sh, gasho-daemon and the Gasho server are only
// told the URLs here, so the files can move by changing this Worker alone:
//
//   /daemon/install.sh                                 install.sh of the latest release (the Beta channel)
//   /daemon/latest.json                                manifest.json of the latest release (the Beta channel)
//   /daemon/stable/install.sh                          install.sh of the release stable.json names (the Stable channel)
//   /daemon/stable/latest.json                         manifest.json of the release stable.json names
//   /daemon/<version>/install.sh, …/manifest.json      the files of the release daemon-v<version> (pre-releases too)
//   /daemon/<version>/gasho-daemon-<platform>.tar.gz   302 to the file on GitHub (the tarballs do not pass through here)
//
// install.sh and the JSON are fetched from GitHub and answered with 200, kept for a few minutes in Cloudflare's cache.
// Anything else is 404, and so is what GitHub has not got: the latest release while there are only pre-releases (GitHub's
// releases/latest leaves them out), or a version not published. No token: the repository is public.
//
// When GitHub fails, cannot be reached, or has not sent the file within 5 seconds, they are a 302 to the same file on
// GitHub (not cached): the one asking may well reach GitHub when this Worker does not (Gasho.Epic#1526).
//
// stable.json is the main branch's of 4rtofl/Gasho.Epic (Gasho.Epic#261, #265), read without a token (the repository is
// public): {"epic": "<commit>", "daemon": "x.y.z", "hub": "x.y.z", "web": "x.y.z"}. People raise a set of versions to
// Stable by changing it; nothing is built again. While it is not there (404) /daemon/stable/* are 404, and when it
// cannot be read, or says no version of gasho-daemon, they are 502 (not cached). The channel of a gasho-daemon is the
// Gasho server's (release.channel), so /daemon/stable/install.sh is the release's install.sh as it is: it installs the
// version it was made for.

/** The versions: x.y.z, the way scripts/release.ts makes them. */
export const VERSION_RE = /^\d{1,9}\.\d{1,9}\.\d{1,9}$/;
/** The machines a release has a tarball for (RELEASE_TARGETS in scripts/native.ts). */
export const PLATFORMS = ["darwin-arm64", "linux-x64"];

/** How long an answer from GitHub is kept, in seconds: a file, and the 404 of one that is not there (yet). */
export const FOUND_TTL = 300;
export const MISSING_TTL = 60;
/** How long GitHub is waited for, until the whole file is here, in milliseconds. */
const TIMEOUT_MS = 5_000;

export const TEXT = "text/plain; charset=utf-8";
export const JSON_TYPE = "application/json";

export interface Env {
	/** The Releases of the repository, e.g. https://github.com/4rtofl/Gasho.Daemon/releases (vars in wrangler.jsonc). */
	RELEASES: string;
	/** Gasho.Epic's stable.json, e.g. https://raw.githubusercontent.com/4rtofl/Gasho.Epic/main/stable.json. */
	STABLE: string;
}

/** What a path is answered with: a file fetched from GitHub, a redirect to one, or a file of the Stable release. */
export type Route =
	| { kind: "fetch"; url: string; type: string }
	| { kind: "redirect"; url: string }
	| { kind: "stable"; file: "install.sh" | "manifest.json"; type: string };

/** The route of the path, or null for one this Worker does not answer (404). */
export function route(pathname: string, releases: string): Route | null {
	const latest = `${releases}/latest/download`;
	if (pathname === "/daemon/install.sh") return { kind: "fetch", url: `${latest}/install.sh`, type: TEXT };
	if (pathname === "/daemon/latest.json") return { kind: "fetch", url: `${latest}/manifest.json`, type: JSON_TYPE };
	if (pathname === "/daemon/stable/install.sh") return { kind: "stable", file: "install.sh", type: TEXT };
	if (pathname === "/daemon/stable/latest.json") return { kind: "stable", file: "manifest.json", type: JSON_TYPE };
	const m = /^\/daemon\/([^/]+)\/([^/]+)$/.exec(pathname);
	if (!m || !VERSION_RE.test(m[1]!)) return null;
	const [, version, file] = m as unknown as [string, string, string];
	const at = `${releases}/download/daemon-v${version}`;
	if (file === "install.sh") return { kind: "fetch", url: `${at}/install.sh`, type: TEXT };
	if (file === "manifest.json") return { kind: "fetch", url: `${at}/manifest.json`, type: JSON_TYPE };
	if (PLATFORMS.some((p) => file === `gasho-daemon-${p}.tar.gz`)) return { kind: "redirect", url: `${at}/${file}` };
	return null;
}

/** The part of Cloudflare's Cache (caches.default) used here. */
export interface CacheLike {
	match(key: Request): Promise<Response | undefined>;
	put(key: Request, response: Response): Promise<void>;
}

export interface Deps {
	fetcher?: typeof fetch;
	cache?: CacheLike;
	/** Lets the cache be written after the answer is sent (ctx.waitUntil). */
	waitUntil?: (p: Promise<unknown>) => void;
}

function cacheControl(seconds: number): string {
	return `public, max-age=${seconds}`;
}

function notFound(seconds = MISSING_TTL): Response {
	return new Response("Not Found\n", { status: 404, headers: { "Content-Type": TEXT, "Cache-Control": cacheControl(seconds) } });
}

function badGateway(): Response {
	return new Response("Bad Gateway\n", { status: 502, headers: { "Content-Type": TEXT, "Cache-Control": "no-store" } });
}

/** The version of gasho-daemon a stable.json says, or null when it says none. */
export function stableVersion(text: string): string | null {
	let v: unknown;
	try {
		v = JSON.parse(text);
	} catch {
		return null;
	}
	const daemon = v !== null && typeof v === "object" ? (v as Record<string, unknown>).daemon : undefined;
	return typeof daemon === "string" && VERSION_RE.test(daemon) ? daemon : null;
}

/** Answers /daemon/stable/*: reads stable.json, then the file of the release it names. */
async function fromStable(r: Extract<Route, { kind: "stable" }>, env: Env, releases: string, fetcher: typeof fetch, log: (s: string) => void): Promise<Response> {
	let text: string;
	try {
		const res = await fetcher(env.STABLE, { headers: { "User-Agent": "gasho-daemon-install" }, redirect: "follow", signal: AbortSignal.timeout(TIMEOUT_MS) });
		if (res.status !== 200) {
			await res.body?.cancel();
			if (res.status === 404) return notFound();
			log(`GET ${env.STABLE}: HTTP ${res.status}`);
			return badGateway();
		}
		text = await res.text();
	} catch (e) {
		log(`GET ${env.STABLE} failed: ${e instanceof Error ? e.message : String(e)}`);
		return badGateway();
	}
	const version = stableVersion(text);
	if (version === null) {
		log(`${env.STABLE} says no version of gasho-daemon`);
		return badGateway();
	}
	return fromGitHub({ kind: "fetch", url: `${releases}/download/daemon-v${version}/${r.file}`, type: r.type }, fetcher, log);
}

/** Fetches the file from GitHub (which redirects to its storage): 200 with it, 404 when GitHub has none, a 302 to it otherwise. */
async function fromGitHub(r: Extract<Route, { kind: "fetch" }>, fetcher: typeof fetch, log: (s: string) => void): Promise<Response> {
	try {
		const res = await fetcher(r.url, { headers: { "User-Agent": "gasho-daemon-install" }, redirect: "follow", signal: AbortSignal.timeout(TIMEOUT_MS) });
		if (res.status === 200) {
			const body = await res.arrayBuffer();
			return new Response(body, {
				status: 200,
				headers: { "Content-Type": r.type, "Cache-Control": cacheControl(FOUND_TTL), "X-Content-Type-Options": "nosniff" },
			});
		}
		await res.body?.cancel();
		if (res.status === 404) return notFound();
		log(`GET ${r.url}: HTTP ${res.status}`);
	} catch (e) {
		log(`GET ${r.url} failed: ${e instanceof Error ? e.message : String(e)}`);
	}
	return new Response(null, { status: 302, headers: { Location: r.url, "Cache-Control": "no-store" } });
}

/** Answers a request to the Worker. */
export async function handle(request: Request, env: Env, deps: Deps = {}, log: (s: string) => void = console.log): Promise<Response> {
	const { fetcher = fetch, cache, waitUntil = () => undefined } = deps;
	if (request.method !== "GET" && request.method !== "HEAD") {
		return new Response("Method Not Allowed\n", { status: 405, headers: { Allow: "GET, HEAD", "Content-Type": TEXT } });
	}
	const url = new URL(request.url);
	const releases = env.RELEASES.replace(/\/+$/, "");
	const r = route(url.pathname, releases);
	let res: Response;
	if (r === null) {
		res = notFound(FOUND_TTL);
	} else if (r.kind === "redirect") {
		res = new Response(null, { status: 302, headers: { Location: r.url, "Cache-Control": cacheControl(FOUND_TTL) } });
	} else {
		// The query is left out of the key, so that it cannot make every request go to GitHub.
		const key = new Request(`${url.origin}${url.pathname}`);
		const hit = await cache?.match(key);
		if (hit) {
			res = hit;
		} else {
			res = r.kind === "stable" ? await fromStable(r, env, releases, fetcher, log) : await fromGitHub(r, fetcher, log);
			if (cache && (res.status === 200 || res.status === 404)) waitUntil(cache.put(key, res.clone()));
		}
	}
	if (request.method === "HEAD") return new Response(null, { status: res.status, headers: res.headers });
	return res;
}
