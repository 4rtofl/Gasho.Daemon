#!/bin/sh

# SPDX-FileCopyrightText: 2026 4rtofl
#
# SPDX-License-Identifier: MPL-2.0

# Checks `gasho-daemon update` as a working server runs it: releases of two versions are served by a local HTTP server as
# gasho.4rtofl.org/daemon/ serves them (scripts/serve-releases.ts, with its two redirects), the first is installed with
# its install.sh, and the service's gasho-daemon updates itself to the second. CI runs it on macOS (launchd), with a
# registration to a Gasho server that is not there (.github/workflows/ci.yml); it installs into the machine's own home.
#
#   - a release whose tarball does not match its manifest.json: update ends with 1, and nothing changes
#   - update without a version: to the latest release (the second), confirmed after its trial (0); current, the link in
#     ~/.local/bin and the service's gasho-daemon say it; it has the links through which the TypeScript one reaches it
#   - update to the first again: switched to without downloading it (0)
#   - after each, on macOS, launchd starts the copy at a path that stays across versions (launchctl print's program),
#     and the copy is of current's gasho-daemon (copy_start and place_service_copy in daemon/src/install.rs)
#
#   sh scripts/check-update.sh <releases> <from> <to>
#
# <releases> holds <version>/ with manifest.json, install.sh and the tarballs, as pack.ts builds them in dist/release
# (scripts/next-release.ts builds another version). A registration (GASHO_DAEMON_CONFIG, ~/.config/gasho/daemon.json)
# must be there: the service starts only with one.
set -eu

[ $# -eq 3 ] || {
  echo "usage: sh scripts/check-update.sh <releases> <from> <to>" >&2
  exit 2
}
releases=$1 from=$2 to=$3
here=$(cd "$(dirname "$0")" && pwd)
fail() {
  printf '✗ %s\n' "$*" >&2
  [ "$(uname -s)" = Darwin ] && tail -n 80 "$HOME/Library/Logs/gasho-daemon.log" "$HOME/Library/Logs/gasho/gasho-daemon/"*.jsonl >&2
  exit 1
}

config=${GASHO_DAEMON_CONFIG:-${XDG_CONFIG_HOME:-$HOME/.config}/gasho/daemon.json}
[ -f "$config" ] || fail "no registration in $config"
root=${GASHO_DAEMON_HOME:-${XDG_DATA_HOME:-$HOME/.local/share}/gasho/daemon}
[ ! -e "$root" ] || fail "$root is there already: run this on a machine without gasho-daemon"
bin=$HOME/.local/bin/gasho-daemon
# This machine as Node.js names it (machine() in daemon/src/install.rs): where the TypeScript gasho-daemon looks for a
# version's program, node_modules/@4rtofl/gasho-daemon/native/<machine>/gasho-daemon.
case $(uname -s) in Darwin) platform=darwin ;; *) platform=$(uname -s | tr '[:upper:]' '[:lower:]') ;; esac
case $(uname -m) in x86_64) arch=x64 ;; aarch64 | arm64) arch=arm64 ;; *) arch=$(uname -m) ;; esac
machine=$platform-$arch

# On macOS, launchd starts $root/gasho-daemon, a copy of versions/<version>/gasho-daemon, and the service runs it.
runs_copy_of() {
  [ "$(uname -s)" = Darwin ] || return 0
  cmp -s "$root/gasho-daemon" "$root/versions/$1/gasho-daemon" || fail "$root/gasho-daemon is not a copy of versions/$1/gasho-daemon"
  agent=$(launchctl print "gui/$(id -u)/local.gasho.daemon")
  program=$(printf '%s\n' "$agent" | sed -n 's/^[[:space:]]*program = //p')
  [ "$program" = "$root/gasho-daemon" ] || fail "launchd starts $program, not $root/gasho-daemon"
  pid=$(printf '%s\n' "$agent" | sed -n 's/^[[:space:]]*pid = //p')
  runs=$(ps -ww -o args= -p "$pid")
  [ "$runs" = "$root/gasho-daemon run" ] || fail "the service runs $runs, not $root/gasho-daemon run"
}

work=$(mktemp -d)
server=
trap '[ -z "$server" ] || kill "$server"; rm -rf "$work"' EXIT
cp -R "$releases/$from" "$releases/$to" "$work/"
# 1.99.0: the second release, with a SHA-256 that does not match its tarball.
bad=1.99.0
mkdir "$work/$bad"
cp "$releases/$to"/*.tar.gz "$work/$bad/"
sed -e "s/\"version\": \"$to\"/\"version\": \"$bad\"/" -e 's/"sha256": "[0-9a-f]*"/"sha256": "0000000000000000000000000000000000000000000000000000000000000000"/' \
  "$releases/$to/manifest.json" >"$work/$bad/manifest.json"

node "$here/serve-releases.ts" "$work" --latest "$to" >"$work/server.log" 2>&1 &
server=$!
i=0
until base=$(head -n 1 "$work/server.log") && [ -n "$base" ]; do
  i=$((i + 1))
  [ "$i" -lt 50 ] || fail "serve-releases.ts did not start: $(cat "$work/server.log")"
  sleep 0.1
done
echo "releases at $base"

# The service reads daemon.env beside the registration: where the releases are, and a short trial.
env_file="$(dirname "$config")/daemon.env"
printf 'GASHO_DAEMON_RELEASES=%s\nGASHO_DAEMON_PROBATION_MS=10000\n' "$base" >>"$env_file"

echo "--- install $from"
GASHO_DAEMON_RELEASES=$base sh <"$work/$from/install.sh" || fail "install.sh $from failed"
[ "$("$bin" version)" = "$from" ] || fail "gasho-daemon version is not $from"
i=0
until "$bin" session list >/dev/null 2>&1; do
  i=$((i + 1))
  [ "$i" -lt 30 ] || fail "the service's gasho-daemon does not answer on its control socket"
  sleep 1
done
runs_copy_of "$from"

echo "--- a release that does not match"
set +e
"$bin" update "$bad"
code=$?
set -e
[ "$code" -eq 1 ] || fail "update $bad ended with $code, not 1"
[ "$(readlink "$root/current")" = "versions/$from" ] || fail "current changed with a release that does not match"
[ ! -e "$root/versions/$bad" ] || fail "versions/$bad is there"
[ -z "$(find "$root/versions" -mindepth 1 -maxdepth 1 -name '.*')" ] || fail "something is left hidden in versions/"

echo "--- update to the latest"
"$bin" update || fail "update to $to failed"
[ "$(readlink "$root/current")" = "versions/$to" ] || fail "current links to $(readlink "$root/current"), not versions/$to"
[ ! -e "$root/trial.json" ] || fail "trial.json is left: $to is not confirmed"
[ "$("$bin" version)" = "$to" ] || fail "~/.local/bin/gasho-daemon version is not $to"
[ -L "$root/versions/$to/node_modules/@4rtofl/gasho-daemon/bin/gasho-daemon" ] || fail "versions/$to has no link for the TypeScript skills"
[ "$("$root/versions/$to/node_modules/@4rtofl/gasho-daemon/native/$machine/gasho-daemon" version)" = "$to" ] ||
  fail "versions/$to has no link at native/$machine/gasho-daemon, where the TypeScript one looks for it"
[ -z "$(find "$root/versions" -mindepth 1 -maxdepth 1 -name '.*')" ] || fail "something is left hidden in versions/"
grep -q "GET /assets/$to/" "$work/server.log" || fail "the tarball of $to was not downloaded through the redirects"
"$bin" session list >/dev/null || fail "gasho-daemon session list does not reach $to"
runs_copy_of "$to"

echo "--- back to $from"
asked=$(wc -l <"$work/server.log")
"$bin" update "$from" || fail "update to $from failed"
[ "$(readlink "$root/current")" = "versions/$from" ] || fail "current links to $(readlink "$root/current"), not versions/$from"
[ "$(wc -l <"$work/server.log")" -eq "$asked" ] || fail "$from was downloaded again: $(tail -n +"$((asked + 1))" "$work/server.log")"
runs_copy_of "$from"
echo "✓ gasho-daemon $from updated itself to $to and back"
