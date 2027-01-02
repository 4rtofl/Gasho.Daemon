<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# protocol の整数の印（`Int`）を付けた 84 か所の確かめ

Gasho の main（91a86d8、2026-11-30）の `packages/protocol/src/index.ts` で、`number` のフィールドのうち、小数になりうるもの（`percent`・`costUSD`・設定の `min`/`max`/`step`/`default`）を除いた 84 か所（#2 で 83 か所、#3 で `SessionInfo.tokenHours` の時刻を足した）。#149 で、gasho-hub が付ける `SessionWork` の 2 か所を足した（末尾の節）。それぞれ、値を作っている TS のコードを追って確かめた。行番号は protocol のもの。パスは `apps/` か `packages/` から。

判定:
- **整数**: Gasho のコードが整数を作る（`Date.now()`、`Math.round`、`length`、`fs.Stats.size`、数え上げ、`Number.isInteger` で確かめた値など）
- **外部**: 外部の値（Claude Code・Codex・GitHub・OS）をそのまま入れている。外部では整数だが、Gasho は整数か確かめていない
- **小数あり**: Gasho のコードの道筋で、小数が入りうる

## 小数あり（6 か所）

| 行 | 型.フィールド | 入る道筋 | 箇所 |
|---|---|---|---|
| 624 | DaemonUpdateInfo.trialMs | 環境変数 `GASHO_DAEMON_PROBATION_MS` を `Number()` し、範囲だけ確かめる | daemon/src/config.ts:59,67-70 |
| 854 | PluginMethodSpec.timeoutSeconds | `gasho-plugin.json` の値を、有限で `0 < t ≤ 120` かだけ確かめる | hub/src/plugins.ts:229-233 |
| 1106 | GitHubAsk.maxAgeSeconds | プラグインが `ctx.github` に渡した値を、SDK も daemon も丸めずに通す（daemon は範囲に収めるだけ） | plugin-sdk/src/host.ts:98-99, daemon/src/github.ts:43 |
| 1107 | GitHubAsk.timeoutMs | 同上 | 同上 |
| 1108 | GitHubAsk.maxBuffer | 同上 | 同上 |
| 1234 | HubToDaemon plugin.request.timeoutMs | `timeoutSeconds * 1000` を丸めない（0.0015 → 1.5、1.005 → 1004.9999999999999） | hub/src/plugin-hub.ts:265 |

## 普段は整数だが、異常な要求で小数になりうる（3 か所）

| 行 | 型.フィールド | 入る道筋 | 箇所 |
|---|---|---|---|
| 1215 | HubToDaemon transcript.get.before | ブラウザーの値を確かめずに中継する（数でない値も通る） | hub/src/hub.ts:1019 |
| 1215 | HubToDaemon transcript.get.limit | `Math.min(Math.max(1, limit), 500)` で範囲だけ絞る。数でなければ NaN → `null` | hub/src/hub.ts:1018 |
| 836 | TranscriptPage.start | 上の `limit` が小数だと、Codex のセッションでは `end - limit` が小数になる（Claude のセッションでは例外になり `start: 0` を返す） | daemon/src/codex-sessions.ts:228-229 |

正規の画面は、`before` に前のページの `start`、`limit` に 80 を送る（web/src/lib/store.ts:826,835）。

## 外部（10 か所）

| 行 | 型.フィールド | 元の値 | 箇所 |
|---|---|---|---|
| 45 | PrLink.number | transcript の `pr-link.prNumber`（GitHub の PR 番号） | daemon/src/transcript.ts:391 |
| 102 | SessionInfo.pid | `claude agents --json` の pid | daemon/src/daemon.ts:977 |
| 110 | SessionInfo.startedAt | Claude: `claude agents --json` の startedAt（ミリ秒）。Codex: `thread.createdAt * 1000`（Codex app-server の秒。i64 であることはこのリポジトリでは確かめられない） | daemon/src/daemon.ts:980, codex-sessions.ts:584 |
| 118 | SessionInfo.lastActivityAt | Codex 分だけ `thread.updatedAt * 1000`（上と同じ）。ほかは `Date.parse`・`Date.now()` | daemon/src/codex-sessions.ts:585 |
| 258 | ContextWindow.used | status line の `total_input_tokens`（`count()` は有限と範囲だけ見る） | daemon/src/statusline.ts:177 |
| 260 | ContextWindow.size | status line の `context_window_size` | daemon/src/statusline.ts:178 |
| 332 | TokenUsage.input | transcript の `usage.input_tokens` | daemon/src/tokens.ts:50 |
| 333 | TokenUsage.output | `usage.output_tokens` | daemon/src/tokens.ts:51 |
| 335 | TokenUsage.cacheWrite | `usage.cache_creation_input_tokens` | daemon/src/tokens.ts:52 |
| 337 | TokenUsage.cacheRead | `usage.cache_read_input_tokens` | daemon/src/tokens.ts:53 |

## 整数（65 か所）

| 行 | 型.フィールド | 根拠 | 箇所 |
|---|---|---|---|
| 27 | BackgroundTask.startedAt | transcript の timestamp を `Date.parse` | daemon/src/transcript.ts:312 |
| 94 | FolderRepo.worktreeCount | `length` | daemon/src/repos.ts:32 |
| 140 | SessionInfo.tokenHours の時刻（`[number, TokenUsage]` の 1 つ目） | `Math.floor(at / HOUR) * HOUR`（`at` は `Date.parse` か 0） | daemon/src/tokens.ts:148,190 |
| 122 | SessionInfo.pendingInputs | `length`・件数 | daemon/src/daemon.ts:1150 ほか |
| 198 | PermissionRequestInfo.at | `Date.now()`・`Date.parse`・0 | daemon/src/permissions.ts:398 ほか |
| 245 | QuestionAnswer.picked | 配列の添字。hub と daemon で `Number.isInteger` を確かめる | hub/src/hub.ts:328, daemon/src/permissions.ts:137 |
| 264 | ContextWindow.at | `Date.now()` | daemon/src/statusline.ts:169 |
| 272 | UsageWindow.resetsAt | `Math.round(resets_at * 1000)` | daemon/src/statusline.ts:160 |
| 285 | PlanLimits.at | `Date.now()` | daemon/src/statusline.ts:186 |
| 294 | PlanUsageWindow.resetsAt | ISO 文字列を `Date.parse` | daemon/src/plan-usage.ts:56 |
| 304 | PlanUsage.at | `Date.now()` | daemon/src/plan-usage.ts:86 |
| 380 | MediaPart.size | `fs.Stats.size`。hub で `Number.isSafeInteger` | daemon/src/media.ts:90 |
| 381 | MediaPart.mtime | `Math.round(mtimeMs)` | daemon/src/media.ts:90 |
| 383 | MediaPart.offset | `Number.isSafeInteger` で確かめた要求の値 | daemon/src/media.ts:67 |
| 407 | HookEvent.at | `Date.now()` | daemon/src/hooks.ts:74 ほか |
| 445 | GashoNotification.at | HookEvent.at を写す | hub/src/notify.ts:49 |
| 488 | PushPayload.badge | 数え上げ | hub/src/hub.ts:918-924 |
| 492 | TokenDay.tokens | トークン数の和。hub で `Number.isSafeInteger` | daemon/src/tokens.ts:148, hub/src/hub.ts:381 |
| 496 | MachineMemory.total | kB × 1024・`os.totalmem()` | daemon/src/memory.ts:14,40 |
| 497 | MachineMemory.used | 整数どうしの差・積 | daemon/src/memory.ts:19,29 |
| 536 | MachineInfo.lastSeen | `Date.now()`・SQLite の INTEGER 列 | hub/src/hub.ts:669, store.ts:341 |
| 553 | MachineInfo.modelsAt | daemon の `Date.now()` | daemon/src/daemon.ts:1298 |
| 615 | DaemonUpdateInfo.progress.at | `Date.now()` | daemon/src/self-update.ts:370 |
| 617 | DaemonUpdateInfo.failed.at | `Date.now()` | daemon/src/self-update.ts:449 |
| 619 | DaemonUpdateInfo.rolledBack.at | `Date.now()` で書いた記録 | daemon/src/self-update.ts:160 |
| 650 | HubUpdateInfo.progress.at | `Date.now()` | hub/src/self-update.ts:236 |
| 652 | HubUpdateInfo.failed.at | `Date.now()` | hub/src/self-update.ts:328 |
| 654 | HubUpdateInfo.rolledBack.at | `Date.now()` で書いた記録 | hub/src/self-update.ts:152 |
| 694 | LatestVersions.checkedAt | `Date.now()` | hub/src/latest.ts:92 |
| 708 | DeviceInfo.createdAt | INTEGER 列・`Date.now()` | hub/src/store.ts:52 |
| 709 | DeviceInfo.lastSeenAt | INTEGER 列 | hub/src/store.ts:53 |
| 731 | PairingCode.expiresAt | `Date.now()` + 10 分 | hub/src/store.ts:275 |
| 746 | GitCommit.at | git の %at（整数秒）× 1000 | daemon/src/git.ts:78 |
| 757 | GitBranch.ahead | `\d+` を Number | daemon/src/git.ts:42 |
| 758 | GitBranch.behind | 同上 | daemon/src/git.ts:43 |
| 776 | GitGraph.staged・unstaged・untracked（3） | `++` で数える | daemon/src/git.ts:84-96 |
| 788 | DirEntry.size | `fs.Stats.size` | daemon/src/files.ts:155 |
| 789 | DirEntry.mtime | `Math.round(mtimeMs)` | daemon/src/files.ts:155 |
| 807 | FileStamp.size | `bytes.length` | daemon/src/files.ts:284 |
| 809 | FileStamp.mtime | `Math.round` | daemon/src/files.ts:284 |
| 820 | FileContent.size | `fs.Stats.size`・`length` | daemon/src/files.ts:209 |
| 821 | FileContent.mtime | `Math.round` | daemon/src/files.ts:209 |
| 837 | TranscriptPage.total | `length` | daemon/src/transcript.ts:647 |
| 866 | PluginSettingSpec(string).maxLength | hub が `Number.isInteger` を確かめる | hub/src/plugins.ts:147 |
| 1008 | CatalogPlugin.size | hub が `Number.isInteger` を確かめる | hub/src/catalog.ts:79 |
| 1024 | PluginCatalog.checkedAt | `Date.now()` | hub/src/catalog.ts:224 |
| 1114 | GitHubAnswer.code | 終了コード（spawn の失敗では "ENOENT" などの文字列。型は `number \| string` か確かめる） | daemon/src/exec.ts:76,89 |
| 1120・1121・1124 | ToHost の id（3） | 連番 | daemon/src/plugins.ts:210 |
| 1131・1132・1134 | FromHost の id（3） | ToHost の id を返す・連番 | plugin-sdk/src/host.ts:84,172 |
| 1134 | FromHost github.call | ToHost call の id | plugin-sdk/src/host.ts:99 |
| 1151 | DaemonToHub capabilities.modelsAt | `Date.now()` | daemon/src/daemon.ts:1262 |
| 1224 | HubToDaemon media.get.offset | Range を `\d*` と `Number.isSafeInteger` で確かめる | hub/src/media.ts:17-33 |
| 1224 | HubToDaemon media.get.length | 同上 | 同上 |
| 1318 | ClientToHub transcript.get.before | 画面は前のページの start を送る（受ける hub は確かめない） | web/src/lib/store.ts:826 |
| 1318 | ClientToHub transcript.get.limit | 画面は定数 80 を送る（同上） | web/src/lib/store.ts:835 |
| 1337 | ClientToHub usage.get.maxAgeMs | 画面は定数か 0。daemon には中継しない | web/src/components/session-footer.tsx:65 |
| 1549 | WorktreeChanges.uncommitted | `length` | daemon/src/worktrees.ts:46 |
| 1551 | WorktreeChanges.unpushed | `git rev-list --count` | daemon/src/worktrees.ts:48 |
| 1609 | PastConversation.lastActivityAt | `Math.round(mtime)` | daemon/src/transcript.ts:818 |

## その後に足したもの

| 行 | 型.フィールド | 根拠 | 箇所 |
|---|---|---|---|
| 1652 | ClientToHub heading.move.delta | `-1` か `1`。gasho-hub がそれ以外を断る（4rtofl/Gasho.Hub#99） | Gasho.Hub go/internal/relay/headings.go |
| 904 | Automation.createdAt | `now_ms()`（ms） | daemon/src/automations.rs |
| 906 | Automation.activeSince | `now_ms()`（ms） | 同上 |
| 908 | Automation.lastRunAt | 記録の `at`（`now_ms()`） | 同上 |
| 919 | AutomationEvent.at | GitHub の時刻（ISO 8601）を ms に直した値か、決まった時刻を `mktime` で ms にした値 | daemon/src/automations/github.rs・schedule.rs |
| 922 | AutomationEvent.number | GitHub の PR・Issue の `number`（GraphQL の `Int!`） | daemon/src/automations/github.rs |
| 946 | AutomationRun.at | `now_ms()`（ms） | daemon/src/automations.rs |
| 2166 | SessionCommand automation.runs.limit | 画面の値。gasho-hub が 1〜500 の整数のほかを断る | Gasho.Hub go/internal/relay/check.go |

## gasho-hub が付ける（2 か所、#149）

gasho-daemon は送らない。gasho-hub（Go、4rtofl/Gasho.Hub#103）が作る値。行番号は Gasho.Daemon の `protocol/schema/protocol.ts` のもの。

| 行 | 型.フィールド | 根拠 | 箇所 |
|---|---|---|---|
| 212 | SessionWork.startedAt | `now()`（int64 の ms） | Gasho.Hub go/internal/relay/sessions.go の withWork |
| 217 | SessionWork.outputTokens | そのときの `tokens.output` を `safeInteger` で確かめた値。Codex で tokens が無ければ 0 | 同上 |

## やりとりの一覧（1 か所、4rtofl/Gasho.Epic#312）

| 行 | 型.フィールド | 根拠 | 箇所 |
|---|---|---|---|
| 512 | TranscriptTurn.index | 読んだ entry の数（`starts.len()`）か、切り替えの記録の添字 | daemon/src/transcript.rs の TranscriptTail::read、daemon/src/turns.rs |

## セッションの環境でエージェントを動かす（4rtofl/Gasho.Daemon#311）

| 行 | 型.フィールド | 根拠 | 箇所 |
|---|---|---|---|
| 1930 | SessionRunAsk.timeoutMs | プラグインが `ctx.session.run` に渡した値。SDK が丸めて送り、gasho-daemon が 1 秒〜1 時間に収める | plugin-sdk/src/host.ts、daemon/src/plugin_runs.rs |
| 1990 | FromHost run.id | SDK が数え上げる番号 | plugin-sdk/src/host.ts |
| 1992 | FromHost run.input.id・run.stop.id | run.id | 同上 |
| 1971 | ToHost run.output.id | run.id | daemon/src/plugin_runs.rs |
| 1976 | ToHost run.exit.id・code | run.id と、`ExitStatus::code()`（i32） | 同上 |

## IntegratedBrowser（4rtofl/Gasho.Epic#1554）

行番号は、動きやすいので書かない。

| 型.フィールド | 根拠 | 箇所 |
|---|---|---|
| BrowserInstall.received・total | 落としたバイトの数と、ソースに書いた大きさ | daemon/src/browser/run.rs |
| BrowserTab.errors、SessionBrowser.tabs | 数え上げ | daemon/src/browser/tab.rs、daemon/src/browser.rs |
| BrowserConsoleEntry.at | `now_ms()` | daemon/src/browser/tab.rs |
| BrowserPort.port | OS の一覧の番号（u16） | daemon/src/browser/ports.rs |
| browser.frame の seq・width・height | 数え上げと、JPEG の頭に書かれた大きさ | daemon/src/browser/view.rs |
| BrowserSelectList.selected、browser.select.choose の selected | `options` の中の位置 | daemon/src/browser/page.js |
| browser.cursor の inMs | gasho-daemon が決めるミリ秒 | 4rtofl/Gasho.Daemon#430 で送る |
| browser.open・browser.resize の width・height、browser.frame.ack の seq、BrowserInput の clicks・selectionStart・selectionEnd | アプリの値。gasho-hub が整数か確かめる | Gasho.Hub の docs/browser.md |

`scale`、座標（BrowserRect、x・y・dx・dy）、`cssWidth`・`cssHeight` は小数になるので、印を付けない。

## gasho-hub が画面に送るもの（4rtofl/Gasho.Epic#2037）

| 型.フィールド | 根拠 | 箇所 |
|---|---|---|
| HubToClient snapshot.sentAt | `events` の INTEGER 列（`now()`。int64 の ms） | Gasho.Hub go/internal/store の SentTimes |
| DbWriteFailure.since・at | `now()`（int64 の ms） | Gasho.Hub go/internal/relay/writes.go |

## ソフトの導入（4rtofl/Gasho.Epic#2163）

| 型.フィールド | 根拠 | 箇所 |
|---|---|---|
| SetupInstall.startedAt | `now_ms()` | daemon/src/daemon/tools.rs |

## 未信頼のフォルダーの確認（4rtofl/Gasho.Epic#2185）

| 型.フィールド | 根拠 | 箇所 |
|---|---|---|
| TrustRequest.at | `now_ms()` | daemon/src/daemon/orchestration/trust.rs |

## ハードウェアモニタ（4rtofl/Gasho.Epic#2234）

| 型.フィールド | 根拠 | 箇所 |
|---|---|---|
| MonitorSample.at | `now_ms()` | daemon/src/daemon/monitor.rs |
| MonitorSample.memory の total・used・swapTotal・swapUsed | sysinfo の返すバイト数（u64） | daemon/src/monitor.rs |
| MonitorGpu.memoryUsed・memoryTotal | sysfs の整数（AMD）、`nvidia-smi` の MiB を整数にして × 1024 × 1024 したもの | daemon/src/monitor/gpu.rs |
| MonitorGpu.clockMhz・clockMaxMhz | sysfs の整数 | 同上 |
| MonitorDisk.total・used | `statvfs`（macOS は `getfsstat`）の整数どうしの積と差 | daemon/src/monitor/disks.rs・macos.rs |
| diskIo・net・MonitorNet の毎秒のバイト | 数え上げの差を時間で割り、四捨五入した値 | daemon/src/monitor.rs |

`usage`・`cores`・`load1` は小数になるので、印を付けない。

## 印を付けなかった `percent` について

`ContextWindow.percent`・`UsageWindow.percent`・`PlanUsageWindow.percent` は、Claude Code の status line と get_usage の値をそのまま入れていて、整数の保証はない（`ContextWindow.percent` のコメントは「a whole number」だが、確かめていない）。f64 のままにしたのは正しい。

その後、`ContextWindow.percent` は Claude Code の `used_percentage`（自動 compact の窓に対する割合）ではなく、gasho-daemon が `used / size × 100` を整数に四捨五入して 0〜100 に収めた値になった（Gasho.Daemon#102）。値は整数だが、型は `UsageWindow.percent` などと揃えて f64 のままにしている。

## 返答の HTML（4rtofl/Gasho.Epic#1787）

Gasho.Hub の docs/reply-html.md の「型」と同じにする。

| フィールド | 根拠 | 出どころ |
|---|---|---|
| html.open・html.layout の layout・width・height、html.frame.ack の seq、html.select.choose の selected、html.source.get の offset | アプリの値。gasho-hub が整数か確かめる | Gasho.Hub の docs/reply-html.md |
| html.frame の layout・seq・width・height | アプリの番号と、数え上げと、JPEG の頭に書かれた大きさ | daemon/src/reply_html/run.rs |
| html.blocked の count | 数え上げ | daemon/src/reply_html/blocked.rs |
| html.source の offset・size・next | UTF-8 のバイトの数 | daemon/src/reply_html/store.rs |

`scale`、範囲（HtmlRange）、ページの `height`、`top`・`cssWidth`・`cssHeight` は小数になるので、印を付けない。
