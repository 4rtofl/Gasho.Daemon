# SPDX-FileCopyrightText: 2026 4rtofl
#
# SPDX-License-Identifier: MPL-2.0

# Gasho.Daemon の設計の全体：ワークスペースの crate とリポジトリの中の道具、そのあいだの境界、決めた理由
# （4rtofl/Gasho.Epic#1200）。gasho-daemon の中のモジュールの分け方は daemon/daemon.k にある。
import ael
import ael.impl
import ael.ref

# ---- 意図 ----

ael.Requirement("connect_to_gasho") {
    title = "Gasho サーバーにつなぐ"
    statement = "gasho-daemon は、機械ごとに Gasho サーバーに登録してつながり、その機械のセッションの一覧と状態を送り続ける。"
}

ael.Requirement("run_agent_sessions") {
    title = "エージェントのセッションを動かす"
    statement = "Gasho の画面から、Claude Code・Codex・Antigravity のセッションを起動し、文字を入れ、画面と会話を返す。"
}

ael.Requirement("deliver_itself") {
    title = "自分を配り、自分を更新する"
    statement = "gasho-daemon は install.sh で入り、GitHub Releases から新しい版を取って自分を更新する（4rtofl/Gasho.Daemon#25・#26）。"
}

ael.Requirement("check_without_ai") {
    title = "AI を呼ばずに画面を確かめる"
    statement = "モックのエージェントで、AI もログインも外のネットワークも使わずに、会話の画面を動かせる（4rtofl/Gasho.Epic#612）。"
}

ael.Requirement("keep_accounts") {
    title = "アカウントを分けて保存する"
    statement = "Claude Code・Codex・Antigravity のアカウントを複数保存し、セッションごとに選んで起動できる（4rtofl/Gasho.Epic#715）。"
}

ael.Requirement("host_plugins_and_automations") {
    title = "プラグインと自動処理を動かす"
    statement = "プラグインの daemon の部分を動かし、GitHub の出来事や時刻をきっかけにセッションを起動する自動処理を動かす。"
}

ael.Requirement("browse_pages") {
    title = "ページをパネルで見て操作する"
    statement = "Gasho の画面から、working server の上のブラウザーでページを開き、見て、マウスとキーで操作できる（4rtofl/Gasho.Epic#1554）。"
}

ael.Requirement("show_moving_replies") {
    title = "動く部品を返答に置く"
    statement = "エージェントが G2RUSL の文で書いた動く部品を、書いたエージェントには検査の結果で返し、Gasho の画面には同じ読み方で見せる（4rtofl/Gasho.Epic#1460）。"
}

ael.Constraint("protocol_is_generated") {
    title = "protocol の型は作ったもの"
    category = "compatibility"
    statement = "protocol/src/generated.rs は、protocol/schema/protocol.ts から protogen で作ったもので、手で直さない。"
    description = "CI の protocol の job が、protocol/generate.sh で作り直したものとリポジトリにあるものが同じかを確かめる。Rust の clippy・test では作り直さない（protocol/README.md）。"
    scope = [ref.component("protocol"), ref.component("protogen")]
}

ael.Constraint("legacy_terminal_protocol") {
    title = "TS 版と同じ端末の protocol"
    category = "compatibility"
    statement = "gasho-terminal-host は、Gasho.Legacy の terminal-host.ts と同じ socket の protocol（HOST_PROTOCOL 1）と設定のファイルを使う。"
    description = "Rust 版に切り替えるまでは、配っている gasho-daemon は Gasho.Legacy の側をビルドして使う。Gasho.Legacy の側を直したときは、terminal-host/ にも同じ直しを入れる（README.md）。"
    scope = [ref.component("terminal_host"), ref.interface("terminal_host_socket")]
}

# ---- 不変条件 ----

ael.Invariant("g2rusl_always_ends") {
    title = "G2RUSL の文は必ず終わる"
    category = "security"
    statement = "どんな文を渡しても、検査と計算は panic せず、上限（g2rusl/src/limits.rs）の中で終わり、上限を超えた文は誤り（D09）になる。"
    description = "文はエージェントが書くもので、信用しない。gasho-daemon は panic = \"abort\" なので、1 つの文の panic で全部のセッションの画面が切れる。"
    scope = [ref.component("g2rusl")]
}

ael.Invariant("g2rusl_same_in_same_out") {
    title = "同じ値から同じ画面の木"
    category = "consistency"
    statement = "同じ文・利用者の値・アプリが渡す今の値（時刻も）からは、いつも同じ画面の木と文ができる。"
    scope = [ref.component("g2rusl")]
}

ael.Invariant("g2rusl_state_not_trusted") {
    title = "書き出した値を信用しない"
    category = "security"
    statement = "読み戻した利用者の値のうち、文に無い名前・違う種類・長すぎる値・範囲の外の値は捨て、初めの値にする。計算が上限で止まったときと、文が読む今の値がまだ届いていないときは、利用者の値を変えない。"
    scope = [ref.component("g2rusl")]
}

ael.Invariant("unknown_read_as_unrecognized") {
    title = "知らない値は Unrecognized"
    category = "consistency"
    statement = "知らない type と知らない文字列の値は Unrecognized として読み、メッセージごと落とさない。Unrecognized は書き出せない。"
    description = "4rtofl/Gasho.Hub#1 で決めた、受ける側の 3 つの決まりの 1 つめ（protocol/README.md）。"
    scope = [ref.component("protocol"), ref.interface("gasho_messages")]
}

ael.Invariant("absent_and_empty_apart") {
    title = "無いと空を分ける"
    category = "consistency"
    statement = "省けるフィールドの「無い」と「空」を分けて読み書きし、unknown の省けるフィールドでは null を値として読む。"
    description = "4rtofl/Gasho.Hub#1 で決めた、受ける側の 3 つの決まりの 2 つめ（protocol/README.md）。"
    scope = [ref.component("protocol"), ref.interface("gasho_messages")]
}

ael.Invariant("integers_read_rounded") {
    title = "整数は四捨五入して読む"
    category = "consistency"
    statement = "整数は、有限の小数なら四捨五入して読み、整数で書き出す。外部の値は数でなければ捨てる。"
    description = "4rtofl/Gasho.Hub#1 で決めた、受ける側の 3 つの決まりの 3 つめ（protocol/README.md）。"
    scope = [ref.component("protocol"), ref.interface("gasho_messages")]
}

ael.Invariant("sessions_outlive_daemon") {
    title = "セッションは daemon の再起動を越える"
    category = "liveness"
    statement = "セッションの端末と ACP のエージェントは gasho-daemon と別のプロセスで動き、gasho-daemon の更新や再起動のあとも続く。"
    description = "Claude Code の端末は gasho-terminal-host（daemon/src/terminal.rs）、ACP のエージェントは中継のプロセス（daemon/src/acp_relay.rs、4rtofl/Gasho.Epic#1179）が持つ。次に起動した gasho-daemon が socket で見つけてつなぎ直す。"
    scope = [ref.component("terminal_host"), ref.component("claude_sessions"), ref.component("agent_backends")]
}

# ---- 境界 ----

ael.Interface("gasho_messages") {
    title = "Gasho の protocol のメッセージ"
    mechanism = "wire"
    statement = "gasho-daemon・Gasho サーバー・画面・gasho-senju のあいだのメッセージの型で、受ける側は 3 つの読み方の決まりを守る。"
    compatibility = "知らない type と値は Unrecognized で読み、新しい相手の足したものを落とさない（4rtofl/Gasho.Hub#1）。"
    preserves = [ref.invariant("unknown_read_as_unrecognized"), ref.invariant("absent_and_empty_apart"), ref.invariant("integers_read_rounded")]
}

ael.Interface("terminal_host_socket") {
    title = "端末の socket"
    mechanism = "wire"
    statement = "gasho-daemon がセッションの端末の画面を読み、文字を入れる、state のフォルダーの terminals/ の Unix socket の protocol。"
    compatibility = "HOST_PROTOCOL 1。Gasho.Legacy の terminal-host.ts と同じで、gasho-daemon は前のどの版が起動した端末にもつながる。"
}

ael.Component("protocol") {
    title = "protocol の型"
    statement = "Gasho の protocol のメッセージの Rust の型（gasho-protocol）を、TypeScript の protocol から作って持つ。"
    description = "仮の置き場。4rtofl/Gasho.Hub#2 が終わったら、protogen と一緒に Gasho.Hub に移す（protocol/README.md）。"
    implements = [ref.interface("gasho_messages")]
    preserves = [ref.invariant("unknown_read_as_unrecognized"), ref.invariant("absent_and_empty_apart"), ref.invariant("integers_read_rounded")]
    forbids = [
        ael.Forbid(ref.component("daemon")) {per = [ref.decision("protocol_stands_alone")]}
        ael.Forbid(ref.component("terminal_host")) {per = [ref.decision("protocol_stands_alone")]}
        ael.Forbid(ref.component("protogen")) {per = [ref.decision("protocol_stands_alone")]}
    ]
}

impl.Bind(ref.component("protocol")) {
    owns = [impl.glob("protocol/**")]
}

ael.Component("protocol_crate") {
    title = "gasho_protocol の crate 名"
    statement = "ほかの crate が use gasho_protocol で読む protocol を、AEL が中の protocol への依存と見るための外の component。"
    parent = ref.component("protocol")
    external = True
}

impl.Bind(ref.component("protocol_crate")) {
    packages = ["gasho_protocol"]
}

ael.Component("wasm_host") {
    title = "WebAssembly のプラグインの土台"
    statement = "plugin API 2 のプラグイン（WebAssembly の component、WIT gasho:plugin@2）を動かす側が共に使う、wasmtime の用意・WASI の囲い・上限・画面の木の確かめ・コンパイルした component のキャッシュ（gasho-wasm-host）。"
    description = "wasm-host/wit は Gasho.Plugins の wit/ の写し（wasm-host/README.md）。wasm-host/probe は試験に使う component で、ワークスペースの外で wasm32-wasip3 向けにビルドする。"
    satisfies = [ref.requirement("host_plugins_and_automations")]
}

impl.Bind(ref.component("wasm_host")) {
    owns = [impl.glob("wasm-host/**")]
}

ael.Component("wasm_host_crate") {
    title = "gasho_wasm_host の crate 名"
    statement = "gasho-daemon が use gasho_wasm_host で読む wasm_host を、AEL が中の wasm_host への依存と見るための外の component。"
    parent = ref.component("wasm_host")
    external = True
}

impl.Bind(ref.component("wasm_host_crate")) {
    packages = ["gasho_wasm_host"]
}

ael.Component("plugin_host") {
    title = "gasho-plugin-host"
    statement = "gasho-hub が子のプロセスとして起動し、fd 3 の Unix socket で話して、plugin API 2 のプラグインの hub part（WebAssembly の component、world gasho:plugin/hub-plugin）を動かすバイナリ（4rtofl/Gasho.Epic#1176）。"
    description = "囲いと上限は wasm_host（gasho-wasm-host）を使い、gasho-hub と話すメッセージは protocol の HubToPluginHost・PluginHostToHub。配るのは Gasho.Hub のリリース（docs/plugin-host.md）。plugin-host/probe は試験に使う hub part で、ワークスペースの外で wasm32-wasip3 向けにビルドする。"
    satisfies = [ref.requirement("host_plugins_and_automations")]
}

impl.Bind(ref.component("plugin_host")) {
    owns = [impl.glob("plugin-host/**")]
}

ael.Component("g2rusl") {
    title = "G2RUSL の読み取り・検査・計算"
    statement = "エージェントが返答に置く、動く部品の言葉 G2RUSL の文を読み、検査し、画面の木と文を計算する crate（4rtofl/Gasho.Daemon#409）。"
    description = "gasho-daemon の検査と Gasho.GPUI の表示が、同じ crate を使う。package 名とディレクトリ名が同じなので、crate 名の回り道（crate_name_workaround）は要らない。"
    satisfies = [ref.requirement("show_moving_replies")]
    preserves = [ref.invariant("g2rusl_always_ends"), ref.invariant("g2rusl_same_in_same_out"), ref.invariant("g2rusl_state_not_trusted")]
    forbids = [
        ael.Forbid(ref.component("daemon")) {per = [ref.decision("g2rusl_only_calculates")]}
        ael.Forbid(ref.component("protocol")) {per = [ref.decision("g2rusl_only_calculates")]}
        ael.Forbid(ref.component("wasm_host")) {per = [ref.decision("g2rusl_only_calculates")]}
        ael.Forbid(ref.component("terminal_host")) {per = [ref.decision("g2rusl_only_calculates")]}
    ]
}

impl.Bind(ref.component("g2rusl")) {
    owns = [impl.glob("g2rusl/**")]
}

ael.Component("protogen") {
    title = "protocol の型を作る道具"
    statement = "protocol の JSON Schema から Rust の型を作る道具で、protocol/generate.sh だけが動かす。"
}

impl.Bind(ref.component("protogen")) {
    owns = [impl.glob("protogen/**")]
}

ael.Component("terminal_host") {
    title = "セッションの端末"
    statement = "セッションごとに 1 つ動き、疑似端末で Claude Code を動かして画面を持つ gasho-terminal-host と、セッションの hook。"
    description = "同じバイナリが、status line の中継（statusline-relay）、worktree の hook（worktree-guard-hook）、質問の hook（question-hook）、発言の hook（prompt-hook）、チャットの Read の hook（chat-read-hook）にもなる（terminal-host/src/main.rs）。"
    implements = [ref.interface("terminal_host_socket")]
    satisfies = [ref.requirement("run_agent_sessions")]
    preserves = [ref.invariant("sessions_outlive_daemon")]
    forbids = [
        ael.Forbid(ref.component("daemon")) {per = [ref.decision("terminal_host_apart")]}
        ael.Forbid(ref.component("protocol")) {per = [ref.decision("terminal_host_apart")]}
    ]
}

impl.Bind(ref.component("terminal_host")) {
    owns = [impl.glob("terminal-host/**")]
}

ael.Component("daemon") {
    title = "gasho-daemon"
    statement = "機械ごとに常駐し、エージェントのセッションを起動して Gasho サーバーにつなぐ gasho-daemon のバイナリ。"
    description = "中のモジュールの分け方は .ael/daemon/daemon.k にある。"
    forbids = [
        ael.Forbid(ref.component("protogen")) {per = [ref.decision("protocol_stands_alone")]}
        ael.Forbid(ref.component("terminal_host")) {per = [ref.decision("terminal_host_apart")]}
    ]
}

ael.Component("release_tooling") {
    title = "リリースの道具"
    statement = "リリースのファイル（tarball・manifest.json・install.sh）を作り、署名し、確かめ、GitHub Releases に公開するスクリプト。"
    satisfies = [ref.requirement("deliver_itself")]
}

impl.Bind(ref.component("release_tooling")) {
    owns = [impl.glob("scripts/**")]
}

ael.Component("install_worker") {
    title = "配信の Worker"
    statement = "gasho.4rtofl.org/daemon/ で install.sh とリリースを配る Cloudflare の Worker。"
    satisfies = [ref.requirement("deliver_itself")]
}

impl.Bind(ref.component("install_worker")) {
    owns = [impl.glob("infra/install/**")]
}

# ---- 決めた理由 ----

ael.Decision("protocol_stands_alone") {
    title = "protocol はほかに依らない"
    statement = "protocol の crate は、gasho-daemon・gasho-terminal-host・protogen のどれにも依らず、作った型を commit して持つ。"
    rationale = "protocol は仮の置き場で、4rtofl/Gasho.Hub#2 で protogen と一緒に Gasho.Hub に移す。gasho-daemon の中に依ると、移すときに切り離せない。型は 4rtofl/Gasho.Hub#1 で決めた形で protogen が作り、Rust のビルドと試験では作り直さない。"
    governs = [ref.component("protocol"), ref.component("protogen"), ref.component("daemon")]
    motivated_by = [ref.constraint("protocol_is_generated")]
}

ael.Decision("terminal_host_apart") {
    title = "端末は別のプロセス"
    statement = "セッションの端末は、gasho-daemon にも protocol にも依らない別のバイナリで動き、socket の protocol だけでつながる。"
    rationale = "端末はセッションの数だけ動き、gasho-daemon の再起動を越えて続く。Node.js の terminal-host.ts と同じ socket の決まりと設定のファイルで動く、メモリーの小さい Rust 版として作り、TypeScript の gasho-daemon とも同じ protocol で話す（Gasho.Legacy から履歴ごと移した。4rtofl/Gasho.Daemon#1、4rtofl/Gasho.Epic#2）。gasho-daemon のコードに依ると、端末を起動した版の gasho-daemon にしかつながらなくなる。"
    governs = [ref.component("terminal_host"), ref.interface("terminal_host_socket"), ref.component("daemon")]
    motivated_by = [ref.constraint("legacy_terminal_protocol"), ref.invariant("sessions_outlive_daemon")]
}

ael.Decision("g2rusl_only_calculates") {
    title = "G2RUSL は計算だけ"
    statement = "g2rusl は計算だけをし、画面・ファイル・ネットワーク・時計・スレッドに触れず、このリポジトリのほかの crate に依らない。今の時刻や PR の状態は、使う側が引数で渡す。"
    rationale = "エージェントに検査で「通った」と返した文が、利用者の画面で違って見えないように、gasho-daemon の検査と Gasho.GPUI の表示が同じ crate を使う。Gasho.GPUI は git の依存として取り込むので、gasho-protocol や gasho-daemon に依ると、その依存まで付いてくる。時計に触れないので、同じ値から同じ木ができることを試験で確かめられる（4rtofl/Gasho.Epic#1460）。"
    governs = [ref.component("g2rusl"), ref.component("daemon"), ref.component("protocol")]
    motivated_by = [ref.requirement("show_moving_replies"), ref.invariant("g2rusl_same_in_same_out")]
}

ael.Assumption("ael_reads_directory_names") {
    title = "AEL は crate をディレクトリ名で引く"
    statement = "AEL v0.3.0 は、ワークスペースの crate の名前を、Cargo.toml の package 名でなくディレクトリ名から引く。"
    description = "AEL が Cargo の package 名を読むようになったら外す（0xff-ai/ael#138・#149）。"
    if_broken = "AEL が package 名を読むようになると、use gasho_protocol が中の protocol に直に結ばれ、protocol_crate の回り道が要らなくなる。そのまま残すと、同じ import を 2 つの component が取り合う。"
}

ael.Decision("crate_name_workaround") {
    title = "package 名の回り道"
    statement = "package 名がディレクトリ名と違う crate には、その package 名を packages に持つ外の子の component を置き、forbids は親を指す。"
    rationale = "AEL v0.3.0 は use gasho_protocol を外の crate の import と見て、中の protocol の forbids に当てない。子の component に結べば、子孫への依存として arch/forbidden-dep が落ちる。gasho-daemon と gasho-terminal-host はバイナリだけの crate で、ほかから use できないので要らない。"
    governs = [ref.component("protocol_crate"), ref.component("protocol"), ref.component("wasm_host_crate"), ref.component("wasm_host")]
    assumes = [ref.assumption("ael_reads_directory_names")]
}

# ---- 試験との結び ----

impl.Bind(ref.invariant("unknown_read_as_unrecognized")) {
    verified_by = [
        impl.symbol("a_type_not_known_is_unrecognized", "protocol/tests/rules.rs", "知らない type のメッセージを Unrecognized で読み、書き出せないことを確かめる。")
        impl.symbol("a_value_not_known_is_unrecognized", "protocol/tests/rules.rs", "知らない文字列の値を Unrecognized で読むことを確かめる。")
        impl.symbol("what_a_newer_peer_adds_is_unrecognized", "protocol/tests/senju.rs", "新しい相手の足した type と値を Unrecognized で読むことを確かめる。")
    ]
}

impl.Bind(ref.invariant("absent_and_empty_apart")) {
    verified_by = [
        impl.symbol("absent_and_empty_stay_apart", "protocol/tests/rules.rs", "None と Some(vec![]) が読み書きで入れ替わらないことを確かめる。")
        impl.symbol("null_is_a_value_in_an_optional_unknown", "protocol/tests/rules.rs", "unknown の省けるフィールドの null を値として読むことを確かめる。")
        impl.symbol("null_stays_apart_from_absent_in_a_nullable_field", "protocol/tests/rules.rs", "null を取れるフィールドで、null と無いを分けることを確かめる。")
    ]
}

impl.Bind(ref.invariant("integers_read_rounded")) {
    verified_by = [
        impl.symbol("integers_are_read_rounded_and_written_whole", "protocol/tests/rules.rs", "2.5 を 3 と読み、整数で書き出すことを確かめる。")
        impl.symbol("outside_values_are_rounded_or_dropped", "protocol/tests/rules.rs", "外部の値を Int::from_json で読み、数でなければ捨てることを確かめる。")
    ]
}

impl.Bind(ref.invariant("g2rusl_always_ends")) {
    verified_by = [
        impl.symbol("calculations_that_would_not_end_do", "g2rusl/tests/limits.rs", "倍々に増える関数・並び・文字列が、時間のうちに D09 になることを確かめる。")
        impl.symbol("a_text_is_not_read_over_and_over", "g2rusl/tests/limits.rs", "読めない所の終わりを取り違える文を重ねても、読み直しが倍々に増えずに終わることを確かめる。")
        impl.symbol("what_a_shape_gives_is_compared_within_the_steps", "g2rusl/tests/limits.rs", "押せる形の値の比較が、歩数に数えられて D09 になることを確かめる。")
        impl.symbol("deep_nesting_ends_in_an_error", "g2rusl/tests/limits.rs", "深い入れ子が、stack を使い切らずに誤りになることを確かめる。")
        impl.symbol("trees_over_the_limits_are_errors", "g2rusl/tests/limits.rs", "部品・形・音・ボタンの上限を超える文が D09 になることを確かめる。")
        impl.symbol("a_long_unit_is_not_copied_for_each_number", "g2rusl/tests/limits.rs", "長い単位を、数のたびに写さずに誤りにすることを確かめる。")
        impl.symbol("a_text_shown_over_and_over_is_an_error", "g2rusl/tests/limits.rs", "長い文字をくり返し出す文が、木の文字の合計の上限で D09 になることを確かめる。")
        impl.symbol("a_text_is_checked_soon_whatever_it_repeats", "g2rusl/tests/limits.rs", "同じ誤りや似た名前を並べた文でも、検査の仕事が歩数に数えられて、時間のうちに終わることを確かめる。")
        impl.symbol("a_function_takes_a_few_names", "g2rusl/tests/limits.rs", "引数の多すぎる関数が D09 になることを確かめる。")
        impl.symbol("a_part_holds_no_more_than_the_items_of_a_repetition", "g2rusl/tests/limits.rs", "くり返しを重ねても、1 つの部品の選択肢と線が 200 を超えないことを確かめる。")
        impl.symbol("a_text_cut_anywhere_is_an_error", "g2rusl/tests/fixtures.rs", "正しい文を途中で切っても、落ちずに誤りになることを確かめる。")
        impl.symbol("broken_texts_do_not_panic", "g2rusl/tests/fixtures.rs", "決まった乱数で壊した文を検査して動かしても、panic しないことを確かめる。")
    ]
}

impl.Bind(ref.invariant("g2rusl_same_in_same_out")) {
    verified_by = [
        impl.symbol("the_same_time_makes_the_same_tree", "g2rusl/tests/behavior.rs", "clock と sound に同じ時刻を渡すと同じ木、違う時刻を渡すと違う木になることを確かめる。")
        impl.symbol("good_texts_become_the_expected_trees_and_words", "g2rusl/tests/fixtures.rs", "fixtures の値の組から、書いておいた木と文になることを確かめる。")
    ]
}

impl.Bind(ref.invariant("g2rusl_state_not_trusted")) {
    verified_by = [
        impl.symbol("a_state_is_written_down_and_read_back", "g2rusl/tests/behavior.rs", "書き出して読み戻した値が同じで、文に合わない値は初めの値になることを確かめる。")
        impl.symbol("a_value_is_kept_until_what_is_live_is_read", "g2rusl/tests/behavior.rs", "アプリが今の値を読む前の範囲と選択肢では、利用者の値が変わらないことを確かめる。")
        impl.symbol("a_run_that_stops_leaves_the_state_as_it_was", "g2rusl/tests/limits.rs", "計算が上限で止まっても、利用者の値が変わらないことを確かめる。")
    ]
}

impl.Bind(ref.invariant("sessions_outlive_daemon")) {
    verified_by = [
        impl.symbol("a_terminal_outlives_the_daemon_that_started_it_a_new_one_finds_it_and_closing_it_ends_its_program", "daemon/src/terminal/tests.rs", "端末を起動した runtime が終わったあと、新しい runtime が同じ端末を見つけて画面を読むことを確かめる。")
        impl.symbol("a_relay_outlives_the_connection_of_its_gasho_daemon_keeps_the_answer_to_initialize_and_ends_when_closed", "daemon/tests/acp_relay.rs", "gasho-daemon とのつながりが切れても中継が残り、initialize の答えを次に渡すことを確かめる。")
    ]
    unverified = [
        impl.Gap {reason = "端末の試験は、gasho-terminal-host が作られていないと何も確かめずに通る（built_host が None）。systemd の scope に入れて service の停止を越えることは、試験で確かめていない。"}
    ]
}
