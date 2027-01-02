// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { test, type TestContext } from "node:test";
import { type CacheLike, type Env, handle, route } from "../src/install.ts";

const RELEASES = "https://github.com/4rtofl/Gasho.Daemon/releases";
const env: Env = { RELEASES };
const BASE = "https://gasho.4rtofl.org";

/** Answers GitHub's URLs from the files given (404 for the rest), and records the URLs fetched. */
function github(files: Record<string, string | number> = {}) {
	const urls: string[] = [];
	const fetcher = (async (url: string) => {
		urls.push(url);
		const f = files[url];
		if (typeof f === "number") return new Response("error", { status: f });
		return f === undefined ? new Response("Not Found", { status: 404 }) : new Response(f, { status: 200, headers: { "Content-Type": "application/octet-stream" } });
	}) as typeof fetch;
	return { urls, fetcher };
}

/** A cache kept in a map, with the writes waited for by waitUntil. */
function memoryCache() {
	const entries = new Map<string, Response>();
	const pending: Promise<unknown>[] = [];
	const cache: CacheLike = {
		async match(key) {
			return entries.get(key.url)?.clone();
		},
		async put(key, res) {
			entries.set(key.url, res);
		},
	};
	return { entries, cache, waitUntil: (p: Promise<unknown>) => pending.push(p), settled: () => Promise.all(pending) };
}

function get(path: string, method = "GET"): Request {
	return new Request(`${BASE}${path}`, { method });
}

/** A GitHub that cannot be reached. */
const unreachable = (async () => {
	throw new Error("network down");
}) as typeof fetch;

/** A GitHub that stops before the answer, or in the middle of the file, until the signal. */
function stalledGitHub(part: "answer" | "file") {
	return (async (_url: string, init: RequestInit) => {
		const givenUp = new Promise<never>((_, reject) => init.signal!.addEventListener("abort", () => reject(init.signal!.reason)));
		if (part === "answer") return givenUp;
		return new Response(new ReadableStream({ start: (c) => c.enqueue(new TextEncoder().encode("{")), pull: () => givenUp }));
	}) as typeof fetch;
}

/** Lets the time GitHub is waited for run out at once, and records how long it was to be. */
function noWaiting(t: TestContext): number[] {
	const waits: number[] = [];
	t.mock.method(AbortSignal, "timeout", (ms: number) => {
		waits.push(ms);
		const c = new AbortController();
		setTimeout(() => c.abort(new DOMException("The operation was aborted due to timeout", "TimeoutError")));
		return c.signal;
	});
	return waits;
}

/** Asks for the path with an empty cache, and gives what was logged and cached with the answer. */
async function ask(path: string, fetcher: typeof fetch) {
	const c = memoryCache();
	const logs: string[] = [];
	const deps = { fetcher, cache: c.cache, waitUntil: c.waitUntil };
	const res = await handle(get(path), env, deps, (s) => logs.push(s));
	await c.settled();
	return { res, logs, cached: c.entries.size, deps };
}

/** Checks that the answer is a 302 to the file on GitHub, which nothing keeps, and that why was logged. */
function assertSentToGitHub({ res, logs, cached }: Awaited<ReturnType<typeof ask>>, url: string, what: string) {
	assert.equal(res.status, 302, what);
	assert.equal(res.headers.get("Location"), url, what);
	assert.equal(res.headers.get("Cache-Control"), "no-store", what);
	assert.equal(cached, 0, what);
	assert.equal(logs.length, 1, what);
}

test("routes the paths of the table in the issue", () => {
	assert.deepEqual(route("/daemon/install.sh", RELEASES), { kind: "fetch", url: `${RELEASES}/latest/download/install.sh`, type: "text/plain; charset=utf-8" });
	assert.deepEqual(route("/daemon/latest.json", RELEASES), { kind: "fetch", url: `${RELEASES}/latest/download/manifest.json`, type: "application/json" });
	assert.deepEqual(route("/daemon/1.0.0/install.sh", RELEASES), { kind: "fetch", url: `${RELEASES}/download/daemon-v1.0.0/install.sh`, type: "text/plain; charset=utf-8" });
	assert.deepEqual(route("/daemon/1.2.3/manifest.json", RELEASES), { kind: "fetch", url: `${RELEASES}/download/daemon-v1.2.3/manifest.json`, type: "application/json" });
	assert.deepEqual(route("/daemon/1.0.0/gasho-daemon-linux-x64.tar.gz", RELEASES), { kind: "redirect", url: `${RELEASES}/download/daemon-v1.0.0/gasho-daemon-linux-x64.tar.gz` });
	assert.deepEqual(route("/daemon/123456789.0.10/gasho-daemon-darwin-arm64.tar.gz", RELEASES), {
		kind: "redirect",
		url: `${RELEASES}/download/daemon-v123456789.0.10/gasho-daemon-darwin-arm64.tar.gz`,
	});
});

test("routes Windows' files: install.ps1 and the two tarballs", () => {
	const text = "text/plain; charset=utf-8";
	assert.deepEqual(route("/daemon/install.ps1", RELEASES), { kind: "fetch", url: `${RELEASES}/latest/download/install.ps1`, type: text });
	assert.deepEqual(route("/daemon/1.2.3/install.ps1", RELEASES), { kind: "fetch", url: `${RELEASES}/download/daemon-v1.2.3/install.ps1`, type: text });
	for (const file of ["gasho-daemon-windows-x64.tar.gz", "gasho-plugin-host-windows-x64.tar.gz"]) {
		assert.deepEqual(route(`/daemon/1.2.3/${file}`, RELEASES), { kind: "redirect", url: `${RELEASES}/download/daemon-v1.2.3/${file}` });
	}
});

test("anything else is not routed", () => {
	for (const path of [
		"/",
		"/daemon",
		"/daemon/",
		"/daemon/latest",
		"/daemon/manifest.json",
		"/daemon/install.sh/",
		"/daemon/latest/install.sh",
		"/daemon/1.0.0",
		"/daemon/1.0.0/",
		"/daemon/1.0.0/README.md",
		"/daemon/1.0.0/gasho-daemon-linux-arm64.tar.gz",
		"/daemon/1.0.0/gasho-daemon-darwin-x64.tar.gz",
		"/daemon/1.0.0/gasho-daemon-linux-x64.tar",
		"/daemon/1.0.0/install.sh/x",
		"/daemon/1.0/install.sh",
		"/daemon/1.0.0.0/install.sh",
		"/daemon/v1.0.0/install.sh",
		"/daemon/1.0.0-rc.1/install.sh",
		"/daemon/1234567890.0.0/install.sh",
		"/daemon/1.0.x/install.sh",
		"/daemon/..%2F/install.sh",
		"/daemon/1.0.0%2Finstall.sh",
		"/other/1.0.0/install.sh",
		"/daemon/1.0.0/latest.json",
		"/daemon/stable",
		"/daemon/stable/",
		"/daemon/stable/manifest.json",
		"/daemon/stable/install.ps1",
		"/daemon/1.0.0/gasho-plugin-host-linux-x64.tar.gz",
		"/daemon/stable/1.0.0/install.sh",
		"/daemon/stable/gasho-daemon-linux-x64.tar.gz",
		"/hub/stable/latest.json",
	]) {
		assert.equal(route(path, RELEASES), null, path);
	}
});

test("install.sh and the JSON are fetched from GitHub and answered with their type", async () => {
	const gh = github({
		[`${RELEASES}/download/daemon-v1.0.0/install.sh`]: "#!/bin/sh\necho 1.0.0\n",
		[`${RELEASES}/download/daemon-v1.0.0/manifest.json`]: '{"version":"1.0.0"}',
		[`${RELEASES}/latest/download/install.sh`]: "#!/bin/sh\necho latest\n",
		[`${RELEASES}/latest/download/manifest.json`]: '{"version":"1.1.0"}',
	});
	const cases: [string, string, string][] = [
		["/daemon/1.0.0/install.sh", "text/plain; charset=utf-8", "#!/bin/sh\necho 1.0.0\n"],
		["/daemon/1.0.0/manifest.json", "application/json", '{"version":"1.0.0"}'],
		["/daemon/install.sh", "text/plain; charset=utf-8", "#!/bin/sh\necho latest\n"],
		["/daemon/latest.json", "application/json", '{"version":"1.1.0"}'],
	];
	for (const [path, type, body] of cases) {
		const res = await handle(get(path), env, { fetcher: gh.fetcher });
		assert.equal(res.status, 200, path);
		assert.equal(res.headers.get("Content-Type"), type, path);
		assert.equal(res.headers.get("Cache-Control"), "public, max-age=300", path);
		assert.equal(await res.text(), body, path);
	}
	// Each was fetched once, and GitHub's own Content-Type (application/octet-stream) was not passed on.
	assert.equal(gh.urls.length, 4);
});

test("GitHub follows its redirects, with a User-Agent", async () => {
	let init: RequestInit | undefined;
	await handle(get("/daemon/1.0.0/manifest.json"), env, {
		fetcher: (async (_url: string, i: RequestInit) => {
			init = i;
			return new Response("{}");
		}) as typeof fetch,
	});
	assert.equal(init?.redirect, "follow");
	assert.ok((init?.headers as Record<string, string>)["User-Agent"]);
});

test("a file GitHub has not got is 404: the latest while there are only pre-releases, a version not published", async () => {
	const gh = github({ [`${RELEASES}/download/daemon-v1.0.0/manifest.json`]: "{}" });
	for (const path of ["/daemon/install.sh", "/daemon/latest.json", "/daemon/1.0.0/install.sh", "/daemon/9.9.9/manifest.json"]) {
		const res = await handle(get(path), env, { fetcher: gh.fetcher });
		assert.equal(res.status, 404, path);
		assert.equal(res.headers.get("Cache-Control"), "public, max-age=60", path);
	}
});

test("paths not routed are 404 without asking GitHub", async () => {
	const gh = github();
	for (const path of ["/daemon/", "/daemon/1.0/install.sh", "/daemon/1.0.0/gasho-daemon-linux-arm64.tar.gz", "/daemon/1.0.0/other.txt"]) {
		const res = await handle(get(path), env, { fetcher: gh.fetcher });
		assert.equal(res.status, 404, path);
	}
	assert.deepEqual(gh.urls, []);
});

test("the tarballs are a 302 to GitHub's releases/download, without asking GitHub", async () => {
	const gh = github();
	for (const platform of ["linux-x64", "darwin-arm64"]) {
		const res = await handle(get(`/daemon/1.0.0/gasho-daemon-${platform}.tar.gz`), env, { fetcher: gh.fetcher });
		assert.equal(res.status, 302);
		assert.equal(res.headers.get("Location"), `https://github.com/4rtofl/Gasho.Daemon/releases/download/daemon-v1.0.0/gasho-daemon-${platform}.tar.gz`);
		assert.equal(res.headers.get("Cache-Control"), "public, max-age=300");
	}
	assert.deepEqual(gh.urls, []);
});

test("when GitHub fails, its files are a 302 to GitHub, not cached: the next request asks GitHub again", async () => {
	const files: [string, string][] = [
		["/daemon/install.sh", `${RELEASES}/latest/download/install.sh`],
		["/daemon/latest.json", `${RELEASES}/latest/download/manifest.json`],
		["/daemon/1.0.0/install.sh", `${RELEASES}/download/daemon-v1.0.0/install.sh`],
		["/daemon/1.0.0/manifest.json", `${RELEASES}/download/daemon-v1.0.0/manifest.json`],
	];
	for (const [path, url] of files) {
		for (const fetcher of [github({ [url]: 503 }).fetcher, unreachable]) {
			const asked = await ask(path, fetcher);
			assertSentToGitHub(asked, url, path);
			const next = await handle(get(path), env, { ...asked.deps, fetcher: github({ [url]: "back" }).fetcher });
			assert.equal(next.status, 200, path);
			assert.equal(await next.text(), "back", path);
		}
	}
});

test("GitHub is waited for 5 seconds, for its answer and for the whole file: then the same 302", async (t) => {
	const waits = noWaiting(t);
	for (const part of ["answer", "file"] as const) {
		assertSentToGitHub(await ask("/daemon/1.0.0/manifest.json", stalledGitHub(part)), `${RELEASES}/download/daemon-v1.0.0/manifest.json`, part);
	}
	assert.deepEqual(waits, [5000, 5000]);
});

test("found files and 404s from GitHub are cached by path, without the query", async () => {
	const gh = github({ [`${RELEASES}/download/daemon-v1.0.0/manifest.json`]: '{"version":"1.0.0"}' });
	const c = memoryCache();
	const deps = { fetcher: gh.fetcher, cache: c.cache, waitUntil: c.waitUntil };
	assert.equal((await handle(get("/daemon/1.0.0/manifest.json"), env, deps)).status, 200);
	assert.equal((await handle(get("/daemon/latest.json"), env, deps)).status, 404);
	await c.settled();
	assert.deepEqual([...c.entries.keys()].sort(), [`${BASE}/daemon/1.0.0/manifest.json`, `${BASE}/daemon/latest.json`]);
	assert.equal(gh.urls.length, 2);

	const again = await handle(get("/daemon/1.0.0/manifest.json?x=1"), env, deps);
	assert.equal(again.status, 200);
	assert.equal(again.headers.get("Content-Type"), "application/json");
	assert.equal(await again.text(), '{"version":"1.0.0"}');
	assert.equal((await handle(get("/daemon/latest.json"), env, deps)).status, 404);
	assert.equal(gh.urls.length, 2);
});

test("HEAD answers like GET without the body; other methods are 405", async () => {
	const gh = github({ [`${RELEASES}/download/daemon-v1.0.0/install.sh`]: "#!/bin/sh\n" });
	const head = await handle(get("/daemon/1.0.0/install.sh", "HEAD"), env, { fetcher: gh.fetcher });
	assert.equal(head.status, 200);
	assert.equal(head.headers.get("Content-Type"), "text/plain; charset=utf-8");
	assert.equal(head.body, null);
	const redirect = await handle(get("/daemon/1.0.0/gasho-daemon-linux-x64.tar.gz", "HEAD"), env, { fetcher: gh.fetcher });
	assert.equal(redirect.status, 302);
	const post = await handle(get("/daemon/1.0.0/install.sh", "POST"), env, { fetcher: gh.fetcher });
	assert.equal(post.status, 405);
	assert.equal(post.headers.get("Allow"), "GET, HEAD");
});

test("a trailing slash on RELEASES makes no difference", async () => {
	const res = await handle(get("/daemon/1.0.0/gasho-daemon-linux-x64.tar.gz"), { RELEASES: `${RELEASES}/` });
	assert.equal(res.headers.get("Location"), `${RELEASES}/download/daemon-v1.0.0/gasho-daemon-linux-x64.tar.gz`);
});

// ---- /daemon/stable/, kept for what was installed while there was a Stable channel (Gasho.Epic#1017) ----

/** Each /daemon/stable/ path, and the path of the latest release it answers the same as. */
const STABLE_PATHS: [string, string][] = [
	["/daemon/stable/install.sh", "/daemon/install.sh"],
	["/daemon/stable/latest.json", "/daemon/latest.json"],
];

test("/daemon/stable/* are routed to the latest release, the same as /daemon/*", () => {
	for (const [stable, latest] of STABLE_PATHS) {
		assert.notEqual(route(stable, RELEASES), null, stable);
		assert.deepEqual(route(stable, RELEASES), route(latest, RELEASES), stable);
	}
});

test("/daemon/stable/* answer the files of the latest release, the same as /daemon/*", async () => {
	const { fetcher } = github({
		[`${RELEASES}/latest/download/install.sh`]: '#!/bin/sh\nVERSION="1.99.0"\n',
		[`${RELEASES}/latest/download/manifest.json`]: '{"version":"1.99.0"}',
	});
	for (const [stable, latest] of STABLE_PATHS) {
		const res = await handle(get(stable), env, { fetcher });
		const same = await handle(get(latest), env, { fetcher });
		assert.equal(res.status, 200, stable);
		assert.deepEqual([...res.headers], [...same.headers], stable);
		const body = await res.text();
		assert.match(body, /1\.99\.0/, stable);
		assert.equal(body, await same.text(), stable);
	}
});

test("/daemon/stable/* ask GitHub for the latest release only, never for stable.json", async () => {
	const gh = github({
		[`${RELEASES}/latest/download/install.sh`]: "#!/bin/sh\n",
		[`${RELEASES}/latest/download/manifest.json`]: "{}",
	});
	for (const [stable] of STABLE_PATHS) await handle(get(stable), env, { fetcher: gh.fetcher });
	assert.deepEqual(gh.urls, [`${RELEASES}/latest/download/install.sh`, `${RELEASES}/latest/download/manifest.json`]);
});

test("when GitHub fails or stalls, /daemon/stable/* are a 302 to the latest release's files on GitHub, not cached", async (t) => {
	const files: [string, string][] = [
		["/daemon/stable/install.sh", `${RELEASES}/latest/download/install.sh`],
		["/daemon/stable/latest.json", `${RELEASES}/latest/download/manifest.json`],
	];
	const waits = noWaiting(t);
	for (const [path, url] of files) {
		for (const fetcher of [github({ [url]: 503 }).fetcher, unreachable, stalledGitHub("answer"), stalledGitHub("file")]) {
			assertSentToGitHub(await ask(path, fetcher), url, path);
		}
	}
	assert.deepEqual([...new Set(waits)], [5000]);
});

// ---- The Worker's settings and commands (Gasho.Epic#1688) ----

/** A file of infra/install, as text: cloudflare.config.ts is not imported, since CI runs this without npm install. */
function text(name: string): Promise<string> {
	return readFile(new URL(`../${name}`, import.meta.url), "utf8");
}

test("cloudflare.config.ts gives the Worker no stable.json", async () => {
	const config = await text("cloudflare.config.ts");
	assert.match(config, /\bRELEASES:/);
	assert.doesNotMatch(config, /\bSTABLE\b|stable\.json/);
});

test("cloudflare.config.ts has the settings wrangler.jsonc had", async () => {
	const config = await text("cloudflare.config.ts");
	for (const setting of [
		/^\t\tname: "gasho-daemon-install",$/m,
		/^\t\tentrypoint: "src\/index\.ts",$/m,
		/^\t\tcompatibilityDate: "2026-11-01",$/m,
		/^\t\tworkersDev: false,$/m,
		/^\t\tobservability: \{\s*enabled: true,?\s*\},$/m,
		/^\t\ttriggers: \[\s*triggers\.fetch\(\{\s*pattern: "gasho\.4rtofl\.org\/daemon\/\*",\s*zone: "4rtofl\.org",?\s*\}\),?\s*\],$/m,
		/^\t\t\tRELEASES: bindings\.text\("https:\/\/github\.com\/4rtofl\/Gasho\.Daemon\/releases"\),$/m,
	]) {
		assert.match(config, setting);
	}
	assert.equal(config.match(/\bbindings\.\w+\(/g)?.length, 1, "RELEASES is the only binding");
});

test("wrangler.jsonc is gone, and the scripts call cf", async () => {
	await assert.rejects(text("wrangler.jsonc"), { code: "ENOENT" });
	const { scripts, devDependencies } = JSON.parse(await text("package.json"));
	assert.equal(scripts.dev, "cf dev");
	assert.equal(scripts.deploy, "cf deploy");
	assert.equal(scripts.tail, "cf observability tail --worker gasho-daemon-install");
	// cf build calls wrangler, so both are there.
	assert.deepEqual(Object.keys(devDependencies).sort(), ["cf", "wrangler"]);
});

test("the README tells cf's commands, not wrangler's", async () => {
	const readme = await text("README.md");
	for (const command of ["npx cf auth login", "npx cf deploy", "npx cf observability tail --worker gasho-daemon-install", "npx cf dev"]) {
		assert.ok(readme.includes(command), command);
	}
	assert.doesNotMatch(readme, /wrangler (login|dev|deploy|tail)|wrangler\.jsonc/);
});
