// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What a scenario records: one list per party (the fake Gasho server's HTTP and each of its WebSocket connections, the
// command line, the files, the facts the scenario derives). Lists are per party because the order between parties is
// not fixed; within one it is. The same shape as Gasho.Hub's tests/parity/lib/scenario.ts.
export type Entry = Record<string, unknown>;

export class Recording {
  parties = new Map<string, Entry[]>();
  add(party: string, e: Entry): void {
    let list = this.parties.get(party);
    if (!list) this.parties.set(party, (list = []));
    list.push(e);
  }
}

export type Message = Record<string, unknown> & { type?: string };
export type Match = string | ((m: Message) => boolean);
export const matches = (m: Message, want?: Match) => !want || (typeof want === "string" ? m.type === want : want(m));

export const WAIT_MS = 10_000;
export const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));
