<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# ACP のエージェントの中継（設定 `acp-relay`）

gasho-daemon は、ACP で話すエージェント（Antigravity の `agy acp`・Qwen Code の `qwen --acp`・Codex の `codex-acp`）を、gasho-daemon とは別に動く中継のプロセス（`gasho-daemon acp-relay <設定>`、`daemon/src/acp_relay.rs`）の子として動かします。gasho-daemon を更新したり起動し直したりしても、中継とエージェントは動き続け、作業中のターンも続きます（4rtofl/Gasho.Daemon#350）。

設定 `acp-relay` を Off にした working server では、エージェントは gasho-daemon の子として動きます。gasho-daemon を更新したり起動し直したりすると、作業中のターンが止まり、セッションは休止して、次の入力で `session/resume` から続きます。

## 切り替え

working server の設定 `acp-relay` です（`docs/codex-acp.md` の設定と同じ、state のフォルダーの `settings.json`）。既定は On です（4rtofl/Gasho.Daemon#529）。Off と書いた working server では、更新しても Off のままです。gasho-daemon は、エージェントを起動するたびに読みます。

```sh
gasho-daemon setting off acp-relay
gasho-daemon setting on acp-relay
```

Off にしても、動いている中継のセッションは、そのまま中継で動きます。次にエージェントを起動するとき（休止から戻るとき）から、gasho-daemon の子になります。

## 中継がすること

- 中継は、1 つのエージェントのプロセスにつき 1 つ動きます。Codex は、アカウントのセッションを 1 つのプロセスで動かすので、そのセッションはみな同じ中継に乗ります。チャットは、アカウントごとのチャットのプロセス（チャットの設定 `CODEX_CONFIG` を付けて起動する）の中継に乗ります。中継は、gasho-daemon が決めた環境（`CODEX_HOME`・`CODEX_CONFIG`・アカウントの `HOME` など）だけでエージェントを起動します
- gasho-daemon は、state のフォルダーの `acp-relays/<antigravity|qwen|codex>/<名前>.sock` でつなぎます。ソケットとフォルダーは、working server の利用者だけが開けます（0600・0700）
- gasho-daemon が離れていたあいだに、エージェントが出した知らせと答えを取っておき、つなぎ直した gasho-daemon に順に渡します。知らせ（`session/update`）は `<名前>.kept`（0600）に、256 MiB まで書きます。答えの出ていない要求とその答え、エージェントの確認と質問は、上限に関わらず取っておきます
- gasho-daemon が離れるときに、エージェントが書いている途中だった返事は、つなぎ直した gasho-daemon が続きを書き足し、書き終えてから 1 件の返事として会話に出します。離れているあいだに中継が止まっていたときは、途中までの返事が会話に残ります。1.132 までの gasho-daemon に戻したときは、途中までと続きが別の返事になります
- 取っておけなかった知らせがあったときは、Codex では、ターンが終わってから会話を読み直し（codex-acp の `_session/read`）、Gasho の記録の最後のターンを、読み直したわけを添えて足します。Antigravity・Qwen Code は会話を読み直せないので、会話に「抜けがある」ことを出します。どれもターンは続き、ターンの終わりも会話に出ます
- `initialize` の答えを中継が持ち、つなぎ直した gasho-daemon は `initialize` を送り直しません。前の gasho-daemon が送った要求（`session/prompt` など）は、その番号のまま引き継ぎ、新しい要求には、使われたどの番号より大きい番号を付けます
- 中継は、gasho-daemon の更新のあとも、自分を起動した版のフォルダーの gasho-daemon で動きます。更新は、動いているものの版のフォルダーを残します。つなぐときに互いの中継の protocol と版を伝え、話せない protocol の中継は止めて、そのセッションを休止させます
- gasho-daemon がセッションを消したとき・休止させたときは、中継とエージェントを止めます。エージェントが終わると、中継も終わります。gasho-daemon は起動したときに、どのセッションも使っていない中継を止めます
- 起動した中継につながらない・中継が 10 秒答えないときは、エージェントを gasho-daemon の子として動かします。その中継は、エージェントごと止めてから、ファイルを消します。止めるように伝えて 5 秒で終わらなければ、強制終了します
- 続けられなかったターン（gasho-daemon の子として動いていた・離れているあいだに中継かエージェントが終わった・話せない protocol の中継を止めた）は、次に起動した gasho-daemon が、中断したと会話に 1 度だけ出し、`StopFailure` を知らせます。自動では送り直しません（4rtofl/Gasho.Daemon#530）
- systemd の user manager がある機械では、中継は端末と同じく、自分の scope（`gasho-acp-relay-<名前>.scope`）で動きます。gasho-daemon のサービスを止めても、中継は止まりません
