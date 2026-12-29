<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# Gasho.Daemon への貢献

貢献の決まり（Issue の立て方、ブランチ、PR、レビューとマージ、リリース）は、Gasho のすべてのリポジトリで共通で、[Gasho.Epic の CONTRIBUTING.md](https://github.com/4rtofl/Gasho.Epic/blob/main/CONTRIBUTING.md) にあります。ここには、このリポジトリだけのことを書きます。

## 必須のチェック

main のルールセットは、PR に次のチェックを求めます。すべて通らないと、マージできません。

- `fmt`（`reuse lint` も流す。下の「著作権とライセンスの表示」）
- `clippy (linux-x64)`
- `test (linux-x64)`（試験の前に、plugin API 2 の試験の component `wasm-host/probe` を `wasm32-wasip3` で作り、`GASHO_WASM_PROBE` で試験に渡す。plugin API 2.0 と 2.1 の WIT でも作り、`GASHO_WASM_PROBE_2_0`・`GASHO_WASM_PROBE_2_1` で渡す。hub の部分の試験の component `plugin-host/probe` も同じく作り、`GASHO_HUB_PROBE`・`GASHO_HUB_PROBE_2_1` で渡す。CI では、これらが無いと試験が落ちる）
- `darwin-arm64`（macOS の job はこれ 1 つ。clippy と test（その前に試験の component を作る）のあと、PR では、darwin-arm64 の release と次の版を release より軽い `ci` の profile で作り、署名した gasho-daemon が試験の component を動かすか（`gasho-daemon wasm-check`。entitlement は `scripts/gasho-daemon.entitlements`。CI の Mac では entitlement が足りなくても動くので、entitlement か wasmtime の版を変えたら、SIP が有効な Mac でも流す。`docs/wasm-plugins.md` の「確かめる」）、tarball・install.sh・update を続けて確かめる。main への push では clippy と test だけを流す。Draft の PR では流れず、Draft を外すと流れる。`.github/workflows/ci.yml`）
- `protocol`（`protocol/generate.sh` で作り直した `protocol/schema/protocol.schema.json` と `protocol/src/generated.rs` が、リポジトリにあるものと同じか。`daemon/src/plugins.rs` の `PLUGIN_API` が、Gasho.Web の main のプラグインの SDK の `PLUGIN_API` より古くないか。プラグインの WIT の写し `wasm-host/wit` が、Gasho.Plugins の main か、開いている PR（fork からのものを除く）のどれかの `wit/` と同じか（どれとも同じでなければ落ちる。main に `wit/` が無いときは、それも違いに数える。`scripts/check-wit.ts`））
- `epic-approved`（承認の要る Epic の sub PR を、その Epic の PR が承認されるまで main に入れない。[4rtofl/Gasho.Epic#894](https://github.com/4rtofl/Gasho.Epic/issues/894)）
  - 承認の要る Epic（Epic の bot が、その Epic の PR に承認を求めるもの）の sub PR には、Gasho.Epic の sub PR の bot（Gasho Triage の App）が pending を付けます。Epic の PR が承認されると、Epic の bot が success にします。それまで、必須のチェックが通っても、人の手でもマージできません
  - ほかの PR（承認の要らない Epic の sub PR、sub PR でない PR）には、sub PR の bot がすぐ success を付けます。マージは今までどおりです
  - fork からの PR には付かないので、マージできません（fork からは PR を出さない決まりです）
  - 中身は、`.github/workflows/sub-pr-auto-merge.yml` が呼ぶ Gasho.Epic の `scripts/sub-pr/` にあります。決まりは [Gasho.Epic の README の「承認の要る Epic の sub PR」](https://github.com/4rtofl/Gasho.Epic#承認の要る-epic-の-sub-prepic-approved)にあります

必須のチェックや、下の「手元で確かめる」のコマンドを変えたときは、このファイルを同じ PR で直します。[Gasho.Epic の CONTRIBUTING.md](https://github.com/4rtofl/Gasho.Epic/blob/main/CONTRIBUTING.md) の必須のチェックの表も、同じ親の Issue の中で直します（[この決まりを変えるとき](https://github.com/4rtofl/Gasho.Epic/blob/main/CONTRIBUTING.md#この決まりを変えるとき)）。

## 手元で確かめる

Rust の版は `rust-toolchain.toml` で決めていて、rustup がその版を使います。

PR を出す前に、手元で流すのは次の 2 つだけです。

```sh
cargo fmt --all --check
pipx run reuse==6.3.0 lint
```

`cargo build`・`cargo clippy`・`cargo test` は手元で流さず、PR の CI（`clippy (linux-x64)`・`test (linux-x64)`・`darwin-arm64`）に任せます。落ちたら、次で読んで直します。

```sh
gh pr checks <PR の番号> -R 4rtofl/Gasho.Daemon
gh run view <run の ID> -R 4rtofl/Gasho.Daemon --log-failed
```

試す前にマージされたくないときは、Draft の PR（`gh pr create --draft`）で CI を回します。sub PR の自動マージは Draft を対象にしませんが、CI の `pull_request` は Draft でも走ります。ただし、macOS の job（`darwin-arm64`）は Draft では流れず、Draft を外すと、push し直さなくても流れます（[4rtofl/Gasho.Epic#1435](https://github.com/4rtofl/Gasho.Epic/issues/1435)）。Draft のあいだは `darwin-arm64` のチェックが付かないので、macOS を通らずにマージされることはありません。手元でビルドするのは、利用者が頼んだときと、GitHub Actions が使えないときだけです。

`protocol/schema/` を変えたときは、Node.js（24 以上）のある所で、次も流します。`git diff` に差分が出たら、作り直したファイルを commit します。CI の `protocol` は、差分が出ると落ちます（`protocol/README.md`）。

```sh
protocol/generate.sh
git diff --exit-code -- protocol
```

`daemon/src/plugins.rs` の `PLUGIN_API` を変えたときと、Gasho.Web のプラグインの SDK（`packages/plugin-sdk/src/exports.js`）の `PLUGIN_API` が上がったときは、次も流します。SDK の版より古いと落ちます。そのときは、SDK の daemon の部分（`daemon.ts`・`host.ts`）で増えたものを gasho-daemon に入れてから、SDK と同じ版に上げます。

```sh
node scripts/check-plugin-api.ts
```

`wasm-host/wit`（プラグインの WIT の写し）を変えたときと、Gasho.Plugins の `wit/` が変わったときは、次も流します。Gasho.Plugins の main とも、開いている PR（fork からのものを除く）のどれとも違うと落ちます。そのときは、Gasho.Plugins の `wit/` を deps ごと写し直します（`wasm-host/README.md`）。決まったブランチとだけ比べるときは、`GASHO_PLUGINS_REF=<ブランチ>` を付けます。

```sh
node scripts/check-wit.ts
```

## AEL（`.ael/`）

`.ael/` には、このリポジトリの設計を [AEL](https://ael.sh/docs/)（Agentic Engineering Language、[0xff-ai/ael](https://github.com/0xff-ai/ael)）の KCL で書いています（[4rtofl/Gasho.Epic#1200](https://github.com/4rtofl/Gasho.Epic/issues/1200)）。主なコンポーネントと、それが受け持つファイル（`impl.Bind` の `owns`）、禁じる依存（`forbids`）とその理由（`Decision`）、守っている不変条件（`Invariant`）と、それを確かめる試験（`verified_by`）・確かめていないこと（`impl.Gap`）です。全体は `.ael/system.k`、gasho-daemon の中のモジュールの分け方は `.ael/daemon/daemon.k` にあります。文面は日本語で、ID・記号・glob・package の名前は英語のままで書きます。

- CI の `ael` の job（`.github/workflows/ci.yml`）が、`ael check` で `.ael/` とコードを構文木で突き合わせます。PR では `ael check --allow-spec-edit --incremental --base HEAD^1 --strict` と `ael diff --base HEAD^1 --fail-on-breaking HEAD` を、main への push では `ael check --strict` を流します。PR で比べる相手の `HEAD^1` は、checkout したマージのコミットの 1 つめの親で、そのマージを作ったときの base です。CI を待つあいだに base のブランチが進んでも、比べる相手は変わりません（[4rtofl/Gasho.Epic#1456](https://github.com/4rtofl/Gasho.Epic/issues/1456)）。禁じた依存を破る `use` を足すと、理由の Decision を添えて落ちます。base に `.ael/kcl.mod` が無い PR（`.ael/` を初めて入れる PR）では、`[ael] ignore` が必ず breaking と数えられるので、`ael diff` は `--fail-on-breaking` を付けずに表示だけにします
- `ael` の job は、まだ main のルールセットの必須のチェックではありません（2 週の様子見のあと、別の Issue で決めます）。落ちたら、`gh run view <run の ID> -R 4rtofl/Gasho.Daemon --log-failed` で読んで直します
- AEL の版は、`ci.yml` の `ael` の job の `AEL_VERSION` の 1 か所にあります。job は、その版のリリースから `ael-x86_64-unknown-linux-gnu.tar.gz` を落とし、同じリリースの `SHA256SUMS` と合わなければ落ちます
- `.ael/` を変える PR は、親の Issue の `bump:*` によらず、Epic の PR の人のレビューに回ります。`--allow-spec-edit` は CI で設計とコードを一緒に確かめるためのもので、変更を受け入れるかは人が決めます。`.ael/` に合わせるためだけにコードを曲げたり、落ちたのを黙らせるために `.ael/` や結ばれた試験を直したりしません
- エージェントは、コードに触る前に、スキル ael-understand（`.claude/skills/`・`.agents/skills/`。0xff-ai/ael の v0.3.0 の `skills/` の写し）で `.ael/` を読みます。ほかのスキル（ael-init・ael-edit・ael-code）も同じ所にあります
- 手元の機械では `ael` を動かしません（入れるかは利用者が決めます）。スキルが求める `ael map`・`ael contract`・`ael check` などは、`.ael/*.k` を読むことと CI の `ael` の job の結果で代えます。試すときは、Draft の PR で CI を回します

### pins（`.ael/ael.pins`）の受け取り方

`code`・`verified_by` で記号に結ぶと、結んだ試験の本文などのハッシュを `.ael/ael.pins` に持ちます。pin のハッシュは `ael pin` でしか作れないので、CI の `ael` の job が最後に（前の手順が落ちても）`ael pin` を流し、作り直した `.ael/ael.pins` を Artifact `ael-pins` に上げます。結び先を変えたときや、結んだ試験を直したときは、次で受け取ります。

```sh
run=<ael の job の run の ID>
tmp=$(mktemp -d)
gh run download "$run" -R 4rtofl/Gasho.Daemon -n ael-pins -D "$tmp"
cp "$tmp/ael.pins" .ael/ael.pins
git diff -- .ael/ael.pins
```

置く先に `.ael/ael.pins` があると、`gh run download -D .ael` は file exists で落ちます。一時のフォルダーに落としてから写します。

届いたものと手元の差分を読んで、結び先（試験の名前とファイル）が意図どおりかを確かめてから commit します。pins の変更も `.ael/` の変更なので、人のレビューに回ります。

## バイナリを受け取る

できた `gasho-daemon` と `gasho-terminal-host` が要るとき（画面を撮る、動きを確かめる）は、手元でビルドせず、`.github/workflows/build.yml`（`Build`）に GitHub Actions でビルドさせて受け取ります。push したブランチの linux-x64 の release ビルド（musl で静的にリンクしたもの。どの glibc の機械でも、コンテナの中でも動く）を作り、Artifact `build-linux-x64` に 7 日置きます。版は、そのブランチの `Cargo.toml` のままです。ほかの OS は選べません。

```sh
branch=<ブランチ>
dir=<受け取るフォルダー>
gh workflow run build.yml -R 4rtofl/Gasho.Daemon --ref "$branch"
run=$(gh run list -R 4rtofl/Gasho.Daemon --workflow build.yml --branch "$branch" --event workflow_dispatch --limit 1 --json databaseId -q '.[0].databaseId')
gh run watch "$run" -R 4rtofl/Gasho.Daemon --exit-status
gh run download "$run" -R 4rtofl/Gasho.Daemon -n build-linux-x64 -D "$dir"
chmod +x "$dir/gasho-daemon" "$dir/gasho-terminal-host"
"$dir/gasho-daemon" --version
```

- `gh workflow run` の直後は、run がまだ一覧に出ないことがあります。`run` が空なら、数秒おいて `gh run list` をもう一度流します
- Artifact は実行の権限を残すとは限らないので、受け取ったら `chmod +x` します
- `gasho-daemon` は、`gasho-terminal-host` を同じフォルダーから探します。2 つを離さずに使います
- `build.yml` を変えた PR では、`pull_request` でも走ります（必須のチェックではありません）。その PR の run からも、同じように `gh run download` で受け取れます

## 著作権とライセンスの表示

全てのファイルに、[REUSE](https://reuse.software/) の形で著作権とライセンスを書きます。CI の `fmt` が `reuse lint` で確かめ、表示の無いファイルがあると落ちます。

- ファイルを足したら、先頭に表示を入れます: `pipx run reuse==6.3.0 annotate --copyright 4rtofl --year <今年> --license MPL-2.0 <ファイル>`
- コメントを書けないファイル（JSON・画像・lock ファイルなど）と、作ったまま置くファイル（生成物・テストの fixture）は、`REUSE.toml` に書きます
- 第三者が作ったもの（フォント・音・絵・取り込んだ部品のコード）は、元の著作者とライセンスで書き、そのライセンスの本文を `LICENSES/` に置きます（`pipx run reuse==6.3.0 download <SPDX の ID>`）
- `reuse` は libmagic でファイルの文字コードを読みます。macOS では、先に `brew install libmagic` を入れます
