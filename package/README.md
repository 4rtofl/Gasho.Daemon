# @4rtofl/gasho-daemon

Gasho の gasho-daemon。Claude Code を動かすマシン（working server）で動かし、セッションの様子を Gasho サーバーに送る。Rust で書いたバイナリ（macOS arm64 と Linux x64）を入れている。プラグインと、Gasho からの更新（npm）に Node.js 24 以上を使う。

```bash
npx @4rtofl/gasho-daemon register --server http://<Gasho サーバー>:7740 --code <コード>
npx @4rtofl/gasho-daemon doctor
npx @4rtofl/gasho-daemon service install
```

GitHub Packages から入れるための設定と、常駐のさせ方は [docs/daemon-setup.md](https://github.com/4rtofl/Gasho/blob/main/docs/daemon-setup.md) を見る。ソースは [4rtofl/Gasho.Daemon](https://github.com/4rtofl/Gasho.Daemon)。
