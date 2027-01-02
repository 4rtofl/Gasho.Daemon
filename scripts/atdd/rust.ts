// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// A stub: what the tests (rust.test.ts) expect of it.

export interface RustTest {
  name: string;
  text: string;
}
export interface Mutant {
  line: number;
  at: number;
  from: string;
  to: string;
}

const todo = (): never => {
  throw new Error("not implemented yet");
};
export const testsOf = (_source: string): { tests: RustTest[] } => todo();
export const implementation = (_source: string): string => todo();
export const mutants = (_source: string, _lines: Set<number>): { found: Mutant[]; elsewhere: number } => todo();
