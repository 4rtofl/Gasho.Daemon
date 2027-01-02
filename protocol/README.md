<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# gasho-protocol

Gasho の protocol（gasho-daemon・Gasho サーバー・画面・gasho-senju のあいだのメッセージ）の型の元と、そこから作る Rust の型です。4rtofl/Gasho.Hub#1 で決めた形で、TypeScript の protocol から JSON Schema を作り、`protogen`（`../protogen/`）で Rust の型にします。

## 型の元

- 型の元は、このリポジトリの `schema/protocol.ts` です。TypeScript で書きます。Gasho のどの通信も、形を変えるときは、まずここを直します（4rtofl/Gasho.Epic#2037）
- Rust の型は、使う相手ごとに 2 つの crate に作ります。どちらも手で直しません

| crate | 使うもの | 型を作る元 | 知らない項目のあるメッセージ |
|---|---|---|---|
| `gasho-protocol`（このフォルダー） | gasho-daemon・gasho-plugin-host・gasho-senju | `schema/roots.ts` | 読めずに落とす。新しい指定を無視したまま実行しないため |
| `gasho-client-protocol`（`../protocol-client/`） | 画面のアプリ | `schema/client-roots.ts`（`HubToClient`・`ClientToHub`） | 知らない項目だけを読み飛ばし、残りを読む |

- gasho-hub（Go）は型を持たず、受けたメッセージを JSON のまま扱います。中継の決まりは Gasho.Hub の `docs/` にあります
- 2 つの crate は、gasho-daemon・gasho-terminal-host・protogen のどれにも依らないので、ほかのリポジトリから git の依存で使えます

### 変える手順

1. `schema/protocol.ts` を直す。整数のフィールドには `Int` を使い、根拠を `schema/int-fields.md` に足す。古い相手と組み合わせても壊れないように、足す項目は省けるものにし、新しい命令は capabilities で送り分ける
2. `protocol/generate.sh` を流し、作り直したものを一緒に commit する（下の「作り直し方」）
3. gasho-hub が検証・中継・写しをするものなら、Gasho.Hub にも同じ形を入れる

## 中身

| ファイル | 中身 |
|---|---|
| `schema/protocol.ts` | 4rtofl/Gasho.Legacy の `packages/protocol/src/index.ts`（91a86d8）の写しに、整数のフィールドの印 `Int`（`@asType integer`）を付けたもの。Gasho の protocol にはまだ `Int` が無いので、ここで付けています。どこを `Int` にしたかと根拠は `schema/int-fields.md` |
| `schema/roots.ts` | `gasho-protocol` に型を作るもの（`DaemonToHub`・`HubToDaemon`・`PairRequest`・`PairResponse`、直接つないだ画面のために持った記録の引き継ぎと登録の `HandoverRequest`・`DirectRegisterRequest`・`DirectRegisterResponse`、プラグインの daemon の部分のプロセスとのあいだの `ToHost`・`FromHost`、gasho-senju と Gasho サーバーのあいだの `SenjuToHub`・`HubToSenju`） |
| `schema/protocol.schema.json` | `protocol.ts` の、`roots.ts` からたどれる型の JSON Schema（ts-json-schema-generator 2.4.0） |
| `src/generated.rs` | `protocol.schema.json` から `protogen` で作った Rust の型。手で直さない |
| `schema/client-roots.ts` | `gasho-client-protocol` に型を作るもの（`HubToClient`・`ClientToHub`） |
| `schema/client.schema.json` | `protocol.ts` の、`client-roots.ts` からたどれる型の JSON Schema |
| `../protocol-client/src/generated.rs` | `client.schema.json` から `protogen --open` で作った Rust の型。手で直さない |
| `src/int.rs` | 整数の型 `Int` |

## 読み方の決まり

Gasho.Hub#1 で決めた、受ける側の 3 つの決まりを、どちらの crate も守ります（`tests/rules.rs`、`../protocol-client/tests/client.rs`）。

1. 知らない `type`（`ToHost`・`FromHost` では `t`）と、知らない文字列の値は `Unrecognized` として読み、メッセージごと落とさない。`Unrecognized` は書き出せない。ただし、知っている値のほかに任意の文字列も取る型（`SessionModel` の `"opus" | (string & {})`）は、`String` の newtype にして、知らない値もそのまま持つ（4rtofl/Gasho.Epic#1159）
2. 省けるフィールドの「無い」（`None`）と「空」（`Some(vec![])`）を分けて読み書きする。`unknown` の省けるフィールド（プラグインの呼び出しの引数や答え）では、`null` を「無い」ではなく値（`Some(Value::Null)`）として読む
3. 整数は、有限の小数なら四捨五入して読み（`2.5` は `3`）、整数で書き出す。外部の値（`claude agents --json` の pid など）は `Int::from_json` で読み、数でなければ捨てる

`gasho-protocol` は、型に無い項目があるメッセージを、読めずに落とします。先に新しくなった相手が項目を足しても残りを使いたい型には、`protocol.ts` で `@additionalProperties true` の印を付けます。知らない項目だけを読み飛ばし、残りを読みます。印は、中に持つ型には及ばないので、それぞれに付けます。いまは、オーケストレーションの設定（`OrchestrationSettings` と、その中の型）に付けています（4rtofl/Gasho.Epic#1736）。

### 画面のアプリ向けの型

`gasho-client-protocol` は、型に無い項目を、どの深さでも読み飛ばします（`protogen --open`）。gasho-hub や gasho-daemon が項目を足しただけで、画面がメッセージごと読めなくならないようにするためです。

- 知らないものを受ける保証は、画面が受ける向き（`HubToClient`）のものです。画面が送る向き（`ClientToHub`）は対象外です。たとえば `plugin.view.event` の値のように `tag` と `val` で書く union には、`Unrecognized` がありません
- プラグインの画面の木（`PluginAnyTree`）は、型にせず `serde_json::Value` のまま渡します。項目を読み飛ばすと、revision 2 の木が revision 1 として読め、`fill` などが消えるからです。アプリは、メッセージの `revision` を見て `PluginTree` か `PluginTree2` で読みます
- 同じ理由で、タグ（`type` など）の無い union を `HubToClient`・`ClientToHub` に足すと、`protogen --open` が誤りで止まります。タグを付けるか、`PluginAnyTree` と同じく `Value` のままにします
- `snapshot` の `beta` などの凍らせた互換のものは、`unknown` で持ちます（Gasho.Hub の `docs/compatibility.md`）

## Senju の更新

gasho-senju を Gasho から更新する通信（4rtofl/Gasho.Epic#1979）は、次の形です。

| 向き | 通信 |
|---|---|
| アプリ → Gasho サーバー（`ClientToHub`） | `{ type: "senju.update", requestId, device, version }`。答えは `server.result` |
| Gasho サーバー → gasho-senju（`HubToSenju`） | `{ type: "update", requestId, version }` |
| gasho-senju → Gasho サーバー（`SenjuToHub`） | `{ type: "update.result", requestId, ok, error? }` と、`status` の `update`（`SenjuUpdateInfo`） |
| Gasho サーバー → アプリ（`HubToClient`） | `SenjuInfo.update`（`SenjuUpdateInfo`）と、`LatestVersions.senju` |

- Gasho サーバーは、gasho-daemon に送る `senju` の `devices` に `update` を付けません。gasho-daemon は、知らない項目のある通信を捨てるからです。gasho-daemon は、Senju の更新の状態を使いません
- Gasho サーバーは、`update` を、`status` に `update` を付けた gasho-senju にだけ送ります。それより前の gasho-senju は、知らない `type` として読み、答えません
- アプリとのあいだの型（`ClientToHub`・`HubToClient`）の `senju.update` と `LatestVersions.senju` は、`gasho-client-protocol` にあります

## マシンの印

同じマシンの gasho-daemon・gasho-senju・gasho-hub を、画面が 1 台として見せるための項目です（4rtofl/Gasho.Epic#2165）。どれも `host`（`MachineHost`：`mark`・`os`・`osName`）で、省けます。

| 向き | 通信 |
|---|---|
| gasho-daemon → Gasho サーバー | `capabilities` の `host` |
| gasho-senju → Gasho サーバー | `hello` の `host` |
| Gasho サーバー → アプリ | `MachineInfo`・`SenjuInfo`・`ServerInfo` の `host` |

- 印は乱数で、マシンの中の 1 つのファイルに置きます（crate `gasho-machine`。`../machine/`）。ホスト名やハードウェアの番号からは作りません
- Gasho サーバーは、gasho-daemon に送る `senju` の `devices` に `host` を付けません。`update` と同じわけです
- 知らない Gasho サーバーは読みとばすので、対応を確かめずに送ります

## 実行ログを読む

gasho-daemon・gasho-hub・gasho-senju の実行ログを、画面から読む通信です（4rtofl/Gasho.Epic#2233）。

| 向き | 通信 |
|---|---|
| アプリ → Gasho サーバー | `log.get`。`target` が `daemon` なら `machine`、`senju` なら `device` を付け、`hub` ならどちらも付けない。読み方は `LogQuery` |
| Gasho サーバー → gasho-daemon・gasho-senju | `log.get`（`LogQuery`） |
| gasho-daemon・gasho-senju → Gasho サーバー → アプリ | `log.page`（`LogPage`） |

- 対応しているかは `canReadLogs` で言います。gasho-daemon は `capabilities`、gasho-senju は `status` で言い、Gasho サーバーが `MachineInfo`・`SenjuInfo` に写します。Gasho サーバー自身の分は `ServerInfo` です。言わない相手には `log.get` を送りません
- Gasho サーバーは、gasho-daemon に送る `senju` の `devices` に `canReadLogs` を付けません。`update` と同じわけです
- 新しい行から順に返します。`cursor` があれば、`lines` が空でも、まだ古い行があります。次は、同じ絞り込みに `cursor` を付けて頼みます
- 日付は通信に出しません。画面が、見ている人の時刻帯で `since`・`until` の時刻に直します
- 断ったときは、`lines` を空にして、`reason`（`LogRefusal`）と、人が読む `error` を付けます

## 作り直し方

`schema/protocol.ts` を直したら、Node.js（24 以上）と Rust のある所で、次を流します。

```sh
protocol/generate.sh
```

`npm ci` で ts-json-schema-generator を入れて 2 つの JSON Schema を作り、`cargo run -p protogen` で 2 つの crate の `src/generated.rs` を作り直します。作ったものは commit します。Rust の CI（clippy・test）では作り直さず、CI の `protocol` の job が、作り直したものが commit したものと同じかを確かめます。

画面だけの型を変えたときは、`schema/protocol.schema.json` と `src/generated.rs` は変わりません。`src/generated.rs` が変わると、gasho-daemon のリリースが出ます（`../scripts/native.ts` の `SOURCES`）。
