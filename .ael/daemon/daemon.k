# SPDX-FileCopyrightText: 2026 4rtofl
#
# SPDX-License-Identifier: MPL-2.0

# gasho-daemon（daemon/）の中のモジュールの分け方（4rtofl/Gasho.Epic#1200）。モジュールは 1 つずつ、
# 受け持つ component の owns に並べる。新しいモジュールを足したら、受け持つ component の owns に足す。
# daemon/src/**/tests.rs（`#[cfg(test)] mod tests;` のファイル）は .ael/kcl.mod の ignore で外している。
import ael
import ael.impl
import ael.ref

# ---- 意図 ----

ael.Invariant("update_checks_its_download") {
    title = "更新は落としたものを確かめる"
    category = "security"
    statement = "更新で落とした tarball は、manifest.json の大きさと SHA-256 に合わなければ使わず、既にあるファイルにも書かない。"
    scope = [ref.component("distribution")]
}

ael.Invariant("state_kept_to_its_owner") {
    title = "state は持ち主だけが読める"
    category = "security"
    statement = "state のフォルダーとアカウントのフォルダーは 0700、accounts.json と API キーのファイルは 0600 に保ち、広すぎれば起動のたびに狭める。"
    description = "リンクの先（~/.claude など）は利用者のものなので変えない（docs/accounts.md、daemon/src/accounts/guard.rs、4rtofl/Gasho.Epic#497）。"
    scope = [ref.component("accounts")]
}

ael.Invariant("credentials_left_to_the_clis") {
    title = "認証情報は CLI に任せる"
    category = "security"
    statement = "認証情報のファイルは各エージェントの CLI だけが読み書きし、gasho-daemon は読まず、写さず、送らない。"
    description = "アカウントの状態は CLI に聞き、Gasho サーバーには id・メールアドレス・プラン・ログインしているか・既定か、だけを送る（docs/accounts.md、4rtofl/Gasho.Epic#497）。"
    scope = [ref.component("accounts"), ref.component("daemon_core")]
}

ael.Invariant("browser_opens_only_the_web") {
    title = "ブラウザーは http と https だけを開く"
    category = "security"
    statement = "IntegratedBrowser のタブは、直に頼まれても、リンク・転送・別窓・ページ自身の移動でも、http と https のほかのアドレスのページを見せない。"
    description = "別のプログラムを開くリンク（mailto: など）も、working server のプログラムを開かない（docs/browser.md、4rtofl/Gasho.Epic#1554）。"
    scope = [ref.component("integrated_browser")]
}

ael.Invariant("browser_is_reached_by_its_daemon_alone") {
    title = "ブラウザーは gasho-daemon だけが操作できる"
    category = "security"
    statement = "IntegratedBrowser の Chromium は待ち受けるポートを開けず、gasho-daemon が持つパイプからだけ操作できる。gasho-daemon が終わると残らない。"
    scope = [ref.component("integrated_browser")]
}

ael.Invariant("browser_checks_its_download") {
    title = "Chromium は落としたものを確かめる"
    category = "security"
    statement = "取ってきた Chromium は、gasho-daemon に書いた大きさと SHA-256 に合わなければ、展開も起動もしない。利用者が頼むまで取ってこない。"
    scope = [ref.component("integrated_browser")]
}

ael.Invariant("browser_asks_before_an_agent_sees_a_site") {
    title = "許していないサイトをエージェントに見せない"
    category = "security"
    statement = "IntegratedBrowser で、エージェントの道具は、利用者が許したサイトと、この working server の localhost のページだけを読み、操作する。許しは gasho-daemon が、スキーム・ホスト・ポートで判定する。"
    description = "直に開くときも、リンク・転送・別窓・ページのスクリプトで移るときも、読み込む前に止めて聞く。許していない別のサイトの iframe は、名前だけを返し、撮った画像では塗りつぶす（docs/browser.md、4rtofl/Gasho.Epic#1554）。"
    scope = [ref.component("integrated_browser")]
}

ael.Invariant("browser_records_no_typed_text") {
    title = "ブラウザーに打った文字を記録に残さない"
    category = "security"
    statement = "IntegratedBrowser の操作の記録とログに、打った文字、選んだもの、アドレスの ? と # から後ろを書かない。パスワードの欄の値は、エージェントにも返さない。"
    scope = [ref.component("integrated_browser"), ref.component("daemon_core")]
}

ael.Invariant("reply_html_reaches_nothing") {
    title = "返答の HTML から外へ出さない"
    category = "security"
    statement = "返答の HTML のページからは、読み込み・接続・移動・フォーム・別窓・WebRTC・名前解決のどれでも、working server の中も含めて、ほかのアドレスに届かない。移ろうとしたページは、元のまま残る。"
    description = "各ファイルのヘッダー（CSP と Connection-Allowlist）と、Chromium の側（起動の旗と、すべての求めを止める Fetch）の 2 段で止める（docs/reply-html.md、4rtofl/Gasho.Epic#1787）。"
    scope = [ref.component("reply_html")]
}

ael.Invariant("reply_html_is_read_from_its_copy") {
    title = "返答の HTML は写しの中だけを読む"
    category = "security"
    statement = "返答の HTML のページは、札が指す写しのファイルだけを読む。写すのは、セッションのフォルダーの中のファイルだけで、シンボリックリンクはたどらない。札は、それを出したセッションと、その fork だけが開ける。"
    scope = [ref.component("reply_html")]
}

ael.Invariant("reply_html_keeps_nothing_between_views") {
    title = "返答の HTML は見る口ごとに分ける"
    category = "security"
    statement = "返答の HTML が cookie や保存したデータに書いたものは、ほかの見る口からも、IntegratedBrowser からも読めず、見る口が終わると消える。"
    scope = [ref.component("reply_html")]
}

ael.Invariant("copies_leave_nothing") {
    title = "写しに聞いた跡を残さない"
    category = "safety"
    statement = "写しに聞いても、元のセッションは止まらず、その記録も変わらない。写しの会話・記録へのリンク・写しのフォルダーは、答えたあとも、失敗・時間切れ・取りやめのあとも片付ける。片付ける前に gasho-daemon が終わったときは、次に動き始めたときに片付ける。"
    description = "写しは、プラグインの sessions.ask-copy が、セッションの fork に 1 回だけ質問するもの（daemon/src/daemon/ask_copy.rs、4rtofl/Gasho.Daemon#461）。動き始めに片付けるのは、写しが作る形のものだけにする。"
    scope = [ref.component("daemon_core")]
}

# ---- 境界 ----

ael.Interface("acp_relay_socket") {
    title = "ACP の中継の socket"
    mechanism = "wire"
    statement = "gasho-daemon と、ACP のエージェントを子に持つ中継のプロセスのあいだの、JSON の行の Unix socket の protocol。"
    compatibility = "最初に互いの protocol と版を伝え、話せない中継は close で止める。close はどの版も受ける（daemon/src/acp_relay.rs）。"
}

ael.Component("daemon_core") {
    title = "daemon の中心"
    statement = "Gasho サーバーとのつながり、受けた命令の振り分け、設定と state、制御の socket とコマンドラインを受け持つ。"
    parent = ref.component("daemon")
    consumes = [ref.interface("gasho_messages")]
    satisfies = [ref.requirement("connect_to_gasho")]
    preserves = [
        ref.invariant("credentials_left_to_the_clis")
        ref.invariant("browser_records_no_typed_text")
        ref.invariant("copies_leave_nothing")
    ]
    uses = [
        ref.component("protocol")
        ref.component("claude_sessions")
        ref.component("agent_backends")
        ref.component("accounts")
        ref.component("distribution")
        ref.component("plugins_automations")
        ref.component("workspace_tools")
        ref.component("agent_tools")
        ref.component("integrated_browser")
        ref.component("reply_html")
        ref.component("daemon_foundation")
        ref.component("wasm_host")
        ael.Use(ref.component("mock_agents")) {purpose = "GASHO_MOCK_AGENTS=1 か --mock-agents のときだけ、本物のエージェントの代わりにモックを用意する。"}
    ]
}

impl.Bind(ref.component("daemon_core")) {
    owns = [
        impl.glob("daemon/src/main.rs")
        impl.glob("daemon/src/daemon.rs")
        impl.glob("daemon/src/daemon/**")
        impl.glob("daemon/src/settings.rs")
        impl.glob("daemon/src/control.rs")
        impl.glob("daemon/src/config.rs")
        impl.glob("daemon/src/hub_client.rs")
        impl.glob("daemon/src/machine.rs")
        impl.glob("daemon/src/account_cli.rs")
        impl.glob("daemon/src/automation_cli.rs")
        impl.glob("daemon/src/update_cli.rs")
        impl.glob("daemon/src/attach.rs")
        impl.glob("daemon/src/models.rs")
        impl.glob("daemon/build.rs")
    ]
}

ael.Component("claude_sessions") {
    title = "Claude Code のセッション"
    statement = "Claude Code のセッションを起動し、端末の画面と会話の記録を読み、休止・再開・権限の確認・hooks を扱う。"
    parent = ref.component("daemon")
    consumes = [ref.interface("terminal_host_socket")]
    satisfies = [ref.requirement("run_agent_sessions")]
    preserves = [ref.invariant("sessions_outlive_daemon")]
    uses = [
        ref.component("protocol")
        ref.component("daemon_core")
        ref.component("agent_backends")
        ref.component("accounts")
        ref.component("distribution")
        ref.component("workspace_tools")
        ref.component("agent_tools")
        ref.component("daemon_foundation")
    ]
    forbids = [
        ael.Forbid(ref.component("mock_agents")) {per = [ref.decision("mock_agents_behind_a_switch")]}
    ]
}

impl.Bind(ref.component("claude_sessions")) {
    owns = [
        impl.glob("daemon/src/launch.rs")
        impl.glob("daemon/src/terminal.rs")
        impl.glob("daemon/src/screen.rs")
        impl.glob("daemon/src/dialogs.rs")
        impl.glob("daemon/src/managed.rs")
        impl.glob("daemon/src/sessions.rs")
        impl.glob("daemon/src/asleep.rs")
        impl.glob("daemon/src/asleep/**")
        impl.glob("daemon/src/hibernate.rs")
        impl.glob("daemon/src/transcript.rs")
        impl.glob("daemon/src/turns.rs")
        impl.glob("daemon/src/turn_titles.rs")
        impl.glob("daemon/src/permissions.rs")
        impl.glob("daemon/src/tool_hold.rs")
        impl.glob("daemon/src/session_args.rs")
        impl.glob("daemon/src/hooks.rs")
        impl.glob("daemon/src/hook_relay.rs")
        impl.glob("daemon/src/statusline.rs")
        impl.glob("daemon/src/claude_tmp.rs")
        impl.glob("daemon/src/fast_setting.rs")
        impl.glob("daemon/src/history.rs")
        impl.glob("daemon/src/chat.rs")
    ]
}

ael.Component("agent_backends") {
    title = "Codex と ACP のエージェント"
    statement = "Codex（app-server・codex-acp）と Antigravity などの ACP のエージェントのセッションを、JSON-RPC と中継のプロセスで動かす。"
    parent = ref.component("daemon")
    implements = [ref.interface("acp_relay_socket")]
    satisfies = [ref.requirement("run_agent_sessions")]
    preserves = [ref.invariant("sessions_outlive_daemon")]
    uses = [
        ref.component("protocol")
        ref.component("daemon_core")
        ref.component("claude_sessions")
        ref.component("accounts")
        ref.component("distribution")
        ref.component("workspace_tools")
        ref.component("agent_tools")
        ref.component("daemon_foundation")
    ]
    forbids = [
        ael.Forbid(ref.component("mock_agents")) {per = [ref.decision("mock_agents_behind_a_switch")]}
    ]
}

impl.Bind(ref.component("agent_backends")) {
    owns = [
        impl.glob("daemon/src/codex.rs")
        impl.glob("daemon/src/codex_acp.rs")
        impl.glob("daemon/src/codex_acp/**")
        impl.glob("daemon/src/codex_limits.rs")
        impl.glob("daemon/src/codex_map.rs")
        impl.glob("daemon/src/codex_rpc.rs")
        impl.glob("daemon/src/codex_sessions.rs")
        impl.glob("daemon/src/codex_tokens.rs")
        impl.glob("daemon/src/antigravity.rs")
        impl.glob("daemon/src/agy_hooks.rs")
        impl.glob("daemon/src/agy_usage.rs")
        impl.glob("daemon/src/acp_relay.rs")
        impl.glob("daemon/src/acp_rpc.rs")
    ]
}

ael.Component("accounts") {
    title = "アカウントと使用量"
    statement = "エージェントごとのアカウントと API 接続を保存して選び、プランの使用量とトークンの数を集める。"
    parent = ref.component("daemon")
    satisfies = [ref.requirement("keep_accounts")]
    preserves = [ref.invariant("state_kept_to_its_owner"), ref.invariant("credentials_left_to_the_clis")]
    uses = [
        ref.component("protocol")
        ref.component("daemon_core")
        ref.component("claude_sessions")
        ref.component("agent_backends")
        ref.component("daemon_foundation")
    ]
    forbids = [
        ael.Forbid(ref.component("mock_agents")) {per = [ref.decision("mock_agents_behind_a_switch")]}
    ]
}

impl.Bind(ref.component("accounts")) {
    owns = [
        impl.glob("daemon/src/accounts.rs")
        impl.glob("daemon/src/accounts/**")
        impl.glob("daemon/src/model_catalog.rs")
        impl.glob("daemon/src/plan_usage.rs")
        impl.glob("daemon/src/tokens.rs")
        impl.glob("daemon/src/token_days.rs")
    ]
}

ael.Component("distribution") {
    title = "入れ方と更新"
    statement = "install.sh から流す install、service の登録、GitHub Releases からの自分の更新と、試しの期間と戻しを受け持つ。"
    parent = ref.component("daemon")
    satisfies = [ref.requirement("deliver_itself")]
    preserves = [ref.invariant("update_checks_its_download")]
    uses = [
        ref.component("protocol")
        ref.component("daemon_core")
        ref.component("claude_sessions")
        ref.component("accounts")
        ref.component("daemon_foundation")
    ]
    forbids = [
        ael.Forbid(ref.component("mock_agents")) {per = [ref.decision("mock_agents_behind_a_switch")]}
    ]
}

impl.Bind(ref.component("distribution")) {
    owns = [
        impl.glob("daemon/src/install.rs")
        impl.glob("daemon/src/installer.rs")
        impl.glob("daemon/src/self_update.rs")
        impl.glob("daemon/src/release.rs")
        impl.glob("daemon/src/release/**")
        impl.glob("daemon/src/setup.rs")
    ]
}

ael.Component("plugins_automations") {
    title = "プラグインと自動処理"
    statement = "プラグインの daemon の部分のプロセスを動かし、GitHub の出来事と時刻をきっかけに自動処理のセッションを起動する。"
    parent = ref.component("daemon")
    satisfies = [ref.requirement("host_plugins_and_automations")]
    uses = [
        ref.component("protocol")
        ref.component("claude_sessions")
        ref.component("workspace_tools")
        ref.component("daemon_foundation")
        ref.component("wasm_host")
    ]
    forbids = [
        ael.Forbid(ref.component("mock_agents")) {per = [ref.decision("mock_agents_behind_a_switch")]}
    ]
}

impl.Bind(ref.component("plugins_automations")) {
    owns = [
        impl.glob("daemon/src/plugins.rs")
        impl.glob("daemon/src/plugin_host.rs")
        impl.glob("daemon/src/plugin_runs.rs")
        impl.glob("daemon/src/automations.rs")
        impl.glob("daemon/src/automations/**")
        impl.glob("daemon/src/github.rs")
        impl.glob("daemon/src/github_refs.rs")
        impl.glob("daemon/src/wasm_plugins.rs")
        impl.glob("daemon/src/wasm_plugins/**")
    ]
}

ael.Component("workspace_tools") {
    title = "フォルダーと git"
    statement = "セッションのフォルダーのファイル・git・worktree・リポジトリ・スキル・ログインシェルを読み、操作する。"
    parent = ref.component("daemon")
    uses = [
        ref.component("protocol")
        ref.component("claude_sessions")
        ref.component("plugins_automations")
        ref.component("daemon_foundation")
    ]
    forbids = [
        ael.Forbid(ref.component("mock_agents")) {per = [ref.decision("mock_agents_behind_a_switch")]}
    ]
}

impl.Bind(ref.component("workspace_tools")) {
    owns = [
        impl.glob("daemon/src/git.rs")
        impl.glob("daemon/src/git_graph.rs")
        impl.glob("daemon/src/files.rs")
        impl.glob("daemon/src/folders.rs")
        impl.glob("daemon/src/repos.rs")
        impl.glob("daemon/src/worktrees.rs")
        impl.glob("daemon/src/shells.rs")
        impl.glob("daemon/src/skills.rs")
        impl.glob("daemon/src/media.rs")
    ]
}

ael.Component("agent_tools") {
    title = "エージェントに渡す道具"
    statement = "セッションのエージェントに渡す MCP のサーバー（返答の中の図・作業の工程・ブラウザーの道具・返答に HTML を置く道具）と、gasho-senju への画面の命令を受け持つ。"
    parent = ref.component("daemon")
    uses = [
        ref.component("protocol")
        ref.component("daemon_core")
        ref.component("claude_sessions")
        ael.Use(ref.component("integrated_browser")) {purpose = "ブラウザーの道具の名前・引数の形・決まりの文を、MCP のサーバーで出す。"}
        ael.Use(ref.component("reply_html")) {purpose = "返答に HTML を置く道具の名前・引数の形・決まりの文を、MCP のサーバーで出す。"}
        ref.component("daemon_foundation")
    ]
    forbids = [
        ael.Forbid(ref.component("mock_agents")) {per = [ref.decision("mock_agents_behind_a_switch")]}
    ]
}

impl.Bind(ref.component("agent_tools")) {
    owns = [
        impl.glob("daemon/src/mcp.rs")
        impl.glob("daemon/src/orchestration.rs")
        impl.glob("daemon/src/orchestration/**")
        impl.glob("daemon/src/visuals.rs")
        impl.glob("daemon/src/visuals/**")
        impl.glob("daemon/src/steps.rs")
        impl.glob("daemon/src/senju.rs")
        impl.glob("daemon/src/senju/**")
    ]
}

ael.Component("integrated_browser") {
    title = "セッションごとのブラウザー"
    statement = "セッションごとに画面なしの Chromium を動かし、タブを持ち、ページの画面を送って、マウスとキーを届ける。エージェントの道具も、同じタブを操作する。"
    parent = ref.component("daemon")
    satisfies = [ref.requirement("browse_pages")]
    preserves = [
        ref.invariant("browser_opens_only_the_web")
        ref.invariant("browser_is_reached_by_its_daemon_alone")
        ref.invariant("browser_checks_its_download")
        ref.invariant("browser_asks_before_an_agent_sees_a_site")
        ref.invariant("browser_records_no_typed_text")
    ]
    uses = [
        ref.component("protocol")
        ael.Use(ref.component("distribution")) {purpose = "Chromium を落として大きさと SHA-256 を確かめるのに、リリースを落とす関数を使う。"}
        ref.component("daemon_foundation")
    ]
    forbids = [
        ael.Forbid(ref.component("mock_agents")) {per = [ref.decision("mock_agents_behind_a_switch")]}
    ]
}

impl.Bind(ref.component("integrated_browser")) {
    owns = [
        impl.glob("daemon/src/browser.rs")
        impl.glob("daemon/src/browser/**")
    ]
}

ael.Component("reply_html") {
    title = "返答の中の HTML"
    statement = "エージェントが渡した HTML を写して札を返し、アプリが札で開いたページを、外への通信を止めた Chromium で描いて、見えている範囲の画面を送り、入力を届ける。"
    parent = ref.component("daemon")
    satisfies = [ref.requirement("operate_html_in_replies")]
    preserves = [
        ref.invariant("reply_html_reaches_nothing")
        ref.invariant("reply_html_is_read_from_its_copy")
        ref.invariant("reply_html_keeps_nothing_between_views")
    ]
    uses = [
        ref.component("protocol")
        ael.Use(ref.component("integrated_browser")) {purpose = "Chromium を探して起動する、DevTools Protocol で話す、マウスとキーを届ける、画面の大きさを読む部品を使う。プロセスとデータは分ける。"}
        ref.component("daemon_foundation")
    ]
    forbids = [
        ael.Forbid(ref.component("mock_agents")) {per = [ref.decision("mock_agents_behind_a_switch")]}
    ]
}

impl.Bind(ref.component("reply_html")) {
    owns = [
        impl.glob("daemon/src/reply_html.rs")
        impl.glob("daemon/src/reply_html/**")
    ]
}

ael.Component("mock_agents") {
    title = "エージェントのモック"
    statement = "Claude Code・Codex・Antigravity の代わりに、決まった筋書きで答えるモックと、見本の会話・Reaction・仮の Senju を動かす。"
    parent = ref.component("daemon")
    satisfies = [ref.requirement("check_without_ai")]
    uses = [
        ref.component("protocol")
        ref.component("daemon_core")
        ref.component("claude_sessions")
        ref.component("agent_backends")
        ref.component("accounts")
        ref.component("plugins_automations")
        ref.component("workspace_tools")
        ref.component("agent_tools")
        ael.Use(ref.component("reply_html")) {purpose = "返答に HTML を置く道具の名前を知る。"}
        ref.component("daemon_foundation")
    ]
}

impl.Bind(ref.component("mock_agents")) {
    owns = [
        impl.glob("daemon/src/mock_agents.rs")
        impl.glob("daemon/src/mock_agents/**")
    ]
}

ael.Component("daemon_foundation") {
    title = "共通の土台"
    statement = "ログ・時刻・TypeScript と同じに数える文字列・パス・コマンドの実行と、JavaScript と同じ読み書きを、ほかのモジュールに貸す。"
    parent = ref.component("daemon")
    forbids = [
        ael.Forbid(ref.component("daemon_core")) {reason = "util・js・env_file は、ほぼすべてのモジュールが使う土台。上のモジュールに依ると、土台を直すたびに daemon の全体を読むことになる。"}
        ael.Forbid(ref.component("claude_sessions")) {reason = "土台は、セッションの作りを知らずに使える形に保つ。"}
        ael.Forbid(ref.component("agent_backends")) {reason = "土台は、エージェントの作りを知らずに使える形に保つ。"}
        ael.Forbid(ref.component("accounts")) {reason = "土台は、アカウントの作りを知らずに使える形に保つ。"}
        ael.Forbid(ref.component("distribution")) {reason = "土台は、入れ方と更新の作りを知らずに使える形に保つ。"}
        ael.Forbid(ref.component("plugins_automations")) {reason = "土台は、プラグインと自動処理の作りを知らずに使える形に保つ。"}
        ael.Forbid(ref.component("workspace_tools")) {reason = "土台は、フォルダーと git の作りを知らずに使える形に保つ。"}
        ael.Forbid(ref.component("agent_tools")) {reason = "土台は、MCP の道具の作りを知らずに使える形に保つ。"}
        ael.Forbid(ref.component("mock_agents")) {per = [ref.decision("mock_agents_behind_a_switch")]}
    ]
}

impl.Bind(ref.component("daemon_foundation")) {
    owns = [
        impl.glob("daemon/src/util.rs")
        impl.glob("daemon/src/js.rs")
        impl.glob("daemon/src/env_file.rs")
    ]
}

# ---- 決めた理由 ----

ael.Decision("mock_agents_behind_a_switch") {
    title = "モックはスイッチの向こう"
    statement = "モックのエージェントには daemon_core だけがつなぎ、GASHO_MOCK_AGENTS が無ければ gasho-daemon の動きは変わらない。"
    description = "daemon/src/**/tests.rs の試験は、モックを試験の道具として使ってよい（.ael/kcl.mod の ignore で外している）。"
    rationale = "モックは検証ステージ（4rtofl/Gasho.Epic#614）で画面を確かめるためのもの（4rtofl/Gasho.Epic#612、4rtofl/Gasho.Daemon#197）。本番のセッションのコードがモックに依ると、スイッチを切っても本物の動きにモックが混ざる。"
    governs = [ref.component("mock_agents"), ref.component("daemon_core")]
    motivated_by = [ref.requirement("check_without_ai")]
}

ael.Decision("acp_agents_behind_a_relay") {
    title = "ACP のエージェントは中継の子"
    statement = "設定 acp-relay では、ACP のエージェントを gasho-daemon と別の中継のプロセスの子にし、socket でつなぐ。"
    rationale = "gasho-daemon の更新や service の停止で、エージェントとそのターンが止まらないようにする（4rtofl/Gasho.Epic#1179、4rtofl/Gasho.Daemon#350）。中継は、gasho-daemon が離れていたあいだの出力を持ち、次につないだ gasho-daemon に渡す。"
    governs = [ref.component("agent_backends"), ref.interface("acp_relay_socket")]
    motivated_by = [ref.invariant("sessions_outlive_daemon")]
}

# ---- 試験との結び ----

impl.Bind(ref.invariant("update_checks_its_download")) {
    verified_by = [
        impl.symbol("a_tarball_is_downloaded_through_the_redirects_and_checked_against_its_size_and_sha_256", "daemon/src/release/tests.rs", "途中で切れたもの・SHA-256 の違うもの・大きさの違うものを断り、既にあるファイルに書かないことを確かめる。")
    ]
}

impl.Bind(ref.invariant("state_kept_to_its_owner")) {
    verified_by = [
        impl.symbol("the_state_folder_and_the_accounts_folders_are_kept_to_their_owner_and_accounts_json_to_reading_and_writing", "daemon/src/accounts/guard.rs", "0755・0644 にしたフォルダーと accounts.json を 0700・0600 に狭め、リンクの先は変えないことを確かめる。")
    ]
    unverified = [
        impl.Gap {reason = "この試験は API キーのファイル（accounts/api-keys/）を作らないので、API キーのファイルを狭めなくなっても通る。"}
    ]
}

impl.Bind(ref.invariant("credentials_left_to_the_clis")) {
    unverified = [
        impl.Gap {reason = "gasho-daemon が認証情報のファイルを読まない・写さない・送らないことを確かめる試験は無い。読むコードを足しても、落ちる試験は無い。"}
    ]
}

impl.Bind(ref.invariant("reply_html_reaches_nothing")) {
    verified_by = [
        impl.symbol("nothing_of_a_page_goes_out", "daemon/src/reply_html/tests/leaks.rs", "本物の Chromium で、外に届こうとする手口の表を、手元の待ち受け（TCP・UDP・名前解決）に向けて流し、1 つも届かないことを確かめる。")
        impl.symbol("chromium_alone_keeps_a_page_without_the_headers_in", "daemon/src/reply_html/tests/leaks.rs", "ヘッダーを外しても、Chromium の側だけで 1 つも届かないことを確かめる。")
        impl.symbol("a_policy_of_the_machine_lets_nothing_out", "daemon/src/reply_html/tests/leaks.rs", "機械の管理のポリシーが勝つ旗（プロキシと WebRTC）を外しても、1 つも届かないことを確かめる。")
        impl.symbol("without_the_wall_the_same_pages_reach_the_listeners", "daemon/src/reply_html/tests/leaks.rs", "止める仕組みを外すと、同じページが待ち受けに届くこと（試験が確かめられていること）を確かめる。")
        impl.symbol("a_page_that_goes_elsewhere_stays_as_it_was", "daemon/src/reply_html/tests/leaks.rs", "移動・フォーム・別窓で、ページが元のまま残ることを確かめる。")
    ]
    unverified = [
        impl.Gap {reason = "管理のポリシーは、試験では旗を外して代えている。Linux のポリシーのファイルを置いた Chrome では手で確かめた。macOS の構成プロファイルと、ポリシーで強制的に入る拡張は、確かめていない。"}
        impl.Gap {reason = "手口の表に無い、新しい Web の API から出る通信は、試験では見ていない。"}
    ]
}

impl.Bind(ref.invariant("reply_html_is_read_from_its_copy")) {
    verified_by = [
        impl.symbol("what_is_outside_of_the_sessions_folder_is_refused", "daemon/src/reply_html/store/tests.rs", "セッションのフォルダーの外を指す相対・絶対の場所を断ることを確かめる。")
        impl.symbol("a_link_is_followed_nowhere", "daemon/src/reply_html/store/tests.rs", "シンボリックリンクを、直に渡しても、フォルダーの中にあっても、たどらないことを確かめる。")
        impl.symbol("a_list_names_no_file_outside_of_its_folder", "daemon/src/reply_html/store/tests.rs", "views.json の一覧が、フォルダーの外のファイルを指せないことを確かめる。")
        impl.symbol("a_ticket_is_its_sessions_and_goes_with_the_last_that_has_it", "daemon/src/reply_html/store/tests.rs", "ほかのセッションが札を開けないことと、fork が引き継ぐことを確かめる。")
        impl.symbol("an_address_names_a_file_of_its_ticket_alone", "daemon/src/reply_html/wall.rs", "ページが頼むアドレスが、写しの一覧の名前としてだけ読まれることを確かめる。")
    ]
}

impl.Bind(ref.invariant("reply_html_keeps_nothing_between_views")) {
    verified_by = [
        impl.symbol("what_a_page_keeps_is_its_views_alone", "daemon/src/reply_html/tests/leaks.rs", "cookie・localStorage・Cache・IndexedDB に書いたものが、同じ札のほかの見る口からも、開き直した見る口からも読めないことを確かめる。")
        impl.symbol("a_session_that_is_over_takes_its_html_and_its_chromium_with_it", "daemon/src/reply_html/tests/lives.rs", "セッションを消すと、写しと Chromium のデータとプロセスが残らないことを確かめる。")
    ]
}

impl.Bind(ref.invariant("browser_opens_only_the_web")) {
    verified_by = [
        impl.symbol("only_http_and_https_are_opened", "daemon/src/browser/address/tests.rs", "http・https のほかのアドレスと、略した書き方を断ることを確かめる。")
        impl.symbol("addresses_that_are_not_of_the_web_do_not_open_however_they_are_asked_for", "daemon/src/browser/tests.rs", "本物の Chromium で、file:・chrome:・blob: が、直・リンク・転送・別窓・iframe のどれでも開かないことを確かめる。")
        impl.symbol("a_page_that_goes_to_a_mail_address_opens_no_program", "daemon/src/browser/tests.rs", "ページのスクリプトが mailto: に移ったとき、Linux では何もしない xdg-open が動き、macOS では Chromium が断ることを確かめる。")
        impl.symbol("the_setting_keeps_chromium_from_opening_a_mail_program", "daemon/src/browser/tests.rs", "macOS で書く設定で、本物の Chromium が mailto: のプログラムを開かなくなることを、Linux で確かめる。")
    ]
    unverified = [
        impl.Gap {reason = "mailto: のほかのスキームが working server のプログラムを開かないことを確かめる試験は無い。Chromium は確かめの窓を出し、答える人がいないので開かない。管理者が決めた Chrome のポリシーのある Mac で mailto: の設定が効かないことも、試験では見ていない。"}
    ]
}

impl.Bind(ref.invariant("browser_is_reached_by_its_daemon_alone")) {
    verified_by = [
        impl.symbol("a_chromium_listens_on_no_port", "daemon/src/browser/tests.rs", "動いている Chromium のプロセスに、待ち受けている TCP のソケットが無いことを確かめる。")
        impl.symbol("a_session_that_is_over_takes_its_chromium_and_its_data_with_it", "daemon/src/browser/tests.rs", "セッションを消したときと gasho-daemon を止めたときに、Chromium のプロセスが残らないことを確かめる。")
    ]
    unverified = [
        impl.Gap {reason = "gasho-daemon が強制終了したときに、パイプが閉じて Chromium が終わることを確かめる試験は無い。"}
    ]
}

impl.Bind(ref.invariant("browser_asks_before_an_agent_sees_a_site")) {
    verified_by = [
        impl.symbol("another_site_is_opened_only_once_the_person_allows_it", "daemon/src/browser/tests/agent.rs", "本物の Chromium で、許すまで中身を頼まないこと、ほかのサイトと localhost に似せた名前は聞くこと、断ると開かないことを確かめる。")
        impl.symbol("a_page_takes_the_agent_to_another_site_only_once_the_person_allows_it", "daemon/src/browser/tests/agent.rs", "リンク・転送・スクリプト・別窓で移るときも、許すまで中身を頼まないことを確かめる。")
        impl.symbol("a_frame_of_another_site_is_not_read_and_is_covered_and_not_pressed", "daemon/src/browser/tests/agent.rs", "許していない iframe の中身が、読んだ結果にも撮った画像にも出ず、中を押せないことを確かめる。")
        impl.symbol("a_window_that_a_button_or_a_key_opens_beside_the_page_waits_for_the_person_too", "daemon/src/browser/tests/agent.rs", "中ボタンと、Ctrl・Shift 付きの Enter で開く窓でも、許すまで中身を頼まないことを確かめる。")
        impl.symbol("what_is_typed_stays_in_the_page_though_it_gives_a_frame_of_another_site_the_focus", "daemon/src/browser/tests/agent.rs", "打つ途中でページが許していない iframe にフォーカスを移しても、文字もキーも入らないことを確かめる。")
        impl.symbol("typing_ends_once_a_frame_of_another_site_has_the_focus", "daemon/src/browser/tests/agent.rs", "ページが守りを外してフォーカスを移したときも、残りを送らずに断ることを確かめる。")
        impl.symbol("pressing_ends_once_a_frame_of_another_site_is_under_the_mouse_and_no_button_stays_down", "daemon/src/browser/tests/agent.rs", "押す途中でページが許していない iframe を押す場所に動かすと、残りを送らずに断り、ボタンは離すことを確かめる。")
        impl.symbol("a_frame_of_another_site_that_comes_under_the_mouse_meanwhile_is_not_pressed", "daemon/src/browser/tests/agent.rs", "iframe が少しあとに押す場所へ来ても、1 回も押されないことを確かめる。")
        impl.symbol("a_frame_whose_page_is_not_told_is_covered_unless_it_is_known_to_be_anothers", "daemon/src/browser/read/tests.rs", "どのページのものか分からない iframe を、隠す側に倒すことを確かめる。")
        impl.symbol("a_site_is_asked_about_once_and_localhost_never", "daemon/src/browser/leave/tests.rs", "許しをサイトごとに判定することを確かめる。")
    ]
    unverified = [
        impl.Gap {reason = "Service Worker が返すページと、先読みしたページに移るときも止まることを確かめる試験は無い。操作しているあいだは、どちらも使わせないようにし、読む・操作する前に文書のオリジンを確かめている。"}
        impl.Gap {reason = "フォーカスや押す場所を確かめてから入力が届くまでの数ミリ秒のあいだに、許していない iframe が自分でフォーカスを取るか、許したページが inert や pointer-events を外して iframe に移す・押す場所に動かすと、その 1 手は iframe に入る。DevTools Protocol には、届け先を決めてキーや押しを送る方法が無い。"}
    ]
}

impl.Bind(ref.invariant("browser_records_no_typed_text")) {
    verified_by = [
        impl.symbol("what_the_person_typed_is_read_but_not_a_password", "daemon/src/browser/tests/agent.rs", "パスワードの欄の値を返さないことと、打つ操作の記録に、打った文字とアドレスの ? から後ろが無いことを確かめる。")
        impl.symbol("a_choice_of_a_select_is_read_and_chosen_without_its_list", "daemon/src/browser/tests/agent.rs", "選ぶ操作の記録に、選んだものが無いことを確かめる。")
        impl.symbol("a_key_that_types_has_no_name_for_a_record", "daemon/src/browser/keys/tests.rs", "文字を打つキーの名前を、記録に出さないことを確かめる。")
        impl.symbol("what_an_agent_gave_a_browser_tool_is_not_sent_on", "daemon/src/hub_client.rs", "エージェントの CLI の hook が伝える、ブラウザーの道具の引数を送らないことを確かめる。")
    ]
    unverified = [
        impl.Gap {reason = "gasho-daemon のログのどの行にも、打った文字と移った先が出ないことを確かめる試験は無い。書かないことは、コードを読んで確かめている。"}
    ]
}

impl.Bind(ref.invariant("browser_checks_its_download")) {
    verified_by = [
        impl.symbol("a_chromium_that_does_not_match_its_hash_is_not_put_in_place", "daemon/src/browser/chromium/tests.rs", "SHA-256 と大きさの違うものを置かないことを確かめる。")
        impl.symbol("a_chromium_is_downloaded_when_asked_and_not_used_unless_its_hash_matches", "daemon/src/browser/tests.rs", "頼むまで取ってこないことと、SHA-256 の違うものを動かさないことを確かめる。")
    ]
}

impl.Bind(ref.invariant("copies_leave_nothing")) {
    verified_by = [
        impl.symbol("claude_code_forks_the_session_from_a_link_to_its_transcript_without_tools_or_a_saved_session", "daemon/src/daemon/ask_copy/tests.rs", "Claude Code の写しが、会話を保存しない引数で動き、答えたあとに写しのフォルダーと記録へのリンクが消え、元の記録が変わらないことを確かめる。")
        impl.symbol("codex_forks_the_session_by_its_id_ephemeral_in_a_read_only_sandbox_and_without_tools", "daemon/src/daemon/ask_copy/tests.rs", "Codex の写しが、会話を残さない --ephemeral で動き、答えたあとに写しのフォルダーが消えることを確かめる。")
        impl.symbol("antigravity_forks_the_session_over_acp_refuses_every_permission_and_goes_on", "daemon/src/daemon/ask_copy/tests.rs", "Antigravity の写しが答えたあとに、fork した会話を消し、写しのフォルダーも消えることを確かめる。")
        impl.symbol("claude_code_says_why_it_gave_no_answer_and_leaves_nothing", "daemon/src/daemon/ask_copy/tests.rs", "Claude Code が答えずに失敗したあとも、何も残らないことを確かめる。")
        impl.symbol("antigravity_says_why_it_gave_no_answer_and_leaves_nothing", "daemon/src/daemon/ask_copy/tests.rs", "Antigravity が答えずに失敗したあとも、何も残らないことを確かめる。")
        impl.symbol("nothing_is_left_when_the_time_is_up", "daemon/src/daemon/ask_copy/tests.rs", "時間切れのあとに、プロセスも含めて何も残らないことを、Claude Code と Antigravity で確かめる。")
        impl.symbol("nothing_is_left_when_it_is_stopped_or_no_longer_waited_for", "daemon/src/daemon/ask_copy/tests.rs", "取りやめたとき、答えを待つものがいなくなったとき、gasho-daemon が終わるときに、何も残らないことを確かめる。")
        impl.symbol("what_a_gasho_daemon_that_ended_in_the_middle_left_is_removed_by_the_next", "daemon/src/daemon/ask_copy/tests.rs", "途中で終わった gasho-daemon が残したものを次の gasho-daemon が片付け、まだ動いている gasho-daemon の写しには触らないことを確かめる。")
        impl.symbol("the_clean_up_at_the_start_removes_only_what_has_the_shape_of_a_copys", "daemon/src/daemon/ask_copy/tests.rs", "動き始めの片付けが、写しの形のものだけを消し、セッションの記録と会話を消さないことを確かめる。")
        impl.symbol("a_copy_is_no_session_and_the_session_keeps_its_own_transcript", "daemon/src/daemon/ask_copy/tests.rs", "写しがセッションとして扱われず、写しのリンクが元の記録と取り違えられず、片付けのあとも元の記録が変わらないことを確かめる。")
    ]
    unverified = [
        impl.Gap {reason = "試験は claude・codex・agy を偽物にしている。本物の Claude Code・Codex・Antigravity が、写しの会話を別の場所に残すように変わっても、試験は落ちない。"}
        impl.Gap {reason = "元のセッションが動いているところでは試していない。写しに聞くと元のセッションが止まるようになっても、試験は落ちない。"}
    ]
}
