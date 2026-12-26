#!/usr/bin/env bash
# SPDX-FileCopyrightText: 2026 4rtofl
#
# SPDX-License-Identifier: MPL-2.0

# TEMPORARY (4rtofl/Gasho.Daemon#540): runs one test many times, many at once, and counts how it ended.
# repeat.sh <name> <test binary> <times> <at once>
set -uo pipefail
name=$1 bin=$2 times=$3 at_once=$4
test=antigravity::tests::a_model_without_thinking_levels_takes_none_and_the_level_is_not_set_again_on_it
logs=$RUNNER_TEMP/repro/$name
mkdir -p "$logs"
export bin test logs
seq "$times" | xargs -P "$at_once" -I{} bash -c \
  'if "$bin" --exact "$test" --nocapture >"$logs/{}.log" 2>&1; then mv "$logs/{}.log" "$logs/{}.ok"; fi'
cd "$logs"
count() { # <pattern> <suffix>
  find . -name "*.$2" -print0 | xargs -0 -r grep -l -e "$1" | wc -l
}
{
  echo "### $name ($times times, $at_once at once)"
  echo '```'
  echo "passed: $(find . -name '*.ok' | wc -l), of which ran the test: $(count 'test result: ok. 1 passed' ok)"
  echo "failed: $(find . -name '*.log' | wc -l)"
  echo "went on before the answer: passed $(count 'WENT ON BEFORE' ok), failed $(count 'WENT ON BEFORE' log)"
  echo "a prompt joined a turn:    passed $(count 'JOINED' ok), failed $(count 'JOINED' log)"
  echo "the failures' messages:"
  find . -name '*.log' -print0 | xargs -0 -r grep -h -A1 'panicked at' | grep -v 'panicked at\|^--' | sort | uniq -c
  echo "a failure, whole:"
  first=$(find . -name '*.log' | sort | head -1)
  [ -z "$first" ] || cat "$first"
  echo '```'
} | tee -a "$GITHUB_STEP_SUMMARY"
