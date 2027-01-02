// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What of a Rust source is a test, and what of it may be changed (rust.ts). node --test scripts/atdd/
import assert from "node:assert/strict";
import { test } from "node:test";
import { implementation, mutants, testsOf } from "./rust.ts";

const SOURCE = `#![allow(dead_code)]
/* a /* nested */ comment: #[test] fn not_one() {} */
pub fn text<'a>(s: &'a str) -> char {
    let _ = ("} #[cfg(test)] {", r#"" }"#, b'{', '\\'', '"', '\\u{7d}');
    if s.len() < 3 { '{' } else { '}' }
}

#[cfg(test)]
pub(crate) fn helper<A, B>(a: A, _: B) -> A {
    a
}

#[cfg(not(test))]
fn product(n: u8) -> bool { n > 1 }

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// Says what it is.
    #[tokio::test(flavor = "multi_thread")]
    // between
    #[should_panic(expected = "}")]
    async fn waits() { helper(1, 2); }

    mod inner {
        #[test]
        fn deep() {}
    }
}

#[cfg(any(windows, test))]
fn both(n: u8) -> bool { n == 1 }
`;

test("the tests, with their modules", () => {
  assert.deepEqual(testsOf(SOURCE).tests.map((t) => t.name), ["tests::waits", "tests::inner::deep"]);
  const [waits] = testsOf(SOURCE).tests;
  assert.ok(waits.text.includes("should_panic") && waits.text.includes("helper(1, 2)"));
  assert.deepEqual(testsOf("fn a() {}\n").tests, []);
});

test("the implementation is what is left without the tests and the comments", () => {
  const left = implementation(SOURCE);
  for (const gone of ["nested", "helper", "waits", "deep"]) assert.ok(!left.includes(gone), gone);
  for (const kept of ["text<'a>", '"} #[cfg(test)] {"', "fn product", "fn both"]) assert.ok(left.includes(kept), kept);
  assert.equal(implementation(`// more\n${SOURCE.replace("a\n}", "a // here\n}")}`), left);
  assert.notEqual(implementation(SOURCE.replace("< 3", "< 4")), left);
  assert.notEqual(implementation(SOURCE.replace("} #[cfg(test)] {", "another text")), left);
});

test("what may be changed: comparisons of the code that is built here with the tests", () => {
  const all = new Set(SOURCE.split("\n").map((_, i) => i + 1));
  const { found, elsewhere } = mutants(SOURCE, all);
  assert.deepEqual(found.map((m) => [m.line, m.from, m.to]), [[5, "<", "<="], [33, "==", "!="]]);
  assert.equal(SOURCE.slice(found[0].at, found[0].at + 1), "<");
  // product() is not in a build of the tests.
  assert.equal(elsewhere, 1);
  assert.deepEqual(mutants(SOURCE, new Set([4, 6])).found, []);
});
