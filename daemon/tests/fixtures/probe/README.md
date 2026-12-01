# probe

gasho-daemon のテスト（`daemon/src/plugin_host.rs`・`daemon/src/plugins.rs`）が動かす、プラグインの daemon の部分です。
`src/daemon/index.ts` を、プラグインの SDK（`@4rtofl/gasho-plugin-sdk`）の `gasho-plugin build` でビルドしたものを置いています。

| ファイル | ビルドした SDK |
|---|---|
| `daemon-sdk-1.32.0.mjs` | 1.32.0。`node daemon.js` で起動すると、fd 3 の Unix socket でやり取りする |
| `daemon-sdk-1.31.0.mjs` | 1.31.0。直接起動すると、何も送らずに終わる |

テストは、PATH に `node` が無いときは、これを動かす部分を飛ばします。

作り直すときは、このフォルダーを 4rtofl/GashoPlugins の写しの中に置き、ルートで SDK のその版（`npm i -D "@gasho/plugin-sdk@npm:@4rtofl/gasho-plugin-sdk@<版>"`）を入れてから、このフォルダーで `npx gasho-plugin build` を流し、`dist/daemon.js` をここに写します。
