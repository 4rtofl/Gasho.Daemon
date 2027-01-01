// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The fakes of Claude Code's, Codex's and Antigravity's CLIs of accounts/tests.rs, taken over as they are: never the
//! real ones, whose login is the person's. `@@name@@` is filled in by the tests.

pub const claude =
    \\#!/bin/sh
    \\D="${CLAUDE_CONFIG_DIR:-@@home@@}"
    \\C="$D/.credentials.json"
    \\[ -d '@@dir@@/keychain' ] && C="@@dir@@/keychain/$(printf %s "${CLAUDE_CONFIG_DIR-none}" | cksum | cut -d' ' -f1)"
    \\printf '%s %s|%s\n' "$1" "$2" "${CLAUDE_CONFIG_DIR-none}" >> '@@log@@'
    \\case "$1 $2" in
    \\"auth login")
    \\  printf '@@prompt@@'
    \\  while :; do
    \\    printf 'Paste code here if prompted > '
    \\    IFS= read -r code || exit 1
    \\    code=$(printf %s "$code" | tr -d '\r')
    \\    case "$code" in
    \\      id:*) rest=${code#id:}; account=${rest%%:*}; rest=${rest#*:}
    \\        printf '{"email":"same@example.com","accessToken":"%s"}' "${rest#*:}" > "$C"
    \\        printf '{"oauthAccount":{"emailAddress":"same@example.com","accountUuid":"%s","organizationUuid":"%s","planDisplayName":"Ultra"}}' "$account" "${rest%%:*}" > "$D/.claude.json"
    \\        exit 0;;
    \\      good*) printf '{"email":"%s","accessToken":"@@secret@@"}' "$code@example.com" > "$C"
    \\        printf '{"oauthAccount":{"emailAddress":"%s"},"userID":"its own","hasSeenTasksHint":false}' "$code@example.com" > "$D/.claude.json"
    \\        chmod 600 "$D/.claude.json"; mkdir -p "$D/backups"; echo 'Login successful.'; exit 0;;
    \\      fail) echo 'OAuth error: invalid_grant'; exit 1;;
    \\      *) echo 'Invalid code';;
    \\    esac
    \\  done;;
    \\"auth status")
    \\  if [ -f "$C" ]; then
    \\    email=$(sed 's/.*"email":"\([^"]*\)".*/\1/' "$C")
    \\    plan=max; [ -f "$D/plan" ] && plan=$(cat "$D/plan")
    \\    printf '{"loggedIn":true,"email":"%s","subscriptionType":"%s"}\n' "$email" "$plan"
    \\  else
    \\    printf '{"loggedIn":false}\n'; exit 1
    \\  fi;;
    \\"auth logout") rm -f "$C";;
    \\"auth token") cat "$C";;
    \\"--version ") echo '2.1.339 (Claude Code)';;
    \\"-p --input-format")
    \\  IFS= read -r line || exit 1
    \\  case "$line" in *'"subtype":"initialize"'*) ;; *) exit 1;; esac
    \\  name=$(basename "$D")
    \\  pwd > "$D/models-cwd-$name"
    \\  [ -f "$D/models-$name.jsonl" ] || exit 1
    \\  cat "$D/models-$name.jsonl";;
    \\esac
++ "\n";

pub const codex =
    \\#!/bin/sh
    \\H="${CODEX_HOME:-@@home@@}"
    \\case "$1" in
    \\--version) echo 'codex-cli 0.170.0';;
    \\login) if [ -f "$H/auth.json" ]; then echo 'Logged in using ChatGPT'; else echo 'Not logged in' >&2; exit 1; fi;;
    \\logout) rm -f "$H/auth.json";;
    \\app-server)
    \\  while IFS= read -r line; do
    \\    id=$(printf '%s' "$line" | sed -n 's/^{"id":\([0-9]*\),.*/\1/p')
    \\    case "$line" in
    \\      *'"method":"initialize"'*)
    \\        case "$line" in *'"experimentalApi":true'*) X=1;; esac
    \\        echo "{\"id\":$id,\"result\":{}}";;
    \\      *'"method":"account/login/start"'*)
    \\        echo "{\"id\":$id,\"result\":{\"type\":\"chatgptDeviceCode\",\"loginId\":\"L1\",\"verificationUrl\":\"https://auth.openai.com/codex/device\",\"userCode\":\"ABCD-1234\"}}"
    \\        echo '{"method":"account/login/completed","params":{"loginId":"other","success":true,"error":null}}'
    \\        ( while [ ! -f '@@dir@@/approve' ]; do sleep 0.05; done
    \\          echo db > "$H/state_5.sqlite"
    \\          echo '{"email":"codex@example.com","tokens":{"access_token":"@@secret@@"}}' > "$H/auth.json"
    \\          [ -s '@@dir@@/approve' ] && cat '@@dir@@/approve' > "$H/auth.json"
    \\          echo '{"method":"account/login/completed","params":{"loginId":"L1","success":true,"error":null}}' ) & ;;
    \\      *'"method":"account/rateLimits/read","params":null'*)
    \\        if [ -f "$H/used" ]; then
    \\          echo "{\"id\":$id,\"result\":{\"rateLimits\":{\"limitId\":\"codex\",\"primary\":{\"usedPercent\":$(cat "$H/used")},\"planType\":\"plus\"}}}"
    \\        else
    \\          echo "{\"id\":$id,\"result\":{\"rateLimits\":{\"primary\":null,\"secondary\":null}}}"
    \\        fi;;
    \\      *'"method":"account/login/cancel"'*) echo "{\"id\":$id,\"result\":{\"status\":\"canceled\"}}";;
    \\      *'"method":"account/read"'*)
    \\        user=null; routing=
    \\        if grep -q '"user"' "$H/auth.json" 2>/dev/null; then
    \\          user=$(sed 's/.*"user":\("[^"]*"\).*/\1/' "$H/auth.json")
    \\          workspace=$(sed 's/.*"workspace":\("[^"]*"\).*/\1/' "$H/auth.json")
    \\          [ -n "$X" ] && routing="\"workspaceRouting\":{\"chatgptAccountId\":$workspace,\"backendOrigin\":\"https://example.com\",\"accountRoutingOverride\":\"NO_CONSTRAINT\"},"
    \\        fi
    \\        if grep -q expired "$H/auth.json" 2>/dev/null; then
    \\          echo "{\"id\":$id,\"error\":{\"code\":-32603,\"message\":\"workspace routing discovery unauthorized (401)\"}}"
    \\        elif [ -f "$H/auth.json" ]; then
    \\          echo "{\"id\":$id,\"result\":{$routing\"account\":{\"type\":\"chatgpt\",\"email\":\"codex@example.com\",\"planType\":\"plus\",\"workspaceName\":null},\"userId\":$user,\"requiresOpenaiAuth\":true}}"
    \\        else
    \\          echo "{\"id\":$id,\"result\":{\"account\":null,\"userId\":null,\"requiresOpenaiAuth\":true}}"
    \\        fi;;
    \\      *) [ -n "$id" ] && echo "{\"id\":$id,\"result\":{}}";;
    \\    esac
    \\  done;;
    \\esac
++ "\n";

pub const agy =
    \\#!/bin/sh
    \\case "$HOME" in '@@accounts@@'/*) H="$HOME";; *) H='@@home@@';; esac
    \\T="$H/.gemini/antigravity-cli/antigravity-oauth-token"
    \\printf '%s %s|%s|%s\n' "$1" "$2" "$H" "${AGY_CLI_FORCE_FILE_TOKEN_STORAGE-none}" >> '@@log@@'
    \\case "$1 $2" in
    \\"login --no-browser")
    \\  printf '@@prompt@@'
    \\  IFS= read -r code || { echo 'Error: login cancelled: no authorization code was entered'; exit 1; }
    \\  code=$(printf %s "$code" | tr -d '\r')
    \\  case "$code" in
    \\    good*) mkdir -p "$H/.gemini/antigravity-cli/cache" "$H/.gemini/antigravity-cli/log"
    \\      printf '{"email":"%s","token":"@@secret@@"}' "$code@example.com" > "$T"
    \\      echo '{"onboardingComplete":true}' > "$H/.gemini/antigravity-cli/cache/onboarding.json"
    \\      echo id > "$H/.gemini/antigravity-cli/installation_id"; exit 0;;
    \\    *) echo 'Error: token exchange failed: oauth2: "invalid_grant" "Bad Request"'; exit 1;;
    \\  esac;;
    \\"login --status")
    \\  if [ -f "$T" ]; then
    \\    echo "Signed in as $(sed 's/.*"email":"\([^"]*\)".*/\1/' "$T") (Google OAuth)."
    \\  else
    \\    echo "Error: not signed in; run 'agy login' to sign in" >&2; exit 1
    \\  fi;;
    \\"logout ")
    \\  if [ -n "$AGY_CLI_FORCE_FILE_TOKEN_STORAGE" ]; then rm -f "$T"; echo 'Signed out.'
    \\  else echo 'Error: failed to remove saved credentials: no keyring' >&2; exit 1; fi;;
    \\"--version ") echo '1.5.30';;
    \\esac
++ "\n";
