<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# gasho-wasm-host

plugin API 2 のプラグインの部分（WebAssembly の component、WIT は `gasho:plugin@2`）を動かす host が共通で使う crate です（4rtofl/Gasho.Epic#1174）。gasho-daemon が daemon の部分（world `gasho:plugin/daemon-plugin`）をこれで動かします。gasho-plugin-host（hub の部分）と Gasho.GPUI（app の部分）も、git の依存として使う予定です。gasho-daemon のことは何も知りません。

- `engine`：wasmtime（component model、その async = WASI 0.3、epoch）の engine と、epoch を 10 ms ごとに進める thread
- `cache`：component を SHA-256 で確かめて置き、compile したコードを wasmtime の版と設定ごとに置く
- `sandbox`：WASI の囲い。ファイルは data-dir だけ（host と同じパス）、環境変数・引数なし、ネットワークなし、stdout と stderr は host のログへ
- `watch`：メモリーは 512 MB まで、コードが続けて動けるのは呼び出しの時間まで（最低 5 秒）。超えると、その part だけが trap する
- `core`：どの store にもあるもの（WASI、resource の表、限り）と、データだけの resource（`types`・`ui-types`）
- `tree`・`tree_2`：view の木の確かめ（番号が前を指す、1 つの node が 2 か所に入らない、10000 node・4 MiB・入れ子は 64 段まで）と、jco の形の JSON。`tree` は部品の 1 つめの組（2.0・2.1）、`tree_2` は 2 つめの組（2.2）
- `views`：part の view と contributions。part がどちらの組で描くかを export（`ui-2` か `ui`）で見分け、2 つめの組の view には、変わった context を `update` で渡す
- `asked`：画面が頼んで、まだ閉じていない view。描く前に閉じられたものと、host がつながり直してから頼まれていないものを見分ける
- `screens`：part が画面に頼むこと。`handle` の答えに入れるものと、答えたあとに送るものと、その限り
- `streams`：子のプロセスの stdin・stdout・stderr を WASI 0.3 の stream につなぐ
- `errors`：part が止まった・始められなかったわけ（`Why`）。人に見せる 1 行の文と、落ちた所まで入ったログの文
- `groups`：import の呼び出しが、どの呼び出し（task group）から来たか（`github.write` を、kind が write のメソッドと、画面の操作に限る）
- `bindings`：world `gasho:plugin/daemon-plugin` と `gasho:plugin/hub-plugin` の bindgen と、2.0・2.1 の part の `ui`

## WIT の写し

`wit/` は、[Gasho.Plugins](https://github.com/4rtofl/Gasho.Plugins) の `wit/` を deps ごと写したものです。正は Gasho.Plugins にあり、ここでは直しません。CI の `protocol` が、Gasho.Plugins の main か、開いている PR（fork からのものを除く）のどれかの `wit/` と同じかを確かめます（`scripts/check-wit.ts`。どれとも同じでなければ落ちます。main に `wit/` が無いときは、それも違いに数えます）。PR とも比べるのは、承認の要る Epic では、Gasho.Plugins の PR もここの PR も、承認までマージされないためです。

Gasho.Plugins の `wit/` が変わったら、次で写し直します（`<ref>` は main か、マージ前の PR のブランチ）。

```sh
git -C ../Gasho.Plugins fetch origin <ref>
rm -rf wasm-host/wit
git -C ../Gasho.Plugins archive FETCH_HEAD wit | tar -x -C wasm-host
GASHO_PLUGINS_REF=<ref> node scripts/check-wit.ts
```

`wit/deps/` は WASI 0.3.0 の WIT で、ライセンスは `LICENSES/LicenseRef-WASI.txt`（`REUSE.toml`）です。

## 試験の component

`probe/` は、試験のための daemon の部分です。workspace の外にあり、CI が `wasm32-wasip3` で作って、gasho-daemon の試験に `GASHO_WASM_PROBE` で渡します。

```sh
cargo build --release --target wasm32-wasip3 --manifest-path wasm-host/probe/Cargo.toml
GASHO_WASM_PROBE=$PWD/wasm-host/probe/target/wasm32-wasip3/release/gasho_wasm_probe.wasm cargo test -p gasho-daemon wasm_plugins
```

`probe/wit-2.0/` は、plugin API 2.0 の WIT（Gasho.Plugins の 2.0.0 の写し。`deps` は `wit/deps` へのリンク）です。`--features api-2-0` で、同じ部分をこの WIT で作ります。配られている 2.0 のプラグインが動き続けるかを確かめるためのもので、変えません。CI は `GASHO_WASM_PROBE_2_0` で試験に渡します。`probe/wit-2.1/`（2.1.0 の写し）と `--features api-2-1`、`GASHO_WASM_PROBE_2_1` も同じです。

```sh
cargo build --release --target wasm32-wasip3 --manifest-path wasm-host/probe/Cargo.toml --features api-2-0 --target-dir wasm-host/probe/target/api-2-0
```
