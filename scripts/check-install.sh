#!/bin/sh

# SPDX-FileCopyrightText: 2026 4rtofl
#
# SPDX-License-Identifier: MPL-2.0

# Runs the install.sh of a release that pack.ts built (dist/release) as a working server would, from a folder laid out
# as gasho.4rtofl.org/daemon/ is (<version>/<tarball>, GASHO_DAEMON_RELEASES=file://…), and checks what it did. CI runs
# it on a runner of each machine (.github/workflows/ci.yml): it installs into the runner's own home.
#
#   - a tarball whose SHA-256 does not match: install.sh stops, and nothing is installed
#   - the release: versions/<version>/ (flat, with the links for the TypeScript skills and for the TypeScript one to
#     take it for installed), `current`,
#     ~/.local/bin/gasho-daemon, the service's file; `gasho-daemon version` through the link says the version
#   - on macOS, launchd's agent starts the copy of current's gasho-daemon at a path that stays across versions
#     (copy_argv and place_service_copy in daemon/src/install.rs); elsewhere the service runs current, and there is no
#     copy
#   - with a registration in ~/.config/gasho/daemon.json (written before by the caller), the service runs: its hook
#     server answers and `gasho-daemon session list` reaches it through its control socket. On macOS, launchd started
#     the copy itself (launchctl print's program), and it runs from there
#
#   sh scripts/check-install.sh [dist/release]
set -eu

dist=${1:-dist/release}
fail() {
  printf '✗ %s\n' "$*" >&2
  exit 1
}

version=$(sed -n 's/^VERSION="\(.*\)"$/\1/p' "$dist/install.sh")
[ -n "$version" ] || fail "$dist/install.sh has no version"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/good/$version" "$work/bad/$version"
for f in "$dist"/*.tar.gz; do
  cp "$f" "$work/good/$version/"
  cp "$f" "$work/bad/$version/"
  printf x >>"$work/bad/$version/$(basename "$f")"
done

# This machine as Node.js names it (machine() in daemon/src/install.rs): where the TypeScript gasho-daemon looks for a
# version's program, node_modules/@4rtofl/gasho-daemon/native/<machine>/gasho-daemon.
case $(uname -s) in Darwin) platform=darwin ;; *) platform=$(uname -s | tr '[:upper:]' '[:lower:]') ;; esac
case $(uname -m) in x86_64) arch=x64 ;; aarch64 | arm64) arch=arm64 ;; *) arch=$(uname -m) ;; esac
machine=$platform-$arch
root=${GASHO_DAEMON_HOME:-${XDG_DATA_HOME:-$HOME/.local/share}/gasho/daemon}
[ ! -e "$root" ] || fail "$root is there already: run this on a machine without gasho-daemon"

echo "--- a tarball that does not match"
if GASHO_DAEMON_RELEASES="file://$work/bad" sh <"$dist/install.sh"; then
  fail "install.sh went on with a tarball that does not match"
fi
[ ! -e "$root" ] || fail "install.sh changed $root with a tarball that does not match"
[ ! -e "$HOME/.local/bin/gasho-daemon" ] || fail "install.sh linked ~/.local/bin/gasho-daemon with a tarball that does not match"

echo "--- the release"
GASHO_DAEMON_RELEASES="file://$work/good" sh <"$dist/install.sh" || fail "install.sh failed"

[ "$(readlink "$root/current")" = "versions/$version" ] || fail "current links to $(readlink "$root/current"), not versions/$version"
for f in gasho-daemon gasho-terminal-host claude-plugin/.claude-plugin/plugin.json; do
  [ -e "$root/versions/$version/$f" ] || fail "versions/$version/$f is not there"
done
[ "$(readlink "$root/versions/$version/node_modules/@4rtofl/gasho-daemon/bin/gasho-daemon")" = ../../../../gasho-daemon ] ||
  fail "versions/$version has no link for the TypeScript skills"
[ "$(readlink "$root/versions/$version/node_modules/@4rtofl/gasho-daemon/native/$machine/gasho-daemon")" = ../../../../../gasho-daemon ] ||
  fail "versions/$version has no link at native/$machine/gasho-daemon, where the TypeScript one looks for it"
[ -z "$(find "$root/versions" -mindepth 1 -maxdepth 1 -name '.*')" ] || fail "a hidden folder is left in versions/"
said=$("$HOME/.local/bin/gasho-daemon" version)
[ "$said" = "$version" ] || fail "~/.local/bin/gasho-daemon version says $said, not $version"
said=$("$root/current/node_modules/@4rtofl/gasho-daemon/bin/gasho-daemon" version)
[ "$said" = "$version" ] || fail "the link for the TypeScript skills says $said, not $version"
said=$("$root/current/node_modules/@4rtofl/gasho-daemon/native/$machine/gasho-daemon" version)
[ "$said" = "$version" ] || fail "the link at native/$machine/gasho-daemon says $said, not $version"
case $(uname -s) in
  Darwin)
    service="$HOME/Library/LaunchAgents/local.gasho.daemon.plist"
    runs="$root/gasho-daemon"
    grep -q "<string>$runs</string>" "$service" || fail "$service does not start $runs"
    cmp -s "$runs" "$root/versions/$version/gasho-daemon" || fail "$runs is not a copy of versions/$version/gasho-daemon"
    ;;
  *)
    service="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/gasho-daemon.service"
    runs="$root/current"
    grep -q "$runs" "$service" || fail "$service does not run $runs"
    ;;
esac
echo "✓ installed gasho-daemon $version; $service runs $runs"

if [ -f "${GASHO_DAEMON_CONFIG:-$HOME/.config/gasho/daemon.json}" ]; then
  echo "--- the service"
  i=0
  until curl -s -o /dev/null "http://127.0.0.1:${GASHO_HOOK_PORT:-7741}/"; do
    i=$((i + 1))
    if [ "$i" -ge 30 ]; then
      [ "$(uname -s)" = Darwin ] && tail -n 50 "$HOME/Library/Logs/gasho-daemon.log" "$HOME/Library/Logs/gasho/gasho-daemon/"*.jsonl >&2
      fail "the service's gasho-daemon does not answer on 127.0.0.1:${GASHO_HOOK_PORT:-7741}"
    fi
    sleep 1
  done
  "$HOME/.local/bin/gasho-daemon" session list || fail "gasho-daemon session list does not reach the service's gasho-daemon"
  if [ "$(uname -s)" = Darwin ]; then
    cmp -s "$root/gasho-daemon" "$root/versions/$version/gasho-daemon" || fail "$root/gasho-daemon is not a copy of versions/$version/gasho-daemon"
    agent=$(launchctl print "gui/$(id -u)/local.gasho.daemon")
    program=$(printf '%s\n' "$agent" | sed -n 's/^[[:space:]]*program = //p')
    [ "$program" = "$root/gasho-daemon" ] || fail "launchd starts $program, not $root/gasho-daemon"
    pid=$(printf '%s\n' "$agent" | sed -n 's/^[[:space:]]*pid = //p')
    runs=$(ps -ww -o args= -p "$pid")
    [ "$runs" = "$root/gasho-daemon run" ] || fail "the service runs $runs, not $root/gasho-daemon run"
  else
    [ ! -e "$root/gasho-daemon" ] || fail "$root/gasho-daemon is there: only macOS runs a copy"
  fi
  echo "✓ the service runs gasho-daemon $version"
fi
