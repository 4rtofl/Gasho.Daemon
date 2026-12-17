#!/bin/sh

# SPDX-FileCopyrightText: 2026 4rtofl
#
# SPDX-License-Identifier: MPL-2.0

# Starts a session through the service's gasho-daemon that install.sh set up (scripts/check-install.sh ran before, with
# GASHO_MOCK_AGENTS=1 in ~/.config/gasho/daemon.env), and checks that it runs: gasho-daemon starts gasho-terminal-host,
# and gasho-terminal-host starts the agent, here the mock Claude Code (`gasho-daemon mock-agent`, docs/mock-agents.md).
# On macOS, CI runs it with the release's programs signed with the hardened runtime (scripts/sign.ts), as a release
# signed with Developer ID runs them: a program the hardened runtime keeps from starting another fails it.
#
#   sh scripts/check-session.sh
set -eu

bin="$HOME/.local/bin/gasho-daemon"
name=hardened-runtime
fail() {
  printf '✗ %s\n' "$*" >&2
  ps -ax -o pid=,ppid=,args= | grep -E 'gasho-(daemon|terminal-host)' | grep -v grep >&2 || true
  "$bin" session list >&2 || true
  exit 1
}

work=$(mktemp -d)
trap '"$bin" session remove "$name" >/dev/null 2>&1 || true; rm -rf "$work"' EXIT
"$bin" session launch --cwd "$work" --name "$name" --prompt "hello" || fail "gasho-daemon session launch did not start a session"

# The service's gasho-daemon, its gasho-terminal-host and the agent under it.
daemon=$(launchctl print "gui/$(id -u)/local.gasho.daemon" 2>/dev/null | sed -n 's/^[[:space:]]*pid = //p')
[ -n "$daemon" ] || fail "launchd runs no gasho-daemon"
i=0
while :; do
  host=$(ps -ax -o pid=,ppid=,args= | awk -v d="$daemon" '$2 == d && $3 ~ /gasho-terminal-host$/ { print $1; exit }')
  if [ -n "$host" ]; then
    # The agent may run under a shell gasho-terminal-host starts first: any process below it.
    agent=$(ps -ax -o pid=,ppid=,args= | awk -v h="$host" '
      { parent[$1] = $2; line[$1] = $0 }
      END { for (p in line) if (line[p] ~ /mock-agent/) { q = p; while (q != "" && q != h && q != 1) q = parent[q]; if (q == h) { print p; exit } } }')
    [ -n "$agent" ] && break
  fi
  i=$((i + 1))
  [ "$i" -lt 30 ] || fail "the session has no gasho-terminal-host under gasho-daemon ($daemon) with the mock Claude Code under it"
  sleep 1
done
"$bin" session list | grep -q "^$name	" || fail "gasho-daemon session list does not show $name"
echo "✓ gasho-daemon ($daemon) runs gasho-terminal-host ($host), which runs the mock Claude Code ($agent)"
