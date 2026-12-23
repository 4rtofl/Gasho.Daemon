<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# gasho-daemon-install

`https://gasho.4rtofl.org/daemon/` から gasho-daemon のリリースを返す Cloudflare Worker（#24）。ファイルの本体は、このリポジトリの GitHub Releases（tag は `daemon-v<版>`。リポジトリの README の「リリース（GitHub Releases）」）に置き、この Worker が返す。install.sh（#25）・gasho-daemon の更新（#26）・Gasho サーバーには、この URL だけを教える。置き場を変えるときは、この Worker（`wrangler.jsonc` の `vars.RELEASES` と `src/install.ts`）だけを直し、出した gasho-daemon は作り直さない。

| パス | 返すもの |
|---|---|
| `/daemon/install.sh` | 最新のリリースの `install.sh`（GitHub の `releases/latest/download/install.sh`）。Beta チャネル |
| `/daemon/latest.json` | 最新のリリースの `manifest.json`。Beta チャネル |
| `/daemon/stable/install.sh` | `stable.json` の `daemon` の版のリリースの `install.sh`（手を加えない） |
| `/daemon/stable/latest.json` | `stable.json` の `daemon` の版のリリースの `manifest.json`。Stable チャネル |
| `/daemon/<版>/install.sh`・`/daemon/<版>/manifest.json` | tag `daemon-v<版>` のリリースのもの（pre-release も） |
| `/daemon/<版>/gasho-daemon-<platform>.tar.gz` | `https://github.com/4rtofl/Gasho.Daemon/releases/download/daemon-v<版>/<ファイル>` への 302 |

- `install.sh` と JSON は、Worker が GitHub から取って（GitHub のリダイレクトをたどる）200 で返す。`Content-Type` は `text/plain; charset=utf-8`・`application/json`
- tarball は Worker を通さない。Worker は GitHub に問い合わせずに 302 を返し、GitHub がさらにファイルの置き場（`release-assets.githubusercontent.com`）へ 302 する。取る側（curl の `-L`、ureq）は、2 段のリダイレクトをたどる。無い版・無いファイルは、たどった先で GitHub が 404 を返す
- 受け付けるのは、`x.y.z`（`/^\d{1,9}\.\d{1,9}\.\d{1,9}$/`）の版と、上のファイル名（platform は `darwin-arm64`・`linux-x64`）だけ。ほかは 404。メソッドは GET と HEAD だけ（ほかは 405）
- GitHub が 404 を返したものは 404。GitHub の `releases/latest` は pre-release を返さないので、pre-release しか無いあいだ（`DAEMON_PRERELEASE=true`）、`/daemon/install.sh` と `/daemon/latest.json` は 404 になる。リリースに `install.sh` が無い版（1.0.0。#25 で足す）の `install.sh` も 404
- GitHub が 404 のほかの失敗を返したとき・つながらないとき・5 秒のうちにファイルを送り終えないときは、GitHub の同じファイルへの 302 を返す（`Cache-Control: no-store`。キャッシュしない）。取る側は、GitHub から直接取る。取れなかった理由はログに出す
- キャッシュ：GitHub から取ったものは、Cloudflare の Cache API に、200 は 5 分、404 は 1 分置く（キーはパス。クエリは見ない）。応答の `Cache-Control` も同じ長さ（`public, max-age=300`・`max-age=60`）。tarball の 302 と、受け付けないパスの 404 は `max-age=300`。そのため、新しいリリースを公開してから `/daemon/latest.json` などに出るまで、最長 5 分（それまで 404 だったものは 1 分）かかる
- GitHub のトークンも secret も持たない（このリポジトリは公開）

### Stable チャネル（`/daemon/stable/`）

チャネル（Beta・Stable）は 4rtofl/Gasho.Epic#261 で足した（このリポジトリは #161。決まりと口の正は、4rtofl/Gasho.Hub の `docs/release-channel.md`）。今の `/daemon/install.sh`・`/daemon/latest.json` は、変えずに Beta として返す。

- Stable の版は、4rtofl/Gasho.Epic の main の `stable.json`（`wrangler.jsonc` の `vars.STABLE`、`https://raw.githubusercontent.com/4rtofl/Gasho.Epic/main/stable.json`）の `daemon` を読む。トークンは持たない（Gasho.Epic は公開）。形は `{"epic": "<コミット>", "daemon": "x.y.z", "hub": "x.y.z", "web": "x.y.z"}`
- 要求のたびに `stable.json` を読み、その版の `daemon-v<版>` のリリースのファイルを返す。答えは、ほかと同じくパスをキーに Cache API に置く（200 は 5 分、404 は 1 分）。そのため `stable.json` が書き換わってから `/daemon/stable/latest.json` が新しい版を返すまで、raw.githubusercontent.com のキャッシュ（5 分ほど）と合わせて、最長 10 分ほどかかる
- `stable.json` が無いときは、`/daemon/stable/*` は 404（1 分キャッシュ）
- `stable.json` が読めない（404 のほかの失敗・つながらない・5 秒のうちに読み終えない）、JSON でない、`daemon` に `x.y.z` の版が無いときは 502（キャッシュしない）。ログに理由を出す
- `stable.json` の版のリリースが無いときは 404
- その版のファイルを GitHub から取れないときは、上と同じく、GitHub のその版のファイルへの 302 を返す
- `/daemon/stable/install.sh` は、そのリリースの `install.sh` を手を加えずに返す。install.sh は自分の版を書き込んであるので、`stable.json` の版が入る。gasho-daemon のチャネルは Gasho サーバーが渡す（`release.channel`）ので、install.sh はチャネルを持たない
- gasho-daemon は、Gasho サーバーが Stable のとき、`gasho-daemon update`（版を書かないとき）で `/daemon/stable/latest.json` を読む（[docs/install.md](../../docs/install.md) の「チャネル（Beta・Stable）」）

## デプロイの手順

4rtofl.org の Cloudflare に入れる人が流す。Cloudflare には `npx wrangler login` でログインしておく。

### 1. DNS のレコードを作る（最初だけ）

Cloudflare のダッシュボードで `4rtofl.org` の DNS を開き、`gasho.4rtofl.org` のレコードを、proxy あり（オレンジの雲）で作る。受けるのは Worker だけなので、行き先の無いアドレスでよい。

| Type | Name | IPv6 address | Proxy status |
|---|---|---|---|
| `AAAA` | `gasho` | `100::` | Proxied |

`gasho.4rtofl.org` の `/daemon/` の外は、この Worker では受けない（このレコードの行き先に行くので、つながらない）。`/daemon/` の外を使うものを足すときは、このレコードを直す。

### 2. デプロイする

```sh
cd infra/install
npm install
npx wrangler deploy
```

route（`gasho.4rtofl.org/daemon/*`、zone `4rtofl.org`）は `wrangler.jsonc` の `routes` に書いてあるので、deploy で付く。`workers.dev` には出さない（`workers_dev: false`）。

`npx wrangler tail` を開いておくと、要求と、GitHub が 404 のほかを返したときのログが見られる。

### 3. 確かめる

```sh
curl -fsSL https://gasho.4rtofl.org/daemon/1.0.0/manifest.json
curl -sI https://gasho.4rtofl.org/daemon/1.0.0/gasho-daemon-linux-x64.tar.gz   # 302 と Location
curl -fsSL -o x.tar.gz https://gasho.4rtofl.org/daemon/1.0.0/gasho-daemon-linux-x64.tar.gz && sha256sum x.tar.gz   # manifest.json の sha256 と同じ
curl -s -o /dev/null -w '%{http_code}\n' https://gasho.4rtofl.org/daemon/latest.json   # pre-release しか無いあいだは 404
curl -fsSL https://gasho.4rtofl.org/daemon/stable/latest.json                 # stable.json の daemon の版
curl -fsSL https://gasho.4rtofl.org/daemon/stable/install.sh | grep '^VERSION='   # 同じ版
```

## 手元で動かす

```sh
npm install
npx wrangler dev        # http://localhost:8787/daemon/1.0.0/manifest.json などで、本物の GitHub から取って返す
```

`wrangler dev` は Cloudflare へのログインが要らない（手元の workerd で動く）。キャッシュは `.wrangler/` に置かれる。

## テスト

```sh
npm test
```

Node.js 24 の組み込みのテストで動かす（`npm install` は要らない）。CI では `.github/workflows/ci.yml` の `install-worker` の job が流す。

`src/index.ts` は Worker の入り口（`export default`）だけにし、中身は `src/install.ts` に置く。Workers は入り口のモジュールの export を全部 handler と見なすので、定数などを export すると起動しない。
