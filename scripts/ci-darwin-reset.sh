#!/bin/sh

# SPDX-FileCopyrightText: 2026 4rtofl
#
# SPDX-License-Identifier: MPL-2.0

# Makes a macOS runner a machine without gasho-daemon again, between the checks of the darwin-arm64 job of CI
# (.github/workflows/ci.yml), each of which wants one (scripts/check-install.sh, scripts/check-update.sh): the service
# is stopped and taken out of launchd, and what was installed and registered is removed (~/.local/share/gasho,
# ~/.config/gasho, ~/.cache/gasho, the service's file and logs, ~/.local/bin/gasho-daemon). Everything is in the
# runner's own home. CI only: it refuses to run anywhere but a GitHub Actions runner on macOS, as on a machine of one's
# own it would take away its gasho-daemon and its registration.
set -eu

[ "${GITHUB_ACTIONS:-}" = true ] || {
  echo "ci-darwin-reset.sh runs only on a GitHub Actions runner" >&2
  exit 2
}
[ "$(uname -s)" = Darwin ] || {
  echo "ci-darwin-reset.sh is for macOS" >&2
  exit 2
}

launchctl bootout "gui/$(id -u)/local.gasho.daemon" 2>/dev/null || true

# The service's hook server is gone with it.
port=${GASHO_HOOK_PORT:-7741}
i=0
while nc -z 127.0.0.1 "$port" 2>/dev/null; do
  i=$((i + 1))
  [ "$i" -lt 50 ] || {
    echo "port $port is still in use after the service was stopped" >&2
    exit 1
  }
  sleep 0.2
done

rm -rf "$HOME/.local/share/gasho" "$HOME/.config/gasho" "$HOME/.cache/gasho" "$HOME/Library/Logs/gasho/gasho-daemon"
rm -f "$HOME/Library/LaunchAgents/local.gasho.daemon.plist" "$HOME/Library/Logs/gasho-daemon.log" "$HOME/.local/bin/gasho-daemon"
echo "✓ no gasho-daemon on this machine"
