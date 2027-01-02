#!/bin/sh

# SPDX-FileCopyrightText: 2027 4rtofl
#
# SPDX-License-Identifier: MPL-2.0

# Temporary (4rtofl/Gasho.Daemon#670): each test ROUNDS times, and how often it failed. First alone, then as ci.yml has
# them beside others.
set -u
cargo test --locked -p gasho-daemon --bin gasho-daemon --no-run || exit 1
ROUNDS=8
bad=0
again() { # again <what> <arguments of cargo test>
  what=$1
  shift
  failed=0
  n=0
  while [ "$n" -lt "$ROUNDS" ]; do
    n=$((n + 1))
    if ! cargo test --locked -p gasho-daemon --bin gasho-daemon -- "$@" >out.txt 2>&1; then
      failed=$((failed + 1))
      # What failed and why; a picture's own data, which is long, cut out.
      sed -n '/^failures:/,$p' out.txt | sed -E 's/data: "([^"]{0,40})[^"]*"/data: "\1"/g'
    fi
    grep "^test result" out.txt
  done
  echo "RESULT $what: failed $failed of $ROUNDS"
  [ "$failed" -eq 0 ] || bad=1
}
again pictures --test-threads=4 browser::tests::late_ack browser::tests::the_last_picture browser::tests::nothing_is_sent
again browsers --test-threads=4 browser::tests::
exit "$bad"
