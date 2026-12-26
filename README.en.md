<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

<p align="center">
  <a href="https://gasho.app">
    <img src="./assets/readme/logo.svg" width="76" height="76" alt="Gasho logo" />
  </a>
</p>

<h1 align="center">Gasho Daemon</h1>

<p align="center">
  <strong>The Gasho background process that runs AI coding agent sessions on each of your machines.</strong>
</p>

<p align="center">
  <a href="https://github.com/4rtofl/Gasho.Daemon/releases"><img src="https://img.shields.io/github/v/release/4rtofl/Gasho.Daemon?label=release&color=08C" alt="Latest release" /></a>
  <img src="https://img.shields.io/badge/license-MPL--2.0-08C" alt="License: MPL-2.0" />
  <img src="https://img.shields.io/badge/macOS%20%7C%20Linux-4493F8" alt="Supported platforms: macOS, Linux" />
  <a href="https://github.com/4rtofl/Gasho.Daemon"><img src="https://img.shields.io/github/stars/4rtofl/Gasho.Daemon?style=flat&label=%E2%98%85&color=08C" alt="GitHub stars" /></a>
</p>

<p align="center">
  <sub><a href="./README.md">日本語</a> · <strong>English</strong></sub>
</p>

<p align="center">
  <a href="https://gasho.app/download/"><strong>Download (ja)</strong></a> ·
  <a href="https://gasho.app/docs/">Docs (ja)</a> ·
  <a href="https://gasho.app">Website</a> ·
  <a href="https://github.com/4rtofl/Gasho.Epic/issues">Issues</a>
</p>

```mermaid
flowchart LR
  app["Gasho app"] <--> hub["Gasho server<br/>gasho-hub"]
  hub <--> d1
  hub <--> d2
  subgraph m1["Machine A"]
    d1["gasho-daemon"] <--> a1["Claude Code / Codex<br/>Antigravity / Qwen Code"]
  end
  subgraph m2["Machine B"]
    d2["gasho-daemon"] <--> a2["Claude Code / Codex<br/>Antigravity / Qwen Code"]
  end
```

**`gasho-daemon`** is a background process that starts and manages Claude Code, Codex, Antigravity, and Qwen Code sessions. Install one on each machine that runs agents and connect it to your own Gasho server (`gasho-hub`). You work with the sessions in the [Gasho app](https://github.com/4rtofl/Gasho.GPUI).

## What you get

- **Four agents, one app.** Starts, hibernates, resumes, and forks sessions, and passes conversations and requests for confirmation to the Gasho app.
- **Claude Code status through hooks.** Permission requests and questions appear in Gasho. Hook reports arrive over a Unix socket that only its owner can use.
- **Sessions started by events.** Start a session and send it a prompt on a PR review, a finished CI run, a comment, a set time, and more.
- **Gasho tools for your agents.** Through the built-in MCP server, agents can put diagrams in their replies and show the steps of their work in the app.
- **Sign-in stays with each CLI.** Save and switch between multiple Claude Code, Codex, and Antigravity accounts. Each CLI manages its own sign-in credentials, and `gasho-daemon` does not read them.
- **Failed updates roll back.** You start updates from the app or the command line. If the new version stops during its trial period, the next start goes back to the previous version.

## Supported platforms

| OS | Runs as |
| --- | --- |
| **macOS** (Apple Silicon) | launchd agent |
| **Linux** (x86_64) | systemd user service |

Install and sign in to the agent CLIs you want to run on the same machine. For Qwen Code, also set the model in its [settings file](./docs/qwen-code.md) (ja). See the [agent comparison](https://gasho.app/agents/) (ja) for per-agent capabilities.

<p>
  <a href="https://code.claude.com/docs/en/overview"><kbd>Claude Code</kbd></a> &nbsp;
  <a href="https://github.com/openai/codex"><kbd>Codex</kbd></a> &nbsp;
  <a href="https://antigravity.google/"><kbd>Antigravity</kbd></a> &nbsp;
  <a href="https://github.com/QwenLM/qwen-code"><kbd>Qwen Code</kbd></a>
</p>

## Install

To install it together with the app and the Gasho server, use **[Gasho Installer](https://gasho.app/download/)** (ja). To install only `gasho-daemon`, follow these steps.

1. On the Gasho server's machine, run `gasho-hub pair` to generate a pairing code. If you don't have a server yet, install [Gasho.Hub](https://github.com/4rtofl/Gasho.Hub) first.

2. On the machine that runs your agents, run the following with `<URL>` and `<PAIRING_CODE>` replaced. For a server on the same machine, the URL is `http://127.0.0.1:7742`.

   ```sh
   curl -fsSL https://gasho.4rtofl.org/daemon/install.sh | sh -s -- --server <URL> --code <PAIRING_CODE>
   ```

3. Open a new shell, set up the Claude Code hooks, and check that nothing is missing.

   ```sh
   gasho-daemon hooks install
   gasho-daemon doctor
   ```

`hooks install` adds Gasho's hooks to `~/.claude/settings.json`.

> [!IMPORTANT]
> Traffic to an `http://` URL is not encrypted. To connect to a server on another machine, use a Tailscale address or an `https://` URL. See [Gasho server URL](./docs/install.md#gasho-サーバーの-url) (ja) for details.

## Main commands

| Command | What it does |
| --- | --- |
| `gasho-daemon doctor` | Check that everything it needs is in place |
| `gasho-daemon session list` | List the sessions Gasho started |
| `gasho-daemon session launch --cwd <DIR> --prompt <TEXT>` | Start a session and send it a prompt |
| `gasho-daemon session send <NAME> --text <TEXT>` | Send a message to a running session |
| `gasho-daemon attach <NAME>` | Open a session's terminal |
| `gasho-daemon worktree remove <DIR>` | Remove a worktree together with its sessions |
| `gasho-daemon automation list` | List automations |
| `gasho-daemon update` | Update to the latest version |

`session launch` starts an agent other than Claude Code when you name it, for example with `--agent codex`. Run `gasho-daemon help` for every command and option.

## Documentation

Official website (in Japanese):

- [Getting Started](https://gasho.app/docs/) (ja): Install to first prompt
- [Automations](https://gasho.app/automations/) (ja): Review, CI, and scheduled triggers
- [How It Works](https://gasho.app/how-it-works/) (ja): Data flow and self-hosted setup
- [Troubleshooting](https://gasho.app/docs/troubleshooting/) (ja)

In this repository (in Japanese):

- [Installing and updating](./docs/install.md)
- [How account credentials are protected](./docs/accounts.md)
- [Qwen Code sessions](./docs/qwen-code.md)
- [Running Codex sessions through codex-acp](./docs/codex-acp.md)
- [Relay for ACP agents](./docs/acp-relay.md)

## Development & Contributing

Gasho uses a polyrepo layout; issues and the rules shared by all repositories are in [4rtofl/Gasho.Epic](https://github.com/4rtofl/Gasho.Epic).

- Contribution guidelines & CI checks: [CONTRIBUTING.md](./CONTRIBUTING.md)
- Repository layout, tests & technical notes: [docs/development.md](./docs/development.md)
- Releases, signing, notarization & how updates work: [docs/release.md](./docs/release.md)
- Wasm plugins: [docs/wasm-plugins.md](./docs/wasm-plugins.md)
- `gasho-plugin-host`, which runs the hub part of plugins: [docs/plugin-host.md](./docs/plugin-host.md)
- Mock agents for checking the UI without calling an AI: [docs/mock-agents.md](./docs/mock-agents.md)

## License

Licensed under the [Mozilla Public License 2.0 (MPL-2.0)](./LICENSE). The logo is a modified [Twemoji](https://github.com/twitter/twemoji) emoji, licensed under CC BY 4.0. License texts for bundled third-party files are in [`LICENSES/`](./LICENSES/).
