// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The Worker of gasho.4rtofl.org/daemon/*: what it answers is in install.ts. This module exports only the handler,
// since the Workers runtime takes every export of the main module for an entry point.
import { type CacheLike, type Env, handle } from "./install.ts";

declare const caches: { default: CacheLike };

export default {
	async fetch(request: Request, env: Env, ctx: { waitUntil(p: Promise<unknown>): void }): Promise<Response> {
		return handle(request, env, { cache: caches.default, waitUntil: (p) => ctx.waitUntil(p) });
	},
};
