<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# gasho-protocol

Gasho の protocol（gasho-daemon・Gasho サーバー・画面・gasho-senju のあいだのメッセージ）の Rust の型です。4rtofl/Gasho.Hub#1 で決めた形で、TypeScript の protocol から JSON Schema を作り、`protogen`（`../protogen/`）で Rust の型にします。

**仮の置き場です。** `protogen` とこの crate の置き場は、まだ決まっていません。4rtofl/Gasho.Hub#2（protocol を Gasho.Hub に移す）が終わったら、`protogen` と一緒に Gasho.Hub に移し、ここからは消します。そのときに切り離せるように、この crate は、gasho-daemon・gasho-terminal-host・protogen のどれにも依りません。

## 中身

| ファイル | 中身 |
|---|---|
| `schema/protocol.ts` | 4rtofl/Gasho.Legacy の `packages/protocol/src/index.ts`（91a86d8）の写しに、整数のフィールドの印 `Int`（`@asType integer`）を付けたもの。Gasho の protocol にはまだ `Int` が無いので、ここで付けています。どこを `Int` にしたかと根拠は `schema/int-fields.md` |
| `schema/roots.ts` | 型を作るもの（`DaemonToHub`・`HubToDaemon`・`PairRequest`・`PairResponse`、プラグインの daemon の部分のプロセスとのあいだの `ToHost`・`FromHost`、gasho-senju と Gasho サーバーのあいだの `SenjuToHub`・`HubToSenju`） |
| `schema/protocol.schema.json` | `protocol.ts` から作った JSON Schema（ts-json-schema-generator 2.4.0） |
| `src/generated.rs` | `protocol.schema.json` から `protogen` で作った Rust の型。手で直さない |
| `src/int.rs` | 整数の型 `Int` |

## 読み方の決まり

Gasho.Hub#1 で決めた、受ける側の 3 つの決まりを守ります（`tests/rules.rs`）。

1. 知らない `type`（`ToHost`・`FromHost` では `t`）と、知らない文字列の値は `Unrecognized` として読み、メッセージごと落とさない。`Unrecognized` は書き出せない。ただし、知っている値のほかに任意の文字列も取る型（`SessionModel` の `"opus" | (string & {})`）は、`String` の newtype にして、知らない値もそのまま持つ（4rtofl/Gasho.Epic#1159）
2. 省けるフィールドの「無い」（`None`）と「空」（`Some(vec![])`）を分けて読み書きする。`unknown` の省けるフィールド（プラグインの呼び出しの引数や答え）では、`null` を「無い」ではなく値（`Some(Value::Null)`）として読む
3. 整数は、有限の小数なら四捨五入して読み（`2.5` は `3`）、整数で書き出す。外部の値（`claude agents --json` の pid など）は `Int::from_json` で読み、数でなければ捨てる

型に無い項目があるメッセージは、読めずに落とします。先に新しくなった相手が項目を足しても残りを使いたい型には、`protocol.ts` で `@additionalProperties true` の印を付けます。知らない項目だけを読み飛ばし、残りを読みます。印は、中に持つ型には及ばないので、それぞれに付けます。いまは、オーケストレーションの設定（`OrchestrationSettings` と、その中の型）に付けています（4rtofl/Gasho.Epic#1736）。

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
- アプリとのあいだの型（`ClientToHub`・`HubToClient`）は、Rust の型にしていません（`schema/roots.ts`）。`senju.update` と `LatestVersions.senju` は、`protocol.ts` にだけあります

## 作り直し方

`schema/protocol.ts` を直したら、Node.js（24 以上）と Rust のある所で、次を流します。

```sh
protocol/generate.sh
```

`npm ci` で ts-json-schema-generator を入れて JSON Schema を作り、`cargo run -p protogen` で `src/generated.rs` を作り直します。作ったものは commit します。Rust の CI（clippy・test）では作り直さず、CI の `protocol` の job が、作り直したものが commit したものと同じかを確かめます。

Gasho の protocol が変わったときは、`schema/protocol.ts` に同じ変更を入れ（整数のフィールドには `Int` を使う）、作り直します。
