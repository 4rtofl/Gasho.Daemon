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
- `test (linux-x64)`（試験の前に、plugin API 2 の試験の component `wasm-host/probe` を `wasm32-wasip3` で作り、`GASHO_WASM_PROBE` で試験に渡す。plugin API 2.0 と 2.1 の WIT でも作り、`GASHO_WASM_PROBE_2_0`・`GASHO_WASM_PROBE_2_1` で渡す。hub の部分の試験の component `plugin-host/probe` も同じく作り、`GASHO_HUB_PROBE`・`GASHO_HUB_PROBE_2_1` で渡す。作って渡すのは `scripts/probes.sh` で、Chusai の検証（`.github/chusai.json`）も同じものを使う。CI では、これらが無いと試験が落ちる）
- `darwin-arm64`（macOS の job はこれ 1 つ。clippy と test（その前に試験の component を作る）のあと、PR では、darwin-arm64 の release と次の版を release より軽い `ci` の profile で作り、署名した gasho-daemon が試験の component を動かすか（`gasho-daemon wasm-check`。entitlement は `scripts/gasho-daemon.entitlements`。CI の Mac では entitlement が足りなくても動くので、entitlement か wasmtime の版を変えたら、SIP が有効な Mac でも流す。`docs/wasm-plugins.md` の「確かめる」）、tarball・install.sh・update・直接の通り道からの更新とターミナル（`scripts/check-direct-update.ts`）を続けて確かめる。main への push では clippy と test だけを流す。Draft の PR では流れず、Draft を外すと流れる。`.github/workflows/ci.yml`）
- `protocol`（`protocol/generate.sh` で作り直した `protocol/schema/protocol.schema.json`・`protocol/schema/client.schema.json`・`protocol/src/generated.rs`・`protocol-client/src/generated.rs` が、リポジトリにあるものと同じか。`daemon/src/plugins.rs` の `PLUGIN_API` が、Gasho.Web の main のプラグインの SDK の `PLUGIN_API` より古くないか。プラグインの WIT の写し `wasm-host/wit` が、Gasho.Plugins の main か、開いている PR（fork からのものを除く）のどれかの `wit/` と同じか（どれとも同じでなければ落ちる。main に `wit/` が無いときは、それも違いに数える。`scripts/check-wit.ts`））
- `epic-approved`（承認の要る Epic の sub PR を、その Epic の PR が承認されるまで main に入れない。[4rtofl/Gasho.Epic#894](https://github.com/4rtofl/Gasho.Epic/issues/894)）
  - 承認の要る Epic（Epic の bot が、その Epic の PR に承認を求めるもの）の sub PR には、Gasho.Epic の sub PR の bot（Gasho Triage の App）が pending を付けます。Epic の PR が承認されると、Epic の bot が success にします。それまで、必須のチェックが通っても、人の手でもマージできません
  - ほかの PR（承認の要らない Epic の sub PR、sub PR でない PR）には、sub PR の bot がすぐ success を付けます。マージは今までどおりです
  - fork からの PR には付かないので、マージできません（fork からは PR を出さない決まりです）
  - 中身は、`.github/workflows/sub-pr-auto-merge.yml` が呼ぶ Gasho.Epic の `scripts/sub-pr/` にあります。決まりは [Gasho.Epic の README の「承認の要る Epic の sub PR」](https://github.com/4rtofl/Gasho.Epic#承認の要る-epic-の-sub-prepic-approved)にあります

必須ではありませんが、CI は Windows（`windows-latest`）でも次を流します（[4rtofl/Gasho.Epic#1565](https://github.com/4rtofl/Gasho.Epic/issues/1565)）。どちらも Draft でも流れます。落ちたら直します。

- `windows-x64`：clippy と試験。試験は `cargo nextest` が 1 つずつ別のプロセスで流し、名前と結果をその場でログに出す。3 分で終わらない試験は止めて、失敗にする（`.config/nextest.toml`）。sh や Unix の権限を使う試験は、`#[cfg(unix)]` で外している。Windows の動きの試験は `daemon/tests/windows.rs`・`terminal-host/tests/windows.rs`・`os/` にある。`os/tests/other_user.rs` は、同じマシンのほかの利用者を作って、パイプとファイルを開けないことを見る
- `install.ps1 (windows-x64)`：リリースのファイルを `ci` の profile で作り、管理者でない利用者で `scripts/check-windows.ps1` を流す（入れる・サインインのときの起動・セッション・更新・巻き戻し・取り除く）。続けて、登録していないマシンで、直接の通り道からの更新とターミナル（`scripts/check-direct-update.ts`）を確かめる。エージェント・Git・GitHub CLI の入れ方（`daemon/src/tools*`・`daemon/src/daemon/tools*`）か、この確かめを変えた PR では、それぞれの公式の配布元から本当に入れて、版を読めることも確かめる（`scripts/check-windows-tools.ts`。約 1 GB を落とし、ログインはしない）

### 製品コードに触れない PR

PR が変えるファイルが、次の一覧に入るものだけのときは、重いビルドと試験を省きます（[4rtofl/Gasho.Epic#2221](https://github.com/4rtofl/Gasho.Epic/issues/2221)）。

- 根の `README.md`・`CONTRIBUTING.md`・`AGENTS.md`・`CLAUDE.md`・`REUSE.toml`
- `docs/`・`LICENSES/`・`infra/install/`
- `.github/` の `ISSUE_TEMPLATE/`・`chusai.json`・`workflows/chusai.yml`・`workflows/release.yml`・`workflows/sub-pr-auto-merge.yml`

一覧は `scripts/light.ts` の `LIGHT` にあり、CI の `changes` が判定します。

- **省くもの**：`clippy (linux-x64)`・`test (linux-x64)`・`darwin-arm64` の中身（必須のチェックは、同じ名前で付いて成功する。`darwin-arm64` は macOS のランナーを使わない）と、`gasho-log (windows-x64)`・`native (linux-x64)`・`package`・`tarball (linux-x64)`・`install.sh (linux-x64)`・`windows-x64`・`install.ps1 (windows-x64)`（job ごと飛ばす）
- **省かないもの**：`fmt`（`reuse lint` も）・`install-worker`・`protocol`。`scripts/*.test.ts` は、省いたときは `test (linux-x64)` の中で流す
- **すべて流すとき**：一覧に無いファイルを 1 つでも変えた・足した・消した・移したとき（移したファイルは、前と後の両方の名前を見る）、変えたファイルを決められないとき、判定が落ちたとき、main への push、base が main でない PR
- base が main でない PR（ほかの PR に積んだ PR）では判定しません。下の PR との差だけで省くと、base を main に変えたあとも（CI は流れ直さない）、下のコードを確かめていない成功のチェックが残るためです
- 判定には、main にある `scripts/light.ts` を使います。一覧を変えた PR は、変える前の一覧で判定されます
- 一覧に足すのは、製品のビルドにも、省く試験にも読まれないと、コードを検索して確かめたファイルだけです。`scripts/`（`install.sh` は配布物で、Rust の試験も読む）・`claude-plugin/`（`.md` も製品に入る）・PR をビルドする workflow（`ci.yml`・`build.yml`）は入れません
- `ci.yml` の重い job に手順を足すときは、`if` に `needs.changes.outputs.light != 'true'` を付けます。忘れると `scripts/light.test.ts` が落ちます

### 再実行で通った CI の、元の失敗を見る

CI のジョブが落ち、同じ実行の再実行で通ると、`.github/workflows/reruns.yml`（`Reruns`）が、ジョブの名前、落ちた試験の名前、元の失敗へのリンクを、`Reruns` の実行のサマリーと Artifact `reruns`（`reruns.json`。90 日）に残します（[4rtofl/Gasho.Epic#2316](https://github.com/4rtofl/Gasho.Epic/issues/2316)）。通ったジョブがあった実行だけが Artifact を持ちます。次で、まとめて受け取れます。

```sh
gh api 'repos/4rtofl/Gasho.Daemon/actions/artifacts?name=reruns&per_page=30' \
  --jq '.artifacts[] | select(.expired | not) | "\(.created_at) https://github.com/4rtofl/Gasho.Daemon/actions/runs/\(.workflow_run.id)"'
gh run download <上の実行の ID> -R 4rtofl/Gasho.Daemon -n reruns -D <受け取るフォルダー>
```

- キャンセル・未実行（skipped）・再度の失敗は、通ったと数えません。キャンセルされたジョブは、落ちたとも数えません（ジョブの時間の上限で止まったものも、GitHub ではキャンセルになる）
- 試験の名前は、試験を流す道具が「落ちた」と挙げたものだけです。ビルドの失敗や時間切れなどで読めないときは、`unread` にわけが入ります
- 前の実行や、漏れた実行は、`gh workflow run reruns.yml -R 4rtofl/Gasho.Daemon -f run=<CI の実行の ID>` で記録できます
- 記録は、失敗を調べるためのものです。`Reruns` は必須のチェックではなく、何も流し直さず、Issue や PR にも書きません
- 流れた試験の数・結果・所要時間は、CI の実行のサマリーに、Linux・macOS・Windows のそれぞれで出ます（`scripts/run-tests.ts`）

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
git diff --exit-code -- protocol protocol-client
```

`daemon/src/plugins.rs` の `PLUGIN_API` を変えたときと、Gasho.Web のプラグインの SDK（`packages/plugin-sdk/src/exports.js`）の `PLUGIN_API` が上がったときは、次も流します。SDK の版より古いと落ちます。そのときは、SDK の daemon の部分（`daemon.ts`・`host.ts`）で増えたものを gasho-daemon に入れてから、SDK と同じ版に上げます。

```sh
node scripts/check-plugin-api.ts
```

`wasm-host/wit`（プラグインの WIT の写し）を変えたときと、Gasho.Plugins の `wit/` が変わったときは、次も流します。Gasho.Plugins の main とも、開いている PR（fork からのものを除く）のどれとも違うと落ちます。そのときは、Gasho.Plugins の `wit/` を deps ごと写し直します（`wasm-host/README.md`）。決まったブランチとだけ比べるときは、`GASHO_PLUGINS_REF=<ブランチ>` を付けます。

```sh
node scripts/check-wit.ts
```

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
